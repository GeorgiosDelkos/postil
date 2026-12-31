//! Which methods each route takes, and what it answers to the others.

use super::*;

/// Every route, the methods it takes, and its reply to any other method (405).
const ROUTES: &[(&str, &[Method], &str)] = &[
    ("/api/repo", &[Method::GET], "GET"),
    (
        "/api/recent",
        &[Method::GET, Method::DELETE],
        "GET the recent projects or DELETE ?path=<path>",
    ),
    ("/api/welcome/quote", &[Method::GET], "GET"),
    ("/api/open", &[Method::POST], "POST {\"path\": ...}"),
    ("/api/init", &[Method::POST], "POST {\"path\": ...}"),
    (
        "/api/notes",
        &[Method::GET, Method::POST, Method::PATCH, Method::DELETE],
        "GET the notes, POST a new one, PATCH ?id=N1 its text, or DELETE ?id=N1",
    ),
    (
        "/api/notes/resolve",
        &[Method::POST],
        "POST ?id=<note id> with no body",
    ),
    (
        "/api/notes/reopen",
        &[Method::POST],
        "POST ?id=<note id> with no body",
    ),
    (
        "/api/folders",
        &[Method::GET, Method::PUT],
        "GET the open folders or PUT them",
    ),
    (
        "/api/settings",
        &[Method::GET, Method::PUT],
        "GET the settings or PUT new ones",
    ),
    (
        "/api/settings/reset",
        &[Method::POST],
        "POST the revision the reset starts from",
    ),
    ("/api/agents/rescan", &[Method::POST], "POST with no body"),
    (
        "/api/agents/models",
        &[Method::POST],
        "POST {\"agents\": [...], \"customAgents\": [...]}",
    ),
    ("/api/memory", &[Method::GET], "GET ?id=mem_..."),
    (
        "/api/memory/recall",
        &[Method::GET],
        "GET ?path=<path>&node=<node label>, ?run=R1, or ?text=<query>",
    ),
    (
        "/api/memory/draft",
        &[Method::POST],
        "POST {\"note\": \"N1\"}",
    ),
    (
        "/api/memory/remember",
        &[Method::POST],
        "POST {\"note\": \"N1\", \"noteType\": ..., \"summary\": ..., \"body\": ..., \
         \"scope\": \"repo\" or \"global\", \"path\": <a file, or none>}",
    ),
    ("/api/memory/refresh", &[Method::POST], "POST with no body"),
    ("/api/memory/connect", &[Method::POST], "POST with no body"),
    ("/api/memory/check", &[Method::POST], "POST with no body"),
    ("/api/memory/setup", &[Method::POST], "POST with no body"),
    (
        "/api/memory/upgrade",
        &[Method::POST],
        "POST {\"bucket\": ..., \"accessKeyId\": ..., \"secretAccessKey\": ...}",
    ),
    (
        "/api/memory/join",
        &[Method::POST],
        "POST {\"bundle\": ...}",
    ),
    ("/api/hub", &[Method::GET], "GET"),
    (
        "/api/hub/repos",
        &[Method::POST],
        "POST {\"action\": \"add\"|\"remove\"|\"select\"|\"selectAll\", ...}",
    ),
    (
        "/api/hub/publish",
        &[Method::POST],
        "POST {\"root\": ..., \"name\": ..., \"public\": ..., \"shown\": ...}",
    ),
    ("/api/hub/sync", &[Method::POST], "POST with no body"),
    (
        "/api/hub/evaluate",
        &[Method::POST],
        "POST {\"repo\": ..., \"kind\": ..., \"number\": ...}",
    ),
    (
        "/api/hub/pull/since",
        &[Method::GET],
        "GET ?repo=<path>&number=<pull request>&from=<commit>&head=<commit>",
    ),
    (
        "/api/hub/pull/image",
        &[Method::GET],
        "GET ?repo=<path>&number=<pull request>&path=<path>&at=<commit>[&before=true]",
    ),
    (
        "/api/hub/issue/comments",
        &[Method::GET],
        "GET ?repo=<path>&number=<issue>",
    ),
    (
        "/api/hub/issues",
        &[Method::POST],
        "POST {\"repo\": ..., \"context\": ..., \"labels\": [...]}",
    ),
    ("/api/hub/issues/drafts", &[Method::GET], "GET"),
    (
        "/api/hub/issues/draft",
        &[Method::GET],
        "GET ?id=<issue draft>",
    ),
    (
        "/api/hub/issues/draft/stop",
        &[Method::POST],
        "POST {\"id\": ...}",
    ),
    (
        "/api/plans",
        &[Method::GET, Method::POST, Method::DELETE],
        "GET, POST, or DELETE ?id=<plan id>",
    ),
    ("/api/plans/agents", &[Method::GET], "GET"),
    (
        "/api/plans/update",
        &[Method::PUT],
        "PUT {\"id\": \"P1\", ...}",
    ),
    (
        "/api/plans/turn",
        &[Method::POST],
        "POST {\"id\": \"P1\", \"prompt\": \"...\"}",
    ),
    ("/api/plans/judge", &[Method::POST], "POST {\"id\": \"P1\"}"),
    ("/api/plans/stop", &[Method::POST], "POST {\"id\": \"P1\"}"),
    (
        "/api/plans/publish",
        &[Method::POST],
        "POST {\"id\": \"P1\"}",
    ),
    ("/api/work/delete", &[Method::POST], "POST {\"id\": \"R1\"}"),
    ("/api/work/clear-done", &[Method::POST], "POST with no body"),
    (
        "/api/lanes/preview",
        &[Method::GET],
        "GET ?lane=easy|middle|hard&kind=issue|pullRequest",
    ),
    ("/api/pipelines", &[Method::GET], "GET"),
    (
        "/api/lane/start",
        &[Method::POST],
        "POST {\"lane\": ..., \"kind\": ..., \"number\": ..., \"title\": ...}",
    ),
    (
        "/api/lane/gate/approve",
        &[Method::POST],
        "POST {\"pipeline\": \"R1\", ...}",
    ),
    (
        "/api/lane/gate/revise",
        &[Method::POST],
        "POST {\"pipeline\": \"R1\", \"feedback\": ...}",
    ),
    (
        "/api/lane/gate/discard",
        &[Method::POST],
        "POST {\"pipeline\": \"R1\", \"repo\": \"...\"}",
    ),
    (
        "/api/lane/plan/edit",
        &[Method::POST],
        "POST {\"pipeline\": \"R1\", \"was\": {...}, \"plan\": {...}}",
    ),
    (
        "/api/lane/plan/skip-judge",
        &[Method::POST],
        "POST {\"pipeline\": \"R1\"}",
    ),
    (
        "/api/lane/retry",
        &[Method::POST],
        "POST {\"pipeline\": \"R1\"}",
    ),
    (
        "/api/pr/submit-review",
        &[Method::POST],
        "POST {\"number\": ..., \"verdict\": ..., ...}",
    ),
    (
        "/api/pr/review",
        &[Method::POST],
        "POST {\"number\": ..., \"head\": \"<commit>\", \"verdict\": ..., \"body\": ..., \"comments\": [...]}, with ?repo=<path>",
    ),
    (
        "/api/pr/reply",
        &[Method::POST],
        "POST {\"number\": ..., \"comment\": \"<id>\", \"body\": ...}, with ?repo=<path>",
    ),
    (
        "/api/pr/resolve",
        &[Method::POST],
        "POST {\"number\": ..., \"thread\": \"<id>\", \"resolved\": ...}, with ?repo=<path>",
    ),
    (
        "/api/pr/ready",
        &[Method::POST],
        "POST {\"target\": \"<pr-url-or-number>\", \"repo\"?: \"...\"}",
    ),
    (
        "/api/pr/merge",
        &[Method::POST],
        "POST {\"number\": ..., \"head\": \"<commit>\", \"method\": \"merge\"}, with ?repo=<path>",
    ),
    ("/api/pr/diff", &[Method::GET], "GET ?number=<n>"),
    (
        "/api/pr/checks",
        &[Method::GET],
        "GET ?target=<url-or-number>",
    ),
    ("/api/pr/comments", &[Method::GET], "GET ?number=<n>"),
    (
        "/api/pr/draft-comments",
        &[Method::GET, Method::POST, Method::DELETE],
        "GET ?number=<n>, POST, or DELETE ?number=<n>",
    ),
    ("/api/search", &[Method::GET], "GET ?q=<query>"),
    ("/api/working-diff", &[Method::GET], "GET"),
    (
        "/api/open-editor",
        &[Method::POST],
        "POST {\"path\": \"...\", \"line\": 1}",
    ),
    (
        "/api/highlight",
        &[Method::POST],
        "POST {\"language\": \"rust\", \"text\": \"...\"}",
    ),
    (
        "/api/highlight/batch",
        &[Method::POST],
        "POST {\"blocks\": [{\"language\": \"rust\", \"text\": \"...\"}]}",
    ),
    (
        "/api/hub/issues/close",
        &[Method::POST],
        "POST {\"repo\": ..., \"number\": ..., \"comment\"?: ..., \"reason\"?: \"completed\"|\"not_planned\"}",
    ),
    (
        "/api/hub/events/read",
        &[Method::POST],
        "POST {\"id\": \"...\" | null}",
    ),
    ("/api/hub/badge", &[Method::GET], "GET"),
    ("/api/autopilot", &[Method::GET], "GET"),
    (
        "/api/autopilot/pause",
        &[Method::POST],
        "POST {\"paused\": true|false}",
    ),
    (
        "/api/thread",
        &[Method::GET],
        "GET ?id=R1, with ?repo=<path> for another repository",
    ),
    ("/api/thread/only-here", &[Method::GET], "GET ?id=R1"),
    ("/api/thread/apply", &[Method::POST], "POST"),
    ("/api/thread/discard", &[Method::POST], "POST"),
    ("/api/thread/pr", &[Method::POST], "POST"),
    (
        "/api/thread/pr/preview",
        &[Method::GET],
        "GET ?id=R1, with ?repo=<path> for another repository",
    ),
    ("/api/thread/pr/state", &[Method::POST], "POST"),
    ("/api/thread/pr/push", &[Method::POST], "POST"),
    ("/api/thread/pr/ready", &[Method::POST], "POST"),
    ("/api/thread/pr/merge", &[Method::POST], "POST"),
    ("/api/thread/fix-ci", &[Method::POST], "POST"),
    ("/api/thread/address-comments", &[Method::POST], "POST"),
    ("/api/usage", &[Method::GET], "GET"),
    ("/api/usage/refresh", &[Method::POST], "POST"),
    ("/api/runs", &[Method::GET], "GET"),
    (
        "/api/layout",
        &[Method::GET, Method::PUT],
        "GET the pane widths or PUT new ones",
    ),
    (
        "/api/kept",
        &[Method::GET, Method::POST],
        "GET what is kept or POST a change of it",
    ),
    ("/api/file", &[Method::GET], "GET"),
    ("/api/file/commits", &[Method::GET], "GET ?path=<path>"),
    (
        "/api/file/commit",
        &[Method::GET],
        "GET ?path=<path>&id=<commit>",
    ),
    (
        "/api/analysis",
        &[Method::GET, Method::POST, Method::DELETE],
        "GET, GET ?at=<commit>, POST {\"kind\": ...}, or DELETE ?diagram=<id>",
    ),
    (
        "/api/analysis/update",
        &[Method::POST],
        "POST {\"diagram\": ...}, or with no body for every diagram",
    ),
    (
        "/api/analysis/start-over",
        &[Method::POST],
        "POST with no body",
    ),
    ("/api/analysis/check", &[Method::POST], "POST with no body"),
    (
        "/api/definitions",
        &[Method::GET],
        "GET ?name=<name>&from=<path>",
    ),
    (
        "/api/definitions/refresh",
        &[Method::POST],
        "POST with no body",
    ),
    (
        "/api/run",
        &[Method::GET, Method::POST],
        "GET the latest run (?after=<entries seen>) or one run (?id=R1), or POST a new one",
    ),
    ("/api/run/preview", &[Method::GET], "GET ?notes=N1,N2"),
    ("/api/run/changes", &[Method::GET], "GET"),
    ("/api/run/contexts", &[Method::GET], "GET"),
    ("/api/run/cancel", &[Method::POST], "POST"),
    ("/api/run/permission", &[Method::POST], "POST"),
    ("/api/run/question", &[Method::POST], "POST"),
    ("/api/run/review", &[Method::POST], "POST"),
    ("/api/run/follow", &[Method::POST], "POST"),
    ("/api/run/ask", &[Method::POST], "POST {\"note\": {...}}"),
    (
        "/api/run/uncommitted",
        &[Method::GET],
        "GET, with ?file=<path> for a file",
    ),
];

const METHODS: [Method; 5] = [
    Method::GET,
    Method::POST,
    Method::PUT,
    Method::PATCH,
    Method::DELETE,
];

fn send(site: &Site, method: &Method, path: &str) -> (StatusCode, String) {
    call(
        site,
        method.clone(),
        &format!("postil://localhost{path}"),
        "",
    )
}

#[test]
fn every_route_takes_its_methods_and_refuses_the_others_with_what_it_takes() {
    let repo = TempRepo::new("routes");
    // No project is open, so no request that a route takes changes anything but the
    // configuration directory; its status only has to show that the route took it.
    let site = repo.empty_site();
    for &(path, allowed, refusal) in ROUTES {
        for method in &METHODS {
            let (status, body) = send(&site, method, path);
            if allowed.contains(method) {
                assert!(
                    status != StatusCode::METHOD_NOT_ALLOWED && status != StatusCode::NOT_FOUND,
                    "{method} {path}: {status} {body}"
                );
            } else {
                assert_eq!(
                    (status, body.as_str()),
                    (StatusCode::METHOD_NOT_ALLOWED, refusal),
                    "{method} {path}"
                );
            }
        }
    }
}

#[test]
fn a_path_that_is_no_route_is_not_found_whatever_the_method() {
    let repo = TempRepo::new("routes-none");
    let site = repo.empty_site();
    for path in [
        "/api",
        "/api/nothing",
        "/api/run/nothing",
        "/api/runs/R1",
        "/api/analysisx",
        "/api/analysis/nothing",
        "/api/memoryx",
        "/api/memory/nothing",
        "/api/thread/nothing",
        "/api/hub/nothing",
        "/api/autopilot/nothing",
        "/api/lane/nothing",
        "/api/pr/nothing",
        "/api/plans/nothing",
        "/api/definitions/nothing",
        "/api/agents/nothing",
        "/api/highlight/nothing",
    ] {
        for method in &METHODS {
            assert_eq!(
                send(&site, method, path),
                (StatusCode::NOT_FOUND, "not found".to_owned()),
                "{method} {path}"
            );
        }
    }
}
