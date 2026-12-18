//! The routes of the app's own updates (`update.rs`): what is known, a check, the install
//! and the relaunch after it.

use wry::http::Method;

use super::Site;
use super::http::{Reply, not_found, on, query_value, to_json};
use crate::error::Error;
use crate::update::Asked;
use crate::usage::now_secs;

impl Site {
    /// The replies to `/api/update` and the routes under it, as [`Site::respond`] gives them.
    /// A check and an install wait for GitHub, so `shell.rs` sends them to the slow workers.
    pub(super) fn respond_update(&self, path: &str, method: &Method, query: &str) -> Reply {
        match path {
            "/api/update" => on(method, &Method::GET, "GET", || {
                Ok(to_json(&self.updater.view()))
            }),
            "/api/update/check" => on(
                method,
                &Method::POST,
                "POST with no body, ?background=1 for the page's own check",
                || {
                    let asked = if query_value(query, "background").is_some() {
                        Asked::Background {
                            // A benchmark measures the window, and asks no one anything.
                            enabled: self.bench.is_none()
                                && self.current_settings().check_for_updates(),
                        }
                    } else {
                        Asked::Manual
                    };
                    let view = match self.updater.check(asked, now_secs()) {
                        Ok(view) => view,
                        // The page's own check fails without a word: offline is no news.
                        Err(_) if asked != Asked::Manual => self.updater.view(),
                        Err(why) => return Err(Error::Update(why)),
                    };
                    Ok(to_json(&view))
                },
            ),
            "/api/update/install" => on(method, &Method::POST, "POST with no body", || {
                let view = self.updater.install();
                view.map(|view| to_json(&view)).map_err(Error::Update)
            }),
            "/api/update/relaunch" => on(method, &Method::POST, "POST with no body", || {
                let set = self.updater.relaunch();
                set.map(|()| b"{}".to_vec()).map_err(Error::Update)
            }),
            _ => not_found(),
        }
    }
}
