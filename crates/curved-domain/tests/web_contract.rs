//! Cross-checks the generated web contract against the domain constants.
//!
//! `web/src/domain/contract.fixtures.json` is the shared oracle: this test and
//! `test/frontend-contract.test.ts` read it independently, so a drift in a wire
//! string, array order, the project-key pattern, or a key sample fails here.

use curved_domain::{
    ACTOR_TYPES, ActorType, EVENT_KINDS, ErrorCode, EventKind, FEATURE_STATUSES, FeatureStatus,
    PRIORITIES, PROJECT_KEY_PATTERN, PROJECT_STATUSES, Priority, ProjectStatus, STATUSES, Status,
    parse_project_key,
};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Fixture {
    statuses: Vec<String>,
    project_statuses: Vec<String>,
    feature_statuses: Vec<String>,
    event_kinds: Vec<String>,
    actor_types: Vec<String>,
    project_key_pattern: String,
    valid_project_keys: Vec<String>,
    invalid_project_keys: Vec<String>,
    priority: PriorityFixture,
}

#[derive(Debug, Deserialize)]
struct PriorityFixture {
    numeric: bool,
    values: Vec<u8>,
}

const FIXTURE: &str = include_str!("../../../web/src/domain/contract.fixtures.json");

fn fixture() -> Fixture {
    serde_json::from_str(FIXTURE).expect("contract fixture must be valid JSON")
}

fn wire_strings(values: impl IntoIterator<Item = &'static str>) -> Vec<String> {
    values.into_iter().map(str::to_owned).collect()
}

fn assert_round_trip<T>(raw: &str)
where
    T: DeserializeOwned + Serialize,
{
    let wire = Value::String(raw.to_owned());
    let value: T = serde_json::from_value(wire.clone())
        .unwrap_or_else(|error| panic!("{raw:?} must deserialize: {error}"));
    let encoded = serde_json::to_value(&value).expect("deserialize target must serialize");
    assert_eq!(encoded, wire, "{raw:?} must round-trip unchanged");
}

#[test]
fn wire_arrays_match_the_domain_constants_in_order() {
    let fixture = fixture();

    assert_eq!(fixture.statuses, wire_strings(STATUSES.map(Status::as_str)));
    assert_eq!(
        fixture.project_statuses,
        wire_strings(PROJECT_STATUSES.map(ProjectStatus::as_str))
    );
    assert_eq!(
        fixture.feature_statuses,
        wire_strings(FEATURE_STATUSES.map(FeatureStatus::as_str))
    );
    assert_eq!(
        fixture.event_kinds,
        wire_strings(EVENT_KINDS.map(EventKind::as_str))
    );
    assert_eq!(
        fixture.actor_types,
        wire_strings(ACTOR_TYPES.map(ActorType::as_str))
    );
}

#[test]
fn every_wire_string_round_trips_through_its_enum() {
    let fixture = fixture();

    for raw in &fixture.statuses {
        assert_round_trip::<Status>(raw);
    }
    for raw in &fixture.project_statuses {
        assert_round_trip::<ProjectStatus>(raw);
    }
    for raw in &fixture.feature_statuses {
        assert_round_trip::<FeatureStatus>(raw);
    }
    for raw in &fixture.event_kinds {
        assert_round_trip::<EventKind>(raw);
    }
    for raw in &fixture.actor_types {
        assert_round_trip::<ActorType>(raw);
    }
}

#[test]
fn project_key_pattern_and_samples_hold() {
    let fixture = fixture();

    assert_eq!(PROJECT_KEY_PATTERN, fixture.project_key_pattern.as_str());

    for key in &fixture.valid_project_keys {
        assert!(
            parse_project_key(key).is_ok(),
            "{key:?} must be a valid project key"
        );
    }

    for key in &fixture.invalid_project_keys {
        let error = parse_project_key(key)
            .expect_err(&format!("{key:?} must be rejected as a project key"));
        assert_eq!(error.code, ErrorCode::Validation, "wrong code for {key:?}");
    }
}

#[test]
fn priorities_match_the_fixture_and_their_range() {
    let fixture = fixture();

    assert!(fixture.priority.numeric, "wire priorities must be numeric");
    assert_eq!(PRIORITIES.to_vec(), fixture.priority.values);

    for &raw in &PRIORITIES {
        let parsed: Priority = serde_json::from_value(Value::from(raw))
            .unwrap_or_else(|error| panic!("priority {raw} must deserialize: {error}"));
        assert_eq!(u8::from(parsed), raw);
    }

    // One step outside the domain range on each end: 0 and 5 today.
    let lowest = PRIORITIES
        .iter()
        .copied()
        .min()
        .expect("PRIORITIES is non-empty");
    let highest = PRIORITIES
        .iter()
        .copied()
        .max()
        .expect("PRIORITIES is non-empty");
    for raw in [lowest.saturating_sub(1), highest + 1] {
        assert!(
            serde_json::from_value::<Priority>(Value::from(raw)).is_err(),
            "priority {raw} must be rejected"
        );
    }
}
