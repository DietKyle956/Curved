//! MCP stdio server for Curved: the `rmcp` server loop, raw input schema
//! literals, and the twenty-four tools.
//!
//! The adapter owns the wire contract only. Every tool call lands on the same
//! `curved_application` use cases the CLI and HTTP adapters call, so no claim,
//! transition, relation, or feature rule is reimplemented here.

mod handlers;
mod http;
mod server;
mod specs;
mod transport;
pub mod validate;

pub use http::{McpHttpService, http_service};
pub use server::{McpServer, serve};

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use crate::{specs, validate};

    fn args(value: Value) -> validate::Args {
        match value {
            Value::Object(map) => map,
            other => panic!("test arguments must be an object, got {other}"),
        }
    }

    #[test]
    fn tool_table_keeps_the_fixed_order_and_surface() {
        let names: Vec<&str> = specs::TOOLS.iter().map(|spec| spec.name).collect();
        assert_eq!(
            names.join(", "),
            "add_relation, claim_next, comment, create_feature, create_issue, get_issue, \
             list_features, list_ready, mark_blocked, release_claim, remove_relation, \
             submit_for_review, create_project, delete_project, get_me, get_project, \
             list_issues, list_projects, move_feature, move_issue, set_issue_labels, \
             unblock_issue, update_issue, update_project"
        );

        let tools = specs::build_tools();
        let tools = tools.as_slice();
        assert_eq!(tools.len(), 24);
        assert!(tools.iter().all(|tool| tool.title.is_some()));
        assert!(tools.iter().all(|tool| tool.description.is_some()));
        for tool in tools {
            assert_eq!(
                tool.input_schema.get("$schema").and_then(Value::as_str),
                Some("https://json-schema.org/draft/2020-12/schema")
            );
        }
        assert_eq!(tools[0].name, "add_relation");
        assert_eq!(tools[11].name, "submit_for_review");
        assert_eq!(tools[12].name, "create_project");
        assert_eq!(tools[13].name, "delete_project");
        assert_eq!(tools[14].name, "get_me");
        assert_eq!(tools[15].name, "get_project");
        assert_eq!(tools[16].name, "list_issues");
        assert_eq!(tools[17].name, "list_projects");
        assert_eq!(tools[18].name, "move_feature");
        assert_eq!(tools[19].name, "move_issue");
        assert_eq!(tools[20].name, "set_issue_labels");
        assert_eq!(tools[21].name, "unblock_issue");
        assert_eq!(tools[22].name, "update_issue");
        assert_eq!(tools[23].name, "update_project");

        // Legacy all-optional and new all-optional tools carry no `required`.
        for index in [1, 7, 14, 16, 17] {
            assert!(
                tools[index].input_schema.get("required").is_none(),
                "tool index {index} must have no required array"
            );
        }
        // Required lists on new tools appear at their fixed indexes.
        let required = |index: usize| {
            tools[index]
                .input_schema
                .get("required")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .map(|item| item.as_str().expect("required item is a string").to_owned())
                        .collect::<Vec<_>>()
                })
        };
        assert_eq!(
            required(12),
            Some(vec!["key".to_owned(), "name".to_owned()]),
            "create_project requires key and name"
        );
        assert_eq!(
            required(13),
            Some(vec!["key".to_owned(), "confirmKey".to_owned()]),
            "delete_project requires key and confirmKey"
        );
        assert_eq!(required(15), Some(vec!["key".to_owned()]));
        assert_eq!(
            required(18),
            Some(vec![
                "project".to_owned(),
                "number".to_owned(),
                "status".to_owned()
            ])
        );
        assert_eq!(required(19), Some(vec!["key".to_owned(), "to".to_owned()]));
        assert_eq!(
            required(20),
            Some(vec!["key".to_owned(), "labels".to_owned()])
        );
        assert_eq!(required(21), Some(vec!["key".to_owned()]));
        assert_eq!(required(22), Some(vec!["key".to_owned()]));
        assert_eq!(required(23), Some(vec!["key".to_owned()]));

        // create_issue keeps its original property order and appends status/spec.
        let properties = tools[4]
            .input_schema
            .get("properties")
            .and_then(Value::as_object)
            .expect("create_issue properties");
        let property_names: Vec<&str> = properties.keys().map(String::as_str).collect();
        assert_eq!(
            property_names,
            vec![
                "project",
                "title",
                "description",
                "priority",
                "parent",
                "feature",
                "status",
                "spec"
            ]
        );
        // Nullable schemas are expressed with anyOf including null.
        let project_properties = tools[12]
            .input_schema
            .get("properties")
            .and_then(Value::as_object)
            .expect("create_project properties");
        assert!(project_properties["priority"]["anyOf"].is_array());
        assert!(project_properties["startDate"]["anyOf"].is_array());
        assert!(project_properties["targetDate"]["anyOf"].is_array());
        let issue_properties = tools[22]
            .input_schema
            .get("properties")
            .and_then(Value::as_object)
            .expect("update_issue properties");
        assert!(issue_properties["feature"]["anyOf"].is_array());
        assert_eq!(
            issue_properties["parent"]["anyOf"],
            json!([
                {
                    "type": "string",
                    "pattern": "^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"
                },
                { "type": "null" }
            ])
        );
    }

    #[test]
    fn missing_required_fields_are_reported_in_schema_order() {
        let Err(errors) = validate::create_issue(&args(json!({}))) else {
            panic!("empty arguments must fail validation");
        };
        assert_eq!(
            errors.join(", "),
            "project: Invalid input: expected string, received undefined, \
             title: Invalid input: expected string, received undefined"
        );
    }

    #[test]
    fn every_failing_field_is_reported_and_unknown_keys_are_stripped() {
        let Err(errors) = validate::add_relation(&args(json!({
            "blocked": "tac-1",
            "blocking": 7,
            "unknown": "stripped",
        }))) else {
            panic!("bad keys and types must fail validation");
        };
        assert_eq!(
            errors.join(", "),
            "blocked: issue key must match ^[A-Z][A-Z0-9]{1,9}-[0-9]{1,6}$, \
             blocking: Invalid input: expected string, received number"
        );

        assert!(
            validate::get_issue(&args(json!({"key": "TAC-1", "unknown": true}))).is_ok(),
            "unknown keys are stripped, not rejected"
        );
    }

    #[test]
    fn optional_fields_reject_null_but_accept_absence() {
        assert!(validate::list_ready(&args(json!({}))).is_ok());
        let Err(errors) = validate::list_ready(&args(json!({"project": null}))) else {
            panic!("an explicit null is a type error");
        };
        assert_eq!(
            errors.join(", "),
            "project: Invalid input: expected string, received null"
        );
    }

    #[test]
    fn priority_matches_zod_integer_and_bounds() {
        assert!(
            validate::create_issue(&args(json!({
                "project": "TAC",
                "title": "t",
                "priority": 1.0,
            })))
            .is_ok(),
            "1.0 is an integer in JavaScript"
        );

        let Err(errors) = validate::create_issue(&args(
            json!({"project": "TAC", "title": "t", "priority": 1.5}),
        )) else {
            panic!("1.5 is not an integer");
        };
        assert_eq!(
            errors.join(", "),
            "priority: Invalid input: expected int, received number"
        );

        let Err(errors) = validate::create_issue(&args(
            json!({"project": "TAC", "title": "t", "priority": 5}),
        )) else {
            panic!("5 is out of range");
        };
        assert_eq!(
            errors.join(", "),
            "priority: Too big: expected number to be <=4"
        );

        let Err(errors) = validate::create_issue(&args(
            json!({"project": "TAC", "title": "t", "priority": 0}),
        )) else {
            panic!("0 is out of range");
        };
        assert_eq!(
            errors.join(", "),
            "priority: Too small: expected number to be >=1"
        );
    }

    #[test]
    fn feature_matches_zod_positive_integer() {
        assert!(
            validate::create_issue(&args(json!({
                "project": "TAC",
                "title": "t",
                "feature": 1,
            })))
            .is_ok(),
            "a positive integer passes"
        );

        let Err(errors) = validate::create_issue(&args(
            json!({"project": "TAC", "title": "t", "feature": 1.5}),
        )) else {
            panic!("1.5 is not an integer");
        };
        assert_eq!(
            errors.join(", "),
            "feature: Invalid input: expected int, received number"
        );

        let Err(errors) =
            validate::create_issue(&args(json!({"project": "TAC", "title": "t", "feature": 0})))
        else {
            panic!("0 is below the minimum");
        };
        assert_eq!(
            errors.join(", "),
            "feature: Too small: expected number to be >=1"
        );

        let Err(errors) = validate::create_issue(&args(
            json!({"project": "TAC", "title": "t", "feature": "1"}),
        )) else {
            panic!("a string is not a number");
        };
        assert_eq!(
            errors.join(", "),
            "feature: Invalid input: expected number, received string"
        );
    }

    #[test]
    fn string_lengths_count_code_points() {
        let astral = "🦀".repeat(300);
        assert!(
            validate::create_issue(&args(json!({"project": "TAC", "title": astral}))).is_ok(),
            "300 code points pass maxLength 500 even though they are 600 UTF-16 units"
        );

        let too_long = "a".repeat(501);
        let Err(errors) =
            validate::create_issue(&args(json!({"project": "TAC", "title": too_long})))
        else {
            panic!("501 code points exceed maxLength 500");
        };
        assert_eq!(
            errors.join(", "),
            "title: Too big: expected string to have <=500 characters"
        );

        let empty = String::new();
        let Err(errors) = validate::create_issue(&args(json!({"project": "TAC", "title": empty})))
        else {
            panic!("an empty title violates minLength 1");
        };
        assert_eq!(
            errors.join(", "),
            "title: Too small: expected string to have >=1 characters"
        );
    }

    #[test]
    fn keys_are_anchored_at_end_of_input_like_the_zod_patterns() {
        let Err(errors) = validate::get_issue(&args(json!({"key": "TAC-1\n"}))) else {
            panic!("a trailing newline must not pass the issue key pattern");
        };
        assert_eq!(
            errors.join(", "),
            "key: issue key must match ^[A-Z][A-Z0-9]{1,9}-[0-9]{1,6}$"
        );

        let Err(errors) = validate::list_ready(&args(json!({"project": "TAC\n"}))) else {
            panic!("a trailing newline must not pass the project key pattern");
        };
        assert_eq!(
            errors.join(", "),
            "project: project key must match ^[A-Z][A-Z0-9]{1,9}$"
        );

        assert!(
            validate::get_issue(&args(json!({"key": "TAC-0"}))).is_ok(),
            "the adapter accepts issue zero; the domain rejects it later"
        );
    }

    #[test]
    fn feature_status_uses_the_pinned_enum_message() {
        let Err(errors) = validate::list_features(&args(json!({
            "project": "TAC",
            "status": "archived",
        }))) else {
            panic!("an unknown status must fail");
        };
        assert_eq!(
            errors.join(", "),
            "status: Invalid option: expected one of \"planned\"|\"in_progress\"|\"done\""
        );

        assert!(
            validate::list_features(&args(json!({
                "project": "TAC",
                "status": "in_progress",
            })))
            .is_ok()
        );
    }

    #[test]
    fn create_issue_accepts_status_and_spec_and_validates_them() {
        let Ok(parsed) = validate::create_issue(&args(json!({
            "project": "TAC",
            "title": "t",
            "status": "in_review",
            "spec": true,
        }))) else {
            panic!("valid status and spec must pass");
        };
        assert_eq!(parsed.status.as_deref(), Some("in_review"));
        assert_eq!(parsed.spec, Some(true));

        let Err(errors) = validate::create_issue(&args(json!({
            "project": "TAC",
            "title": "t",
            "status": "reviewed",
            "spec": "yes",
        }))) else {
            panic!("bad status and spec must fail");
        };
        assert_eq!(
            errors.join(", "),
            "status: Invalid option: expected one of \"backlog\"|\"todo\"|\"in_progress\"|\"in_review\"|\"done\", \
             spec: Invalid input: expected boolean, received string"
        );
    }

    #[test]
    fn create_project_supports_nullable_fields_and_domain_bounds() {
        let Ok(parsed) = validate::create_project(&args(json!({
            "key": "TAC",
            "name": "Tracker",
            "description": "d",
            "status": "in_progress",
            "priority": null,
            "startDate": "2026-01-02",
            "targetDate": null,
        }))) else {
            panic!("valid project fields must pass");
        };
        assert_eq!(parsed.summary, None);
        assert_eq!(parsed.status.as_deref(), Some("in_progress"));
        assert_eq!(parsed.priority, Some(None));
        assert_eq!(parsed.start_date, Some(Some("2026-01-02".to_owned())));
        assert_eq!(parsed.target_date, Some(None));

        let missing = validate::create_project(&args(json!({})));
        let Err(errors) = missing else {
            panic!("missing key and name must fail");
        };
        assert_eq!(
            errors.join(", "),
            "key: Invalid input: expected string, received undefined, \
             name: Invalid input: expected string, received undefined"
        );

        let Err(errors) = validate::create_project(&args(json!({
            "key": "tac",
            "name": "",
            "summary": "s".repeat(256),
            "status": "archived",
            "priority": 5,
            "startDate": null,
        }))) else {
            panic!("invalid project fields must fail");
        };
        assert_eq!(
            errors.join(", "),
            "key: project key must match ^[A-Z][A-Z0-9]{1,9}$, \
             name: Too small: expected string to have >=1 characters, \
             summary: Too big: expected string to have <=255 characters, \
             status: Invalid option: expected one of \"backlog\"|\"planned\"|\"in_progress\"|\"paused\"|\"completed\"|\"canceled\", \
             priority: Too big: expected number to be <=4"
        );

        let Err(errors) = validate::create_project(&args(json!({
            "key": "TAC",
            "name": "Tracker",
            "summary": null,
        }))) else {
            panic!("summary null is a type error");
        };
        assert_eq!(
            errors.join(", "),
            "summary: Invalid input: expected string, received null"
        );
    }

    #[test]
    fn update_project_supports_nullable_clears_and_boolean_archive() {
        let Ok(parsed) = validate::update_project(&args(json!({
            "key": "TAC",
            "priority": null,
            "startDate": null,
            "targetDate": "2026-12-31",
            "archived": false,
        }))) else {
            panic!("valid update fields must pass");
        };
        assert_eq!(parsed.name, None);
        assert_eq!(parsed.priority, Some(None));
        assert_eq!(parsed.start_date, Some(None));
        assert_eq!(parsed.target_date, Some(Some("2026-12-31".to_owned())));
        assert_eq!(parsed.archived, Some(false));

        let Err(errors) = validate::update_project(&args(json!({
            "key": "TAC",
            "name": null,
            "archived": null,
        }))) else {
            panic!("non-nullable optionals reject null");
        };
        assert_eq!(
            errors.join(", "),
            "name: Invalid input: expected string, received null, \
             archived: Invalid input: expected boolean, received null"
        );

        let Err(errors) = validate::update_project(&args(json!({
            "key": "TAC",
            "status": "unknown",
            "priority": 0,
        }))) else {
            panic!("bad status and priority must fail");
        };
        assert_eq!(
            errors.join(", "),
            "status: Invalid option: expected one of \"backlog\"|\"planned\"|\"in_progress\"|\"paused\"|\"completed\"|\"canceled\", \
             priority: Too small: expected number to be >=1"
        );
    }

    #[test]
    fn update_issue_validates_nullable_parent() {
        let Ok(parsed) = validate::update_issue(&args(json!({"key": "TAC-1"}))) else {
            panic!("omitted parent must pass");
        };
        assert_eq!(parsed.parent, None);

        let Ok(parsed) = validate::update_issue(&args(json!({"key": "TAC-1", "parent": "TAC-2"})))
        else {
            panic!("valid parent key must pass");
        };
        assert_eq!(parsed.parent, Some(Some("TAC-2".to_owned())));

        let Ok(parsed) = validate::update_issue(&args(json!({"key": "TAC-1", "parent": null})))
        else {
            panic!("parent null clears the parent");
        };
        assert_eq!(parsed.parent, Some(None));

        let Err(errors) = validate::update_issue(&args(json!({"key": "TAC-1", "parent": "tac-2"})))
        else {
            panic!("invalid parent key must fail");
        };
        assert_eq!(
            errors.join(", "),
            "parent: issue key must match ^[A-Z][A-Z0-9]{1,9}-[0-9]{1,6}$"
        );

        let Err(errors) = validate::update_issue(&args(json!({"key": "TAC-1", "parent": 7})))
        else {
            panic!("non-string parent must fail");
        };
        assert_eq!(
            errors.join(", "),
            "parent: Invalid input: expected string, received number"
        );
    }

    #[test]
    fn update_issue_accepts_nullable_feature_and_rejects_other_nulls() {
        let Ok(parsed) = validate::update_issue(&args(json!({"key": "TAC-1", "feature": null})))
        else {
            panic!("feature null clears the relation");
        };
        assert_eq!(parsed.feature, Some(None));

        let Ok(parsed) = validate::update_issue(&args(json!({
            "key": "TAC-1",
            "feature": 3,
            "spec": true,
        }))) else {
            panic!("feature number and spec flag must pass");
        };
        assert_eq!(parsed.feature, Some(Some(3)));
        assert_eq!(parsed.spec, Some(true));

        let Err(errors) = validate::update_issue(&args(json!({
            "key": "TAC-1",
            "title": null,
            "description": null,
            "priority": null,
            "spec": null,
        }))) else {
            panic!("non-nullable update fields reject null");
        };
        assert_eq!(
            errors.join(", "),
            "title: Invalid input: expected string, received null, \
             description: Invalid input: expected string, received null, \
             priority: Invalid input: expected number, received null, \
             spec: Invalid input: expected boolean, received null"
        );

        let Err(errors) = validate::update_issue(&args(json!({"key": "TAC-1", "feature": 0})))
        else {
            panic!("feature zero is out of range");
        };
        assert_eq!(
            errors.join(", "),
            "feature: Too small: expected number to be >=1"
        );
    }

    #[test]
    fn list_issues_and_list_projects_validate_filters() {
        let Ok(parsed) = validate::list_issues(&args(json!({
            "project": "TAC",
            "status": "backlog",
            "feature": 2,
        }))) else {
            panic!("valid filters must pass");
        };
        assert_eq!(parsed.project.as_deref(), Some("TAC"));
        assert_eq!(parsed.status.as_deref(), Some("backlog"));
        assert_eq!(parsed.feature, Some(2));
        assert!(validate::list_issues(&args(json!({}))).is_ok());

        let Err(errors) = validate::list_issues(&args(json!({
            "project": null,
            "status": "archived",
            "feature": 0,
        }))) else {
            panic!("bad filters must fail");
        };
        assert_eq!(
            errors.join(", "),
            "project: Invalid input: expected string, received null, \
             status: Invalid option: expected one of \"backlog\"|\"todo\"|\"in_progress\"|\"in_review\"|\"done\", \
             feature: Too small: expected number to be >=1"
        );

        let parsed = validate::list_projects(&args(json!({"includeArchived": true}))).unwrap();
        assert_eq!(parsed.include_archived, Some(true));
        assert!(
            validate::list_projects(&args(json!({})))
                .unwrap()
                .include_archived
                .is_none()
        );

        let Err(errors) = validate::list_projects(&args(json!({"includeArchived": "true"}))) else {
            panic!("includeArchived must be a boolean");
        };
        assert_eq!(
            errors.join(", "),
            "includeArchived: Invalid input: expected boolean, received string"
        );
    }

    #[test]
    fn move_feature_and_move_issue_require_enums_and_positive_feature_number() {
        let Ok(parsed) = validate::move_feature(&args(json!({
            "project": "TAC",
            "number": 1,
            "status": "in_progress",
        }))) else {
            panic!("valid feature move must pass");
        };
        assert_eq!(parsed.number, 1);
        assert_eq!(parsed.status, "in_progress");

        let Err(errors) = validate::move_feature(&args(json!({}))) else {
            panic!("missing fields must fail");
        };
        assert_eq!(
            errors.join(", "),
            "project: Invalid input: expected string, received undefined, \
             number: Invalid input: expected number, received undefined, \
             status: Invalid option: expected one of \"planned\"|\"in_progress\"|\"done\""
        );

        let Err(errors) = validate::move_feature(&args(json!({
            "project": "TAC",
            "number": 0,
            "status": "backlog",
        }))) else {
            panic!("zero feature number and unknown feature status must fail");
        };
        assert_eq!(
            errors.join(", "),
            "number: Too small: expected number to be >=1, \
             status: Invalid option: expected one of \"planned\"|\"in_progress\"|\"done\""
        );

        let Ok(parsed) = validate::move_issue(&args(json!({
            "key": "TAC-1",
            "to": "in_progress",
        }))) else {
            panic!("valid issue move must pass");
        };
        assert_eq!(parsed.to, "in_progress");
        assert_eq!(parsed.body, None);

        let Err(errors) = validate::move_issue(&args(json!({
            "key": "TAC-1",
            "to": "review",
            "body": null,
        }))) else {
            panic!("bad target status and null body must fail");
        };
        assert_eq!(
            errors.join(", "),
            "to: Invalid option: expected one of \"backlog\"|\"todo\"|\"in_progress\"|\"in_review\"|\"done\", \
             body: Invalid input: expected string, received null"
        );
    }

    #[test]
    fn set_issue_labels_validates_string_arrays() {
        let Ok(parsed) = validate::set_issue_labels(&args(json!({
            "key": "TAC-1",
            "labels": ["bug", "backend"],
        }))) else {
            panic!("string labels must pass");
        };
        assert_eq!(parsed.labels, vec!["bug".to_owned(), "backend".to_owned()]);

        let Ok(parsed) = validate::set_issue_labels(&args(json!({"key": "TAC-1", "labels": []})))
        else {
            panic!("an empty label set is valid");
        };
        assert!(parsed.labels.is_empty());

        let Err(errors) = validate::set_issue_labels(&args(json!({"key": "TAC-1"}))) else {
            panic!("missing labels must fail");
        };
        assert_eq!(
            errors.join(", "),
            "labels: Invalid input: expected array, received undefined"
        );

        let Err(errors) = validate::set_issue_labels(&args(json!({
            "key": "TAC-1",
            "labels": "bug",
        }))) else {
            panic!("a string is not an array");
        };
        assert_eq!(
            errors.join(", "),
            "labels: Invalid input: expected array, received string"
        );

        let Err(errors) = validate::set_issue_labels(&args(json!({
            "key": "TAC-1",
            "labels": ["bug", 7],
        }))) else {
            panic!("array elements must be strings");
        };
        assert_eq!(
            errors.join(", "),
            "labels: Invalid input: expected string, received number"
        );
    }

    #[test]
    fn project_lifecycle_tools_validate_keys_confirmation_and_empty_args() {
        assert!(validate::get_me(&args(json!({}))).is_ok());
        assert!(validate::get_me(&args(json!({"ignored": true}))).is_ok());

        let parsed = validate::get_project(&args(json!({"key": "TAC"}))).unwrap();
        assert_eq!(parsed.key, "TAC");

        let Err(errors) = validate::delete_project(&args(json!({}))) else {
            panic!("missing fields must fail");
        };
        assert_eq!(
            errors.join(", "),
            "key: Invalid input: expected string, received undefined, \
             confirmKey: Invalid input: expected string, received undefined"
        );

        let Ok(parsed) = validate::delete_project(&args(json!({
            "key": "TAC",
            "confirmKey": "TAC",
        }))) else {
            panic!("matching key and confirmKey must pass");
        };
        assert_eq!(parsed.confirm_key, "TAC");

        let Err(errors) = validate::delete_project(&args(json!({
            "key": "TAC",
            "confirmKey": 7,
        }))) else {
            panic!("confirmKey must be a string");
        };
        assert_eq!(
            errors.join(", "),
            "confirmKey: Invalid input: expected string, received number"
        );

        let parsed = validate::unblock_issue(&args(json!({"key": "TAC-9"}))).unwrap();
        assert_eq!(parsed.key, "TAC-9");

        let Err(errors) = validate::unblock_issue(&args(json!({"key": "tac-9"}))) else {
            panic!("bad issue key must fail");
        };
        assert_eq!(
            errors.join(", "),
            "key: issue key must match ^[A-Z][A-Z0-9]{1,9}-[0-9]{1,6}$"
        );
    }
}
