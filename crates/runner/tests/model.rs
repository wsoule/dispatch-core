//! The run's rules: checks, then a pull request; what sends it back; caps;
//! and runs stored before landing went through pull requests.

use runner::model::{
    Action, Adapter, Caps, ContextFrom, Mode, Pull, Run, RunState, Step, Usage, Usages, advance,
    reached, take,
};
use runner::worktree::Worktree;

fn run(state: RunState, round: u32) -> Run {
    Run {
        id: "r-1".into(),
        project: "p".into(),
        task: "t-1".into(),
        agent: "claude".into(),
        adapter: Adapter::Claude,
        mode: Mode::Manual,
        worktree: Worktree {
            path: "/w".into(),
            branch: "b".into(),
            base: "main".into(),
            base_sha: "0".into(),
            upstream: None,
            subdir: None,
        },
        state,
        phase: None,
        round,
        session: None,
        agent_session: None,
        cost_usd: 0.0,
        turns: 0,
        tokens: 0,
        caps: Caps::default(),
        writes: Vec::new(),
        reason: None,
        failure: None,
        asked: Vec::new(),
        approved_tools: Vec::new(),
        waiting_on: Vec::new(),
        landed: None,
        landed_base: None,
        pending: None,
        pr: None,
        checks: Vec::new(),
        check_retried: None,
        review_asked: false,
        merging: None,
        security: None,
        verdict: None,
        usage: Usages::default(),
        model: None,
        context: None,
        context_from: ContextFrom::Person,
        preview: None,
        shots: Vec::new(),
        created_at_ms: 0,
        launched_at_ms: None,
        machine: None,
        unreachable_since_ms: None,
        updated_at_ms: 0,
    }
}

fn pull() -> Pull {
    Pull {
        number: 7,
        url: "u".into(),
        base: "main".into(),
        state: "open".into(),
        pushed: "abc".into(),
        ci: None,
        merged_as: None,
        seen: Vec::new(),
        opened_at_ms: 0,
        feedback_at_ms: None,
        moved_to: None,
    }
}

const DONE: Step = Step::AgentDone {
    ok: true,
    reason: None,
};

#[test]
fn a_finished_turn_is_checked_and_a_pass_opens_a_pull_request() {
    assert_eq!(
        advance(&run(RunState::Working, 0), &DONE),
        (RunState::Checking, Action::Check)
    );
    let pass = Step::Checked {
        ok: true,
        review: false,
        security: false,
        browse: false,
    };
    assert_eq!(
        advance(&run(RunState::Checking, 0), &pass),
        (RunState::Checking, Action::Open)
    );
    assert_eq!(
        advance(&run(RunState::Checking, 0), &Step::Opened),
        (RunState::PrOpen, Action::Nothing)
    );
    assert_eq!(
        advance(&run(RunState::Checking, 0), &Step::NotOpened),
        (RunState::Ready, Action::Nothing)
    );
    // A merge here that conflicts is a check that failed: sent back, not
    // over.
    assert_eq!(
        advance(&run(RunState::Ready, 0), &Step::Conflicted),
        (RunState::ChecksFailed, Action::Nothing)
    );
    assert_eq!(
        advance(&run(RunState::PrOpen, 0), &Step::Merged),
        (RunState::Landed, Action::Close)
    );
    assert_eq!(
        advance(&run(RunState::PrOpen, 0), &Step::PrClosed),
        (RunState::Closed, Action::Reopen)
    );
    assert!(RunState::Closed.is_over());
    assert_eq!(
        advance(&run(RunState::Checking, 1), &Step::Unchanged),
        (RunState::PrOpen, Action::Nothing)
    );
    assert_eq!(
        advance(&run(RunState::Landed, 0), &Step::Merged).1,
        Action::Nothing
    );
}

#[test]
fn a_review_runs_only_when_wanted_and_never_blocks() {
    let wanted = Step::Checked {
        ok: true,
        review: true,
        security: false,
        browse: false,
    };
    assert_eq!(
        advance(&run(RunState::Checking, 0), &wanted),
        (RunState::Reviewing, Action::Review)
    );
    assert_eq!(
        advance(&run(RunState::Reviewing, 0), &Step::Reviewed),
        (RunState::Reviewing, Action::Open)
    );
}

#[test]
fn the_security_pass_runs_before_ready_then_the_review_and_never_blocks() {
    let both = Step::Checked {
        ok: true,
        review: true,
        security: true,
        browse: false,
    };
    // Commits landed and passed their checks: the pass goes first.
    assert_eq!(
        advance(&run(RunState::Checking, 0), &both),
        (RunState::Reviewing, Action::Security)
    );
    // Then the review that was wanted, then the pull request: whatever
    // the pass found.
    assert_eq!(
        advance(
            &run(RunState::Reviewing, 0),
            &Step::SecurityReviewed { review: true }
        ),
        (RunState::Reviewing, Action::Review)
    );
    assert_eq!(
        advance(
            &run(RunState::Reviewing, 0),
            &Step::SecurityReviewed { review: false }
        ),
        (RunState::Reviewing, Action::Open)
    );
    // A send-back's fix goes through the checks and the pass again.
    assert_eq!(
        advance(&run(RunState::PrOpen, 1), &Step::SentBack),
        (RunState::Fixing, Action::Rework)
    );
    assert_eq!(
        advance(&run(RunState::Fixing, 1), &DONE),
        (RunState::Checking, Action::Check)
    );
    assert_eq!(
        advance(&run(RunState::Checking, 1), &both).1,
        Action::Security
    );
}

#[test]
fn passed_checks_with_a_preview_go_to_the_browser_before_review_or_pull_request() {
    let browse = Step::Checked {
        ok: true,
        review: true,
        security: true,
        browse: true,
    };
    assert_eq!(
        advance(&run(RunState::Checking, 0), &browse),
        (RunState::Browsing, Action::Preview)
    );
    // The agent's browser turn ends: the core runs its steps.
    assert_eq!(
        advance(&run(RunState::Browsing, 0), &DONE),
        (RunState::Browsing, Action::Browse)
    );
    // A pass goes on as passed checks do (the security pass, then the
    // review); a failure is a failed check, and the send-back path is the
    // one the checks use.
    for (security, review, want) in [
        (true, true, (RunState::Reviewing, Action::Security)),
        (false, true, (RunState::Reviewing, Action::Review)),
        (false, false, (RunState::Browsing, Action::Open)),
    ] {
        assert_eq!(
            advance(
                &run(RunState::Browsing, 0),
                &Step::Browsed {
                    ok: true,
                    review,
                    security
                }
            ),
            want
        );
    }
    let failed = Step::Browsed {
        ok: false,
        review: true,
        security: true,
    };
    assert_eq!(
        advance(&run(RunState::Browsing, 0), &failed),
        (RunState::ChecksFailed, Action::Nothing)
    );
    assert_eq!(
        advance(&run(RunState::ChecksFailed, 0), &Step::SentBack),
        (RunState::Fixing, Action::Rework)
    );
    // A browser turn that asks its person waits like any other turn.
    assert_eq!(
        advance(
            &run(RunState::Browsing, 0),
            &Step::Asked {
                questions: vec!["m-1".into()]
            }
        )
        .0,
        RunState::Waiting
    );
    let broke = Step::AgentDone {
        ok: false,
        reason: Some("boom".into()),
    };
    assert_eq!(
        advance(&run(RunState::Browsing, 0), &broke).0,
        RunState::Failed
    );
}

#[test]
fn an_agent_that_fails_frees_its_task_and_says_why() {
    // Failed is over, and an over run holds nothing: "start a new run on
    // the task" must work.
    for state in [RunState::Working, RunState::Fixing] {
        let failed = Step::AgentDone {
            ok: false,
            reason: Some("boom".into()),
        };
        assert_eq!(
            advance(&run(state, 0), &failed),
            (
                RunState::Failed,
                Action::Release {
                    why: "the agent failed: boom".into()
                }
            )
        );
    }
    let silent = Step::AgentDone {
        ok: false,
        reason: None,
    };
    assert_eq!(
        advance(&run(RunState::Working, 0), &silent).1,
        Action::Release {
            why: "the agent failed".into()
        }
    );
}

#[test]
fn a_failed_run_tried_again_resumes_its_agent_and_nothing_else_does() {
    assert_eq!(
        advance(&run(RunState::Failed, 0), &Step::Retried),
        (RunState::Working, Action::Resume)
    );
    assert_eq!(
        advance(&run(RunState::Failed, 2), &Step::Retried),
        (RunState::Fixing, Action::Resume)
    );
    for state in [RunState::Stopped, RunState::Landed, RunState::Ready] {
        assert_eq!(
            advance(&run(state, 0), &Step::Retried),
            (state, Action::Nothing),
            "{state:?}"
        );
    }
}

#[test]
fn failed_checks_wait_until_the_run_is_sent_back_with_no_round_cap() {
    let fail = Step::Checked {
        ok: false,
        review: true,
        security: true,
        browse: true,
    };
    assert_eq!(
        advance(&run(RunState::Checking, 0), &fail),
        (RunState::ChecksFailed, Action::Nothing)
    );
    assert!(!RunState::ChecksFailed.is_over(), "it keeps its claim");
    for round in [0, 5, 50] {
        assert_eq!(
            advance(&run(RunState::ChecksFailed, round), &Step::SentBack),
            (RunState::Fixing, Action::Rework)
        );
    }
    assert_eq!(
        advance(&run(RunState::Fixing, 3), &DONE),
        (RunState::Checking, Action::Check)
    );
    assert_eq!(
        advance(&run(RunState::Working, 0), &Step::SentBack).1,
        Action::Nothing
    );
}

/// A turn that ends on a question waits, and an answer resumes it in the
/// state it asked from.
#[test]
fn a_run_that_asks_waits_and_an_answer_resumes_it_where_it_was() {
    let asked = Step::Asked {
        questions: vec!["m-1".into()],
    };
    for from in [RunState::Working, RunState::Fixing] {
        assert_eq!(
            advance(&run(from, 1), &asked),
            (RunState::Waiting, Action::Nothing)
        );
    }
    let nothing = Step::Asked {
        questions: Vec::new(),
    };
    assert_eq!(
        advance(&run(RunState::Working, 0), &nothing).0,
        RunState::Working
    );
    assert!(
        !RunState::Waiting.is_over(),
        "a waiting run keeps its claim"
    );
    assert_eq!(
        advance(&run(RunState::Waiting, 0), &Step::Answered),
        (RunState::Working, Action::Resume)
    );
    assert_eq!(
        advance(&run(RunState::Waiting, 2), &Step::Answered),
        (RunState::Fixing, Action::Resume)
    );
    assert_eq!(
        advance(&run(RunState::Ready, 0), &Step::Answered).1,
        Action::Nothing
    );
}

#[test]
fn a_persons_word_resumes_a_run_between_turns_only() {
    for state in [RunState::Waiting, RunState::Ready, RunState::ChecksFailed] {
        assert_eq!(
            advance(&run(state, 0), &Step::PersonSaid),
            (RunState::Working, Action::Resume),
            "{state:?}"
        );
    }
    let mut open = run(RunState::PrOpen, 0);
    open.pr = Some(pull());
    assert_eq!(
        advance(&open, &Step::PersonSaid),
        (RunState::Fixing, Action::Resume)
    );
    for state in [RunState::Working, RunState::Reviewing, RunState::Landed] {
        assert_eq!(
            advance(&run(state, 0), &Step::PersonSaid).1,
            Action::Nothing,
            "{state:?}"
        );
    }
}

/// The runner says where a run's agent is; `messages::hearing` decides how
/// words reach it, for the person and for mail alike.
#[test]
fn a_run_says_where_its_agent_is_and_hearing_decides() {
    use messages::hearing::Turn;
    use runner::model::Phase;
    use runner::person::{between_turns, mid_turn, refusal, turn};
    let ready = run(RunState::Ready, 0);
    assert_eq!(turn(&ready), Turn::Between);
    assert!(between_turns(&ready) && !mid_turn(&ready, Phase::Work));
    let mut resuming = run(RunState::Ready, 0);
    resuming.pending = Some(Action::Resume);
    assert_eq!(turn(&resuming), Turn::Busy, "a turn is already on its way");
    let working = run(RunState::Working, 0);
    assert_eq!(turn(&working), Turn::Mid);
    assert!(mid_turn(&working, Phase::Fix) && !mid_turn(&working, Phase::Review));
    let checking = run(RunState::Checking, 0);
    assert_eq!(turn(&checking), Turn::Busy);
    assert!(!between_turns(&checking) && !mid_turn(&checking, Phase::Work));
    let landed = run(RunState::Landed, 0);
    assert_eq!(turn(&landed), Turn::Ended);
    assert!(refusal(&landed).unwrap().contains("landed"));
    assert_eq!(refusal(&working), None);
}

/// Runs stored by the old review loop and merge queue still load: their
/// states read as today's, and what they had pending is dropped.
#[test]
fn old_stored_runs_in_retired_states_still_load() {
    let mut stored = serde_json::to_value(run(RunState::Working, 0)).unwrap();
    for (old, now) in [
        ("verifying", RunState::Checking),
        ("queued", RunState::Ready),
        ("merging", RunState::Ready),
        ("needs-person", RunState::Stopped),
        ("reviewing", RunState::Reviewing),
        ("fixing", RunState::Fixing),
    ] {
        stored["state"] = serde_json::json!(old);
        let loaded: Run = serde_json::from_value(stored.clone()).unwrap();
        assert_eq!(loaded.state, now, "{old}");
    }
    for (old, now) in [
        (serde_json::json!({ "do": "merge" }), Action::Retired),
        (
            serde_json::json!({ "do": "fix", "round": 2, "why": "x" }),
            Action::Retired,
        ),
        (
            serde_json::json!({ "do": "toPerson", "why": "x" }),
            Action::Retired,
        ),
        (serde_json::json!({ "do": "verify" }), Action::Check),
        (serde_json::json!({ "do": "close" }), Action::Close),
    ] {
        stored["pending"] = old.clone();
        let loaded: Run = serde_json::from_value(stored.clone()).unwrap();
        assert_eq!(loaded.pending, Some(now), "{old}");
    }
    // A run stored before pull requests has none of their fields.
    let map = stored.as_object_mut().unwrap();
    for k in ["pr", "checks", "reviewAsked", "verdict"] {
        map.remove(k);
    }
    let loaded: Run = serde_json::from_value(stored).unwrap();
    assert!(loaded.pr.is_none() && loaded.checks.is_empty() && !loaded.review_asked);
}

#[test]
fn caps_say_which_were_reached_each_under_its_own_key() {
    let used = Usage {
        cost_usd: 2.0,
        turns: 3,
        tokens: 0,
    };
    let caps = Caps {
        max_usd: Some(1.5),
        max_turns: None,
    };
    let spend = reached(used, caps);
    assert_eq!(spend.len(), 1);
    assert_eq!(spend[0].0, "cap-usd");
    assert!(
        spend[0].1.contains("$2.00, past its $1.50"),
        "{}",
        spend[0].1
    );
    let both = Caps {
        max_usd: Some(1.5),
        max_turns: Some(3),
    };
    let keys: Vec<&str> = reached(used, both).iter().map(|(k, _)| *k).collect();
    assert_eq!(keys, ["cap-usd", "cap-turns"]);
    assert_eq!(reached(used, Caps::default()), Vec::new());
}

#[test]
fn each_resumed_round_adds_to_what_the_run_spent() {
    // Claude Code's `--resume` reports what its own process spent, not the
    // conversation's total: a fix round's report replaced the work's, and
    // the run read $0.03 after spending $0.20.
    use runner::model::Usages;
    let mut u = Usages {
        work: Usage {
            cost_usd: 0.17,
            turns: 15,
            tokens: 50_000,
        },
        ..Usages::default()
    };
    u.begin_round();
    u.work = Usage {
        cost_usd: 0.03,
        turns: 4,
        tokens: 53_000,
    };
    let total = u.total();
    assert!((total.cost_usd - 0.20).abs() < 1e-9, "{total:?}");
    assert_eq!(total.turns, 19);
    assert_eq!(total.tokens, 53_000, "the context's size now, not a sum");
}

#[test]
fn a_merge_seen_twice_still_closes_the_task() {
    let mut run = run(RunState::PrOpen, 0);
    take(&mut run, &Step::Merged);
    take(&mut run, &Step::Merged);
    assert_eq!(run.state, RunState::Landed);
    assert_eq!(run.pending, Some(Action::Close));
}
