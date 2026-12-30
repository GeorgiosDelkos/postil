//! The settings, as `/api/settings` gives and changes them, and the agents they name:
//! `/api/agents/rescan` and `/api/agents/models`.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::Path;

use wry::http::{Method, StatusCode};

use super::Site;
use super::cache::SettingsCache;
use super::http::{Reply, json_or_error, not_allowed, not_found, on, parse_body, reply, to_json};
use super::views::{
    AgentView, MemoryView, ModelsRequest, ModelsView, ResetSettings, SaveSettings, SettingsView,
    ToolsView,
};
use crate::agents::{self, BUILT_IN};
use crate::error::{Error, Result};
use crate::memory;
use crate::models::ModelReport;
use crate::repo::FileStamp;
use crate::settings::{self, Settings, TeamMemory};
use crate::sync::lock;

impl Site {
    /// The replies to the routes under `/api/agents/`, as [`Site::respond`] gives them: a new
    /// agent scan, and the models agents offer.
    pub(super) fn respond_agents(&self, path: &str, method: &Method, body: &[u8]) -> Reply {
        match path {
            "/api/agents/rescan" => match *method {
                Method::POST => {
                    self.agents.rescan();
                    // An agent found again may be another version, with other models.
                    self.models.rescan();
                    // hippius-mem is looked for on the same path. A set up under way checks
                    // it again when it ends.
                    match self.memory.check() {
                        Ok(()) | Err(Error::MemorySetupRunning) => {
                            reply(StatusCode::OK, "application/json", self.settings())
                        }
                        Err(error) => json_or_error(Err(error)),
                    }
                }
                _ => not_allowed("POST with no body"),
            },
            "/api/agents/models" => on(
                method,
                &Method::POST,
                "POST {\"agents\": [...], \"customAgents\": [...]}",
                || self.agent_models(body),
            ),
            _ => not_found(),
        }
    }

    /// Loads `settings.json` with a [`FileStamp`] cache so repeated polls skip re-parsing; a
    /// file that cannot be used is not cached.
    fn load_settings_cached(&self, file: &Path) -> settings::Loaded {
        let Ok(stamp) = settings_stamp(file) else {
            return settings::load(file);
        };
        if let Some(cached) = lock(&self.settings_cache).as_ref()
            && cached.stamp == stamp
        {
            return cached.loaded.clone();
        }

        let loaded = settings::load(file);

        // A file that could not be used is read again each time: a fix to its mode or owner
        // changes neither its time nor its length, and a cached problem would outlast it.
        if loaded.problem.is_some() {
            self.invalidate_settings_cache();
        } else if settings_stamp(file).is_ok_and(|after| after == stamp) {
            // Only with the stamp unchanged after reading, so that a save or a creation
            // meanwhile never leaves the cache with another file's stamp.
            *lock(&self.settings_cache) = Some(SettingsCache {
                stamp,
                loaded: loaded.clone(),
            });
        }

        loaded
    }

    fn invalidate_settings_cache(&self) {
        *lock(&self.settings_cache) = None;
    }

    /// The settings in effect: the file's, or the defaults when it cannot be used or there is
    /// no configuration directory.
    pub(super) fn current_settings(&self) -> Settings {
        self.settings_file
            .as_deref()
            .map_or_else(Settings::default, |file| {
                self.load_settings_cached(file).settings
            })
    }

    /// The reply to `GET /api/settings`, and to every request that changes them: the
    /// settings in effect, why the file is not used if it is not, and the agents.
    pub(super) fn settings(&self) -> Vec<u8> {
        let (loaded, file) = match &self.settings_file {
            Some(file) => (
                self.load_settings_cached(file),
                Some(file.to_string_lossy().into_owned()),
            ),
            None => (
                settings::Loaded {
                    settings: Settings::default(),
                    problem: Some(format!("settings are off: {}", Error::NoHome)),
                    revision: String::new(),
                    first_run: false,
                },
                None,
            ),
        };

        let search_path = self.agents.path();
        let agents = search_path
            .as_deref()
            .map(|path| agent_views(&loaded.settings, &self.agents, path));
        let tools = search_path
            .as_deref()
            .map(|path| tools_view(&self.agents, path));

        let memory_status = self.memory.status();
        let memory_ready = matches!(memory_status.state, Some(memory::State::Ready { .. }));
        let agent_memory_auto = loaded.settings.team_memory() == TeamMemory::Auto;
        let resolved_settings = loaded.settings.with_resolved_memory(memory_ready);

        to_json(&SettingsView {
            settings: &resolved_settings,
            agent_memory_auto,
            problem: loaded.problem,
            revision: loaded.revision,
            file,
            first_run: loaded.first_run,
            repositories: self
                .hub
                .watched_repos()
                .into_iter()
                .map(|(path, _)| path)
                .collect(),
            agents,
            memory: MemoryView::from(memory_status),
            tools,
            font_sizes: [*settings::FONT_SIZES.start(), *settings::FONT_SIZES.end()],
            tab_widths: settings::TAB_WIDTHS,
        })
    }

    /// The reply to `PUT /api/settings`: checks and saves the settings in the body, if the
    /// file is still at the revision the body names.
    pub(super) fn save_settings(&self, body: &[u8]) -> Result<Vec<u8>> {
        let _saving = lock(&self.settings_lock);
        let request: SaveSettings = parse_body(body, Error::InvalidSettings)?;
        let file = self.settings_file.as_deref().ok_or(Error::NoHome)?;

        // Checked here, not by serde, for the same reason as `save_layout`.
        let settings = Settings::try_from(request.settings).map_err(Error::InvalidSettings)?;
        let before = self.current_settings();

        // Only turning it on is refused, so a hippius-mem removed later does not block every
        // other change. The state is the latest check's, never waited for: a check can take
        // seconds, and the dialog offers the switch only once it is ready.
        if settings.team_memory() == TeamMemory::On && before.team_memory() != TeamMemory::On {
            let state = self.memory.state();
            if let Some(problem) = memory::not_ready(state.as_ref()) {
                return Err(Error::MemoryNotReady(problem));
            }
        }

        // Read again whatever came of it: a save refused as changed or locked found the file
        // other than the cache had it.
        let saved = settings::save(file, &settings, &request.revision);
        self.invalidate_settings_cache();
        saved?;

        // What it turned on considers every watched item as it stands, at the scheduler's tick
        // this wakes.
        self.end_pause_at_switch(before.autopilot(), settings.autopilot());
        self.start_autopilot_catch_up(before.autopilot(), settings.autopilot());
        self.hub.wake_scheduler();

        Ok(self.settings())
    }

    /// The reply to `POST /api/settings/reset`: writes the defaults over the file, if it is
    /// still at the revision the body names.
    pub(super) fn reset_settings(&self, body: &[u8]) -> Result<Vec<u8>> {
        let _saving = lock(&self.settings_lock);
        let request: ResetSettings = parse_body(body, Error::InvalidSettings)?;
        let file = self.settings_file.as_deref().ok_or(Error::NoHome)?;
        let before = self.current_settings();
        let reset = settings::reset(file, &request.revision);
        self.invalidate_settings_cache();
        reset?;
        self.end_pause_at_switch(before.autopilot(), self.current_settings().autopilot());

        // The defaults may change Autopilot's schedule, as a save may.
        self.hub.wake_scheduler();

        Ok(self.settings())
    }

    /// The reply to `POST /api/agents/models`: what each agent in the body reports it offers,
    /// probing the ones not asked yet in the background (`models.rs`), and the effort levels of
    /// the models the body names. Never waits for a
    /// probe. A built-in agent is reported loading while the agent scan runs, and failed when
    /// it is not installed, without starting it.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when the body names an agent that is neither built in nor a
    /// custom agent of the body or the settings, or a custom agent whose command breaks the
    /// settings' rule.
    fn agent_models(&self, body: &[u8]) -> Result<Vec<u8>> {
        let request: ModelsRequest = parse_body(body, Error::BadRequest)?;
        let settings = self.current_settings();
        let mut models = BTreeMap::new();
        let mut probed: Vec<(String, String)> = Vec::new();
        let in_use = |name: &str| {
            let models = request.effort_of.get(name);
            models.map_or(&[][..], Vec::as_slice)
        };
        for name in request.agents.iter().cloned() {
            if let Some(agent) = agents::built_in(&name) {
                let report = match self.agents.find_program(agent.program) {
                    agents::ProgramLookup::Scanning => ModelReport::Loading,
                    agents::ProgramLookup::Missing => ModelReport::Failed {
                        error: format!("{name} is not installed"),
                    },
                    agents::ProgramLookup::Found(_) => {
                        probed.push((name, agent.command.to_owned()));
                        continue;
                    }
                };
                models.insert(name, report);
                continue;
            }

            let draft = request
                .custom_agents
                .iter()
                .find(|agent| agent.name == name)
                .map(|agent| agent.command.as_str());
            let command = draft
                .or_else(|| settings.custom_command(&name))
                .ok_or_else(|| Error::BadRequest(format!("there is no agent called {name:?}")))?
                .to_owned();
            settings::check_agent_command(&name, &command).map_err(Error::BadRequest)?;
            probed.push((name, command));
        }

        let asked: Vec<(&str, &[String])> = probed
            .iter()
            .map(|(name, command)| (command.as_str(), in_use(name)))
            .collect();
        let answers = self.models.query(&asked);
        // Asked again too while a list is served that a probe is about to replace.
        let loading = answers.iter().any(|answer| answer.asking)
            || models
                .iter()
                .any(|(name, report)| report.lacks(in_use(name)));
        let reports = answers.into_iter().map(|answer| answer.report);
        models.extend(probed.iter().map(|(name, _)| name.clone()).zip(reports));

        Ok(to_json(&ModelsView { loading, models }))
    }

    /// Asks every agent turned on and installed for its models, so the lists are there when a
    /// dialog shows them. Waits for no agent; one the scan has not found yet is left out.
    pub(super) fn load_models(&self) {
        let settings = self.current_settings();
        let commands: Vec<&str> = settings
            .enabled_agent_names()
            .iter()
            .filter_map(|name| match agents::built_in(name) {
                Some(agent) => match self.agents.find_program(agent.program) {
                    agents::ProgramLookup::Found(_) => Some(agent.command),
                    agents::ProgramLookup::Scanning | agents::ProgramLookup::Missing => None,
                },
                None => settings.custom_command(name),
            })
            .collect();
        let asked: Vec<(&str, &[String])> =
            commands.iter().map(|command| (*command, &[][..])).collect();

        self.models.query(&asked);
    }
}

/// The stamp of the settings `file`, `None` when there is none.
///
/// # Errors
///
/// Whatever keeps it from being told: the file's folder cannot be read, or it is no file.
fn settings_stamp(file: &Path) -> std::io::Result<Option<FileStamp>> {
    match std::fs::metadata(file) {
        Ok(meta) => FileStamp::of(&meta)
            .map(Some)
            .ok_or_else(|| std::io::ErrorKind::InvalidInput.into()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Where `program` is, as the page shows it: from `agents`'s per-scan cache, or on the
/// snapshotted `search_path` if a concurrent `rescan()` started mid-request.
pub(super) fn program_path(
    agents: &agents::Scanner,
    program: &str,
    search_path: &OsStr,
) -> Option<String> {
    let found = match agents.find_program(program) {
        agents::ProgramLookup::Found(path) => Some(path),
        agents::ProgramLookup::Missing => None,
        agents::ProgramLookup::Scanning => agents::find_program(program, search_path),
    };

    found.map(|path| path.to_string_lossy().into_owned())
}

/// The built-in agents, then the custom ones, each with where its program was found on
/// `agents`'s cached search path.
fn agent_views<'a>(
    settings: &'a Settings,
    agents: &agents::Scanner,
    search_path: &OsStr,
) -> Vec<AgentView<'a>> {
    let kept = crate::adapters::root();
    let built_in = BUILT_IN.iter().map(|agent| AgentView {
        name: agent.name,
        command: agent.command,
        built_in: true,
        found: program_path(agents, agent.program, search_path),
        adapter: kept
            .as_deref()
            .and_then(|root| crate::adapters::status(agent.name, root)),
    });
    let custom = settings.custom_agents().iter().map(|agent| AgentView {
        name: &agent.name,
        command: &agent.command,
        built_in: false,
        found: agents::program_of(&agent.command)
            .and_then(|program| program_path(agents, program, search_path)),
        adapter: None,
    });

    built_in.chain(custom).collect()
}

/// Where external tools Postil relies on live on `agents`'s cached search path: `git` for
/// repositories, `npx` for the Claude and Codex adapters, and `gh` for optional draft pull
/// requests.
fn tools_view(agents: &agents::Scanner, search_path: &OsStr) -> ToolsView {
    let find = |program| program_path(agents, program, search_path);
    ToolsView {
        git: find("git"),
        npx: find("npx"),
        gh: find("gh"),
    }
}
