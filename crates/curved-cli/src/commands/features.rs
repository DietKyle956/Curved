//! `curved feature` commands: add, list, and move. Ported from
//! the retired TypeScript CLI.

use curved_application::use_cases::agents::authenticate_agent;
use curved_application::use_cases::features::{
    CreateFeatureInput, ListFeaturesInput, MoveFeatureInput, create_feature, list_features,
    move_feature,
};

use crate::deps::CliDeps;
use crate::error::{CliError, CliResult};
use crate::output;

struct FeatureAddFlags<'a> {
    description: Option<&'a str>,
    as_agent: bool,
}

/// Collects positionals plus `--as-agent` and `--description <value>`.
fn parse_feature_add_args(rest: &[String]) -> CliResult<(Vec<&str>, FeatureAddFlags<'_>)> {
    let mut positionals = Vec::new();
    let mut flags = FeatureAddFlags {
        description: None,
        as_agent: false,
    };

    let mut index = 0;
    while index < rest.len() {
        let arg = rest[index].as_str();
        if arg == "--as-agent" {
            flags.as_agent = true;
        } else if arg == "--description" {
            let Some(value) = rest.get(index + 1) else {
                return Err(CliError::Usage(
                    "--description requires a value".to_string(),
                ));
            };
            index += 1;
            flags.description = Some(value.as_str());
        } else if arg.starts_with("--") {
            return Err(CliError::Usage(format!("unknown option \"{arg}\"")));
        } else {
            positionals.push(arg);
        }
        index += 1;
    }

    Ok((positionals, flags))
}

/// Collects positionals plus `--status <value>`.
fn parse_feature_list_args(rest: &[String]) -> CliResult<(Vec<&str>, Option<&str>)> {
    let mut positionals = Vec::new();
    let mut status = None;

    let mut index = 0;
    while index < rest.len() {
        let arg = rest[index].as_str();
        if arg == "--status" {
            let Some(value) = rest.get(index + 1) else {
                return Err(CliError::Usage("--status requires a value".to_string()));
            };
            index += 1;
            status = Some(value.as_str());
        } else if arg.starts_with("--") {
            return Err(CliError::Usage(format!("unknown option \"{arg}\"")));
        } else {
            positionals.push(arg);
        }
        index += 1;
    }

    Ok((positionals, status))
}

fn bad_feature_number() -> CliError {
    CliError::Usage("feature number must be a positive integer".to_string())
}

/// Largest integer a JavaScript number represents exactly
/// (`Number.MAX_SAFE_INTEGER`), so Node's CLI accepts it as a feature number.
const MAX_SAFE_FEATURE_NUMBER: i64 = 9_007_199_254_740_991;

/// Rejects anything that is not a positive integer before the service does,
/// so a junk number is a usage error rather than a validation error.
fn parse_feature_number(raw: &str) -> CliResult<i64> {
    let bytes = raw.as_bytes();
    let digits_only = bytes
        .first()
        .is_some_and(|first| (b'1'..=b'9').contains(first))
        && bytes.iter().all(u8::is_ascii_digit);
    if !digits_only {
        return Err(bad_feature_number());
    }
    let number = raw.parse::<i64>().map_err(|_| bad_feature_number())?;
    if number > MAX_SAFE_FEATURE_NUMBER {
        return Err(bad_feature_number());
    }
    Ok(number)
}

/// Dispatches one feature subcommand. The subcommand and remaining words were
/// already split by the top-level parser.
pub fn run(
    subcommand: Option<&str>,
    rest: &[String],
    json: bool,
    deps: &CliDeps<'_>,
    runtime: &tokio::runtime::Runtime,
) -> CliResult<()> {
    match subcommand {
        Some("add") => {
            let (positionals, flags) = parse_feature_add_args(rest)?;
            let Some((project, words)) = positionals.split_first() else {
                return Err(CliError::Usage(
                    "feature add requires <PROJECT> <title...>".to_string(),
                ));
            };
            if words.is_empty() {
                return Err(CliError::Usage(
                    "feature add requires <PROJECT> <title...>".to_string(),
                ));
            }
            let title = words.join(" ");
            let feature = if flags.as_agent {
                let token = deps.require_agent_token()?;
                let agent_name = {
                    let store = deps.ports.reader();
                    runtime
                        .block_on(authenticate_agent(store.as_ref(), token))?
                        .name
                };
                runtime.block_on(create_feature(
                    deps.ports,
                    CreateFeatureInput {
                        project: (*project).to_string(),
                        title,
                        description: flags.description.map(str::to_string),
                        actor: Some("agent".to_string()),
                        agent: Some(agent_name),
                    },
                ))?
            } else {
                runtime.block_on(create_feature(
                    deps.ports,
                    CreateFeatureInput {
                        project: (*project).to_string(),
                        title,
                        description: flags.description.map(str::to_string),
                        actor: None,
                        agent: None,
                    },
                ))?
            };
            if json {
                output::print_json(&feature)?;
            } else {
                output::write_stdout(&format!(
                    "created feature F{} ({})\n",
                    feature.number, feature.title
                ))?;
            }
            Ok(())
        }
        Some("list") => {
            let (positionals, status) = parse_feature_list_args(rest)?;
            let Some((project, extra)) = positionals.split_first() else {
                return Err(CliError::Usage(
                    "feature list requires <PROJECT>".to_string(),
                ));
            };
            if !extra.is_empty() {
                return Err(CliError::Usage(
                    "feature list accepts exactly one PROJECT argument".to_string(),
                ));
            }
            let store = deps.ports.reader();
            let features = runtime.block_on(list_features(
                store.as_ref(),
                ListFeaturesInput {
                    project: (*project).to_string(),
                    status: status.map(str::to_string),
                },
            ))?;
            if json {
                output::print_json(&features)?;
            } else {
                let mut text = String::new();
                for feature in &features {
                    text.push_str(&format!(
                        "F{}\t{}\t{}\n",
                        feature.number, feature.status, feature.title
                    ));
                }
                output::write_stdout(&text)?;
            }
            Ok(())
        }
        Some("move") => {
            let mut positionals = Vec::new();
            for arg in rest {
                if arg.starts_with("--") {
                    return Err(CliError::Usage(format!("unknown option \"{arg}\"")));
                }
                positionals.push(arg.as_str());
            }
            let mut positionals = positionals.into_iter();
            let (Some(project), Some(raw_number), Some(status)) =
                (positionals.next(), positionals.next(), positionals.next())
            else {
                return Err(CliError::Usage(
                    "feature move requires <PROJECT> <number> <status>".to_string(),
                ));
            };
            if positionals.next().is_some() {
                return Err(CliError::Usage(
                    "feature move requires exactly <PROJECT> <number> <status>".to_string(),
                ));
            }
            let number = parse_feature_number(raw_number)?;
            // The service keys features by `i32`; a larger number cannot name
            // a row, so report the same `not_found` the service would.
            if number > i64::from(i32::MAX) {
                return Err(CliError::Service {
                    code: "not_found".to_string(),
                    message: format!("feature F{number} not found in project \"{project}\""),
                });
            }
            let number = i32::try_from(number).expect("numbers above i32::MAX are rejected above");
            let feature = runtime.block_on(move_feature(
                deps.ports,
                MoveFeatureInput {
                    project: project.to_string(),
                    number,
                    status: status.to_string(),
                    actor: None,
                    agent: None,
                },
            ))?;
            if json {
                output::print_json(&feature)?;
            } else {
                output::write_stdout(&format!(
                    "moved F{} to {}\n",
                    feature.number, feature.status
                ))?;
            }
            Ok(())
        }
        Some(other) => Err(CliError::Usage(format!(
            "unknown feature subcommand \"{other}\""
        ))),
        None => Err(CliError::Usage(
            "feature requires a subcommand (add, list, move)".to_string(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_string()).collect()
    }

    #[test]
    fn feature_number_accepts_positive_decimals() {
        assert_eq!(parse_feature_number("1").expect("accepts 1"), 1);
        assert_eq!(parse_feature_number("99").expect("accepts 99"), 99);
        assert_eq!(
            parse_feature_number(&i32::MAX.to_string()).expect("accepts i32::MAX"),
            i64::from(i32::MAX)
        );
        assert_eq!(
            parse_feature_number("9007199254740991").expect("accepts MAX_SAFE_INTEGER"),
            9_007_199_254_740_991
        );
    }

    #[test]
    fn feature_number_rejects_everything_else() {
        for raw in [
            "abc",
            "0",
            "01",
            "-1",
            "",
            "1.5",
            "9007199254740992",
            "999999999999999999999",
        ] {
            match parse_feature_number(raw) {
                Ok(number) => panic!("{raw:?} should be rejected, parsed {number}"),
                Err(error) => assert_eq!(
                    error,
                    CliError::Usage("feature number must be a positive integer".to_string()),
                    "{raw:?} error"
                ),
            }
        }
    }

    #[test]
    fn add_parser_keeps_positionals_and_joins_the_title() {
        let input = strings(&["CRV", "Fix", "the", "bug"]);
        let (positionals, flags) = parse_feature_add_args(&input).expect("parses");

        let (project, words) = positionals.split_first().expect("project positional");
        assert_eq!(*project, "CRV");
        assert_eq!(words.join(" "), "Fix the bug");
        assert!(!flags.as_agent);
        assert_eq!(flags.description, None);
    }

    #[test]
    fn add_parser_reads_description_and_as_agent() {
        let input = strings(&["CRV", "Title", "--description", "Details", "--as-agent"]);
        let (positionals, flags) = parse_feature_add_args(&input).expect("parses");

        assert_eq!(positionals, vec!["CRV", "Title"]);
        assert_eq!(flags.description, Some("Details"));
        assert!(flags.as_agent);
    }

    #[test]
    fn add_parser_rejects_unknown_options() {
        match parse_feature_add_args(&strings(&["CRV", "--bogus"])) {
            Ok(_) => panic!("unknown option should be rejected"),
            Err(error) => assert_eq!(
                error,
                CliError::Usage("unknown option \"--bogus\"".to_string())
            ),
        }
    }

    #[test]
    fn list_parser_reads_status_and_positionals() {
        let input = strings(&["CRV", "--status", "done"]);
        let (positionals, status) = parse_feature_list_args(&input).expect("parses");

        assert_eq!(positionals, vec!["CRV"]);
        assert_eq!(status, Some("done"));
    }

    #[test]
    fn list_parser_requires_a_status_value() {
        match parse_feature_list_args(&strings(&["CRV", "--status"])) {
            Ok(_) => panic!("--status without a value should be rejected"),
            Err(error) => assert_eq!(
                error,
                CliError::Usage("--status requires a value".to_string())
            ),
        }
    }
}
