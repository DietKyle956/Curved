//! Behavioral port of the TypeScript domain rule tests. The graphs, matrices,
//! and messages are written independently here so a drift in the implementation
//! fails these assertions.

use curved_domain::*;

const REGULAR_LEGAL: [(Status, Status); 8] = [
    (Status::Backlog, Status::Todo),
    (Status::Todo, Status::Backlog),
    (Status::Todo, Status::InProgress),
    (Status::InProgress, Status::Todo),
    (Status::InProgress, Status::InReview),
    (Status::InReview, Status::Done),
    (Status::InReview, Status::InProgress),
    (Status::Done, Status::Todo),
];

const SPEC_LEGAL: [(Status, Status); 4] = [
    (Status::Todo, Status::InProgress),
    (Status::InProgress, Status::Todo),
    (Status::InProgress, Status::Done),
    (Status::Done, Status::Todo),
];

fn all_pairs() -> Vec<(Status, Status)> {
    let mut pairs = Vec::with_capacity(25);
    for from in STATUSES {
        for to in STATUSES {
            pairs.push((from, to));
        }
    }
    pairs
}

fn expect_err<T: std::fmt::Debug>(result: Result<T, ServiceError>) -> ServiceError {
    match result {
        Ok(value) => panic!("expected an error, got {value:?}"),
        Err(error) => error,
    }
}

fn assert_validation<T: std::fmt::Debug>(result: Result<T, ServiceError>, message: &str) {
    let error = expect_err(result);
    assert_eq!(
        error.code,
        ErrorCode::Validation,
        "wrong code for {error:?}"
    );
    assert_eq!(error.message, message);
}

fn child(key: &str, status: Status) -> IssueRef {
    IssueRef {
        key: key.to_owned(),
        title: String::new(),
        status,
    }
}

#[test]
fn regular_graph_is_exactly_eight_edges_over_twenty_five_pairs() {
    let pairs = all_pairs();
    assert_eq!(pairs.len(), 25);
    let mut legal = 0;
    for (from, to) in pairs {
        let expected = REGULAR_LEGAL.contains(&(from, to));
        if expected {
            legal += 1;
        }
        assert_eq!(
            is_legal_transition(from, to, false),
            expected,
            "edge {from} -> {to}"
        );
    }
    assert_eq!(legal, 8);
    assert_eq!(legal_edges(), REGULAR_LEGAL.to_vec());
    assert_eq!(TRANSITIONS.len(), 5);
    assert_eq!(
        transitions_for(Status::InProgress, false),
        &[Status::Todo, Status::InReview]
    );
}

#[test]
fn spec_graph_is_exactly_four_edges_over_twenty_five_pairs() {
    let pairs = all_pairs();
    assert_eq!(pairs.len(), 25);
    let mut legal = 0;
    for (from, to) in pairs {
        let expected = SPEC_LEGAL.contains(&(from, to));
        if expected {
            legal += 1;
        }
        assert_eq!(
            is_legal_transition(from, to, true),
            expected,
            "spec edge {from} -> {to}"
        );
    }
    assert_eq!(legal, 4);
    assert_eq!(spec_legal_edges(), SPEC_LEGAL.to_vec());
    assert_eq!(SPEC_TRANSITIONS.len(), 5);
    assert!(transitions_for(Status::Backlog, true).is_empty());
    assert!(transitions_for(Status::InReview, true).is_empty());
    assert_eq!(
        transitions_for(Status::InProgress, true),
        &[Status::Todo, Status::Done]
    );
}

fn expected_actor_edge(actor: ActorType, from: Status, to: Status, is_spec: bool) -> bool {
    if is_spec {
        return actor == ActorType::Human && SPEC_LEGAL.contains(&(from, to));
    }
    match actor {
        ActorType::Human => REGULAR_LEGAL.contains(&(from, to)),
        ActorType::Agent => matches!(
            (from, to),
            (Status::Todo, Status::InProgress)
                | (Status::InProgress, Status::InReview)
                | (Status::InProgress, Status::Todo)
        ),
        ActorType::Git => matches!(
            (from, to),
            (Status::InProgress, Status::InReview) | (Status::InReview, Status::Done)
        ),
        ActorType::System => false,
    }
}

#[test]
fn every_actor_edge_pair_matches_the_authority_matrix_for_regular_issues() {
    for actor in ACTOR_TYPES {
        for (from, to) in all_pairs() {
            assert_eq!(
                actor_may_transition(actor, from, to, false),
                expected_actor_edge(actor, from, to, false),
                "{actor} on regular {from} -> {to}"
            );
        }
    }
}

#[test]
fn every_actor_edge_pair_matches_the_authority_matrix_for_specs() {
    for actor in ACTOR_TYPES {
        for (from, to) in all_pairs() {
            assert_eq!(
                actor_may_transition(actor, from, to, true),
                expected_actor_edge(actor, from, to, true),
                "{actor} on spec {from} -> {to}"
            );
        }
    }
}

#[test]
fn only_humans_and_agents_may_change_relations() {
    assert!(may_change_relations(ActorType::Human));
    assert!(may_change_relations(ActorType::Agent));
    assert!(!may_change_relations(ActorType::Git));
    assert!(!may_change_relations(ActorType::System));
}

#[test]
fn allowed_transitions_equals_the_may_move_filter_for_every_context() {
    let agents = [None, Some("alpha"), Some("beta")];
    let claims = [None, Some("alpha"), Some("beta")];
    for actor in ACTOR_TYPES {
        for is_spec in [false, true] {
            for from in STATUSES {
                for agent in agents {
                    for claimed_by in claims {
                        let context = TransitionContext {
                            actor,
                            agent,
                            claimed_by,
                            is_spec,
                        };
                        let allowed = allowed_transitions(from, context);
                        let expected: Vec<Status> = transitions_for(from, is_spec)
                            .iter()
                            .copied()
                            .filter(|to| may_move(actor, agent, from, *to, claimed_by, is_spec))
                            .collect();
                        assert_eq!(
                            allowed, expected,
                            "{actor} {from} agent={agent:?} claimed={claimed_by:?} spec={is_spec}"
                        );
                        // The derived list is an ordered subset of the graph.
                        for status in &allowed {
                            assert!(transitions_for(from, is_spec).contains(status));
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn allowed_transitions_exposes_the_claim_edge_only_to_unclaimed_named_agents() {
    let context = |agent, claimed_by| TransitionContext {
        actor: ActorType::Agent,
        agent,
        claimed_by,
        is_spec: false,
    };
    assert_eq!(
        allowed_transitions(Status::Todo, context(Some("a"), None)),
        vec![Status::InProgress]
    );
    assert!(allowed_transitions(Status::Todo, context(None, None)).is_empty());
    assert!(allowed_transitions(Status::Todo, context(Some("a"), Some("b"))).is_empty());
    assert!(allowed_transitions(Status::Todo, context(Some("a"), Some("a"))).is_empty());

    assert_eq!(
        allowed_transitions(Status::InProgress, context(Some("a"), Some("a"))),
        vec![Status::Todo, Status::InReview]
    );
    assert!(allowed_transitions(Status::InProgress, context(Some("a"), Some("b"))).is_empty());
    assert!(allowed_transitions(Status::InProgress, context(None, Some("a"))).is_empty());

    let human = TransitionContext {
        actor: ActorType::Human,
        agent: None,
        claimed_by: None,
        is_spec: false,
    };
    assert_eq!(
        allowed_transitions(Status::InProgress, human),
        vec![Status::Todo, Status::InReview]
    );
    let spec_human = TransitionContext {
        is_spec: true,
        ..human
    };
    assert_eq!(
        allowed_transitions(Status::InProgress, spec_human),
        vec![Status::Todo, Status::Done]
    );
    assert!(allowed_transitions(Status::InReview, spec_human).is_empty());

    let git = TransitionContext {
        actor: ActorType::Git,
        agent: None,
        claimed_by: None,
        is_spec: false,
    };
    assert_eq!(
        allowed_transitions(Status::InReview, git),
        vec![Status::Done]
    );
    assert_eq!(
        allowed_transitions(Status::InProgress, git),
        vec![Status::InReview]
    );
}

/// Mirrors the service rule order: the legal-edge gate runs first and reports
/// `illegal_transition`; only a legal edge can be `forbidden_transition`.
fn classify_move(
    actor: ActorType,
    agent: Option<&str>,
    from: Status,
    to: Status,
    claimed_by: Option<&str>,
    is_spec: bool,
) -> Option<ErrorCode> {
    if !is_legal_transition(from, to, is_spec) {
        return Some(ErrorCode::IllegalTransition);
    }
    if !may_move(actor, agent, from, to, claimed_by, is_spec) {
        return Some(ErrorCode::ForbiddenTransition);
    }
    None
}

#[test]
fn illegal_edge_precedes_forbidden_authority() {
    // A human has authority over any edge once it is legal, which proves the
    // authority gate alone cannot reject an illegal move.
    assert!(may_move(
        ActorType::Human,
        None,
        Status::Todo,
        Status::Done,
        None,
        false
    ));
    assert_eq!(
        classify_move(
            ActorType::Human,
            None,
            Status::Todo,
            Status::Done,
            None,
            false
        ),
        Some(ErrorCode::IllegalTransition)
    );

    // An agent on an illegal edge it could never take still reports illegal.
    assert_eq!(
        classify_move(
            ActorType::Agent,
            Some("a"),
            Status::Backlog,
            Status::Done,
            None,
            false
        ),
        Some(ErrorCode::IllegalTransition)
    );
    assert_eq!(
        classify_move(
            ActorType::Agent,
            None,
            Status::Todo,
            Status::Done,
            None,
            false
        ),
        Some(ErrorCode::IllegalTransition)
    );

    // Legal but unauthorized edges report forbidden.
    assert_eq!(
        classify_move(
            ActorType::Git,
            None,
            Status::Todo,
            Status::Backlog,
            None,
            false
        ),
        Some(ErrorCode::ForbiddenTransition)
    );
    assert_eq!(
        classify_move(
            ActorType::System,
            None,
            Status::Todo,
            Status::InProgress,
            None,
            false
        ),
        Some(ErrorCode::ForbiddenTransition)
    );
    assert_eq!(
        classify_move(
            ActorType::Agent,
            None,
            Status::Todo,
            Status::InProgress,
            None,
            false
        ),
        Some(ErrorCode::ForbiddenTransition)
    );
    assert_eq!(
        classify_move(
            ActorType::Agent,
            Some("a"),
            Status::InProgress,
            Status::InReview,
            Some("b"),
            false
        ),
        Some(ErrorCode::ForbiddenTransition)
    );

    // Authorized moves pass, and humans pass every legal edge.
    assert_eq!(
        classify_move(
            ActorType::Agent,
            Some("a"),
            Status::Todo,
            Status::InProgress,
            None,
            false
        ),
        None
    );
    assert_eq!(
        classify_move(
            ActorType::Human,
            None,
            Status::InProgress,
            Status::InReview,
            None,
            false
        ),
        None
    );

    // Exhaustively: every illegal pair reports illegal even when the authority
    // gate alone would have accepted it (humans accept every edge), and only
    // legal pairs can report forbidden.
    let mut masked_by_authority = 0;
    for actor in ACTOR_TYPES {
        for is_spec in [false, true] {
            for from in STATUSES {
                for to in STATUSES {
                    for agent in [None, Some("alpha")] {
                        for claimed_by in [None, Some("alpha")] {
                            let legal = is_legal_transition(from, to, is_spec);
                            let authority = may_move(actor, agent, from, to, claimed_by, is_spec);
                            let classified =
                                classify_move(actor, agent, from, to, claimed_by, is_spec);
                            if legal {
                                assert_eq!(
                                    classified,
                                    if authority {
                                        None
                                    } else {
                                        Some(ErrorCode::ForbiddenTransition)
                                    },
                                    "{actor} {from} -> {to}"
                                );
                            } else {
                                if authority {
                                    masked_by_authority += 1;
                                }
                                assert_eq!(
                                    classified,
                                    Some(ErrorCode::IllegalTransition),
                                    "{actor} {from} -> {to}"
                                );
                            }
                        }
                    }
                }
            }
        }
    }
    assert!(
        masked_by_authority > 0,
        "authority alone would accept some illegal edges, so the edge gate must run first"
    );
}

#[test]
fn claim_column_follows_the_policy_table() {
    let targets = STATUSES;
    for to in targets {
        for actor in ACTOR_TYPES {
            for agent in [None, Some("alpha")] {
                for current in [None, Some("alpha")] {
                    let expected = if to == Status::Todo || to == Status::Backlog {
                        None
                    } else if to == Status::InProgress && actor == ActorType::Agent {
                        agent.map(str::to_owned)
                    } else {
                        current.map(str::to_owned)
                    };
                    assert_eq!(
                        next_claimed_by(actor, agent, to, current),
                        expected,
                        "{actor} -> {to} agent={agent:?} current={current:?}"
                    );
                }
            }
        }
    }

    assert_eq!(
        next_claimed_by(ActorType::Agent, Some("alpha"), Status::InProgress, None),
        Some("alpha".to_owned())
    );
    assert_eq!(
        next_claimed_by(
            ActorType::Agent,
            Some("alpha"),
            Status::InReview,
            Some("alpha")
        ),
        Some("alpha".to_owned())
    );
    assert_eq!(
        next_claimed_by(ActorType::Human, None, Status::InProgress, Some("alpha")),
        Some("alpha".to_owned())
    );
    assert_eq!(
        next_claimed_by(ActorType::Git, None, Status::Done, Some("alpha")),
        Some("alpha".to_owned())
    );
    assert_eq!(
        next_claimed_by(ActorType::Human, None, Status::Todo, Some("alpha")),
        None
    );
}

#[test]
fn spec_done_guard_names_only_unfinished_children_in_order() {
    let children = vec![
        child("CRV-1", Status::Done),
        child("CRV-2", Status::Todo),
        child("CRV-3", Status::InReview),
        child("CRV-4", Status::Backlog),
    ];
    assert_eq!(
        unfinished_children(&children),
        vec!["CRV-2".to_owned(), "CRV-3".to_owned(), "CRV-4".to_owned()]
    );
    assert!(unfinished_children(&[]).is_empty());
    assert!(unfinished_children(&[child("CRV-1", Status::Done)]).is_empty());
}

#[test]
fn sealed_spec_is_a_done_spec_only() {
    assert!(is_sealed_spec(true, Status::Done));
    assert!(!is_sealed_spec(false, Status::Done));
    assert!(!is_sealed_spec(true, Status::InProgress));
    assert!(!is_sealed_spec(false, Status::InReview));
}

#[test]
fn feature_graph_is_the_closed_three_state_matrix() {
    for from in FEATURE_STATUSES {
        let expected: &[FeatureStatus] = match from {
            FeatureStatus::Planned => &[FeatureStatus::InProgress],
            FeatureStatus::InProgress => &[FeatureStatus::Planned, FeatureStatus::Done],
            FeatureStatus::Done => &[FeatureStatus::InProgress],
        };
        assert_eq!(allowed_feature_transitions(from), expected);
        for to in FEATURE_STATUSES {
            assert_eq!(
                is_legal_feature_transition(from, to),
                expected.contains(&to),
                "feature edge {from} -> {to}"
            );
        }
    }
    assert_eq!(FEATURE_TRANSITIONS.len(), 3);
    assert_eq!(
        FEATURE_STATUSES,
        [
            FeatureStatus::Planned,
            FeatureStatus::InProgress,
            FeatureStatus::Done
        ]
    );
    assert_eq!(
        FEATURE_STATUSES.map(|status| status.as_str()),
        ["planned", "in_progress", "done"]
    );
    assert!(is_feature_status("planned"));
    assert!(!is_feature_status("backlog"));
    assert!(!is_feature_status("Planned"));
}

#[test]
fn project_keys_follow_the_anchored_pattern() {
    for raw in ["AB", "CRV", "TAC9", "ABCDEFGHIJ"] {
        assert_eq!(parse_project_key(raw).expect("valid").as_str(), raw);
    }
    let error = expect_err(parse_project_key("A"));
    assert_eq!(error.code, ErrorCode::Validation);
    assert_eq!(
        error.message,
        "project key \"A\" must match ^[A-Z][A-Z0-9]{1,9}$"
    );

    for raw in [
        "",
        "A",
        "ABCDEFGHIJK",
        "1AC",
        "tac",
        "A-B",
        " A",
        "AB ",
        "Aé",
    ] {
        assert_validation(
            parse_project_key(raw),
            &format!("project key \"{raw}\" must match ^[A-Z][A-Z0-9]{{1,9}}$"),
        );
    }
    assert_eq!(validate_project_key("CRV").expect("valid"), "CRV");
}

#[test]
fn issue_keys_canonicalize_and_validate_their_parts() {
    let key = parse_issue_key("CRV-1").expect("valid");
    assert_eq!(key.project.as_str(), "CRV");
    assert_eq!(key.number, 1);
    assert_eq!(key.key, "CRV-1");

    let padded = parse_issue_key("TAC-014").expect("valid");
    assert_eq!(padded.project.as_str(), "TAC");
    assert_eq!(padded.number, 14);
    assert_eq!(padded.key, "TAC-14");

    let six = parse_issue_key("ABCDEFGHIJ-999999").expect("valid");
    assert_eq!(six.key, "ABCDEFGHIJ-999999");

    let regex_message = "issue key \"nope\" must match ^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$";
    assert_validation(parse_issue_key("nope"), regex_message);
    for raw in [
        "",
        "TAC",
        "tac-1",
        "TAC-1x",
        "TAC-1234567",
        "TAC-",
        "-1",
        "1AC-1",
    ] {
        assert_validation(
            parse_issue_key(raw),
            &format!("issue key \"{raw}\" must match ^([A-Z][A-Z0-9]{{1,9}})-([0-9]{{1,6}})$"),
        );
    }

    for raw in ["TAC-0", "TAC-000000"] {
        assert_validation(
            parse_issue_key(raw),
            &format!("issue key \"{raw}\" must have a number of at least 1, got 0"),
        );
    }
}

#[test]
fn issue_keys_are_extracted_from_text_with_js_leftmost_semantics() {
    let cases: &[(&str, Option<&str>)] = &[
        ("branch/CRV-32-fix", Some("CRV-32")),
        ("crv-7", Some("CRV-7")),
        ("see TAC-014.", Some("TAC-14")),
        ("AB-CD-12", Some("CD-12")),
        ("ABCD123456-1", Some("ABCD123456-1")),
        ("ABCD1234567-1", None),
        ("x12AB-3", Some("X12AB-3")),
        ("TAC-1234567", None),
        ("A-0", None),
        ("ABC-0", None),
        ("ABC-00", None),
        ("AB-12-34", Some("AB-12")),
        ("foo bar-1", Some("BAR-1")),
        ("foo-bar-1", Some("BAR-1")),
        ("a1-2", Some("A1-2")),
        ("12AB-3", None),
        ("TAC-014x", None),
        ("TAC-014_", Some("TAC-14")),
        ("xTAC-014", Some("XTAC-14")),
        ("TAC-000123", Some("TAC-123")),
        (" TAC-1", Some("TAC-1")),
        ("TAC-1 ", Some("TAC-1")),
        ("TAC-1a", None),
        ("TAC-1A", None),
        ("TAC-1.", Some("TAC-1")),
        ("TAC-1-2", Some("TAC-1")),
        ("", None),
        ("no keys here", None),
    ];
    for (input, expected) in cases {
        assert_eq!(
            issue_key_from_text(input).as_deref(),
            *expected,
            "input {input:?}"
        );
    }
}

#[test]
fn branch_names_use_the_canonical_key_and_a_sixty_unit_slug() {
    assert_eq!(
        branch_name_for_issue("TAC-014", "Fix the bug!").expect("branch"),
        "TAC-14-fix-the-bug"
    );
    assert_eq!(
        branch_name_for_issue("TAC-14", "  Héllo,  Wörld  ").expect("branch"),
        "TAC-14-h-llo-w-rld"
    );
    assert_eq!(
        branch_name_for_issue("TAC-14", "-hello-").expect("branch"),
        "TAC-14-hello"
    );
    assert_eq!(
        branch_name_for_issue("TAC-14", "a__b").expect("branch"),
        "TAC-14-a-b"
    );
    assert_eq!(
        branch_name_for_issue("TAC-14", "A1 B2").expect("branch"),
        "TAC-14-a1-b2"
    );
    assert_eq!(
        branch_name_for_issue("TAC-14", "!!!").expect("branch"),
        "TAC-14"
    );
    assert_eq!(
        branch_name_for_issue("TAC-14", "").expect("branch"),
        "TAC-14"
    );

    let long = "a".repeat(70);
    assert_eq!(
        branch_name_for_issue("TAC-14", &long).expect("branch"),
        format!("TAC-14-{}", "a".repeat(60))
    );

    // A 60-character slug that ends in a dash yields 59 characters after the
    // trailing-dash strip, exactly like the JS implementation.
    let title = format!("{} {}", "a".repeat(59), "b".repeat(10));
    let expected = format!("TAC-14-{}", "a".repeat(59));
    assert_eq!(
        branch_name_for_issue("TAC-14", &title).expect("branch"),
        expected
    );

    assert_validation(
        branch_name_for_issue("bad", "x"),
        "issue key \"bad\" must match ^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$",
    );
}

#[test]
fn title_validation_trims_and_counts_utf16_units() {
    assert_eq!(validate_title("  Ship it  ").expect("title"), "Ship it");
    assert_eq!(
        validate_title("\u{feff}Ship it\u{feff}").expect("title"),
        "Ship it"
    );
    assert_validation(validate_title("   "), "issue title must not be empty");
    assert_validation(validate_title(""), "issue title must not be empty");

    let at_limit = "a".repeat(TITLE_MAX_LENGTH);
    assert_eq!(validate_title(&at_limit).expect("title"), at_limit);
    assert_validation(
        validate_title(&"a".repeat(TITLE_MAX_LENGTH + 1)),
        "issue title must be at most 500 characters, got 501",
    );

    // One astral character is two UTF-16 code units.
    assert_eq!(js_length("😀"), 2);
    let astral_at_limit = "😀".repeat(250);
    assert_eq!(js_length(&astral_at_limit), 500);
    assert_eq!(
        validate_title(&astral_at_limit).expect("title"),
        astral_at_limit
    );
    assert_validation(
        validate_title(&"😀".repeat(251)),
        "issue title must be at most 500 characters, got 502",
    );
}

#[test]
fn priority_status_and_project_enum_validation_messages() {
    for raw in [1, 2, 3, 4] {
        assert_eq!(validate_priority(raw).expect("priority").get(), raw as u8);
    }
    for raw in [0, 5, -1, 100] {
        assert_validation(
            validate_priority(raw),
            &format!("issue priority must be an integer between 1 and 4, got \"{raw}\""),
        );
    }

    for status in STATUSES {
        assert_eq!(validate_status(status.as_str()).expect("status"), status);
    }
    assert_validation(
        validate_status("pending"),
        "issue status \"pending\" must be one of: backlog, todo, in_progress, in_review, done",
    );

    for status in PROJECT_STATUSES {
        assert_eq!(
            validate_project_status(status.as_str()).expect("project status"),
            status
        );
    }
    assert_validation(
        validate_project_status("pending"),
        "project status \"pending\" must be one of: backlog, planned, in_progress, paused, completed, canceled",
    );

    assert_eq!(validate_project_priority(None).expect("priority"), None);
    for raw in 1..=4 {
        assert_eq!(
            validate_project_priority(Some(raw))
                .expect("priority")
                .map(Priority::get),
            Some(raw as u8)
        );
    }
    assert_validation(
        validate_project_priority(Some(0)),
        "project priority must be null or an integer between 1 and 4, got \"0\"",
    );
    assert_validation(
        validate_project_priority(Some(5)),
        "project priority must be null or an integer between 1 and 4, got \"5\"",
    );
}

#[test]
fn project_text_bounds_and_trimming() {
    assert_eq!(validate_project_name("  Curved  ").expect("name"), "Curved");
    assert_validation(
        validate_project_name("  "),
        "project name must not be empty",
    );
    assert_eq!(
        validate_project_name(&"n".repeat(PROJECT_NAME_MAX_LENGTH)).expect("name"),
        "n".repeat(PROJECT_NAME_MAX_LENGTH)
    );
    assert_validation(
        validate_project_name(&"n".repeat(PROJECT_NAME_MAX_LENGTH + 1)),
        "project name must be at most 200 characters, got 201",
    );

    assert_eq!(
        validate_project_summary("  summary  ").expect("summary"),
        "summary"
    );
    assert_eq!(validate_project_summary("").expect("summary"), "");
    assert_validation(
        validate_project_summary(&"s".repeat(PROJECT_SUMMARY_MAX_LENGTH + 1)),
        "project summary must be at most 255 characters, got 256",
    );
    // Trimming happens before the bound is measured.
    let padded = format!("  {}  ", "s".repeat(PROJECT_SUMMARY_MAX_LENGTH));
    assert_eq!(
        validate_project_summary(&padded).expect("summary"),
        "s".repeat(PROJECT_SUMMARY_MAX_LENGTH)
    );

    let description = "  line one\nline two  ";
    assert_eq!(
        validate_project_description(description).expect("description"),
        description
    );
    assert_eq!(
        validate_project_description(&"d".repeat(PROJECT_DESCRIPTION_MAX_LENGTH))
            .expect("description"),
        "d".repeat(PROJECT_DESCRIPTION_MAX_LENGTH)
    );
    assert_validation(
        validate_project_description(&"d".repeat(PROJECT_DESCRIPTION_MAX_LENGTH + 1)),
        "project description must be at most 20000 characters, got 20001",
    );
}

#[test]
fn calendar_dates_accept_only_real_days() {
    for date in [
        "2026-01-01",
        "2026-02-28",
        "2024-02-29",
        "2000-02-29",
        "2026-04-30",
        "2026-12-31",
        "0000-02-29",
    ] {
        assert_eq!(
            validate_project_date(date, "startDate").expect("date"),
            date
        );
    }

    for date in [
        "2026-02-31",
        "2026-02-30",
        "2023-02-29",
        "1900-02-29",
        "2026-13-01",
        "2026-00-10",
        "2026-04-31",
        "2026-01-00",
        "2026-1-01",
        "26-01-01",
        "2026/01/01",
        "2026-01-01T00:00:00Z",
        "",
    ] {
        for field in ["startDate", "targetDate"] {
            assert_validation(
                validate_project_date(date, field),
                &format!("project {field} must be a valid ISO date (YYYY-MM-DD), got \"{date}\""),
            );
        }
    }
}

#[test]
fn agent_names_and_labels_are_trimmed_and_bounded() {
    assert_eq!(
        validate_agent_name("  agent-1  ").expect("agent"),
        "agent-1"
    );
    assert_validation(validate_agent_name("  "), "agent name must not be empty");
    assert_validation(
        validate_agent_name(&"a".repeat(AGENT_NAME_MAX_LENGTH + 1)),
        "agent name must be at most 100 characters, got 101",
    );

    let labels = vec![
        " beta ".to_owned(),
        "alpha".to_owned(),
        "beta".to_owned(),
        "alpha".to_owned(),
    ];
    assert_eq!(
        normalize_labels(&labels).expect("labels"),
        vec!["alpha".to_owned(), "beta".to_owned()]
    );
    assert!(normalize_labels(&[]).expect("labels").is_empty());
    assert_eq!(
        normalize_labels(&["z".to_owned(), "é".to_owned()]).expect("labels"),
        vec!["z".to_owned(), "é".to_owned()]
    );

    assert_validation(
        normalize_labels(&["ok".to_owned(), "   ".to_owned()]),
        "label at index 1 is empty",
    );
    assert_validation(
        normalize_labels(&["l".repeat(LABEL_NAME_MAX_LENGTH + 1)]),
        "label must be at most 50 characters, got 51",
    );
    let boundary = "l".repeat(LABEL_NAME_MAX_LENGTH);
    assert_eq!(
        normalize_labels(std::slice::from_ref(&boundary)).expect("labels"),
        vec![boundary]
    );
    assert_validation(
        normalize_labels(&["😀".repeat(26)]),
        "label must be at most 50 characters, got 52",
    );
}

#[test]
fn block_reason_comment_and_review_summary_bounds() {
    assert_eq!(
        validate_block_reason("  waiting on design  ").expect("reason"),
        "waiting on design"
    );
    assert_validation(
        validate_block_reason("   "),
        "blocked reason must not be empty",
    );
    assert_validation(
        validate_block_reason(&"r".repeat(BLOCKED_REASON_MAX_LENGTH + 1)),
        "blocked reason must be at most 2000 characters, got 2001",
    );
    let boundary = "r".repeat(BLOCKED_REASON_MAX_LENGTH);
    assert_eq!(validate_block_reason(&boundary).expect("reason"), boundary);

    assert_eq!(
        validate_comment_body("  hello  ").expect("comment"),
        "hello"
    );
    assert_validation(
        validate_comment_body(" \n "),
        "comment body must not be empty",
    );
    let long_comment = "c".repeat(5000);
    assert_eq!(
        validate_comment_body(&long_comment).expect("comment"),
        long_comment
    );

    assert_eq!(
        validate_review_summary("  looks good  ").expect("summary"),
        "looks good"
    );
    assert_validation(
        validate_review_summary("\u{feff}"),
        "review summary must not be empty",
    );
}

#[test]
fn passkey_nickname_and_feature_bounds() {
    assert_eq!(
        validate_passkey_nickname("  laptop  ").expect("nickname"),
        "laptop"
    );
    assert_validation(
        validate_passkey_nickname("  "),
        "passkey nickname must not be empty",
    );
    assert_validation(
        validate_passkey_nickname(&"n".repeat(PASSKEY_NICKNAME_MAX_LENGTH + 1)),
        "passkey nickname must be at most 60 characters",
    );
    let nickname = "n".repeat(PASSKEY_NICKNAME_MAX_LENGTH);
    assert_eq!(
        validate_passkey_nickname(&nickname).expect("nickname"),
        nickname
    );

    assert_eq!(
        validate_feature_title("  Ship it  ").expect("title"),
        "Ship it"
    );
    assert_validation(
        validate_feature_title("   "),
        "feature title must not be empty",
    );
    assert_validation(
        validate_feature_title(&"f".repeat(FEATURE_TITLE_MAX_LENGTH + 1)),
        "feature title must be at most 200 characters, got 201",
    );
    let feature_title = "f".repeat(FEATURE_TITLE_MAX_LENGTH);
    assert_eq!(
        validate_feature_title(&feature_title).expect("title"),
        feature_title
    );

    assert_eq!(validate_feature_description("").expect("description"), "");
    let spaced = "  line one\nline two  ";
    assert_eq!(
        validate_feature_description(spaced).expect("description"),
        spaced
    );
    assert_eq!(
        validate_feature_description(&"d".repeat(FEATURE_DESCRIPTION_MAX_LENGTH))
            .expect("description"),
        "d".repeat(FEATURE_DESCRIPTION_MAX_LENGTH)
    );
    assert_validation(
        validate_feature_description(&"d".repeat(FEATURE_DESCRIPTION_MAX_LENGTH + 1)),
        "feature description must be at most 20000 characters, got 20001",
    );

    for status in FEATURE_STATUSES {
        assert_eq!(
            validate_feature_status(status.as_str()).expect("status"),
            status
        );
    }
    assert_validation(
        validate_feature_status("backlog"),
        "feature status \"backlog\" must be one of: planned, in_progress, done",
    );

    assert_eq!(validate_feature_number(1).expect("number"), 1);
    assert_eq!(validate_feature_number(42).expect("number"), 42);
    for raw in [0, -1, 9_007_199_254_740_992] {
        assert_validation(
            validate_feature_number(raw),
            &format!("feature number must be a positive integer, got \"{raw}\""),
        );
    }
}

#[test]
fn actor_resolution_defaults_to_human_and_validates_identity() {
    let context = resolve_context(None, None).expect("context");
    assert_eq!(context.actor, ActorType::Human);
    assert_eq!(context.agent, None);

    let context = resolve_context(Some("human"), None).expect("context");
    assert_eq!(context.actor, ActorType::Human);
    assert_eq!(context.agent, None);

    let context = resolve_context(Some("agent"), Some("  alpha  ")).expect("context");
    assert_eq!(context.actor, ActorType::Agent);
    assert_eq!(context.agent.as_deref(), Some("alpha"));

    let context = resolve_context(Some("git"), None).expect("context");
    assert_eq!(context.actor, ActorType::Git);

    let context = resolve_context(Some("system"), None).expect("context");
    assert_eq!(context.actor, ActorType::System);

    assert_validation(
        resolve_context(Some("agent"), Some("   ")),
        "agent identity must not be empty",
    );
    assert_validation(
        resolve_context(Some("agent"), Some("\u{feff}")),
        "agent identity must not be empty",
    );
    assert_validation(
        resolve_context(Some("human"), Some("  bob  ")),
        "agent identity \"bob\" requires actor \"agent\", got \"human\"",
    );
    assert_validation(
        resolve_context(Some("robot"), Some("")),
        "actor type \"robot\" must be one of: agent, human, git, system",
    );
    assert_validation(
        validate_actor("robot"),
        "actor type \"robot\" must be one of: agent, human, git, system",
    );
    for actor in ACTOR_TYPES {
        assert_eq!(validate_actor(actor.as_str()).expect("actor"), actor);
    }
}

#[test]
fn empty_progress_and_meta_always_carry_every_key() {
    let progress = empty_progress();
    assert_eq!(progress.total, 0);
    assert_eq!(progress.done, 0);
    assert_eq!(
        progress.by_status,
        ByStatus {
            backlog: 0,
            todo: 0,
            in_progress: 0,
            in_review: 0,
            done: 0,
        }
    );

    let meta = empty_meta();
    assert!(meta.labels.is_empty());
    assert!(meta.relations.blocks.is_empty());
    assert!(meta.relations.blocked_by.is_empty());

    let project = Project {
        id: 1,
        key: "CRV".to_owned(),
        name: "Curved".to_owned(),
        summary: String::new(),
        description: String::new(),
        status: DEFAULT_PROJECT_STATUS,
        priority: None,
        start_date: None,
        target_date: None,
        archived_at: None,
        next_number: 1,
        created_at: "2026-01-01T00:00:00.000Z".to_owned(),
        updated_at: "2026-01-01T00:00:00.000Z".to_owned(),
    };
    let with_progress = ProjectWithProgress::new(project, progress.clone());
    assert_eq!(with_progress.key, "CRV");
    assert_eq!(with_progress.progress, progress);
}

#[test]
fn error_codes_and_display_match_the_contract() {
    assert_eq!(
        ErrorCode::ALL.map(ErrorCode::as_str),
        [
            "validation",
            "not_found",
            "illegal_transition",
            "forbidden_transition",
            "agent_busy",
            "no_ready_issue",
            "duplicate",
            "not_authenticated",
            "webhook_not_configured",
        ]
    );
    for code in ErrorCode::ALL {
        assert_eq!(ErrorCode::parse(code.as_str()), Some(code));
    }
    assert_eq!(ErrorCode::parse("other"), None);

    let error = ServiceError::new(ErrorCode::NotFound, "issue is gone");
    assert_eq!(error.to_string(), "issue is gone");
    let as_std: &dyn std::error::Error = &error;
    assert_eq!(as_std.to_string(), "issue is gone");
}

#[test]
fn defaults_and_constants_match_the_contract() {
    assert_eq!(DEFAULT_STATUS, Status::Backlog);
    assert_eq!(DEFAULT_PROJECT_STATUS, ProjectStatus::Planned);
    assert_eq!(DEFAULT_PRIORITY.get(), 3);
    assert_eq!(
        STATUSES.map(Status::as_str),
        ["backlog", "todo", "in_progress", "in_review", "done",]
    );
    assert_eq!(
        PROJECT_STATUSES.map(ProjectStatus::as_str),
        [
            "backlog",
            "planned",
            "in_progress",
            "paused",
            "completed",
            "canceled",
        ]
    );
    assert_eq!(
        ACTOR_TYPES.map(ActorType::as_str),
        ["agent", "human", "git", "system"]
    );
    assert_eq!(PROJECT_KEY_PATTERN, "^[A-Z][A-Z0-9]{1,9}$");
    assert_eq!(ISSUE_KEY_PATTERN, "^([A-Z][A-Z0-9]{1,9})-([0-9]{1,6})$");
    assert_eq!(BRANCH_SLUG_MAX_LENGTH, 60);
    assert_eq!(js_trim("\u{feff} hi \u{feff}"), "hi");
    assert_eq!(
        format!("{:?}", Priority::try_from(2u8).expect("priority")),
        "Priority(2)"
    );
    assert_eq!(
        Priority::try_from(0u8).unwrap_err().message,
        "issue priority must be an integer between 1 and 4, got \"0\""
    );
}
