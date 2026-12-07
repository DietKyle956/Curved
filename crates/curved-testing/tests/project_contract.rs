//! Wire contract for project progress.
//!
//! `ProjectProgress` serializes `by_status` as `byStatus`, but the five
//! counters inside it keep their issue-status names (`in_progress`,
//! `in_review`) because those strings are the wire keys. A rename or a blanket
//! camel-casing of the inner type would silently change the JSON every client
//! reads, so this test pins the exact serialized string.

use curved_domain::{ByStatus, ProjectProgress, empty_progress};

#[test]
fn progress_serializes_snake_case_status_keys_under_by_status() {
    let progress = ProjectProgress {
        total: 2,
        done: 1,
        by_status: ByStatus {
            backlog: 1,
            todo: 0,
            in_progress: 1,
            in_review: 0,
            done: 1,
        },
    };

    let json = serde_json::to_string(&progress).expect("progress serializes");

    assert_eq!(
        json,
        r#"{"total":2,"done":1,"byStatus":{"backlog":1,"todo":0,"in_progress":1,"in_review":0,"done":1}}"#
    );
}

#[test]
fn empty_progress_serializes_every_counter() {
    // The default progress object must still emit all five counters; omitted
    // zeros would drop columns that clients index by name.
    let json = serde_json::to_string(&empty_progress()).expect("empty progress serializes");

    assert_eq!(
        json,
        r#"{"total":0,"done":0,"byStatus":{"backlog":0,"todo":0,"in_progress":0,"in_review":0,"done":0}}"#
    );
}
