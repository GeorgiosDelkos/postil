//! What `/api/usage` and its refresh answer: the agents' use and quotas (`usage.rs`).

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::Path;
use std::sync::Arc;

use super::Site;
use super::cache::LedgerCache;
use super::http::{query_param, to_json};
use super::settings_routes::find_cached_program;
use super::views::{UsageAgentView, UsageView};
use crate::agents::{self, BUILT_IN};
use crate::error::{Error, Result};
use crate::settings::Settings;
use crate::sync::lock;
use crate::usage::{
    ledger::{self, AgentActivity, Range, Scope},
    now_secs,
    quota::{QuotaFetch, QuotaReport, QuotaStatus},
};

impl Site {
    /// The reply to `GET /api/usage` and `POST /api/usage/refresh`.
    pub(super) fn usage_view(&self, query: &str, fetch: QuotaFetch) -> Result<Vec<u8>> {
        let (project_name, project_root) = self
            .open_project(|project| {
                let root = project.repo.root().to_string_lossy().into_owned();
                (project.repo.name(), root)
            })
            .ok()
            .unzip();
        let has_project = project_root.is_some();

        let requested_scope = match query_param(query, "scope")? {
            Some(value) => Scope::parse(&value).ok_or_else(|| {
                Error::BadRequest(format!("scope={value:?}: expected project or all"))
            })?,
            None => Scope::Project,
        };
        // With no project open, "this project" selects nothing: report every project.
        let scope = if has_project {
            requested_scope
        } else {
            Scope::All
        };

        let range = match query_param(query, "range")? {
            Some(value) => Range::parse(&value).ok_or_else(|| {
                Error::BadRequest(format!("range={value:?}: expected 24h, 7d, 30d or all"))
            })?,
            None => Range::SevenDays,
        };

        let records = match self.usage_file.as_deref() {
            Some(file) => self
                .read_ledger_cached(file)
                .map_err(|source| Error::ReadUsage {
                    path: file.to_owned(),
                    source,
                })?,
            None => Arc::from([]),
        };

        let settings = self.current_settings();
        let (cli_records, scanning_sessions) = self.sessions.query(fetch);
        let only_repo = match scope {
            Scope::Project => project_root.as_deref(),
            Scope::All => None,
        };
        let (summary, mut activities) = ledger::aggregate(
            records.iter().chain(cli_records.iter()),
            only_repo,
            range,
            now_secs(),
        );

        let ledger_file = self
            .usage_file
            .as_ref()
            .map(|path| path.to_string_lossy().into_owned());

        // `None` while the agent scan runs.
        let agents = self
            .agents
            .path()
            .map(|search_path| self.usage_agents(&settings, &search_path, &mut activities, fetch));
        let polling = scanning_sessions
            || agents
                .iter()
                .flatten()
                .any(|agent| agent.quota.status == QuotaStatus::Loading);

        Ok(to_json(&UsageView {
            scope,
            has_project,
            project_name,
            range,
            scanning: agents.is_none(),
            polling,
            ledger_file,
            summary,
            agents,
        }))
    }

    /// Reads `usage.jsonl` with an `(dev, ino, parsed_offset, mtime)` cache and safe
    /// incremental tailing so repeated usage polls and appended runs avoid re-parsing the full
    /// history without duplicating records or skipping partial lines.
    pub(super) fn read_ledger_cached(
        &self,
        file: &Path,
    ) -> std::io::Result<Arc<[ledger::LedgerRecord]>> {
        use std::os::unix::fs::MetadataExt;

        let meta = match std::fs::metadata(file) {
            Ok(meta) => meta,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                *lock(&self.ledger_cache) = None;

                return Ok(Arc::from([]));
            }
            Err(error) => return Err(error),
        };
        let modified = meta.modified().ok();
        let len = meta.len();
        let dev = meta.dev();
        let ino = meta.ino();
        let tail_base = {
            let guard = lock(&self.ledger_cache);
            if let Some(cached) = guard.as_ref()
                && cached.dev == dev
                && cached.ino == ino
            {
                if cached.seen_len == len && cached.modified == modified {
                    return Ok(Arc::clone(&cached.records));
                }
                // Only tail incrementally when the file grew: a same-length in-place edit
                // with a new `mtime` (or truncation) falls through to a full re-read from 0.
                if len > cached.seen_len {
                    Some((cached.parsed_offset, Arc::clone(&cached.records)))
                } else {
                    None
                }
            } else {
                None
            }
        };
        let tailed = match tail_base {
            Some((offset, prev)) => match ledger::read_tail(file, offset, (dev, ino)) {
                Ok(chunk) => chunk.map(|c| (prev, c)),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    *lock(&self.ledger_cache) = None;

                    return Ok(Arc::from([]));
                }
                Err(error) => return Err(error),
            },
            None => None,
        };
        // Replaced or truncated since it was last read, or never read: read whole.
        let (prev, chunk) = match tailed {
            Some(tailed) => tailed,
            None => match ledger::read_all(file) {
                Ok(chunk) => (Arc::from([]), chunk),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    *lock(&self.ledger_cache) = None;

                    return Ok(Arc::from([]));
                }
                Err(error) => return Err(error),
            },
        };
        let records = if chunk.records.is_empty() {
            prev
        } else if prev.is_empty() {
            Arc::from(chunk.records)
        } else {
            let mut combined = Vec::with_capacity(prev.len() + chunk.records.len());
            combined.extend_from_slice(&prev);
            combined.extend(chunk.records);
            Arc::from(combined)
        };
        *lock(&self.ledger_cache) = Some(LedgerCache {
            modified: chunk.modified,
            seen_len: chunk.len,
            parsed_offset: chunk.parsed_offset,
            dev: chunk.dev,
            ino: chunk.ino,
            records: Arc::clone(&records),
        });

        Ok(records)
    }

    fn usage_agents(
        &self,
        settings: &Settings,
        search_path: &OsStr,
        activities: &mut BTreeMap<String, AgentActivity>,
        fetch: QuotaFetch,
    ) -> Vec<UsageAgentView> {
        let find = |program: &str| {
            find_cached_program(&self.agents, program, search_path)
                .map(|path| path.to_string_lossy().into_owned())
        };

        let mut entries: Vec<(String, bool, Option<String>)> = Vec::new();
        for agent in BUILT_IN {
            let found = find(agent.program);
            if found.is_some() || activities.contains_key(agent.name) {
                entries.push((agent.name.to_owned(), true, found));
            }
        }

        for agent in settings.custom_agents() {
            let found = agents::program_of(&agent.command).and_then(find);
            if found.is_some() || activities.contains_key(&agent.name) {
                entries.push((agent.name.clone(), false, found));
            }
        }

        // Any historical agent removed from settings that still has activity in this window.
        for name in activities.keys() {
            if !entries.iter().any(|(existing, _, _)| existing == name) {
                entries.push((name.clone(), false, None));
            }
        }

        // Only an installed built-in agent has a provider quota source to probe.
        let probe_names: Vec<&str> = entries
            .iter()
            .filter(|(_, built_in, found)| *built_in && found.is_some())
            .map(|(name, _, _)| name.as_str())
            .collect();
        let mut quotas = self.quotas.query(&probe_names, search_path, fetch);

        entries
            .into_iter()
            .map(|(name, built_in, found)| {
                let enabled = settings.is_enabled(&name);
                let quota = match quotas.remove(&name) {
                    Some(quota) => quota,
                    None if built_in => QuotaReport::unavailable("Not installed on PATH"),
                    None => QuotaReport::unavailable("Custom agent — no provider quota source"),
                };

                let activity = activities.remove(&name).unwrap_or_default();

                UsageAgentView {
                    name,
                    built_in,
                    found,
                    enabled,
                    quota,
                    activity,
                }
            })
            .collect()
    }
}
