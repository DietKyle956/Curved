//! MCP stdio server for Curved: the `rmcp` server loop, raw input schema
//! literals, and the twelve tools.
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
             submit_for_review"
        );

        let tools = specs::build_tools();
        let tools = tools.as_slice();
        assert_eq!(tools.len(), 12);
        assert!(tools.iter().all(|tool| tool.title.is_some()));
        assert!(tools.iter().all(|tool| tool.description.is_some()));
        assert_eq!(
            tools[0].input_schema.get("$schema").and_then(Value::as_str),
            Some("https://json-schema.org/draft/2020-12/schema")
        );
        assert!(tools[1].input_schema.get("required").is_none());
        assert!(tools[7].input_schema.get("required").is_none());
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
}
