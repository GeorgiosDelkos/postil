//! The plumbing of the page's API: the page's own files, the replies and the status an error
//! is answered with, and reading a request's query and body. Nothing here knows a route:
//! `site.rs` and the `*_routes.rs` files have them.

use std::borrow::Cow;

use serde::Serialize;
use serde::de::DeserializeOwned;
use wry::http::header::{
    CACHE_CONTROL, CONTENT_SECURITY_POLICY, CONTENT_TYPE, HeaderValue, X_CONTENT_TYPE_OPTIONS,
};
use wry::http::{Method, Request, Response, StatusCode};

use crate::error::{Error, Result, error_chain};

/// A file of the page, served at its path under `ui/` with the content type `kind`.
macro_rules! page_file {
    ($path:literal, $kind:literal) => {
        ($path, $kind, include_bytes!(concat!("../../ui", $path)))
    };
}

/// The page's files, served at these paths with these types: compiled into the binary as
/// they are, so the app needs no files beside it. A module the page imports must be listed
/// here (`every_page_module_is_served` checks).
pub(super) const PAGE: &[(&str, &str, &[u8])] = &[
    ("/", "text/html", include_bytes!("../../ui/index.html")),
    page_file!("/app.css", "text/css"),
    page_file!("/styles/dialogs.css", "text/css"),
    page_file!("/styles/runs.css", "text/css"),
    page_file!("/styles/changes.css", "text/css"),
    page_file!("/styles/map.css", "text/css"),
    page_file!("/styles/hub.css", "text/css"),
    page_file!("/styles/timeline.css", "text/css"),
    page_file!("/styles/cockpit.css", "text/css"),
    page_file!("/styles/work.css", "text/css"),
    page_file!("/styles/plan.css", "text/css"),
    page_file!("/styles/reduced-motion.css", "text/css"),
    page_file!("/app.js", "text/javascript"),
    page_file!("/app-mru.js", "text/javascript"),
    page_file!("/update.js", "text/javascript"),
    page_file!("/update-dialog.js", "text/javascript"),
    page_file!("/fuzzy.js", "text/javascript"),
    page_file!("/tree.js", "text/javascript"),
    page_file!("/definitions.js", "text/javascript"),
    page_file!("/definitions-dialog.js", "text/javascript"),
    page_file!("/dictation.js", "text/javascript"),
    page_file!("/voice.js", "text/javascript"),
    page_file!("/voice-commands.js", "text/javascript"),
    page_file!("/hold-to-talk.js", "text/javascript"),
    page_file!("/dictation-bridge.js", "text/javascript"),
    page_file!("/page-notes.js", "text/javascript"),
    page_file!("/page-keys.js", "text/javascript"),
    page_file!("/pending-open.js", "text/javascript"),
    page_file!("/storage.js", "text/javascript"),
    page_file!("/kept.js", "text/javascript"),
    page_file!("/workspace.js", "text/javascript"),
    page_file!("/finding-notes.js", "text/javascript"),
    page_file!("/icons.js", "text/javascript"),
    page_file!("/settings.js", "text/javascript"),
    page_file!("/effort.js", "text/javascript"),
    page_file!("/settings-controls.js", "text/javascript"),
    page_file!("/settings-dialog.js", "text/javascript"),
    page_file!("/settings-autopilot.js", "text/javascript"),
    page_file!("/settings-memory.js", "text/javascript"),
    page_file!("/settings-requests.js", "text/javascript"),
    page_file!("/usage.js", "text/javascript"),
    page_file!("/usage-bar.js", "text/javascript"),
    page_file!("/usage-dialog.js", "text/javascript"),
    page_file!("/usage-poll.js", "text/javascript"),
    page_file!("/usage-ring.js", "text/javascript"),
    page_file!("/wizard.js", "text/javascript"),
    page_file!("/wizard-dialog.js", "text/javascript"),
    page_file!("/run.js", "text/javascript"),
    page_file!("/line-diff.js", "text/javascript"),
    page_file!("/run-checks.js", "text/javascript"),
    page_file!("/run-comments.js", "text/javascript"),
    page_file!("/run-fold.js", "text/javascript"),
    page_file!("/run-only-here.js", "text/javascript"),
    page_file!("/run-reply.js", "text/javascript"),
    page_file!("/run-review.js", "text/javascript"),
    page_file!("/run-threads.js", "text/javascript"),
    page_file!("/markdown.js", "text/javascript"),
    page_file!("/markdown-code.js", "text/javascript"),
    page_file!("/markdown-file.js", "text/javascript"),
    page_file!("/markdown-html.js", "text/javascript"),
    page_file!("/markdown-inline.js", "text/javascript"),
    page_file!("/markdown-lines.js", "text/javascript"),
    page_file!("/markdown-links.js", "text/javascript"),
    page_file!("/markdown-stream.js", "text/javascript"),
    page_file!("/markdown-targets.js", "text/javascript"),
    page_file!("/markdown-text.js", "text/javascript"),
    page_file!("/markdown-view.js", "text/javascript"),
    page_file!("/patch.js", "text/javascript"),
    page_file!("/diff-parts.js", "text/javascript"),
    page_file!("/changed-images.js", "text/javascript"),
    page_file!("/changes-view.js", "text/javascript"),
    page_file!("/changes-comments.js", "text/javascript"),
    page_file!("/changes-composer.js", "text/javascript"),
    page_file!("/changes-find.js", "text/javascript"),
    page_file!("/changes-hunks.js", "text/javascript"),
    page_file!("/changes-walkthrough.js", "text/javascript"),
    page_file!("/run-panel.js", "text/javascript"),
    page_file!("/run-store.js", "text/javascript"),
    page_file!("/run-tab.js", "text/javascript"),
    page_file!("/run-dialog.js", "text/javascript"),
    page_file!("/run-dialog-actions.js", "text/javascript"),
    page_file!("/run-dialog-follow.js", "text/javascript"),
    page_file!("/run-dialog-parts.js", "text/javascript"),
    page_file!("/run-dialog-review.js", "text/javascript"),
    page_file!("/run-dialog-steps.js", "text/javascript"),
    page_file!("/panes.js", "text/javascript"),
    page_file!("/status.js", "text/javascript"),
    page_file!("/note-dialog.js", "text/javascript"),
    page_file!("/note-dialog-answer.js", "text/javascript"),
    page_file!("/note-dialog-footer.js", "text/javascript"),
    page_file!("/note-dialog-run.js", "text/javascript"),
    page_file!("/note-editor.js", "text/javascript"),
    page_file!("/note-place.js", "text/javascript"),
    page_file!("/path-note-dialog.js", "text/javascript"),
    page_file!("/question.js", "text/javascript"),
    page_file!("/question-form.js", "text/javascript"),
    page_file!("/dom.js", "text/javascript"),
    page_file!("/second-click.js", "text/javascript"),
    page_file!("/toast.js", "text/javascript"),
    page_file!("/ui-icons.js", "text/javascript"),
    page_file!("/dialog-parts.js", "text/javascript"),
    page_file!("/bench.js", "text/javascript"),
    page_file!("/code-view.js", "text/javascript"),
    page_file!("/code-composer.js", "text/javascript"),
    page_file!("/code-copy.js", "text/javascript"),
    page_file!("/code-find.js", "text/javascript"),
    page_file!("/code-jump.js", "text/javascript"),
    page_file!("/code-marks.js", "text/javascript"),
    page_file!("/code-menu.js", "text/javascript"),
    page_file!("/context-menu.js", "text/javascript"),
    page_file!("/dividers.js", "text/javascript"),
    page_file!("/file-list.js", "text/javascript"),
    page_file!("/file-rows.js", "text/javascript"),
    page_file!("/file-tree.js", "text/javascript"),
    page_file!("/open-folders.js", "text/javascript"),
    page_file!("/repo-search.js", "text/javascript"),
    page_file!("/memory-bar.js", "text/javascript"),
    page_file!("/memory.js", "text/javascript"),
    page_file!("/memory-tab.js", "text/javascript"),
    page_file!("/memory-marks.js", "text/javascript"),
    page_file!("/memory-dialog.js", "text/javascript"),
    page_file!("/remember-dialog.js", "text/javascript"),
    page_file!("/remember-draft.js", "text/javascript"),
    page_file!("/notes-tray.js", "text/javascript"),
    page_file!("/note-cards.js", "text/javascript"),
    page_file!("/send-step.js", "text/javascript"),
    page_file!("/send-prompt.js", "text/javascript"),
    page_file!("/tray-tabs.js", "text/javascript"),
    page_file!("/welcome.js", "text/javascript"),
    page_file!("/welcome-message.js", "text/javascript"),
    page_file!("/welcome-projects.js", "text/javascript"),
    page_file!("/welcome-quotes.js", "text/javascript"),
    page_file!("/hub.js", "text/javascript"),
    page_file!("/hub-model.js", "text/javascript"),
    page_file!("/hub-model-filter.js", "text/javascript"),
    page_file!("/hub-model-pipelines.js", "text/javascript"),
    page_file!("/hub-model-plans.js", "text/javascript"),
    page_file!("/hub-model-runs.js", "text/javascript"),
    page_file!("/pipeline-rules.js", "text/javascript"),
    page_file!("/review-standing.js", "text/javascript"),
    page_file!("/timeline-model.js", "text/javascript"),
    page_file!("/timeline-parts.js", "text/javascript"),
    page_file!("/timeline-review.js", "text/javascript"),
    page_file!("/sheet.js", "text/javascript"),
    page_file!("/palette.js", "text/javascript"),
    page_file!("/hub-sheets.js", "text/javascript"),
    page_file!("/autopilot-sheet.js", "text/javascript"),
    page_file!("/autopilot-says.js", "text/javascript"),
    page_file!("/hub-answer.js", "text/javascript"),
    page_file!("/hub-answer-gate.js", "text/javascript"),
    page_file!("/line-model.js", "text/javascript"),
    page_file!("/blocked.js", "text/javascript"),
    page_file!("/line-groups.js", "text/javascript"),
    page_file!("/line-view.js", "text/javascript"),
    page_file!("/line-parts.js", "text/javascript"),
    page_file!("/board-model.js", "text/javascript"),
    page_file!("/board-drag.js", "text/javascript"),
    page_file!("/board-view.js", "text/javascript"),
    page_file!("/styles/board.css", "text/css"),
    page_file!("/spine-view.js", "text/javascript"),
    page_file!("/cockpit-parts.js", "text/javascript"),
    page_file!("/confirm-keys.js", "text/javascript"),
    page_file!("/item-frame.js", "text/javascript"),
    page_file!("/code-dock.js", "text/javascript"),
    page_file!("/file-history.js", "text/javascript"),
    page_file!("/notes-margin.js", "text/javascript"),
    page_file!("/card-light.js", "text/javascript"),
    page_file!("/motion.js", "text/javascript"),
    page_file!("/inbox.js", "text/javascript"),
    page_file!("/work-tree.js", "text/javascript"),
    page_file!("/work-tree-nav.js", "text/javascript"),
    page_file!("/work-tree-node.js", "text/javascript"),
    page_file!("/work-summary.js", "text/javascript"),
    page_file!("/work-tree-pipeline.js", "text/javascript"),
    page_file!("/work-tree-review.js", "text/javascript"),
    page_file!("/work-tree-runs.js", "text/javascript"),
    page_file!("/work-tree-thread.js", "text/javascript"),
    page_file!("/hub-dialogs.js", "text/javascript"),
    page_file!("/hub-bar.js", "text/javascript"),
    page_file!("/hub-home.js", "text/javascript"),
    page_file!("/hub-item-actions.js", "text/javascript"),
    page_file!("/hub-item-page.js", "text/javascript"),
    page_file!("/hub-lane.js", "text/javascript"),
    page_file!("/hub-launch.js", "text/javascript"),
    page_file!("/hub-load.js", "text/javascript"),
    page_file!("/hub-merge.js", "text/javascript"),
    page_file!("/hub-merge-stage.js", "text/javascript"),
    page_file!("/hub-open-pr.js", "text/javascript"),
    page_file!("/file-diff.js", "text/javascript"),
    page_file!("/hub-review-stage.js", "text/javascript"),
    page_file!("/hub-selection.js", "text/javascript"),
    page_file!("/hub-shell.js", "text/javascript"),
    page_file!("/hub-stages.js", "text/javascript"),
    page_file!("/hub-stage-cards.js", "text/javascript"),
    page_file!("/hub-stage-page.js", "text/javascript"),
    page_file!("/hub-state.js", "text/javascript"),
    page_file!("/hub-triage.js", "text/javascript"),
    page_file!("/check-log.js", "text/javascript"),
    page_file!("/pr-brief.js", "text/javascript"),
    page_file!("/pr-comments.js", "text/javascript"),
    page_file!("/pr-own-review.js", "text/javascript"),
    page_file!("/pr-answer.js", "text/javascript"),
    page_file!("/pr-found.js", "text/javascript"),
    page_file!("/pr-since.js", "text/javascript"),
    page_file!("/gate-comments.js", "text/javascript"),
    page_file!("/unseen.js", "text/javascript"),
    page_file!("/pr-viewed.js", "text/javascript"),
    page_file!("/publish-sheet.js", "text/javascript"),
    page_file!("/hub-view.js", "text/javascript"),
    page_file!("/hub-work.js", "text/javascript"),
    page_file!("/hub-work-keys.js", "text/javascript"),
    page_file!("/hub-writing.js", "text/javascript"),
    page_file!("/mark-ready.js", "text/javascript"),
    page_file!("/plan-helpers.js", "text/javascript"),
    page_file!("/new-sheet.js", "text/javascript"),
    page_file!("/first-commit.js", "text/javascript"),
    page_file!("/form-sheet.js", "text/javascript"),
    page_file!("/hints.js", "text/javascript"),
    page_file!("/plan-actions.js", "text/javascript"),
    page_file!("/plan-agents.js", "text/javascript"),
    page_file!("/plan-dock.js", "text/javascript"),
    page_file!("/plan-editor.js", "text/javascript"),
    page_file!("/plan-parts.js", "text/javascript"),
    page_file!("/plan-view.js", "text/javascript"),
    page_file!("/plan-gate.js", "text/javascript"),
    page_file!("/runs-overview.js", "text/javascript"),
    page_file!("/decision-options.js", "text/javascript"),
    page_file!("/runs-view-findings.js", "text/javascript"),
    page_file!("/runs-view-gate.js", "text/javascript"),
    page_file!("/runs-view-parts.js", "text/javascript"),
    page_file!("/runs-view-thread.js", "text/javascript"),
    page_file!("/runs-view-turns.js", "text/javascript"),
    page_file!("/runs-view.js", "text/javascript"),
    page_file!("/pr-review-cards.js", "text/javascript"),
    page_file!("/pr-review-diff.js", "text/javascript"),
    page_file!("/pr-review-drafts.js", "text/javascript"),
    page_file!("/pr-review-editor.js", "text/javascript"),
    page_file!("/pr-review-panel.js", "text/javascript"),
    page_file!("/pr-review-post.js", "text/javascript"),
    page_file!("/notes-panel.js", "text/javascript"),
    page_file!("/notes-panel-edit.js", "text/javascript"),
    page_file!("/notes-panel-list.js", "text/javascript"),
    page_file!("/notes-panel-run.js", "text/javascript"),
    page_file!("/reviews-overview.js", "text/javascript"),
    page_file!("/diagram.js", "text/javascript"),
    page_file!("/diagram-cards.js", "text/javascript"),
    page_file!("/diagram-change.js", "text/javascript"),
    page_file!("/diagram-flows.js", "text/javascript"),
    page_file!("/diagram-highlight.js", "text/javascript"),
    page_file!("/diagram-layout.js", "text/javascript"),
    page_file!("/diagram-marks.js", "text/javascript"),
    page_file!("/diagram-near.js", "text/javascript"),
    page_file!("/diagram-node-dialog.js", "text/javascript"),
    page_file!("/diagram-nodes.js", "text/javascript"),
    page_file!("/diagram-pan.js", "text/javascript"),
    page_file!("/diagram-peek.js", "text/javascript"),
    page_file!("/diagram-run.js", "text/javascript"),
    page_file!("/diagram-svg.js", "text/javascript"),
    page_file!("/diagram-touched.js", "text/javascript"),
    page_file!("/diagram-unmapped.js", "text/javascript"),
    page_file!("/diagram-view.js", "text/javascript"),
    page_file!("/mermaid.js", "text/javascript"),
    page_file!("/mermaid-text.js", "text/javascript"),
    page_file!("/mermaid-svg.js", "text/javascript"),
    page_file!("/mermaid-flowchart.js", "text/javascript"),
    page_file!("/mermaid-sequence.js", "text/javascript"),
    page_file!("/mermaid-layout.js", "text/javascript"),
    page_file!("/mermaid-flowchart-view.js", "text/javascript"),
    page_file!("/mermaid-sequence-view.js", "text/javascript"),
    page_file!("/dagre.js", "text/javascript"),
    // The map's layout library (ui/vendor/dagre.LICENSE), loaded by a script element when the
    // map first opens or a Markdown flowchart is first drawn (dagre.js), not imported.
    page_file!("/vendor/dagre.min.js", "text/javascript"),
    page_file!("/icons.svg", "image/svg+xml"),
    page_file!("/agent-logos.svg", "image/svg+xml"),
    page_file!("/fonts/Geist-Variable.woff2", "font/woff2"),
];

/// A response to the page.
pub(crate) type Reply = Response<Cow<'static, [u8]>>;

pub(super) fn to_json<T: Serialize>(value: &T) -> Vec<u8> {
    serde_json::to_vec(value).expect(
        "the reply types are plain structs of strings, numbers, and sequences, which always \
         serialize",
    )
}

/// The JSON request body `body` as a `T`; when it does not parse, `error` of "unreadable
/// request" and serde's reason, which names the line and column.
pub(super) fn parse_body<T: DeserializeOwned>(
    body: &[u8],
    error: fn(String) -> Error,
) -> Result<T> {
    serde_json::from_slice(body).map_err(|problem| error(format!("unreadable request: {problem}")))
}

/// The status an error is answered with. Every variant is listed so that a new one is a
/// decision, not a silent 500.
#[expect(
    clippy::too_many_lines,
    reason = "one line per variant; split, a variant would sit apart from its status's peers"
)]
pub(super) fn status_of(error: &Error) -> StatusCode {
    match error {
        // As the record's own failure: a lock another window held, a disk that is full.
        Error::AppliedNotRecorded { source, .. } => status_of(source),
        // A file of the repository: by why it could not be read.
        Error::Read { source, .. } => match source.kind() {
            std::io::ErrorKind::NotFound => StatusCode::NOT_FOUND,
            // A folder, or a file that is not UTF-8 text: there, but not to show.
            std::io::ErrorKind::IsADirectory | std::io::ErrorKind::InvalidData => {
                StatusCode::UNPROCESSABLE_ENTITY
            }
            // A path the system refuses as written (a NUL in it).
            std::io::ErrorKind::InvalidInput => StatusCode::BAD_REQUEST,
            _ => StatusCode::INTERNAL_SERVER_ERROR,
        },
        Error::OutsideRepository { .. }
        | Error::InvalidNote(_)
        | Error::BadRequest(_)
        | Error::NotAFolder { .. }
        | Error::TooBroad { .. }
        | Error::InvalidSettings(_) => StatusCode::BAD_REQUEST,
        Error::NoteTextChanged { .. }
        | Error::NoProject
        | Error::ProjectChanged
        | Error::Closing(_)
        | Error::RecordLocked { .. }
        | Error::AnalysisRefused(_)
        | Error::SettingsLocked(_)
        | Error::SettingsChanged
        | Error::MemoryNotReady(_)
        | Error::MemorySetupRunning
        | Error::MemoryBusy
        | Error::TurnRunning
        | Error::RunElsewhere
        | Error::TooManyRuns { .. }
        | Error::TooManyWorktrees { .. }
        | Error::PullRequestRefused(_)
        | Error::BranchMovedOn { .. }
        | Error::RunInOpenProject
        | Error::ThreadChanged { .. }
        | Error::WorktreeGitFiles { .. }
        | Error::NotAWorktree { .. }
        | Error::ApplyConflict { .. }
        | Error::MergeWaits(_)
        | Error::PipelineConflict(_)
        | Error::PipelineActive(_)
        | Error::PipelineOwnerBusy
        | Error::NewerPrDrafts { .. } => StatusCode::CONFLICT,
        Error::NoSuchNote { .. }
        | Error::NoSuchRequest
        | Error::NoSuchRun { .. }
        | Error::NoSuchDiagram { .. }
        | Error::NoSuchCommit { .. }
        | Error::NoSuchPipeline { .. } => StatusCode::NOT_FOUND,
        Error::NotWatched { .. } => StatusCode::FORBIDDEN,
        Error::DiskFull { .. } => StatusCode::INSUFFICIENT_STORAGE,
        // The agent, the server behind this one, failed.
        Error::AgentNotFound { .. }
        | Error::StartAgent { .. }
        | Error::AgentSilent { .. }
        | Error::AgentExited { .. }
        | Error::AgentRefused { .. }
        | Error::AgentProtocol(_)
        | Error::AgentNotStarted { .. }
        | Error::EffortNotSet { .. }
        | Error::ModelNotOffered { .. }
        | Error::ModelNotChoosable { .. }
        | Error::NoGh
        | Error::GitHub { .. }
        // GitHub's releases, or a download that did not pass its checks.
        | Error::Update(_) => StatusCode::BAD_GATEWAY,
        // Well-formed requests for what cannot be done. The page tells a missing
        // repository apart: it offers to make the folder one.
        Error::NotARepository { .. }
        | Error::FileTooLarge { .. }
        | Error::NoCommit
        | Error::ColonInPath { .. } => StatusCode::UNPROCESSABLE_ENTITY,
        Error::SpawnGit(_)
        | Error::Git { .. }
        | Error::Highlight { .. }
        | Error::Window(_)
        | Error::Webview(_)
        | Error::SpawnWorker(_)
        | Error::OpenEditor(_)
        | Error::StartMemory(_)
        | Error::NoScreen
        | Error::BenchInterrupted
        | Error::BenchTimedOut { .. }
        | Error::ReadRecord { .. }
        | Error::ParseRecord { .. }
        | Error::InvalidRecord { .. }
        | Error::WriteRecord { .. }
        | Error::TrashAnalysis { .. }
        | Error::WriteRecent { .. }
        | Error::ReviewNotRecorded { .. }
        | Error::WriteSettings { .. }
        | Error::WriteRun { .. }
        | Error::CopyIndex { .. }
        | Error::ReadWorkingTree { .. }
        | Error::WriteFolders { .. }
        | Error::WritePrDrafts { .. }
        | Error::WriteLayout { .. }
        | Error::WriteKept { .. }
        | Error::ReadUsage { .. }
        | Error::ReadRun { .. }
        | Error::NoHome
        | Error::Internal(_)
        | Error::WriteWorktree { .. }
        | Error::ReadThreads { .. }
        | Error::WriteThreads { .. } => StatusCode::INTERNAL_SERVER_ERROR,
    }
}

/// Whether `request` is a page asking again for work it already started (`ui/memory.js`,
/// `pollMemory`, the `X-Postil-Again` header), which must not start it a second time.
pub(super) fn again(request: &Request<Vec<u8>>) -> bool {
    request.headers().contains_key("x-postil-again")
}

pub(super) fn json_or_error(body: Result<Vec<u8>>) -> Reply {
    match body {
        Ok(body) => reply(StatusCode::OK, "application/json", body),
        Err(error) => {
            let status = status_of(&error);
            let mut refused = reply(status, "text/plain", error_chain(&error).into_bytes());
            // What the page acts on by name, not by the error's words.
            let named = match error {
                // Asked again with what it names as `seen`, the ending or the delete goes on.
                Error::ThreadChanged {
                    only_here: true, ..
                } => Some("only-here"),
                // Asked again as a three-way merge, the changes may still be applied.
                Error::ApplyConflict { .. } => Some("no-fit"),
                // Asked again once the first commit is made (`ui/first-commit.js`).
                Error::NoCommit => Some("no-commit"),
                _ => None,
            };
            if let Some(named) = named {
                refused
                    .headers_mut()
                    .insert("x-postil-refused", HeaderValue::from_static(named));
            }

            refused
        }
    }
}

/// Strict CSP for the bundled `WebView` document: blocks remote scripts, frames, and plugins.
const PAGE_CSP: &str = "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; \
    img-src 'self' data:; font-src 'self'; connect-src 'self'; object-src 'none'; \
    base-uri 'none'; frame-ancestors 'none'";

/// The page's own file at `path` (`PAGE`), if it is one.
///
/// In debug builds, setting `POSTIL_UI_DIR` to the checkout's `ui/` folder loads assets straight
/// from disk so frontend edits take effect on reload without rebuilding Rust.
pub(crate) fn page_asset(path: &str) -> Option<Reply> {
    if path.starts_with("/api/") {
        return None;
    }
    let cache_control = if path.starts_with("/fonts/") {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    };
    PAGE.iter()
        .find(|(served, ..)| *served == path)
        .map(|&(_, kind, body)| {
            #[cfg(debug_assertions)]
            let (content, effective_cache): (Cow<'static, [u8]>, &str) =
                if let Some(disk_bytes) = dev_ui_asset(path) {
                    (Cow::Owned(disk_bytes), "no-store")
                } else {
                    (Cow::Borrowed(body), cache_control)
                };
            #[cfg(not(debug_assertions))]
            let (content, effective_cache): (Cow<'static, [u8]>, &str) =
                (Cow::Borrowed(body), cache_control);
            let mut builder = Response::builder()
                .status(StatusCode::OK)
                .header(CONTENT_TYPE, kind)
                .header(CACHE_CONTROL, effective_cache)
                .header(X_CONTENT_TYPE_OPTIONS, "nosniff");
            if path == "/" {
                builder = builder.header(CONTENT_SECURITY_POLICY, PAGE_CSP);
            }

            builder
                .body(content)
                .expect("a status code and static headers always make a valid response")
        })
}

#[cfg(debug_assertions)]
fn dev_ui_asset(path: &str) -> Option<Vec<u8>> {
    let dir = std::env::var_os("POSTIL_UI_DIR")?;
    let rel = if path == "/" {
        "index.html"
    } else {
        path.strip_prefix('/')?
    };
    if rel.contains("..") {
        return None;
    }

    std::fs::read(std::path::Path::new(&dir).join(rel)).ok()
}

/// A reply with `status`, `content_type` and `body`.
pub(crate) fn reply(
    status: StatusCode,
    content_type: &'static str,
    body: impl Into<Cow<'static, [u8]>>,
) -> Reply {
    Response::builder()
        .status(status)
        .header(CONTENT_TYPE, content_type)
        .header(X_CONTENT_TYPE_OPTIONS, "nosniff")
        .body(body.into())
        .expect("a status code and static headers always make a valid response")
}

/// The reply of a route that takes the one method `takes`: what `answer` gives, as
/// [`json_or_error`] replies it; to any other method, 405 with `usage`, what the route takes.
pub(super) fn on(
    method: &Method,
    takes: &Method,
    usage: &'static str,
    answer: impl FnOnce() -> Result<Vec<u8>>,
) -> Reply {
    if method == takes {
        json_or_error(answer())
    } else {
        not_allowed(usage)
    }
}

/// 404, for a path that is no route.
pub(super) fn not_found() -> Reply {
    reply(StatusCode::NOT_FOUND, "text/plain", &b"not found"[..])
}

/// 405, with what the route takes.
pub(super) fn not_allowed(takes: &'static str) -> Reply {
    reply(
        StatusCode::METHOD_NOT_ALLOWED,
        "text/plain",
        takes.as_bytes(),
    )
}

/// 400, saying what the request lacks.
pub(super) fn bad_request(problem: &'static str) -> Reply {
    reply(StatusCode::BAD_REQUEST, "text/plain", problem.as_bytes())
}

/// The value of `key` in `query`, which the route cannot do without.
pub(super) fn required(query: &str, key: &str) -> Result<String> {
    query_param(query, key)?
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Error::BadRequest(format!("expected ?{key}=<percent-encoded>")))
}

/// The value of `key` in `query`; without one, an error that asks for `?key=what`.
pub(super) fn given(query: &str, key: &str, what: &str) -> Result<String> {
    query_value(query, key).ok_or_else(|| Error::BadRequest(format!("expected ?{key}={what}")))
}

/// [`given`], with a blank value as good as none.
pub(super) fn filled(query: &str, key: &str, what: &str) -> Result<String> {
    query_value(query, key)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| Error::BadRequest(format!("expected ?{key}={what}")))
}

/// [`query_value`], with a value given but not percent-encoded UTF-8 an error, not as if
/// it were not given.
pub(super) fn query_param(query: &str, key: &str) -> Result<Option<String>> {
    let given = query.split('&').any(|pair| {
        pair.strip_prefix(key)
            .is_some_and(|rest| rest.starts_with('='))
    });
    match query_value(query, key) {
        None if given => Err(Error::BadRequest(format!(
            "the query's {key} is not percent-encoded UTF-8"
        ))),
        value => Ok(value),
    }
}

/// Finds `key` in a URL query string and percent-decodes its value.
///
/// Returns `None` when the key is missing, an escape is malformed, or the decoded bytes are
/// not UTF-8. `+` is kept as is: the page encodes with `encodeURIComponent`, which writes a
/// space as `%20`.
pub(super) fn query_value(query: &str, key: &str) -> Option<String> {
    let encoded = query
        .split('&')
        .find_map(|pair| pair.strip_prefix(key)?.strip_prefix('='))?;

    let mut decoded = Vec::with_capacity(encoded.len());
    let mut bytes = encoded.bytes();
    while let Some(byte) = bytes.next() {
        if byte == b'%' {
            let high = hex_digit(bytes.next()?)?;
            let low = hex_digit(bytes.next()?)?;
            decoded.push(high << 4 | low);
        } else {
            decoded.push(byte);
        }
    }

    String::from_utf8(decoded).ok()
}

fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
