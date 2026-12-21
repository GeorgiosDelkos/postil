//! The routes of the app's own updates. A test's site has no tools (`update.rs`, `NoTools`), so
//! a check that reaches for GitHub fails here: what the routes do with that is what is tested.

use super::*;

#[test]
fn what_is_known_of_updates_starts_as_nothing_and_asks_no_one() {
    let repo = TempRepo::new("update-view");
    let site = repo.empty_site();
    let view = get_json(&site, "postil://localhost/api/update");
    assert_eq!(view["current"], env!("CARGO_PKG_VERSION"));
    assert_eq!(view["checked"], false);
    assert_eq!(view["update"], serde_json::Value::Null);
    assert_eq!(view["installed"], serde_json::Value::Null);
    assert_eq!(view["installing"], false);
    assert!(!repo.config().join("update.json").exists());
}

#[test]
fn the_engineer_s_check_says_why_it_failed_and_the_page_s_own_says_nothing() {
    let repo = TempRepo::new("update-check");
    let site = repo.empty_site();
    let (status, body) = post(&site, "postil://localhost/api/update/check", "");
    assert_eq!(status, StatusCode::BAD_GATEWAY);
    assert!(body.contains("is not run in a test"), "{body}");

    // The page's own check answers with what is known, as when GitHub cannot be reached.
    let background = "postil://localhost/api/update/check?background=1";
    let (status, body) = post(&site, background, "");
    assert_eq!(status, StatusCode::OK, "{body}");
    let view: serde_json::Value = serde_json::from_str(&body).unwrap();
    assert_eq!(view["checked"], false);
    assert_eq!(view["update"], serde_json::Value::Null);
}

#[test]
fn nothing_is_installed_or_relaunched_without_an_update() {
    let repo = TempRepo::new("update-install");
    let site = repo.empty_site();
    for route in ["install", "relaunch"] {
        let uri = format!("postil://localhost/api/update/{route}");
        let (status, body) = post(&site, &uri, "");
        assert_eq!(status, StatusCode::BAD_GATEWAY, "{route}: {body}");

        let (status, _) = get(&site, &uri);
        assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED, "{route}");
    }

    let (status, _) = get(&site, "postil://localhost/api/update/check");
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);

    let (status, _) = post(&site, "postil://localhost/api/update", "");
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    for none in ["api/update/other", "api/updates", "api/update/"] {
        let (status, _) = get(&site, &format!("postil://localhost/{none}"));
        assert_eq!(status, StatusCode::NOT_FOUND, "{none}");
    }
}
