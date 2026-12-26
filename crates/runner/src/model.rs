//! A run, where it is, and the rules that move it on. Pure: the pipeline
//! asks [`advance`] what a finished step means and does what it says.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::security::SecurityReview;
use crate::worktree::Worktree;

/// Where a run is.
///
/// working → checking (the project's checks) → `browsing` when the project
/// has a `preview` → on a pass, `pr-open` (or
/// `ready` when no pull request could be opened); on a failure,
/// `checks-failed`, until the agent is sent back or a person takes it. An
/// optional review sits between checking and opening. GitHub merges; the
/// watch moves the run to `landed` or `closed`. Older states load as
/// today's: `verifying` as `checking`, `queued` and `merging` as `ready`,
/// `needs-person` as `stopped`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum RunState {
    /// Its worktree and terminal are being set up.
    Starting,
    /// The agent is working on the task.
    Working,
    /// The agent is resumed to fix something: it was sent back, or its pull
    /// request had feedback.
    Fixing,
    /// The agent asked its person something and ended its turn; it goes on,
    /// resumed with the answer, once every question in `asked` is answered.
    Waiting,
    /// The project's checks (`verifySteps`) are running in the worktree.
    #[serde(alias = "verifying")]
    Checking,
    /// The checks passed and the project has a `preview`: it runs, the agent
    /// writes browser steps for its visible change, and the core runs them.
    /// A failed step fails the checks.
    Browsing,
    /// The checks failed. The Overseer sends the agent back
    /// (`run.sendBack`) or brings it to its person; nothing happens alone.
    ChecksFailed,
    /// A review of the diff is running: the security pass (on by default)
    /// or an optional review, or one after the other. What they find goes
    /// in the pull request's description; neither blocks.
    Reviewing,
    /// Checks passed but no pull request is open: the project has no GitHub
    /// connection, or opening one failed (`reason` says which).
    #[serde(alias = "queued", alias = "merging")]
    Ready,
    /// Its pull request is open; the core watches it.
    PrOpen,
    /// Merged; the task is closed.
    Landed,
    /// Its pull request closed without merging; the task is ready again.
    Closed,
    /// The agent failed, or a step could not run.
    Failed,
    /// The core restarted and could not resume its agent's session. Its
    /// worktree and its task are kept: `run.retry` resumes it.
    Interrupted,
    /// Stopped by a person.
    #[serde(alias = "needs-person")]
    Stopped,
}

impl RunState {
    /// Whether nothing more happens to the run on its own.
    pub fn is_over(self) -> bool {
        matches!(
            self,
            RunState::Landed | RunState::Failed | RunState::Stopped | RunState::Closed
        )
    }

    /// Whether the run rests: no agent works in it and nothing waits on its
    /// person, so ending it loses nothing.
    pub fn is_resting(self) -> bool {
        matches!(
            self,
            RunState::Ready | RunState::ChecksFailed | RunState::PrOpen
        )
    }
}

/// Which agent session the run's terminal holds now.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    /// The agent doing the task (round 0).
    Work,
    /// A separate agent reviewing the diff, read-only.
    Review,
    /// A separate agent reading the diff for what an attacker could use,
    /// read-only (`security`).
    Security,
    /// The same agent, resumed to fix what it was sent back for or what
    /// its pull request's reviewers said (rounds 1 and up).
    Fix,
    /// The same agent, resumed with its person's answers to what it asked.
    Answer,
    /// The same agent, resumed to write browser steps against its preview.
    Browse,
}

impl Phase {
    /// Whether a reviewer, not the run's agent, holds the session: it is
    /// read-only, asks no one, and is its own conversation.
    pub fn is_review(self) -> bool {
        matches!(self, Phase::Review | Phase::Security)
    }
}

/// How an agent CLI is driven.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "kebab-case")]
pub enum Adapter {
    /// `claude -p` with stream-json in and out.
    Claude,
    /// `codex app-server`, JSON-RPC over stdio.
    Codex,
    /// "Run this prompt and exit": no gates, no cost, no resume.
    OneShot,
}

/// Who answers a tool call that needs permission.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum Mode {
    /// The agent's own judgement allows routine calls (Claude Code's auto
    /// mode, Codex's `on-request`); what it escalates goes to a person.
    Auto,
    /// Every call the agent asks about goes to a person.
    Manual,
    /// Edits in the worktree are allowed; other asks go to a person.
    AcceptEdits,
    /// Nothing is asked, except what the floor holds (force-push, publish).
    BypassPermissions,
}

impl Mode {
    /// Whether this mode can need a person to answer a gate.
    pub fn needs_gates(self) -> bool {
        self != Mode::BypassPermissions
    }

    /// The word Claude Code's `--permission-mode` takes.
    pub fn claude_word(self) -> &'static str {
        match self {
            Mode::Auto => "auto",
            Mode::Manual => "manual",
            Mode::AcceptEdits => "acceptEdits",
            Mode::BypassPermissions => "bypassPermissions",
        }
    }
}

/// Spend and turn warnings for one run, across all its rounds. Reaching
/// one posts a notice on the task once; the run keeps going.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Caps {
    pub max_usd: Option<f64>,
    pub max_turns: Option<u32>,
}

/// A run: one task's attempt, from dispatch to landing.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Run {
    /// Stable id, such as `r-3f9a1c2b`. It holds the task's claim.
    pub id: String,
    pub project: String,
    pub task: String,
    /// The agent's name: `claude`, `codex`, or a one-shot preset.
    pub agent: String,
    pub adapter: Adapter,
    pub mode: Mode,
    pub worktree: Worktree,
    pub state: RunState,
    /// The agent session the run's terminal holds now, while one runs.
    pub phase: Option<Phase>,
    /// 0 for the first attempt, then one per fix round.
    pub round: u32,
    /// The session (terminal) of the current phase.
    pub session: Option<String>,
    /// The agent's own session or thread id, to resume it.
    pub agent_session: Option<String>,
    /// Spend so far, in dollars, as the agent reported it.
    pub cost_usd: f64,
    pub turns: u32,
    pub tokens: u64,
    pub caps: Caps,
    /// The files the run is expected to write: the task's declared files,
    /// plus every file it has written since that they did not cover.
    /// Advisory: they show other tasks where merges may conflict.
    pub writes: Vec<String>,
    /// Why the run stopped, failed, went to a person or is waiting.
    pub reason: Option<String>,
    /// For a run whose agent failed: how, as far as what it said shows,
    /// such as `usage-limit` with when it resets. Cleared by `run.retry`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<crate::limit::Failure>,
    /// While `waiting`: the blocking questions (their message ids) it asked
    /// and waits on.
    #[serde(default)]
    pub asked: Vec<String>,
    /// While its agent runs: the questions (message ids) it asked a person
    /// and waits on mid-turn, such as a tool approval.
    #[serde(default)]
    pub waiting_on: Vec<String>,
    /// Tools a person approved for the rest of the run.
    pub approved_tools: Vec<String>,
    /// The landed commit, once landed.
    pub landed: Option<String>,
    /// The base it landed on: the commit its rebased commits sit on, so
    /// its changes can be shown once its worktree is gone.
    #[serde(default)]
    pub landed_base: Option<String>,
    /// What the pipeline has yet to do for it; kept so a restart picks it up.
    pub pending: Option<Action>,
    /// For a merge here (`landing.local`): the commit `run.merge` was asked
    /// to land, pinned when asked; that commit merges, whatever the branch
    /// holds by then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merging: Option<String>,
    /// Its pull request, once opened.
    #[serde(default)]
    pub pr: Option<Pull>,
    /// What the project's checks found the last time they ran.
    #[serde(default)]
    pub checks: Vec<Check>,
    /// The head whose timed-out checks already ran again: a check that
    /// times out runs once more per head, then counts as timed out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub check_retried: Option<String>,
    /// A person asked for a review (`run.review`); it runs after the next
    /// checks pass, or now when the run is between turns.
    #[serde(default)]
    pub review_asked: bool,
    /// The reviewer's verdict, for the pull request's description.
    #[serde(default)]
    pub verdict: Option<String>,
    /// The last security pass on it: what it found on which commit. High
    /// findings put the run in Needs you; none blocks a merge.
    #[serde(default)]
    pub security: Option<SecurityReview>,
    /// What each agent session reported, behind `costUsd`, `turns` and
    /// `tokens`.
    pub usage: Usages,
    /// The model, for agents that take one.
    pub model: Option<String>,
    /// Extra instructions given when dispatching it.
    #[serde(default)]
    pub context: Option<String>,
    /// Who gave `context`: the person, or the Overseer agent.
    #[serde(default)]
    pub context_from: ContextFrom,
    /// Its preview (`preview` in the project's config), while it runs.
    #[serde(default)]
    pub preview: Option<Preview>,
    /// Screenshots the browser steps saved, newest round only.
    #[serde(default)]
    pub shots: Vec<Shot>,
    pub created_at_ms: i64,
    /// When its agent started, if that waited for the machine to have room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub launched_at_ms: Option<i64>,
    pub updated_at_ms: i64,
    /// The machine the run lives on, in `run.list --everywhere`; absent
    /// when it is this core's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub machine: Option<String>,
    /// Set when its machine could not be reached: the run is shown as it was
    /// last seen, since then. Never a sign that it failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unreachable_since_ms: Option<i64>,
}

impl Run {
    /// Whether something may still happen to the run by itself: it is not
    /// over, or it is but the pipeline has yet to give its task back, close
    /// it or make it ready again (`pending`), or it is tried again when its
    /// usage resets. The `unfinished` column of `runs` says the same.
    pub fn is_unfinished(&self) -> bool {
        !self.state.is_over()
            || self.pending.is_some()
            || self.failure.is_some_and(|f| f.retry_at_ms.is_some())
    }

    /// Whether the core watches its pull request on GitHub.
    pub fn is_watched(&self) -> bool {
        !self.state.is_over() && self.pr.as_ref().is_some_and(|p| p.state == "open")
    }
}

/// Who supplied a run's `context`, so its prompt says whose words they are.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum ContextFrom {
    #[default]
    Person,
    Overseer,
}

/// A run's pull request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Pull {
    pub number: u64,
    pub url: String,
    /// The branch it merges into: the project's base, or a milestone's.
    pub base: String,
    /// `open`, `merged` or `closed`.
    pub state: String,
    /// The commit last pushed to it: what the checks ran on, and the head a
    /// merge is pinned to.
    pub pushed: String,
    /// CI on `pushed`, as GitHub reports it: `pending`, `success` or
    /// `failure`; none until there is any.
    #[serde(default)]
    pub ci: Option<String>,
    /// The commit GitHub merged it as.
    #[serde(default)]
    pub merged_as: Option<String>,
    /// Feedback (review, comment ids) already given to the agent.
    #[serde(default)]
    pub seen: Vec<String>,
    pub opened_at_ms: i64,
    /// When feedback last reached the agent.
    #[serde(default)]
    pub feedback_at_ms: Option<i64>,
    /// Set when a merge was refused because the head moved since it was
    /// looked at: the new head, until it is pushed through the checks again.
    #[serde(default)]
    pub moved_to: Option<String>,
}

/// A run's live preview.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    /// Where it serves.
    pub url: String,
    /// The terminal it runs in.
    pub session: String,
    pub started_at_ms: i64,
    /// The head its checks passed on. The browser turn must leave it.
    #[serde(default)]
    pub head: String,
}

/// One screenshot the browser steps saved.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Shot {
    /// Its file name, the same for its before and after.
    pub name: String,
    /// `after` (the run's head) or `before` (its base).
    pub when: String,
    /// Where the core keeps it.
    pub path: String,
    /// Where it can be seen on GitHub, once pushed there.
    #[serde(default)]
    pub url: Option<String>,
}

/// One check's outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Check {
    pub name: String,
    pub command: String,
    pub ok: bool,
    /// It was stopped by its time limit: it ran out of time, it did not
    /// fail. Absent when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub timed_out: bool,
    /// What a failed check printed: its last lines, and the earlier lines
    /// that name a failure. Empty when it passed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub output: String,
}

/// What one agent session reported using, in total.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    pub cost_usd: f64,
    pub turns: u32,
    /// The context's size at the session's latest model call.
    pub tokens: u64,
}

/// Usage by agent session. The work, fix and answer rounds are one resumed
/// conversation, but each round is a new process that reports only its own
/// spend: a round that ends is folded into `worked`. Every review is its own.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct Usages {
    /// The round running now (or the last one).
    pub work: Usage,
    /// Rounds before it. `tokens` is not summed: it is a context's size.
    #[serde(default)]
    pub worked: Usage,
    /// Reviews that ended.
    pub reviews: Usage,
    /// The review running now.
    pub review: Usage,
}

impl Usages {
    pub fn total(&self) -> Usage {
        Usage {
            cost_usd: self.worked.cost_usd
                + self.work.cost_usd
                + self.reviews.cost_usd
                + self.review.cost_usd,
            turns: self.worked.turns + self.work.turns + self.reviews.turns + self.review.turns,
            tokens: self.work.tokens + self.reviews.tokens + self.review.tokens,
        }
    }

    /// A new work, fix or answer round starts: fold the last into `worked`.
    pub fn begin_round(&mut self) {
        self.worked.cost_usd += self.work.cost_usd;
        self.worked.turns += self.work.turns;
        self.work = Usage {
            cost_usd: 0.0,
            turns: 0,
            tokens: self.work.tokens,
        };
    }

    /// The running review ended: fold it into the finished ones.
    pub fn close_review(&mut self) {
        self.reviews.cost_usd += self.review.cost_usd;
        self.reviews.turns += self.review.turns;
        self.reviews.tokens += self.review.tokens;
        self.review = Usage::default();
    }
}

/// Dollars for a person: two decimals, or up to four below a dollar so a
/// small spend never reads as a round cent ($0.0167, $0.005, $0.25, $1.00).
pub fn usd(x: f64) -> String {
    if x == 0.0 || x.abs() >= 1.0 {
        return format!("${x:.2}");
    }
    let four = format!("{x:.4}");
    let trimmed = four.trim_end_matches('0');
    let decimals = trimmed.split('.').nth(1).map_or(0, str::len);
    if decimals < 2 {
        format!("${x:.2}")
    } else {
        format!("${trimmed}")
    }
}

/// The caps a run's spend has reached, each with a stable key (so its
/// notice is posted once) and what to tell a person. A cap only warns:
/// nothing stops, pauses or fails when one is reached.
pub fn reached(total: Usage, caps: Caps) -> Vec<(&'static str, String)> {
    let mut out = Vec::new();
    if let Some(max) = caps.max_usd
        && total.cost_usd >= max
    {
        out.push((
            "cap-usd",
            format!(
                "has spent {}, past its {} spend warning",
                usd(total.cost_usd),
                usd(max)
            ),
        ));
    }
    if let Some(max) = caps.max_turns
        && total.turns >= max
    {
        out.push((
            "cap-turns",
            format!(
                "has taken {} turns, past its {max}-turn warning",
                total.turns
            ),
        ));
    }
    out
}

/// What finished, for [`advance`].
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// An agent phase ended; `ok` when it finished its turn cleanly.
    AgentDone { ok: bool, reason: Option<String> },
    /// The agent ended its turn cleanly while blocking questions it asked
    /// (their message ids) are unanswered.
    Asked { questions: Vec<String> },
    /// Every question a waiting run asked is answered.
    Answered,
    /// Its person said something to the agent between turns.
    PersonSaid,
    /// It was sent back to fix something (by the Overseer or a person), or
    /// its pull request had feedback.
    SentBack,
    /// A failed run is tried again (`run.retry`): its agent goes on where
    /// it stopped, in the same worktree.
    Retried,
    /// The checks ran; `browse` when the project's preview and browser
    /// steps run first, `security` when the security pass runs next, and
    /// `review` when a review runs (after it, if both).
    Checked {
        ok: bool,
        review: bool,
        security: bool,
        browse: bool,
    },
    /// The security pass ended; its findings are on the run. `review` when
    /// a review runs next.
    SecurityReviewed { review: bool },
    /// The browser steps ran (or the preview did not start). `security` and
    /// `review` as on `Checked`.
    Browsed {
        ok: bool,
        review: bool,
        security: bool,
    },
    /// The agent's turn left nothing new for its open pull request.
    Unchanged,
    /// The review ended; its verdict is on the run.
    Reviewed,
    /// Its pull request is open, opened or updated just now.
    Opened,
    /// No pull request could be opened.
    NotOpened,
    /// Merging into its base here met a conflict; nothing merged.
    Conflicted,
    /// It merged: its pull request on GitHub, or into its base here.
    Merged,
    /// Its pull request closed without merging.
    PrClosed,
}

/// What the pipeline does next.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", tag = "do")]
pub enum Action {
    Nothing,
    /// Start the agent's first turn: held while the machine is busy.
    Launch,
    /// Run the project's checks (`verify` is its old name).
    #[serde(alias = "verify")]
    Check,
    Review,
    /// Read the finished review's verdict.
    Judge,
    /// Start the security pass on the run's head.
    Security,
    /// Read the finished security pass's findings.
    JudgeSecurity,
    /// Start the run's preview and resume its agent to write browser steps.
    Preview,
    /// Run the agent's browser steps and keep their screenshots.
    Browse,
    /// Push the branch, and open its pull request or update it.
    Open,
    /// Merge it into its base here, with no GitHub (`landing.local`).
    MergeLocal,
    /// Resume the agent with its person's answers or words.
    Resume,
    /// Resume the agent with what it was sent back to fix.
    Rework,
    /// The run stopped: say why on the task and free its claim.
    Release {
        why: String,
    },
    /// Close the task and remove the worktree.
    Close,
    /// Its pull request closed unmerged: the task is ready again.
    Reopen,
    /// Something the old review loop and merge queue had pending. Nothing
    /// is done for it.
    #[serde(other)]
    Retired,
}

/// Move `run` on once `step` happened to it: its state, and what is pending.
/// A step that comes once a run is over (its merge, seen both by who merged
/// it and by the pull request watcher) leaves what is pending alone, so the
/// close still queued is not lost.
pub fn take(run: &mut Run, step: &Step) {
    let (state, action) = advance(run, step);
    if run.state.is_over() && action == Action::Nothing {
        return;
    }
    run.state = state;
    run.pending = (action != Action::Nothing).then_some(action);
}

/// The next state and action once `step` happened to `run`.
pub fn advance(run: &Run, step: &Step) -> (RunState, Action) {
    use RunState as S;
    // A resumed agent is working on the task until it first finished, and
    // fixing after.
    let resumed = if run.round == 0 && run.pr.is_none() {
        S::Working
    } else {
        S::Fixing
    };
    match (run.state, step) {
        (S::Working | S::Fixing, Step::AgentDone { ok: true, .. }) => (S::Checking, Action::Check),
        // Waiting is not a failure: the agent goes on where it was once
        // answered.
        (S::Working | S::Fixing | S::Browsing, Step::Asked { questions })
            if !questions.is_empty() =>
        {
            (S::Waiting, Action::Nothing)
        }
        (S::Waiting, Step::Answered)
        | (S::Waiting | S::Ready | S::PrOpen | S::ChecksFailed, Step::PersonSaid) => {
            (resumed, Action::Resume)
        }
        (S::ChecksFailed | S::Ready | S::PrOpen, Step::SentBack) => (S::Fixing, Action::Rework),
        (S::Failed | S::Interrupted, Step::Retried) => (resumed, Action::Resume),
        // Failed is over: its task is given back, so a new run can take it.
        (S::Browsing, Step::AgentDone { ok: true, .. }) => (S::Browsing, Action::Browse),
        (
            S::Working | S::Fixing | S::Reviewing | S::Browsing,
            Step::AgentDone { ok: false, reason },
        ) => {
            let why = match reason {
                Some(r) => format!("the agent failed: {r}"),
                None => "the agent failed".to_owned(),
            };
            (S::Failed, Action::Release { why })
        }
        (S::Checking, Step::Checked { ok: false, .. })
        | (S::Browsing, Step::Browsed { ok: false, .. })
        | (S::Ready, Step::Conflicted) => (S::ChecksFailed, Action::Nothing),
        (
            S::Checking,
            Step::Checked {
                ok: true,
                browse: true,
                ..
            },
        ) => (S::Browsing, Action::Preview),
        (
            S::Checking,
            Step::Checked {
                ok: true,
                security: true,
                ..
            },
        )
        | (
            S::Browsing,
            Step::Browsed {
                ok: true,
                security: true,
                ..
            },
        ) => (S::Reviewing, Action::Security),
        (
            S::Checking,
            Step::Checked {
                ok: true,
                review: true,
                ..
            },
        )
        | (
            S::Browsing,
            Step::Browsed {
                ok: true,
                review: true,
                ..
            },
        )
        | (S::Reviewing, Step::SecurityReviewed { review: true }) => (S::Reviewing, Action::Review),
        (S::Checking, Step::Checked { ok: true, .. })
        | (S::Browsing, Step::Browsed { ok: true, .. })
        | (S::Reviewing, Step::Reviewed | Step::SecurityReviewed { review: false }) => {
            (run.state, Action::Open)
        }
        (S::Checking, Step::Unchanged) => (S::PrOpen, Action::Nothing),
        (S::Checking | S::Browsing | S::Reviewing | S::Ready | S::PrOpen, Step::Opened) => {
            (S::PrOpen, Action::Nothing)
        }
        (S::Checking | S::Browsing | S::Reviewing | S::Ready | S::PrOpen, Step::NotOpened) => {
            (S::Ready, Action::Nothing)
        }
        (state, Step::Merged) if !state.is_over() => (S::Landed, Action::Close),
        (state, Step::PrClosed) if !state.is_over() => (S::Closed, Action::Reopen),
        (state, _) => (state, Action::Nothing),
    }
}

#[cfg(test)]
mod usd_tests {
    use super::usd;

    #[test]
    fn small_spends_read_as_themselves() {
        assert_eq!(usd(0.016_652), "$0.0167");
        assert_eq!(usd(0.005), "$0.005");
        assert_eq!(usd(0.25), "$0.25");
        assert_eq!(usd(0.1), "$0.10");
        assert_eq!(usd(1.0), "$1.00");
        assert_eq!(usd(0.0), "$0.00");
    }
}
