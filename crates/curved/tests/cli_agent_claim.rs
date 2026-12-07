//! Binary-level contract for `claim`.
//!
//! The golden `claim` cases drive the real binary against a throwaway database
//! with a cleared environment, so inherited `PORT`, tokens, and git settings
//! cannot change the result. They pin the raw-key success line, the
//! `--json` `Issue` payload and its wire key order, `agent_busy` naming the
//! held issue, `no_ready_issue`, project validation, and the usage paths.
//!
//! The race case exercises the real concurrency contract: fifty rounds of four
//! distinct agents claiming one ready issue from separate processes. Exactly
//! one claim wins, the database records exactly one `claim` event, every loser
//! reports `no_ready_issue`, and the winner may still claim in another
//! project because the fence is per agent and project.

use std::process::{Command, Output};
use std::sync::{Arc, Barrier};
use std::thread;

use curved_testing::TestDb;

/// The `TWO-1` claim as printed by `--json claim TWO` once the seeded claim
/// was released, matching the `claim-review-release` golden scene. Timestamps
/// are normalised before comparison.
const CLAIM_JSON: &str = "{\n  \"id\": 3,\n  \"key\": \"TWO-1\",\n  \"projectId\": 2,\n  \"projectKey\": \"TWO\",\n  \"number\": 1,\n  \"title\": \"Other task\",\n  \"description\": \"\",\n  \"status\": \"in_progress\",\n  \"isSpec\": false,\n  \"allowedTransitions\": [\n    \"todo\",\n    \"in_review\"\n  ],\n  \"priority\": 3,\n  \"parentId\": null,\n  \"parentKey\": null,\n  \"blockedReason\": null,\n  \"claimedBy\": \"alice\",\n  \"labels\": [],\n  \"relations\": {\n    \"blocks\": [],\n    \"blockedBy\": []\n  },\n  \"createdAt\": \"<timestamp>\",\n  \"updatedAt\": \"<timestamp>\"\n}\n";

/// Runs the real binary with a cleared environment plus the throwaway database
/// and the given agent token.
fn curved_with_token(db: &TestDb, token: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_curved"))
        .args(args)
        .env_clear()
        .env("DATABASE_URL", db.url())
        .env("CURVED_AGENT_TOKEN", token)
        .output()
        .expect("run curved")
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).expect("process output is UTF-8")
}

fn exit_code(output: &Output) -> i32 {
    output.status.code().expect("process exited normally")
}

/// Asserts success with an empty stderr and returns stdout.
fn ok_with_token(db: &TestDb, token: &str, args: &[&str]) -> String {
    let output = curved_with_token(db, token, args);
    assert_eq!(
        exit_code(&output),
        0,
        "curved {args:?} failed: {}",
        text(&output.stderr)
    );
    assert_eq!(text(&output.stderr), "", "curved {args:?} wrote to stderr");
    text(&output.stdout).to_owned()
}

/// Asserts a specific failure code with an empty stdout and returns stderr.
fn fail_with_token(db: &TestDb, token: &str, args: &[&str], code: i32) -> String {
    let output = curved_with_token(db, token, args);
    assert_eq!(exit_code(&output), code, "curved {args:?} exit code");
    assert_eq!(
        text(&output.stdout),
        "",
        "curved {args:?} wrote to stdout on error"
    );
    text(&output.stderr).to_owned()
}

/// A usage failure: exit 2 and the message followed by the global usage block.
fn assert_usage(db: &TestDb, token: &str, args: &[&str], message: &str) {
    let stderr = fail_with_token(db, token, args, 2);
    let expected = format!("{message}\n\nUsage: curved <command> [options]\n");
    assert!(
        stderr.starts_with(&expected),
        "curved {args:?} usage output: {stderr:?}"
    );
}

/// Replaces the `createdAt`/`updatedAt` values with the golden placeholder so
/// two payloads compare byte for byte.
fn normalize_timestamps(json: &str) -> String {
    json.lines()
        .map(|line| {
            let trimmed = line.trim_start();
            let Some(key) = ["\"createdAt\"", "\"updatedAt\""]
                .into_iter()
                .find(|key| trimmed.starts_with(*key))
            else {
                return line.to_owned();
            };
            let indent = &line[..line.len() - trimmed.len()];
            let comma = if trimmed.ends_with(',') { "," } else { "" };
            format!("{indent}{key}: \"<timestamp>\"{comma}")
        })
        .collect::<Vec<_>>()
        .join("\n")
        + "\n"
}

const NO_TOKEN: &str = "not_authenticated: no agent token: create an agent with \
                        \"curved agent add <name>\" and set CURVED_AGENT_TOKEN to its token\n";

#[tokio::test]
async fn claim_contract() {
    let db = TestDb::create("cli_agent_claim")
        .await
        .expect("create test database");
    let alice = db.seed_agent("alice").await.expect("seed alice agent");

    // The `claim-review-release` golden seed: TAC holds two ready issues,
    // TWO holds one. Identities therefore match the golden payload (ids 1-3).
    db.seed_project("TAC", "Tac")
        .await
        .expect("insert golden project");
    db.seed_project("TWO", "Two")
        .await
        .expect("insert golden project");
    db.seed_issue("TAC", 1, "Ready one")
        .await
        .expect("insert TAC-1");
    db.seed_issue("TAC", 2, "Second ready")
        .await
        .expect("insert TAC-2");
    db.seed_issue("TWO", 1, "Other task")
        .await
        .expect("insert TWO-1");
    db.seed_project("EMP", "Empty")
        .await
        .expect("insert empty project");

    // 1. A missing or blank token is `not_authenticated`, not a usage error.
    assert_eq!(fail_with_token(&db, "", &["claim"], 1), NO_TOKEN);
    assert_eq!(fail_with_token(&db, "   ", &["claim"], 1), NO_TOKEN);
    assert_eq!(fail_with_token(&db, "", &["--json", "claim"], 1), NO_TOKEN);

    // 2. Unknown options and extra positionals keep the Node usage text.
    assert_usage(&db, "", &["claim", "--bogus"], "unknown option \"--bogus\"");
    assert_usage(
        &db,
        &alice,
        &["claim", "TAC", "TWO"],
        "claim accepts at most one PROJECT argument",
    );

    // 3. The human success line is the raw claimed key.
    assert_eq!(
        ok_with_token(&db, &alice, &["claim"]),
        "claimed TAC-1\n",
        "first claim picks the highest-priority ready issue"
    );

    // 4. Claiming again in the same project names the issue already held.
    assert_eq!(
        fail_with_token(&db, &alice, &["claim", "TAC"], 1),
        "agent_busy: agent \"alice\" already holds issue \"TAC-1\"\n"
    );

    // 5. A different project is allowed: the fence is per agent and project.
    assert_eq!(
        ok_with_token(&db, &alice, &["claim", "TWO"]),
        "claimed TWO-1\n"
    );

    // 6. An unscoped claim names every held issue, in project-key then number
    //    order.
    assert_eq!(
        fail_with_token(&db, &alice, &["claim"], 1),
        "agent_busy: agent \"alice\" already holds issues \"TAC-1\", \"TWO-1\"\n"
    );

    // 7. An empty project reports `no_ready_issue` for the authenticated agent.
    assert_eq!(
        fail_with_token(&db, &alice, &["claim", "EMP"], 1),
        "no_ready_issue: no ready issue is available for agent \"alice\"\n"
    );

    // 8. Unknown and malformed project keys fail before any claim.
    assert_eq!(
        fail_with_token(&db, &alice, &["claim", "NOPE"], 1),
        "not_found: project \"NOPE\" not found\n"
    );
    assert_eq!(
        fail_with_token(&db, &alice, &["claim", "tac"], 1),
        "validation: project key \"tac\" must match ^[A-Z][A-Z0-9]{1,9}$\n"
    );

    // 9. Release the held issues directly, then reproduce the golden JSON
    //    claim of TWO-1.
    db.reset_issues_to_todo()
        .await
        .expect("release seeded claims");
    assert_eq!(
        ok_with_token(&db, &alice, &["claim", "TAC"]),
        "claimed TAC-1\n"
    );

    let printed = ok_with_token(&db, &alice, &["--json", "claim", "TWO"]);
    assert_eq!(
        normalize_timestamps(&printed),
        CLAIM_JSON,
        "claim --json wire payload"
    );

    // The JSON claim is the claim that landed: alice now holds both issues.
    assert_eq!(
        fail_with_token(&db, &alice, &["claim"], 1),
        "agent_busy: agent \"alice\" already holds issues \"TAC-1\", \"TWO-1\"\n"
    );
}

/// One round of the multi-agent race: a fresh contested project and a fresh
/// second project, then `agents.len()` concurrent `curved claim` processes.
async fn race_round(db: &TestDb, agents: &[(String, String)], round: usize) {
    let contested = format!("R{round}");
    let other = format!("S{round}");
    db.seed_project(&contested, &contested)
        .await
        .expect("insert contested project");
    let contested_id = db
        .seed_issue(&contested, 1, "Contested")
        .await
        .expect("insert contested issue");
    db.seed_project(&other, &other)
        .await
        .expect("insert second project");
    db.seed_issue(&other, 1, "Second project")
        .await
        .expect("insert second issue");

    // Release the barrier once every thread has its command ready, so all four
    // processes start within a few microseconds of each other.
    let barrier = Arc::new(Barrier::new(agents.len()));
    let mut handles = Vec::with_capacity(agents.len());
    for (name, token) in agents {
        let barrier = Arc::clone(&barrier);
        let url = db.url().to_owned();
        let project = contested.clone();
        let name = name.clone();
        let token = token.clone();
        handles.push(thread::spawn(move || {
            barrier.wait();
            let output = Command::new(env!("CARGO_BIN_EXE_curved"))
                .args(["claim", project.as_str()])
                .env_clear()
                .env("DATABASE_URL", &url)
                .env("CURVED_AGENT_TOKEN", &token)
                .output()
                .expect("run curved claim");
            (name, output)
        }));
    }
    let results = handles
        .into_iter()
        .map(|handle| handle.join().expect("claim thread"))
        .collect::<Vec<_>>();

    let winners = results
        .iter()
        .filter(|(_, output)| exit_code(output) == 0)
        .collect::<Vec<_>>();
    assert_eq!(
        winners.len(),
        1,
        "round {round}: expected exactly one winner, got {}: {:?}",
        winners.len(),
        results
            .iter()
            .map(|(name, output)| (name.as_str(), exit_code(output), text(&output.stderr)))
            .collect::<Vec<_>>()
    );

    let (winner_name, winner_output) = winners[0];
    assert_eq!(
        text(&winner_output.stderr),
        "",
        "round {round}: winner stderr"
    );
    assert_eq!(
        text(&winner_output.stdout),
        format!("claimed {contested}-1\n"),
        "round {round}: winner stdout"
    );

    // Every loser lost the queue, not the fence: distinct agents never hold
    // the contested project, so the candidate list is simply empty.
    for (name, output) in &results {
        if name == winner_name {
            continue;
        }
        assert_eq!(
            exit_code(output),
            1,
            "round {round}: loser {name} exit code"
        );
        assert_eq!(
            text(&output.stdout),
            "",
            "round {round}: loser {name} wrote to stdout"
        );
        assert_eq!(
            text(&output.stderr),
            format!("no_ready_issue: no ready issue is available for agent \"{name}\"\n"),
            "round {round}: loser {name} stderr"
        );
    }

    // Exactly one `claim` event exists for the contested issue.
    let claims = db
        .claim_event_count(contested_id)
        .await
        .expect("count claim events");
    assert_eq!(claims, 1, "round {round}: claim event count");

    // The row points at the winner.
    let (status, claimed_by) = db
        .issue_state_by_id(contested_id)
        .await
        .expect("read contested issue");
    assert_eq!(status, "in_progress", "round {round}: contested status");
    assert_eq!(
        claimed_by.as_deref(),
        Some(winner_name.as_str()),
        "round {round}: contested claimant"
    );

    // The fence is per agent and project: the same agent claims the fresh
    // second project right after winning the contested one.
    let winner_token = agents
        .iter()
        .find(|(name, _)| name == winner_name)
        .map(|(_, token)| token.as_str())
        .expect("winner token");
    assert_eq!(
        ok_with_token(db, winner_token, &["claim", other.as_str()]),
        format!("claimed {other}-1\n"),
        "round {round}: winner claims a different project"
    );

    // The contested project is now fenced for the winner: a repeat claim names
    // the issue it holds. Distinct agents never reach this fence, so their
    // loss is the empty queue, not `agent_busy`.
    assert_eq!(
        fail_with_token(db, winner_token, &["claim", contested.as_str()], 1),
        format!("agent_busy: agent \"{winner_name}\" already holds issue \"{contested}-1\"\n"),
        "round {round}: winner is busy in the contested project"
    );
}

#[tokio::test]
async fn claim_race_50_rounds() {
    const AGENTS: usize = 4;
    const ROUNDS: usize = 50;

    let db = TestDb::create("cli_agent_claim_race")
        .await
        .expect("create test database");

    let mut agents = Vec::with_capacity(AGENTS);
    for index in 0..AGENTS {
        let name = format!("racer{index}");
        let token = db.seed_agent(&name).await.expect("seed race agent");
        agents.push((name, token));
    }

    for round in 0..ROUNDS {
        race_round(&db, &agents, round).await;
    }
}
