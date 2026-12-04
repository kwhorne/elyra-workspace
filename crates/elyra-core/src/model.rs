use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use uuid::Uuid;

pub use elyra_agent_types::{
    ApprovalDecision, PermissionMode, ProviderKind, Question, QuestionAnswer, QuestionKind,
    QuestionOption, QuestionRequest,
};

pub type ProjectId = Uuid;
pub type ThreadId = Uuid;
pub type ItemId = Uuid;

pub fn new_id() -> Uuid {
    Uuid::now_v7()
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub name: String,
    pub path: PathBuf,
    pub created_at: DateTime<Utc>,
    #[serde(default)]
    pub pinned: bool,
    /// Emoji shown instead of the folder icon.
    #[serde(default)]
    pub icon: Option<String>,
    /// Accent colour as `#rrggbb`.
    #[serde(default)]
    pub color: Option<String>,
    /// Named group the project belongs to (Spaces).
    #[serde(default)]
    pub space: Option<String>,
    /// Extra instructions given to agents in this project.
    #[serde(default)]
    pub instructions: Option<String>,
    /// Shell command run after a turn that changed files (tests, lint);
    /// failures go back to the agent.
    #[serde(default)]
    pub check_command: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadStatus {
    #[default]
    Idle,
    Running,
    NeedsApproval,
    Failed,
    /// The app quit while a turn was running.
    Interrupted,
}

impl ThreadStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            ThreadStatus::Idle => "idle",
            ThreadStatus::Running => "running",
            ThreadStatus::NeedsApproval => "needs_approval",
            ThreadStatus::Failed => "failed",
            ThreadStatus::Interrupted => "interrupted",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "running" => ThreadStatus::Running,
            "needs_approval" => ThreadStatus::NeedsApproval,
            "failed" => ThreadStatus::Failed,
            "interrupted" => ThreadStatus::Interrupted,
            _ => ThreadStatus::Idle,
        }
    }
}

/// Where a thread does its work: the project checkout, or an isolated
/// managed Git worktree on its own branch.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Environment {
    Local,
    Worktree { path: PathBuf, branch: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Thread {
    pub id: ThreadId,
    pub project_id: ProjectId,
    pub title: String,
    pub provider: ProviderKind,
    pub model: Option<String>,
    /// Effort/thinking level understood by the provider.
    pub effort: Option<String>,
    pub permission_mode: PermissionMode,
    /// Provider-native session id used to resume the conversation.
    pub provider_session_id: Option<String>,
    pub environment: Environment,
    pub status: ThreadStatus,
    pub archived: bool,
    pub pinned: bool,
    /// Marked finished by the user; hidden from the active list.
    pub done: bool,
    /// When the user last looked at the thread.
    pub read_at: Option<DateTime<Utc>>,
    /// When the agent last finished a turn or asked for input.
    pub last_activity_at: Option<DateTime<Utc>>,
    /// Set for side chats: the thread they branched from.
    pub parent_id: Option<ThreadId>,
    /// Autosaved scratchpad.
    pub notes: Option<String>,
    /// Cached AI summary of the thread.
    pub recap: Option<String>,
    /// Transcript items the user pinned.
    pub pinned_items: Vec<ItemId>,
    /// Provider account (named environment from provider settings).
    pub account: Option<String>,
    /// Conversation context to send ahead of the first prompt, for forks
    /// that cannot branch the provider's own session.
    pub fork_context: Option<String>,
    /// Objective the thread keeps working toward across turns.
    pub goal: Option<String>,
    pub goal_status: Option<crate::orchestration::GoalStatus>,
    /// Automatic continuations spent on the goal.
    pub goal_runs: u32,
    /// Reproduce-first debugging mode.
    pub debug_mode: bool,
    /// Spending limit in US dollars: at it, automatic turns (goals) stop.
    pub budget_usd: Option<f64>,
    /// Set on the candidates of a best-of-N run: the same task given to
    /// several agents, each in its own worktree.
    pub race_id: Option<Uuid>,
    /// The Félagi issue the thread works on (`ACM-231`).
    pub felagi_issue: Option<String>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

impl Thread {
    /// The agent produced something the user has not seen yet.
    pub fn is_unread(&self) -> bool {
        self.last_activity_at
            .is_some_and(|activity| self.read_at.is_none_or(|read| activity > read))
    }

    /// The directory the provider, terminal and Git views operate in.
    pub fn working_dir(&self, project: &Project) -> PathBuf {
        match &self.environment {
            Environment::Local => project.path.clone(),
            Environment::Worktree { path, .. } => path.clone(),
        }
    }
}

/// What became of a proposal in the transcript.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProposalOutcome {
    Created,
    Dismissed,
}

/// An environment variable a turn started reading, and the file reading it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvUse {
    pub name: String,
    pub path: String,
}

/// What the user did with files a turn changed outside its approved plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FenceDecision {
    /// Put back as they were before the instruction.
    PutBack,
    /// Kept: they belong to the plan from now on.
    Allowed,
}

/// A rule the code must keep, checked by Elyra after turns without asking a
/// model: kept in the repository as `.elyra/invariants/<name>.json`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Invariant {
    /// What it keeps, in a line.
    pub name: String,
    /// The files it applies to, a glob in the repository (empty: all).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub paths: String,
    /// A regular expression each of those files must match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub require: Option<String>,
    /// A regular expression no line a turn adds to them may match.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forbid: Option<String>,
    /// A shell command that must succeed; it gets the files in
    /// `ELYRA_FILES`, one per line.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// Why it matters, for the agent that breaks it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
}

/// An invariant a turn broke, and where.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokenInvariant {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<usize>,
    /// What was found, for people and the agent.
    pub detail: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
}

/// A small change Elyra made to a line a turn wrote, to see whether the
/// tests notice (the mutation gate).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MutantResult {
    /// Repository-relative.
    pub path: String,
    pub line: usize,
    /// The line as written, trimmed.
    pub code: String,
    /// What was changed: "`>` → `<=`".
    pub change: String,
    /// The checks failed with it (None: not run).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caught: Option<bool>,
}

/// Where the mutation gate stands.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum GateState {
    Running,
    Done,
    Stopped,
    Failed { reason: String },
}

/// One thing another agent found wrong with a plan.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Objection {
    /// What is wrong, in a line.
    pub point: String,
    /// The evidence: files, callers, what breaks.
    #[serde(default)]
    pub why: String,
    /// What to do instead.
    #[serde(default)]
    pub instead: String,
    /// The user's call: take it into the plan (true) or keep the plan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taken: Option<bool>,
}

/// Where cross-examining a plan stands.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ExamState {
    Running,
    /// The objections are in (perhaps none).
    Done,
    /// The examiner gave no answer that could be read.
    Failed {
        reason: String,
    },
    /// The objections taken went back to the planning agent.
    Sent,
}

/// What the user did about an agent that was going round in circles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StuckOutcome {
    /// Stopped, files put back to the turn's checkpoint, tried again.
    StartedOver,
    Stopped,
    /// Left to carry on.
    LetRun,
}

/// Where a proposed rule went.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleOutcome {
    /// Added to the repository's AGENTS.md (or CLAUDE.md).
    File,
    /// Added to the project's instructions in Elyra.
    Instructions,
    Dismissed,
}

/// A file sent with a message, as the copy kept with the thread.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attachment {
    /// What the file was called.
    pub name: String,
    /// Where the copy is.
    pub path: PathBuf,
    /// Its media type, like `image/png` or `application/pdf`.
    pub media_type: String,
    /// Its size in bytes.
    pub size: u64,
}

/// One durable entry in a thread transcript.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ItemContent {
    User {
        text: String,
        /// Working-tree snapshot taken before this message was sent.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        checkpoint: Option<String>,
        /// Files sent with it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        attachments: Vec<Attachment>,
    },
    Assistant {
        text: String,
        /// Set when a subagent produced the text.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_tool_use_id: Option<String>,
    },
    Thinking {
        text: String,
    },
    ToolUse {
        tool_use_id: String,
        name: String,
        input: serde_json::Value,
        /// Set when the call was made by a subagent (Task/Agent tool).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        parent_tool_use_id: Option<String>,
    },
    ToolResult {
        tool_use_id: String,
        content: String,
        is_error: bool,
    },
    Approval {
        request_id: String,
        tool_name: String,
        description: Option<String>,
        input: serde_json::Value,
        decision: Option<ApprovalDecision>,
    },
    Question {
        request: QuestionRequest,
        answer: Option<QuestionAnswer>,
    },
    TurnSummary {
        duration_ms: Option<u64>,
        cost_usd: Option<f64>,
        is_error: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_tokens: Option<u64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        context_window: Option<u64>,
        /// A snapshot of the folder when the turn ended (set once its lines
        /// are recorded), for taking the turn back later.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
    },
    Notice {
        text: String,
        is_error: bool,
    },
    /// The turn worked on errors (from Grove or the app's log), which can be
    /// kept as a regression test.
    ErrorFixed {
        /// What failed, one line each.
        errors: Vec<String>,
        /// What the agent was given about them.
        detail: String,
        /// The folder before the fix (the message's checkpoint).
        before: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        test: Option<KeptTest>,
    },
    /// The turn removed or rewrote lines that were written for other
    /// instructions (from the line record): what they were for, to check
    /// that it still holds.
    Rewrote {
        /// The folder before and after the turn (snapshots).
        before: String,
        after: String,
        instructions: Vec<RewrittenIntent>,
    },
    /// The page in the thread's browser before and after a turn (JPEG files).
    PageSnapshot {
        url: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
        after: String,
    },
    /// An automation the agent proposed; the user creates it (perhaps after
    /// editing) or dismisses it.
    AutomationProposal {
        automation: Box<crate::orchestration::Automation>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<ProposalOutcome>,
    },
    /// A rule the agent learned from the user's correction, for the user to
    /// keep (in AGENTS.md or the project's instructions) or dismiss.
    RuleProposal {
        rule: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        reason: String,
        /// The files it applies to, as a glob (`app/Http/Controllers/**`),
        /// for projects that keep rules per area (Boost's `.ai/rules`).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        paths: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<RuleOutcome>,
    },
    /// A pull request the thread reviewed changed: new commits since the
    /// review, or a review asked for again.
    PrUpdate {
        /// `owner/name`.
        repo: String,
        number: u64,
        title: String,
        url: String,
        /// Commits pushed since the reviewed one.
        commits: usize,
        /// A review is asked for again.
        requested: bool,
        /// The reviewed commit and the new head.
        from: String,
        to: String,
        /// The user acted on it (reviewed the changes or stopped following).
        #[serde(default)]
        handled: bool,
    },
    /// An instruction taken back: its turn's changes undone, later work kept.
    Undo {
        /// The user message it was.
        item: ItemId,
        instruction: String,
        /// Files put back as they were before it.
        reverted: Vec<String>,
        /// Files changed since in ways that don't merge: left as they are.
        kept: Vec<String>,
        /// Snapshots just before and after the undo, to put it back.
        before_undo: String,
        after_undo: String,
        #[serde(default)]
        put_back: bool,
    },
    /// What made the checks fail: the instruction whose turn turned them
    /// from green to red, found by running them against earlier states.
    Bisect {
        command: String,
        verdict: BisectVerdict,
    },
    /// A saved browser journey, replayed (after a turn, or on request).
    Journey {
        name: String,
        passed: bool,
        /// Steps that ran before it stopped (all of them when it passed).
        steps_run: usize,
        total_steps: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        failure: Option<String>,
        duration_ms: u64,
        /// Layout problems the page didn't have before (see `journeys`).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        layout: Vec<LayoutProblem>,
        /// The first replay with the layout guard: how the page looks was
        /// saved, with this many problems already there.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        layout_saved: Option<usize>,
        /// The user accepted the new layout (and query counts) as it is.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        layout_accepted: bool,
        /// Steps whose database queries jumped (from Grove).
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        queries: Vec<QueryJump>,
    },
    /// The agent went round in circles during a turn (the thrash guard): the
    /// same call failing the same way, or call after call failing.
    Stuck {
        reason: String,
        /// The end of the last failure's output.
        detail: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<StuckOutcome>,
    },
    /// The project's invariants (`.elyra/invariants`) that applied to what a
    /// turn changed, and those it broke.
    Invariants {
        checked: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        broken: Vec<BrokenInvariant>,
    },
    /// An invariant the agent proposed, for the user to save as a check or
    /// dismiss; with what checking it on the code as it is found.
    InvariantProposal {
        invariant: Invariant,
        /// Where it doesn't hold now (None: not checked yet).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        holds: Option<Vec<BrokenInvariant>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<ProposalOutcome>,
    },
    /// What a turn did to the database of an app Grove runs (tables, columns,
    /// indexes, row counts), and what of it would hurt a database with data.
    SchemaChange {
        database: String,
        changes: Vec<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        warnings: Vec<String>,
        /// The agent was asked to make it safe.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        asked: bool,
    },
    /// Environment variables a turn started reading that the project's example
    /// environment file (`file`, from the top of the repository) doesn't list:
    /// Created when they were added to it.
    MissingEnv {
        file: String,
        uses: Vec<EnvUse>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        outcome: Option<ProposalOutcome>,
    },
    /// Files a turn changed outside the plan the user approved for its
    /// instruction (Settings → Hold turns to the approved plan).
    ScopeFence {
        outside: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        decision: Option<FenceDecision>,
    },
    /// After green checks, the lines the instruction added were changed one
    /// small way at a time and the checks run again: what they didn't catch
    /// isn't guarded by a test.
    MutationGate {
        command: String,
        mutants: Vec<MutantResult>,
        state: GateState,
        /// The agent was asked for tests that catch what got through.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        asked: bool,
    },
    /// Another agent cross-examined a plan before any code was written, in
    /// a read-only side chat.
    CrossExamination {
        /// The plan's approval request.
        request_id: String,
        examiner: ProviderKind,
        /// The side chat it ran in.
        chat: ThreadId,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        objections: Vec<Objection>,
        state: ExamState,
    },
    /// The project's checks, run after a turn that changed files.
    Check {
        command: String,
        passed: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        duration_ms: u64,
        /// The end of the output.
        output: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TranscriptItem {
    pub id: ItemId,
    pub thread_id: ThreadId,
    pub seq: i64,
    pub content: ItemContent,
    pub created_at: DateTime<Utc>,
}

/// A turn that wrote lines: the thread and its user message, and when.
/// A layout problem on a page during a journey step: the page wider than the
/// window, a control outside it, controls covering each other, text cut off.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct LayoutProblem {
    /// Which step (0-based) and what it does.
    pub step: usize,
    pub step_text: String,
    /// `overflow`, `offscreen`, `overlap` or `clipped`.
    pub kind: String,
    /// What it is about, for people.
    pub element: String,
    pub detail: String,
    /// The same between runs, for comparing.
    pub key: String,
    /// Found with the page at a phone's width.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub phone: bool,
}

/// A journey step that made many more database queries than before (an N+1
/// query, typically): the counts, and the query repeated most.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryJump {
    pub step: usize,
    pub step_text: String,
    pub before: usize,
    pub after: usize,
    /// The query repeated most, with literals as `?`, and how often.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repeated: Option<String>,
    #[serde(default)]
    pub times: usize,
}

/// Where keeping an error as a test stands.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum KeptTest {
    /// The agent is writing the test.
    Writing,
    /// Running it with and without the fix.
    Checking,
    /// It passes with the fix and fails without it.
    Guards { files: Vec<String> },
    /// It passes without the fix too: it doesn't catch the error.
    PassesWithoutFix { files: Vec<String> },
    /// It fails with the fix as well.
    FailsWithFix { files: Vec<String>, output: String },
    /// It couldn't be run against the code from before the fix.
    NotVerified { reason: String },
}

/// An earlier instruction whose lines a later turn removed or rewrote.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RewrittenIntent {
    pub thread: ThreadId,
    pub item: ItemId,
    /// Its message's first line.
    pub instruction: String,
    pub title: String,
    pub agent: String,
    pub files: Vec<String>,
    /// A few of the lines as they were.
    pub lines: Vec<String>,
    /// How many of its lines went.
    pub count: usize,
    /// The chat that asked its author, once asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<ThreadId>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LineOrigin {
    pub thread: ThreadId,
    pub item: ItemId,
    pub at: DateTime<Utc>,
    /// How many of the matched lines it wrote.
    pub lines: usize,
}

/// What looking for the change that broke the checks found.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BisectVerdict {
    /// The checks passed before this turn and failed after it.
    Found {
        thread: ThreadId,
        item: ItemId,
        instruction: String,
        thread_title: String,
        agent: String,
        at: DateTime<Utc>,
        /// The end of the failing output.
        output: String,
        runs: usize,
    },
    /// They already failed before the oldest turn looked at.
    AlreadyFailing {
        since: DateTime<Utc>,
        runs: usize,
    },
    /// They pass in a clean copy of the latest state: the failure depends on
    /// something outside the repository.
    Passes {
        runs: usize,
    },
    /// Too few turns in this folder to compare.
    NoHistory,
    Failed {
        error: String,
    },
}

/// A line's content, for finding where it came from: whitespace around it
/// doesn't count, and lines with fewer than four visible characters (braces,
/// blank lines) aren't tracked, as they would match everywhere.
pub fn line_hash(text: &str) -> Option<i64> {
    let text = text.trim();
    if text.chars().filter(|c| !c.is_whitespace()).count() < 4 {
        return None;
    }
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    Some(hash as i64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_without_attachments_reads_and_writes_as_before() {
        let old: ItemContent = serde_json::from_str(r#"{"kind":"user","text":"hi"}"#).unwrap();
        assert_eq!(
            old,
            ItemContent::User {
                text: "hi".into(),
                checkpoint: None,
                attachments: Vec::new(),
            }
        );
        assert_eq!(
            serde_json::to_string(&old).unwrap(),
            r#"{"kind":"user","text":"hi"}"#
        );
        let with = ItemContent::User {
            text: "see".into(),
            checkpoint: None,
            attachments: vec![Attachment {
                name: "faktura.pdf".into(),
                path: "/tmp/faktura.pdf".into(),
                media_type: "application/pdf".into(),
                size: 1234,
            }],
        };
        let back: ItemContent =
            serde_json::from_str(&serde_json::to_string(&with).unwrap()).unwrap();
        assert_eq!(back, with);
    }
}
