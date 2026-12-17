//! The fixed public tool surface: twenty-four tools in registration order with
//! the titles, descriptions, and raw draft 2020-12 JSON schemas.
//!
//! The schemas are stored as literals rather than derived: the original twelve
//! preserve the zod emission shape (`$schema`, capture groups, and the absence
//! of `required` for all-optional tools), while the added tools mirror the HTTP
//! and domain validation bounds, enums, and nullable fields.

use std::sync::Arc;

use rmcp::model::{JsonObject, Tool};

/// One registered tool before its schema is parsed.
pub struct ToolSpec {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    /// The exact `inputSchema` the TypeScript server advertised.
    pub schema: &'static str,
}

/// The tool inventory, in the fixed order `tools/list` must return.
pub const TOOLS: [ToolSpec; 24] = [
    ToolSpec {
        name: "add_relation",
        title: "Add Blocking Relation",
        description: "Record that the blocking issue blocks the blocked issue and return the blocked issue. Works on any existing issue in any project; no claim is required.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"blocked":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"},"blocking":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"}},"required":["blocked","blocking"]}"#,
    },
    ToolSpec {
        name: "claim_next",
        title: "Claim Next Issue",
        description: "Claim the highest-priority ready issue for the authenticated agent and return the issue with its timeline.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"project":{"type":"string","pattern":"^[A-Z][A-Z0-9]{1,9}$"}}}"#,
    },
    ToolSpec {
        name: "comment",
        title: "Comment on Issue",
        description: "Append a comment event to an issue.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"},"body":{"type":"string","minLength":1}},"required":["key","body"]}"#,
    },
    ToolSpec {
        name: "create_feature",
        title: "Create Feature",
        description: "Create a planned feature in a project and return it.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"project":{"type":"string","pattern":"^[A-Z][A-Z0-9]{1,9}$"},"title":{"type":"string","minLength":1,"maxLength":200},"description":{"type":"string"}},"required":["project","title"]}"#,
    },
    ToolSpec {
        name: "create_issue",
        title: "Create Issue",
        description: "Create an issue in a project and return the new issue.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"project":{"type":"string","pattern":"^[A-Z][A-Z0-9]{1,9}$"},"title":{"type":"string","minLength":1,"maxLength":500},"description":{"type":"string"},"priority":{"type":"integer","minimum":1,"maximum":4},"parent":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"},"feature":{"type":"integer","minimum":1},"status":{"type":"string","enum":["backlog","todo","in_progress","in_review","done"]},"spec":{"type":"boolean"}},"required":["project","title"]}"#,
    },
    ToolSpec {
        name: "get_issue",
        title: "Get Issue",
        description: "Read one issue by key together with its event timeline.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"}},"required":["key"]}"#,
    },
    ToolSpec {
        name: "list_features",
        title: "List Features",
        description: "List a project's numbered features in number order, optionally filtered by status.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"project":{"type":"string","pattern":"^[A-Z][A-Z0-9]{1,9}$"},"status":{"type":"string","enum":["planned","in_progress","done"]}},"required":["project"]}"#,
    },
    ToolSpec {
        name: "list_ready",
        title: "List Ready Issues",
        description: "List ready issues, optionally for one project, plus the authenticated agent's active claims (one per occupied project).",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"project":{"type":"string","pattern":"^[A-Z][A-Z0-9]{1,9}$"}}}"#,
    },
    ToolSpec {
        name: "mark_blocked",
        title: "Mark Issue Blocked",
        description: "Block the authenticated agent's claimed issue with a reason, return it to Todo, and clear the claim.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"},"reason":{"type":"string","minLength":1}},"required":["key","reason"]}"#,
    },
    ToolSpec {
        name: "release_claim",
        title: "Release Claim",
        description: "Release the authenticated agent's claim and return the issue to the ready backlog.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"}},"required":["key"]}"#,
    },
    ToolSpec {
        name: "remove_relation",
        title: "Remove Blocking Relation",
        description: "Remove the blocking relation from the blocking issue to the blocked issue and return the blocked issue.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"blocked":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"},"blocking":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"}},"required":["blocked","blocking"]}"#,
    },
    ToolSpec {
        name: "submit_for_review",
        title: "Submit for Review",
        description: "Submit the authenticated agent's claimed issue for review with a summary.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"},"summary":{"type":"string","minLength":1}},"required":["key","summary"]}"#,
    },
    ToolSpec {
        name: "create_project",
        title: "Create Project",
        description: "Create a project and return it. Requires a human credential.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^[A-Z][A-Z0-9]{1,9}$"},"name":{"type":"string","minLength":1,"maxLength":200},"summary":{"type":"string","maxLength":255},"description":{"type":"string","maxLength":20000},"status":{"type":"string","enum":["backlog","planned","in_progress","paused","completed","canceled"]},"priority":{"anyOf":[{"type":"integer","minimum":1,"maximum":4},{"type":"null"}]},"startDate":{"anyOf":[{"type":"string"},{"type":"null"}]},"targetDate":{"anyOf":[{"type":"string"},{"type":"null"}]}},"required":["key","name"]}"#,
    },
    ToolSpec {
        name: "delete_project",
        title: "Delete Project",
        description: "Permanently delete a project with its issues, events, labels, relations, and features. Requires a human credential and the exact project key as confirmKey.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^[A-Z][A-Z0-9]{1,9}$"},"confirmKey":{"type":"string"}},"required":["key","confirmKey"]}"#,
    },
    ToolSpec {
        name: "get_me",
        title: "Get Me",
        description: "Return the authenticated caller's actor.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{}}"#,
    },
    ToolSpec {
        name: "get_project",
        title: "Get Project",
        description: "Read one project by key with its progress.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^[A-Z][A-Z0-9]{1,9}$"}},"required":["key"]}"#,
    },
    ToolSpec {
        name: "list_issues",
        title: "List Issues",
        description: "List issues with optional project, status, and feature filters; the feature filter requires a project.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"project":{"type":"string","pattern":"^[A-Z][A-Z0-9]{1,9}$"},"status":{"type":"string","enum":["backlog","todo","in_progress","in_review","done"]},"feature":{"type":"integer","minimum":1}}}"#,
    },
    ToolSpec {
        name: "list_projects",
        title: "List Projects",
        description: "List projects with progress, excluding archived projects unless includeArchived is true.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"includeArchived":{"type":"boolean"}}}"#,
    },
    ToolSpec {
        name: "move_feature",
        title: "Move Feature",
        description: "Move a feature along the closed planned, in_progress, and done graph. Requires a human credential.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"project":{"type":"string","pattern":"^[A-Z][A-Z0-9]{1,9}$"},"number":{"type":"integer","minimum":1},"status":{"type":"string","enum":["planned","in_progress","done"]}},"required":["project","number","status"]}"#,
    },
    ToolSpec {
        name: "move_issue",
        title: "Move Issue",
        description: "Move an issue along a legal status edge for the authenticated caller.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"},"to":{"type":"string","enum":["backlog","todo","in_progress","in_review","done"]},"body":{"type":"string"}},"required":["key","to"]}"#,
    },
    ToolSpec {
        name: "set_issue_labels",
        title: "Set Issue Labels",
        description: "Replace an issue's label set. Requires a human credential.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"},"labels":{"type":"array","items":{"type":"string"}}},"required":["key","labels"]}"#,
    },
    ToolSpec {
        name: "unblock_issue",
        title: "Unblock Issue",
        description: "Clear an issue's blocked reason and append an unblocked event. Requires a human credential.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"}},"required":["key"]}"#,
    },
    ToolSpec {
        name: "update_issue",
        title: "Update Issue",
        description: "Edit an issue's title, description, priority, spec flag, parent, or feature relation. Requires a human credential.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"},"title":{"type":"string","minLength":1,"maxLength":500},"description":{"type":"string"},"priority":{"type":"integer","minimum":1,"maximum":4},"spec":{"type":"boolean"},"parent":{"anyOf":[{"type":"string","pattern":"^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$"},{"type":"null"}]},"feature":{"anyOf":[{"type":"integer","minimum":1},{"type":"null"}]}},"required":["key"]}"#,
    },
    ToolSpec {
        name: "update_project",
        title: "Update Project",
        description: "Edit project fields, archive state, priority, or dates. Requires a human credential.",
        schema: r#"{"type":"object","$schema":"https://json-schema.org/draft/2020-12/schema","properties":{"key":{"type":"string","pattern":"^[A-Z][A-Z0-9]{1,9}$"},"name":{"type":"string","minLength":1,"maxLength":200},"summary":{"type":"string","maxLength":255},"description":{"type":"string","maxLength":20000},"status":{"type":"string","enum":["backlog","planned","in_progress","paused","completed","canceled"]},"priority":{"anyOf":[{"type":"integer","minimum":1,"maximum":4},{"type":"null"}]},"startDate":{"anyOf":[{"type":"string"},{"type":"null"}]},"targetDate":{"anyOf":[{"type":"string"},{"type":"null"}]},"archived":{"type":"boolean"}},"required":["key"]}"#,
    },
];

/// Parses every literal schema once and returns the `Tool` table used for both
/// `tools/list` and `tools/get`.
pub fn build_tools() -> Arc<Vec<Tool>> {
    let tools = TOOLS
        .iter()
        .map(|spec| {
            let schema: JsonObject = serde_json::from_str(spec.schema)
                .expect("the compiled MCP input schemas are valid JSON objects");
            let mut tool = Tool::new(spec.name, spec.description, Arc::new(schema));
            tool.title = Some(spec.title.to_owned());
            tool
        })
        .collect();
    Arc::new(tools)
}
