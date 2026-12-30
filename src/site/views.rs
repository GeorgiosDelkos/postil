//! Request bodies and serialized JSON response views for [`super::Site`].

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::highlight::HighlightedLines;
use crate::layout::Layout;
use crate::memory::{self, BackendInfo};
use crate::models::ModelReport;
use crate::notes::NewNote;
use crate::settings::{AgentSlot, CustomAgent, RawSettings, Settings};
use crate::usage::ledger::{AgentActivity, Range, Scope, Totals};
use crate::usage::quota::QuotaReport;

/// The reply to `/api/repo` when a project is open; `null` when none is.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct RepoInfo<'a> {
    pub(super) name: String,
    pub(super) root: String,
    pub(super) branch: String,
    pub(super) files: Vec<String>,
    pub(super) bench: Option<&'a str>,
    pub(super) warning: Option<String>,
    /// The repository's name in team memory ([`Repo::memory_name`]); `None` without an
    /// `origin` remote, when the Remember dialog offers only the whole team's memory.
    pub(super) memory_repo: Option<String>,
    /// Set for a repository with no remote, which the page offers to put on GitHub.
    pub(super) local_only: Option<LocalOnly>,
    /// Per-file git status codes (`"M"`, `"A"`, `"D"`, `"R"`, `"?"`) in the working tree.
    pub(super) file_status: std::collections::HashMap<String, String>,
}

/// A project that is on this machine only ([`Repo::has_no_remote`]).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct LocalOnly {
    /// The commit checked out, to push; `None` before the first one.
    pub(super) head: Option<String>,
}

/// The body of `POST /api/open-editor`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OpenEditorBody {
    pub(super) path: String,
    #[serde(default)]
    pub(super) line: Option<u64>,
}

/// The body of `POST /api/highlight`: a fenced code block of an agent's reply.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HighlightBody {
    /// What its fence calls the language (`rust`, `ts`).
    pub(super) language: String,
    pub(super) text: String,
}

/// The body of `POST /api/highlight/batch`: multiple fenced code blocks colored in one round trip.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct HighlightBatchBody {
    pub(super) blocks: Vec<HighlightBody>,
}

/// Maximum blocks accepted in one `POST /api/highlight/batch` request.
pub(super) const MAX_HIGHLIGHT_BATCH: usize = 64;

/// The reply to `POST /api/highlight`.
#[derive(Debug, Serialize)]
pub(super) struct HighlightView<'a> {
    pub(super) lines: HighlightedLines<'a>,
}

/// An entry of the reply to `/api/recent`.
#[derive(Debug, Serialize)]
pub(super) struct RecentProject {
    pub(super) path: String,
    pub(super) name: String,
    /// Whether the folder is still there; a moved or deleted one is listed, greyed out.
    pub(super) exists: bool,
}

/// The reply to `/api/settings`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SettingsView<'a> {
    pub(super) settings: &'a Settings,
    /// True when `agentMemory` is unset (`TeamMemory::Auto`) on disk so the UI can preserve
    /// `Auto` on unrelated saves while still displaying the resolved boolean switch state.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub(super) agent_memory_auto: bool,
    /// Why the settings file is not in use; saving is refused while this is set.
    pub(super) problem: Option<String>,
    /// The file's revision, which a save names (`settings::save`).
    pub(super) revision: String,
    /// The settings file, for the dialog to name; `None` without a home directory.
    pub(super) file: Option<String>,
    /// Whether there is a configuration directory but no settings file in it yet, so the
    /// startup wizard opens on first launch.
    pub(super) first_run: bool,
    /// The repositories the Hub watches, where Autopilot works: each may have a check command.
    pub(super) repositories: Vec<String>,
    /// Every agent, built-in ones first; `None` while the agent scan runs.
    pub(super) agents: Option<Vec<AgentView<'a>>>,
    /// Team memory: whether hippius-mem is installed and set up.
    pub(super) memory: MemoryView,
    /// External tools found on the search path; `None` while the agent scan runs.
    pub(super) tools: Option<ToolsView>,
    /// The smallest and largest code font size.
    pub(super) font_sizes: [u8; 2],
    pub(super) tab_widths: [u8; 3],
}

/// Team memory as the settings dialog shows it.
#[derive(Debug, Serialize)]
pub(super) struct MemoryView {
    /// Whether a check or a set up runs, so the page asks again shortly. A check that another
    /// project's opening started counts too, though the state stays the last one's meanwhile.
    pub(super) pending: bool,
    /// `None` while a check runs.
    pub(super) state: Option<MemoryStateView>,
    /// The last set up; `None` before the first.
    pub(super) setup: Option<memory::Setup>,
    /// Detected storage backend (`local` trial vault vs paid remote `s3` bucket).
    pub(super) backend: BackendInfo,
}

/// [`memory::State`] with its path as text.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub(super) enum MemoryStateView {
    Missing,
    Unconfigured {
        path: String,
        problem: Option<String>,
    },
    Ready {
        path: String,
    },
}

impl From<memory::Status> for MemoryView {
    fn from(status: memory::Status) -> Self {
        let text = |path: &Path| path.to_string_lossy().into_owned();
        let state = status.state.map(|state| match state {
            memory::State::Missing => MemoryStateView::Missing,
            memory::State::Unconfigured { path, problem } => MemoryStateView::Unconfigured {
                path: text(&path),
                problem,
            },
            memory::State::Ready { path } => MemoryStateView::Ready { path: text(&path) },
        });
        Self {
            pending: status.checking || status.setup == Some(memory::Setup::Running),
            state,
            setup: status.setup,
            backend: status.backend,
        }
    }
}

/// External tools found on the search path, for the startup wizard's readiness check.
#[derive(Debug, Serialize)]
pub(super) struct ToolsView {
    pub(super) git: Option<String>,
    pub(super) npx: Option<String>,
    pub(super) gh: Option<String>,
}

/// The body of `PUT /api/settings`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SaveSettings {
    /// The revision of the settings file the change started from.
    pub(super) revision: String,
    pub(super) settings: RawSettings,
}

/// The body of `POST /api/settings/reset`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ResetSettings {
    /// The revision of the settings file the engineer chose to reset.
    pub(super) revision: String,
}

/// The body of `POST /api/agents/models`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ModelsRequest {
    /// The agents whose models the page shows, by name.
    pub(super) agents: Vec<String>,
    /// The page's custom agents, saved or not: the wizard saves only when it finishes. A
    /// name found here is probed with this command, before the saved settings' one.
    #[serde(default)]
    pub(super) custom_agents: Vec<CustomAgent>,
    /// The models whose effort levels the page shows, by their agent's name: those in use or
    /// being picked, as each is asked of the agent. An empty id is the agent's own default.
    #[serde(default)]
    pub(super) effort_of: BTreeMap<String, Vec<String>>,
}

/// The reply to `POST /api/agents/models`.
#[derive(Debug, Serialize)]
pub(super) struct ModelsView {
    /// Whether an agent is being asked, so a report is missing or may change: the page asks
    /// again shortly.
    pub(super) loading: bool,
    /// Each asked-for agent's report, by name.
    pub(super) models: BTreeMap<String, ModelReport>,
}

/// An agent as the settings dialog lists it.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AgentView<'a> {
    pub(super) name: &'a str,
    pub(super) command: &'a str,
    pub(super) built_in: bool,
    /// Where the agent's program is; `None` when it is not installed.
    pub(super) found: Option<String>,
    /// The adapter Postil keeps for it ([`crate::adapters`]); `None` for an agent without one.
    pub(super) adapter: Option<crate::adapters::Status>,
}

/// The reply to `GET /api/usage` and `POST /api/usage/refresh`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UsageView {
    pub(super) scope: Scope,
    pub(super) has_project: bool,
    pub(super) project_name: Option<String>,
    pub(super) range: Range,
    pub(super) scanning: bool,
    pub(super) polling: bool,
    pub(super) ledger_file: Option<String>,
    pub(super) summary: Totals,
    /// Installed built-in agents, installed/used custom agents, and any other agent with
    /// recorded usage in the selected window; `None` while the agent scan runs.
    pub(super) agents: Option<Vec<UsageAgentView>>,
}

/// One agent's live quota and filtered Postil activity in [`UsageView`].
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UsageAgentView {
    pub(super) name: String,
    pub(super) built_in: bool,
    pub(super) found: Option<String>,
    pub(super) enabled: bool,
    pub(super) quota: QuotaReport,
    pub(super) activity: AgentActivity,
}

/// The reply to `GET /api/layout`.
#[derive(Debug, Serialize)]
pub(super) struct LayoutView {
    #[serde(flatten)]
    pub(super) layout: Layout,
    /// The widths a double-click on a divider resets to.
    pub(super) defaults: Layout,
    pub(super) limits: LayoutLimits,
}

/// The smallest and largest width of each resizable pane, in CSS px.
#[derive(Debug, Serialize)]
pub(super) struct LayoutLimits {
    pub(super) sidebar: [u32; 2],
    pub(super) tray: [u32; 2],
    pub(super) map: [u32; 2],
}

/// The body of `POST /api/run`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SendRun {
    /// The agent's name; the settings' agent when absent.
    pub(super) agent: Option<String>,
    /// The ids of the notes to send, in order.
    pub(super) notes: Vec<String>,
}

/// The body of `POST /api/run/permission`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AnswerPermission {
    /// The run that asks, `R3`.
    pub(super) run: String,
    /// The request's number, as the run's log gives it (the agent's, counting on across the
    /// turns of a kept agent).
    pub(super) request: usize,
    /// The id of the option chosen, one the agent offered.
    pub(super) option: String,
}

/// The body of `POST /api/run/cancel`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CancelRun {
    /// The run to stop, `R3`.
    pub(super) run: String,
}

/// The body of `POST /api/run/review`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReviewRun {
    /// The run to review, `R3`.
    pub(super) of: String,
    /// The reviewers for this review, in order, each an enabled agent and its model: the
    /// engineer's pick in the run's dialog. Missing, the settings' reviewers review.
    #[serde(default)]
    pub(super) reviewers: Option<Vec<AgentSlot>>,
}

/// The body of `PATCH /api/notes?id=N1`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EditNote {
    /// The note's new text.
    pub(super) body: String,
}

/// The body of `POST /api/memory/draft`: the note a memory is drafted from.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DraftRequest {
    pub(super) note: String,
}

/// The reply to `POST /api/memory/draft`. `fallback` is the note's text, which the dialog opens
/// with when no draft comes.
#[derive(Debug, Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub(super) enum DraftReply {
    /// No draft run: the note was never sent, or its thread ended or has no worktree record.
    Fallback { body: String },
    /// The draft run started; its view's `draft` holds the draft once it is over.
    Run { run: String, fallback: String },
}

/// The body of `POST /api/run/follow`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct FollowRun {
    /// The run to follow up, the latest of its thread: `R3`.
    pub(super) of: String,
    /// What the engineer asks.
    pub(super) text: String,
}

/// The body of `POST /api/thread/apply`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct ApplyThreadBody {
    pub(super) thread: String,
    #[serde(default)]
    pub(super) three_way: bool,
    /// As [`ThreadBody::seen`].
    pub(super) seen: Option<Vec<String>>,
}

/// The body of the `POST` routes under `/api/thread`: `apply`, `discard`, `pr/state`,
/// `pr/push`, `pr/ready`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ThreadBody {
    /// The thread, by its first run: `R3`.
    pub(super) thread: String,
    /// For `discard`: what the page told the engineer is only in the thread's worktree, which
    /// they end all the same ([`crate::run::Runner::tell_only_here`]).
    pub(super) seen: Option<Vec<String>>,
}

/// The body of `POST /api/thread/pr`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OpenThreadPrBody {
    pub(super) thread: String,
    /// What the page showed of it, the only thing it may be opened with.
    pub(super) read: Option<crate::run::PullText>,
}

/// The body of `POST /api/thread/pr/merge`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct MergeThreadPrBody {
    pub(super) thread: String,
    #[serde(default)]
    pub(super) method: crate::github::MergeMethod,
    #[serde(default)]
    pub(super) cleanup: bool,
}

/// The body of `POST /api/thread/fix-ci` and of `POST /api/thread/resolve-conflicts`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct FixThreadCiBody {
    pub(super) thread: String,
    pub(super) latest_run: String,
}

/// The body of `POST /api/thread/address-comments`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct AddressPrCommentsBody {
    pub(super) latest_run: String,
    pub(super) comments: Vec<crate::github::GhPrComment>,
}

/// The body of `POST /api/run/question`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AnswerQuestion {
    /// The run that asks, `R3`.
    pub(super) run: String,
    /// The question's number, as the run's log gives it.
    pub(super) request: usize,
    /// The form's values by field, or `null` to skip the question.
    pub(super) content: Option<serde_json::Map<String, serde_json::Value>>,
}

/// The reply to `/api/run/preview`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PreviewView {
    /// The prompt's text, exactly as the agent will receive it.
    pub(super) prompt: String,
    /// The files linked after the text, relative to the repository root. A folder note's
    /// folder is not among them (`notes::Prompt::files`).
    pub(super) files: Vec<String>,
    #[serde(flatten)]
    pub(super) uncommitted: UncommittedView,
}

/// The reply to `/api/run/uncommitted`, and part of `/api/run/preview`'s.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UncommittedView {
    /// How many changes the engineer's working tree has since the last commit, as `git status`
    /// lists them, which the thread, started from that commit, does not see (docs/design.md,
    /// "Threads"); `None` when the status could not be read, which the page says.
    pub(super) uncommitted: Option<usize>,
    /// The files asked about among them (the linked files of a preview, the file of an ask):
    /// their notes' lines may not match the agent's copy.
    pub(super) uncommitted_noted: Vec<String>,
    /// Why `git status` failed, when `uncommitted` is `None`.
    pub(super) uncommitted_error: Option<String>,
}

/// The body of `POST /api/run/ask`.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct AskRun {
    /// The question, a new note as `POST /api/notes` takes one.
    pub(super) note: NewNote,
}

/// The body of `POST /api/memory/join`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct JoinBundleBody {
    pub(super) bundle: String,
}

/// The body of `POST /api/open` and `POST /api/init`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct FolderRequest {
    pub(super) path: PathBuf,
    /// Whether to stop a run under way in another project; refused (409) without it. The
    /// page sends it once the engineer agreed.
    #[serde(default)]
    pub(super) stop: bool,
    /// Whether to keep a busy previous project alive in the background instead of stopping it.
    #[serde(default)]
    pub(super) keep_background: bool,
}

/// What opening another project does while the open one has a run under way.
#[derive(Debug, Clone, Copy)]
pub(super) enum LiveRun {
    /// Refuses to open it, so the page can ask first.
    Refuse,
    /// Stops the run.
    Stop,
    /// Keeps the previous project alive in `Site::background_projects`.
    KeepBackground,
}

/// The reply to `POST /api/analysis/check` ([`Site::check_analysis`]), as `{"state": ...}`.
#[derive(Debug, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub(super) enum CheckView {
    /// `checked` is `HEAD`, or another window started the update for it.
    Same,
    /// `checked` moved to `HEAD` with no run.
    Untouched,
    /// `checked` is gone, or no ancestor of `HEAD`: the pane offers Update.
    Diverged,
    /// The forced update `run` started at the commit whose short id is `commit`.
    Updated { run: String, commit: String },
    /// The update could not start, for `reason`; the next check tries again.
    Blocked { reason: String },
}

/// The reply to `/api/file`.
#[derive(Debug, Serialize)]
pub(super) struct FileView<'a> {
    pub(super) path: &'a str,
    /// Whether the file's language has definitions to jump to.
    pub(super) definitions: bool,
    pub(super) lines: HighlightedLines<'a>,
}
