//! What Autopilot and the Hub tell the engineer outside the page: native notifications of events
//! and of runs that wait.

use crate::hub::{HubEvent, HubEventKind};
use crate::settings::NotificationLevel;

/// Sends a single batched native macOS desktop notification for `events` matching `level`.
/// An event that came already read is of a change the engineer made here
/// ([`crate::hub::HubManager`]'s `raise_here`), and notifies of nothing.
pub(crate) fn notify_events(events: &[HubEvent], level: NotificationLevel) {
    if let Some((title, body)) = notification_for(events, level) {
        send_native_notification(&title, &body);
    }
}

/// What an entry says of a plan at its gate, and how one of a decision begins.
const PLAN_WAITS: &str = "A plan waits for your approval";
const DECISION_WAITS: &str = "A pipeline needs your decision";

/// Whether `event` says that a pipeline waits for the engineer itself, not an agent's request.
pub(crate) fn tells_of_a_pipeline_s_wait(event: &HubEvent) -> bool {
    event.event_kind == HubEventKind::AgentWaits
        && (event.summary == PLAN_WAITS || event.summary.starts_with(DECISION_WAITS))
}

/// How an entry of work Autopilot asks the engineer about before it sends it begins.
pub(crate) const AUTOPILOT_ASKS: &str = "Stopped to ask you before it could";

/// Whether `event` says that Autopilot asks the engineer about its work.
pub(crate) fn tells_autopilot_asks(event: &HubEvent) -> bool {
    event.event_kind == HubEventKind::AgentWaits && event.summary.starts_with(AUTOPILOT_ASKS)
}

/// What the Activity feed and the notification say of `request`, and as which event; `None`
/// for one closed, which is news of nothing.
pub(crate) fn request_summary(request: &crate::run::RunRequest) -> Option<(HubEventKind, String)> {
    use crate::run::{RequestKind, RequestState};
    // A command can hold a token: the feed's entry is kept in the events file.
    let most = if request.state == RequestState::Failed {
        160
    } else {
        80
    };
    let title = shortened(&crate::redact::tokens(&request.request.title), most);

    match (request.state, request.request.kind) {
        (RequestState::Closed, _) => None,
        (RequestState::Unasked, _) => Some((
            HubEventKind::AgentUnasked,
            format!("An agent ran \u{201c}{title}\u{201d} without asking Postil"),
        )),
        (RequestState::Unanswered(waited), _) => Some((
            HubEventKind::AgentStopped,
            format!(
                "Stopped: nobody answered \u{201c}{title}\u{201d} within {}",
                crate::run::pipeline::wait_words(waited)
            ),
        )),
        (RequestState::Failed, _) => Some((
            HubEventKind::AgentStopped,
            format!("A pipeline failed at {title}"),
        )),
        (RequestState::Gate, _) => Some((HubEventKind::AgentWaits, PLAN_WAITS.to_owned())),
        (RequestState::Decision, _) => Some((
            HubEventKind::AgentWaits,
            format!("{DECISION_WAITS}: \u{201c}{title}\u{201d}"),
        )),
        (RequestState::Asked, RequestKind::Question) => Some((
            HubEventKind::AgentWaits,
            format!("An agent asks you: \u{201c}{title}\u{201d}"),
        )),
        (RequestState::Asked, RequestKind::Permission) => Some((
            HubEventKind::AgentWaits,
            format!("An agent asks you to allow \u{201c}{title}\u{201d}"),
        )),
    }
}

/// `text` on one line, cut to `max` characters with an ellipsis when longer.
pub(crate) fn shortened(text: &str, max: usize) -> String {
    let line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    match line.char_indices().nth(max) {
        Some((cut, _)) => format!("{}…", &line[..cut]),
        None => line,
    }
}

/// Sends the notification of `summary`, of run `run_id` of the repository named `repo_name`,
/// which waits for the engineer ([`request_notification`]).
pub(crate) fn notify_request(
    repo_name: &str,
    run_id: &str,
    summary: &str,
    level: NotificationLevel,
) {
    if let Some((title, body)) = request_notification(repo_name, run_id, summary, level) {
        send_native_notification(&title, &body);
    }
}

/// The title and body of the notification of a run that waits for the engineer, at any
/// `level` but Off, as nothing goes on until they answer.
pub(super) fn request_notification(
    repo_name: &str,
    run_id: &str,
    summary: &str,
    level: NotificationLevel,
) -> Option<(String, String)> {
    (level != NotificationLevel::Off).then(|| {
        (
            format!("Postil · {repo_name}"),
            format!("{summary} ({run_id})"),
        )
    })
}

/// Whether `event`, a pull request opened or marked ready, is told already by one of `events`,
/// which asks the engineer for its review: one piece of news, not two.
fn is_told_by_request(event: &HubEvent, events: &[HubEvent]) -> bool {
    let is_arrival = matches!(
        event.event_kind,
        HubEventKind::PrOpened | HubEventKind::PrReadyForReview
    );

    is_arrival
        && events.iter().any(|other| {
            other.event_kind == HubEventKind::PrReviewAsked
                && (&other.repo_path, other.number) == (&event.repo_path, event.number)
        })
}

/// The title and body of the one notification `events` make at `level`, if any: the words of the
/// first matching event, a review asked of the engineer before any other, and a count in the
/// title when more than one matches.
pub(super) fn notification_for(
    events: &[HubEvent],
    level: NotificationLevel,
) -> Option<(String, String)> {
    if level == NotificationLevel::Off || events.is_empty() {
        return None;
    }

    let matching: Vec<&HubEvent> = events
        .iter()
        .filter(|ev| !ev.read)
        .filter(|ev| match level {
            NotificationLevel::Off => false,
            NotificationLevel::HighSignal => ev.event_kind.is_high_signal(ev.priority),
            NotificationLevel::All => true,
        })
        .filter(|ev| !is_told_by_request(ev, events))
        .collect();
    let asked = |ev: &&&HubEvent| ev.event_kind == HubEventKind::PrReviewAsked;
    let first = *matching.iter().find(asked).or(matching.first())?;
    let title = if matching.len() == 1 {
        format!("Postil · {}", first.repo_name)
    } else {
        format!("Postil · {} updates", matching.len())
    };
    let body = format!("{} (#{} {})", first.summary, first.number, first.title);

    Some((title, body))
}

#[cfg(all(target_os = "macos", not(test)))]
fn send_native_notification(title: &str, body: &str) {
    let title = title.replace(['\n', '\r'], " ");
    let body = body.replace(['\n', '\r'], " ");
    drop(
        std::thread::Builder::new()
            .name("postil-notify".to_owned())
            .spawn(move || {
                drop(
                    std::process::Command::new("/usr/bin/osascript")
                        .args([
                            "-e",
                            "on run {msg, heading}",
                            "-e",
                            "display notification msg with title heading",
                            "-e",
                            "end run",
                            "--",
                            &body,
                            &title,
                        ])
                        .stdin(std::process::Stdio::null())
                        .stdout(std::process::Stdio::null())
                        .stderr(std::process::Stdio::null())
                        .status(),
                );
            }),
    );
}

#[cfg(not(all(target_os = "macos", not(test))))]
fn send_native_notification(_title: &str, _body: &str) {}
