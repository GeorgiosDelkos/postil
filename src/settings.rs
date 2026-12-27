//! The engineer's settings, kept in `<config dir>/settings.json` and edited in the settings
//! dialog (`ui/settings.js`).
//!
//! The file is the engineer's own choices, so it is never replaced behind their back. A file
//! that cannot be read, does not parse, or breaks a rule below (a hand edit gone wrong) leaves
//! the defaults in effect and blocks saving: the dialog says why and offers Reset, which
//! writes the defaults over it on purpose. A file of another format version is treated the same
//! way, so running an older build cannot drop a newer build's settings. A missing file is the
//! defaults, and the first save creates it.
//!
//! The agent notes are sent to, the analyzer, the planner, the plan judge, each reviewer and each
//! entry of a capability tier is a slot: an agent's name and the model it runs
//! (`{"name": "Claude", "model": "opus"}`, `null` for the agent's own default). With no
//! analyzer, analyses go to the agent notes are sent to (docs/review-assist.md, "An analysis
//! run"); with no planner or plan judge, plans go to the agents a Hard lane plans and judges
//! with.
//!
//! How hard the agent thinks is no part of a slot: `effort` gives each job a word, for every
//! model ([`EffortSettings`]).
//!
//! The rules, checked when a [`RawSettings`] becomes a [`Settings`] (`TryFrom`), the only way
//! to make one:
//! - the code font size is 11 to 20 px and the tab width 2, 4 or 8;
//! - a custom agent has a name of 1 to 40 characters, unlike any other agent's name
//!   whatever the case, built-in ones included, and a command of plain words (no quotes)
//!   whose program is a name on the search path or an absolute path;
//! - the enabled agents are known agents, each once;
//! - the agent notes are sent to, the analyzer, the planner, the plan judge, every reviewer, and
//!   every slot of a capability tier (fast, standard, frontier), is an enabled agent. A reviewer
//!   may be listed more than once: each entry is one independent review;
//! - Autopilot syncs every 30 to 3600 s, runs 1 to 4 pipelines at once, launches 1 to 100 a day
//!   at most when limited, and pauses at a quota threshold of 10 to 100 %; the command that checks
//!   a repository is one line of at most 1000 characters, and its repository an absolute path;
//! - a slot's model, when set, is 1 to 200 characters with no space at either end and no
//!   control character. Whether the agent offers it is checked when a run starts, against
//!   the list the agent reports then (`acp`, `Starting::open_session`).

use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::ops::RangeInclusive;
use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::agents::{self, AgentChoice, BUILT_IN};
use crate::effort::{EffortChoice, EffortJob, EffortWord};
use crate::error::{Error, Result};
use crate::files::{Versioned, other_version, parse_versioned, save_json};

/// The format version this build writes.
const VERSION: u32 = 9;

/// The older versions read too: they lack only `effort` (6), `planner` (up to 7) and `planJudge`
/// (up to 8), which take their defaults, and the next save writes the file as [`VERSION`]
/// (decided by the owner on 2026-12-23, for `effort`). An older Postil refuses a newer file by its
/// version, where the field it does not know would fail it.
const VERSIONS_BEFORE: RangeInclusive<u32> = 6..=8;

/// The code font sizes offered, in CSS px. 11 is the smallest Geist Mono size that stays
/// legible on a non-Retina display; 20 fits about 100 columns in the code pane of a 1440 px
/// window.
pub(crate) const FONT_SIZES: RangeInclusive<u8> = 11..=20;

/// The tab widths offered, in columns: the ones in common use.
pub(crate) const TAB_WIDTHS: [u8; 3] = [2, 4, 8];

/// The launches a day the engineer may let Autopilot make at most.
pub(crate) const DAILY_LAUNCHES: RangeInclusive<u8> = 1..=100;

/// The longest custom agent name, in characters. Arbitrary: it fits one row of the dialog.
const MAX_NAME: usize = 40;

/// The longest check command, in characters. Arbitrary: a longer one belongs in a script.
const MAX_CHECK_COMMAND: usize = 1000;

/// The longest model id, in characters. Arbitrary: far above any id an agent reported on
/// 2026-11-26 (the longest, `claude-fable-5-2[1m]`, has 20).
const MAX_MODEL: usize = 200;

/// The window's appearance.
#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Theme {
    /// Follow the system's light or dark appearance.
    System,
    Light,
    Dark,
}

/// Whether agents get team memory: the `agentMemory` switch, as runs take it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TeamMemory {
    /// Explicitly disabled in Settings: never attach `hippius-mem` or recall.
    Off,
    /// Not explicitly configured (`None` in `settings.json`): attach `hippius-mem`
    /// automatically whenever it is installed and ready, staying quiet when absent.
    Auto,
    /// Explicitly enabled in Settings: attach `hippius-mem` if ready, and surface a notice if
    /// missing or broken.
    On,
}

impl TeamMemory {
    /// Whether this setting attaches `hippius-mem` whenever it is ready (`On` or `Auto`).
    pub(crate) fn enabled(self) -> bool {
        matches!(self, Self::On | Self::Auto)
    }

    /// Resolves `Auto` against whether `hippius-mem` is currently ready.
    pub(crate) fn resolve(self, memory_ready: bool) -> bool {
        match self {
            Self::On => true,
            Self::Auto => memory_ready,
            Self::Off => false,
        }
    }
}

/// Capability tier of an `(Agent, Model)` pair for lane orchestration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum CapabilityTier {
    /// Fast / economy models for priority triage and Easy Lane tasks.
    Fast,
    /// Standard workhorse models for day-to-day implementation and peer reviews.
    Standard,
    /// Top-tier Frontier models for Hard Lane planning, plan judging, and final review.
    Frontier,
}

/// Ordered `(Agent, Model)` slots grouped by capability tier.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub(crate) struct ModelTiers {
    pub(crate) fast: Vec<AgentSlot>,
    pub(crate) standard: Vec<AgentSlot>,
    pub(crate) frontier: Vec<AgentSlot>,
}

/// Preferences governing execution lanes and the multi-repo Hub.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub(crate) struct LaneSettings {
    /// Whether Hard Lane pauses after Stage 2 (Plan Judge) for human approval before coding.
    pub(crate) hard_human_gate: bool,
    /// Whether the Hub automatically runs cached Tier-1 AI triage on newly synced items.
    pub(crate) auto_triage: bool,
    /// Hours before a background AI issue evaluation is considered stale and refreshed (1 to 168;
    /// 24 by default). Runs regardless of Autopilot state.
    pub(crate) issue_eval_interval_hours: u16,
}

impl Default for LaneSettings {
    fn default() -> Self {
        Self {
            hard_human_gate: true,
            auto_triage: true,
            issue_eval_interval_hours: 24,
        }
    }
}

/// How hard the agent of each job thinks. One word per job, whatever model does it, since one
/// slot does several jobs.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub(crate) struct EffortSettings {
    plan: EffortWord,
    judge: EffortWord,
    build: EffortWord,
    review: EffortWord,
    map: EffortWord,
    triage: EffortWord,
}

impl Default for EffortSettings {
    fn default() -> Self {
        Self {
            plan: EffortWord::Deep,
            judge: EffortWord::Deep,
            build: EffortWord::Normal,
            review: EffortWord::Normal,
            map: EffortWord::Normal,
            triage: EffortWord::Light,
        }
    }
}

/// Native desktop notification verbosity for proactive Hub events.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) enum NotificationLevel {
    Off,
    #[default]
    HighSignal,
    All,
}

/// Preferences governing proactive background sync, notifications, and Autopilot rules.
#[expect(
    clippy::struct_excessive_bools,
    reason = "settings toggles map 1:1 to persisted JSON switches"
)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub(crate) struct AutopilotSettings {
    /// Master switch for automatic pipeline launches (background sync still runs when off).
    pub(crate) enabled: bool,
    /// Background GitHub sync interval in seconds, 30 to 3600 (a value outside is refused).
    pub(crate) sync_interval_secs: u64,
    /// Native macOS notification verbosity.
    pub(crate) notifications: NotificationLevel,
    /// Maximum concurrent autopilot-launched pipelines globally, 1 to 4 (a value outside is
    /// refused).
    pub(crate) max_concurrent_pipelines: u8,
    /// Defer autopilot launches when any target provider's primary quota window reaches this
    /// percentage, 10 to 100.
    pub(crate) quota_pause_threshold_percent: u8,
    /// The most pipelines Autopilot launches in any 24 hours over every repository, 1 to 100; no
    /// limit when `None`.
    pub(crate) daily_launch_limit: Option<u8>,
    /// Automatically launch read-only PR reviews on newly opened/updated PRs: those ready for
    /// review, and drafts Postil opened (`autopilot::reviews_pull_request`).
    pub(crate) auto_review_prs: bool,
    /// Automatically launch Hard-lane planning (paused at Human Plan Gate) on P0/P1 issues.
    pub(crate) auto_plan_high_priority_issues: bool,
    /// Opt-in write rule: automatically fix failing CI on PRs authored by the current `gh` user.
    pub(crate) auto_fix_my_failing_ci: bool,
    /// Opt-in write rule: automatically implement Easy-lane issues carrying this label as a draft
    /// PR.
    pub(crate) auto_implement_label: Option<String>,
    /// Labels that always suppress autopilot (case-insensitive).
    pub(crate) ignore_labels: Vec<String>,
    /// The command that checks each repository's work before Autopilot opens a pull request or
    /// pushes there, by the repository's root. A repository with none has both left to the
    /// engineer. Kept here and never read from the repository, whose files the work may change.
    pub(crate) check_commands: BTreeMap<String, String>,
}

impl AutopilotSettings {
    /// The percentage of an agent's quota from which nothing more is started with it by itself.
    pub(crate) fn quota_limit(&self) -> f64 {
        f64::from(self.quota_pause_threshold_percent.clamp(10, 100))
    }

    /// The most pipelines Autopilot runs at once, over every repository.
    pub(crate) fn max_pipelines(&self) -> usize {
        usize::from(self.max_concurrent_pipelines.clamp(1, 4))
    }

    /// The label that has Autopilot build an issue, trimmed, if one is set.
    pub(crate) fn implement_label(&self) -> Option<&str> {
        self.auto_implement_label
            .as_deref()
            .map(str::trim)
            .filter(|label| !label.is_empty())
    }

    /// The command that checks the repository at `root`, if one is set.
    pub(crate) fn check_command(&self, root: &Path) -> Option<&str> {
        let real = |path: &Path| path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let root = real(root);

        self.check_commands
            .iter()
            .find(|(path, _)| real(Path::new(path)) == root)
            .map(|(_, command)| command.as_str())
    }

    /// Checks the rules of the check commands (module docs).
    fn check_check_commands(&self) -> std::result::Result<(), String> {
        for (path, command) in &self.check_commands {
            if !Path::new(path).is_absolute() {
                return Err(format!(
                    "a check command's repository must be an absolute path, not {path:?}"
                ));
            }

            if command.trim().is_empty() || command.trim() != command {
                return Err(format!(
                    "the check command of {path} cannot be empty or start or end with a space"
                ));
            }

            if command.chars().any(char::is_control) {
                return Err(format!("the check command of {path} must be one line"));
            }

            if command.chars().count() > MAX_CHECK_COMMAND {
                return Err(format!(
                    "the check command of {path} can be at most {MAX_CHECK_COMMAND} characters"
                ));
            }
        }

        Ok(())
    }
}

impl Default for AutopilotSettings {
    fn default() -> Self {
        Self {
            enabled: false,
            sync_interval_secs: 600,
            notifications: NotificationLevel::HighSignal,
            max_concurrent_pipelines: 2,
            quota_pause_threshold_percent: 80,
            daily_launch_limit: None,
            auto_review_prs: false,
            auto_plan_high_priority_issues: false,
            auto_fix_my_failing_ci: false,
            auto_implement_label: None,
            ignore_labels: vec![
                "wip".to_owned(),
                "do-not-merge".to_owned(),
                "blocked".to_owned(),
            ],
            check_commands: BTreeMap::new(),
        }
    }
}

/// The settings in effect, each rule in the module docs kept: made only from a
/// [`RawSettings`] that passes them, so settings that break one never reach the file, the
/// page, or a run. Serialized as the [`RawSettings`] it holds.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct Settings(RawSettings);

/// The settings as the page sends them and the file stores them, before the rules are
/// checked. A field missing from the file takes its default, so a file written by hand may
/// name only what it changes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields, default)]
pub(crate) struct RawSettings {
    theme: Theme,
    /// Code text size in CSS px; the line height follows it (`ui/app.js`).
    code_font_size: u8,
    /// Columns per tab character in the code view.
    tab_width: u8,
    /// Whether a start without a folder opens the most recent project instead of the
    /// welcome screen.
    reopen_last_project: bool,
    /// Whether Postil asks GitHub once a day whether a newer release exists (`update.rs`).
    /// Checking from the menu works either way.
    check_for_updates: bool,

    /// Agents the engineer added, beside the built-in ones.
    custom_agents: Vec<CustomAgent>,
    /// The names of the agents offered for sending and reviewing. A built-in agent that is
    /// enabled but no longer installed stays listed, marked missing.
    enabled_agents: Vec<String>,
    /// The agent notes are sent to, and its model.
    agent: Option<AgentSlot>,
    /// The agent that analyzes the repository for the map, and its model; `None` for the
    /// agent notes are sent to, with its model.
    analyzer: Option<AgentSlot>,
    /// The agent that writes the plans of plan mode, and its model; `None` for the one a Hard
    /// lane plans with.
    planner: Option<AgentSlot>,
    /// The agent that judges the plans of plan mode, and its model; `None` for the one a Hard
    /// lane judges with, another than the planner when there is one.
    plan_judge: Option<AgentSlot>,
    /// The agents that review the agent's work, in order, each with its model.
    reviewers: Vec<AgentSlot>,

    /// Whether agents get team memory (hippius-mem). `None` (missing or `null` in the file)
    /// enables team memory automatically whenever `hippius-mem` is installed and ready;
    /// `Some(false)` explicitly opts out, and `Some(true)` keeps it on.
    agent_memory: Option<bool>,

    /// Model capability tiers (Fast, Standard, Frontier) used by execution lanes.
    model_tiers: ModelTiers,

    /// How hard the agent of each job thinks.
    effort: EffortSettings,

    /// Execution lane and Hub triage preferences.
    lanes: LaneSettings,

    /// Proactive Hub sync, notifications, and Autopilot rule preferences.
    autopilot: AutopilotSettings,
}

/// A place in the workflow: the agent notes are sent to, or one reviewer. One type for both,
/// so the two cannot drift apart.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct AgentSlot {
    /// The agent's name, an enabled agent.
    name: String,
    /// The model id to set on the agent's session; `None` (`null`, or missing in a file
    /// written by hand) keeps the agent's own default. Always written, so the file and the
    /// page share one shape.
    #[serde(default)]
    model: Option<String>,
}

impl Settings {
    pub(crate) fn theme(&self) -> Theme {
        self.0.theme
    }

    pub(crate) fn reopen_last_project(&self) -> bool {
        self.0.reopen_last_project
    }

    pub(crate) fn check_for_updates(&self) -> bool {
        self.0.check_for_updates
    }

    pub(crate) fn team_memory(&self) -> TeamMemory {
        match self.0.agent_memory {
            Some(true) => TeamMemory::On,
            None => TeamMemory::Auto,
            Some(false) => TeamMemory::Off,
        }
    }

    /// Resolves an unset (`None`) `agent_memory` into a concrete boolean for the page's
    /// settings view so the UI toggle reflects whether `hippius-mem` is currently active.
    pub(crate) fn with_resolved_memory(&self, memory_ready: bool) -> Self {
        let mut resolved = self.clone();
        resolved.0.agent_memory = Some(self.team_memory().resolve(memory_ready));
        resolved
    }

    pub(crate) fn custom_agents(&self) -> &[CustomAgent] {
        &self.0.custom_agents
    }

    /// The names of the agents turned on in the settings, in their order.
    pub(crate) fn enabled_agent_names(&self) -> &[String] {
        &self.0.enabled_agents
    }

    /// Whether the agent called `name` is turned on in the settings.
    pub(crate) fn is_enabled(&self, name: &str) -> bool {
        self.0.enabled_agents.iter().any(|enabled| enabled == name)
    }

    /// The agent notes are sent to, with its command and model.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when none is chosen.
    pub(crate) fn default_agent(&self) -> Result<AgentChoice> {
        let slot = self.0.agent.as_ref().ok_or_else(|| {
            Error::BadRequest("choose the agent notes are sent to in Settings".to_owned())
        })?;
        self.slot_choice(slot)
    }

    /// The agent called `name`, with its command: a one-off choice in the send picker, or the
    /// agent a follow-up starts when no live agent of the run is kept. It runs the default
    /// slot's model when it is the default agent, and its own default model otherwise.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when it is not enabled.
    pub(crate) fn chosen_agent(&self, name: &str) -> Result<AgentChoice> {
        let model = self
            .0
            .agent
            .as_ref()
            .filter(|slot| slot.name == name)
            .and_then(|slot| slot.model.clone());
        self.choice(name, model)
    }

    /// The agent that analyzes the repository, with its command and model: the analyzer, or
    /// the agent notes are sent to when no analyzer is chosen.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when neither is chosen.
    pub(crate) fn analyzer(&self) -> Result<AgentChoice> {
        match &self.0.analyzer {
            Some(slot) => self.slot_choice(slot),
            None => self.default_agent(),
        }
    }

    /// The agent chosen to write plans, with its command and model; `None` when none is.
    pub(crate) fn planner(&self) -> Option<AgentChoice> {
        let slot = self.0.planner.as_ref()?;

        // Never an error: the planner is an enabled agent (`check_choices`).
        self.slot_choice(slot).ok()
    }

    /// The agent chosen to judge plans, as [`Settings::planner`].
    pub(crate) fn plan_judge(&self) -> Option<AgentChoice> {
        let slot = self.0.plan_judge.as_ref()?;

        self.slot_choice(slot).ok()
    }

    /// Ordered candidate agents for background read-only Hub issue evaluation: every enabled
    /// `Fast` capability-tier slot first, then the Analyzer, then the default agent, deduplicated
    /// by `(name, model)`.
    pub(crate) fn issue_evaluator_candidates(&self) -> Vec<AgentChoice> {
        let fast = self.0.model_tiers.fast.iter();
        let choices = fast
            .map(|slot| self.slot_choice(slot))
            .chain([self.analyzer(), self.default_agent()])
            .flatten();

        let mut out: Vec<AgentChoice> = Vec::new();
        for choice in choices {
            if !out
                .iter()
                .any(|c| c.name == choice.name && c.model == choice.model)
            {
                out.push(choice);
            }
        }

        out
    }

    /// The names of the agents `installed` finds, turned on or not: the built-in ones, then the
    /// engineer's own.
    pub(crate) fn found_agents(&self, installed: &dyn Fn(&AgentChoice) -> bool) -> Vec<String> {
        let built_in = BUILT_IN.iter().map(|agent| (agent.name, agent.command));
        let custom = self.custom_agents().iter();
        let custom = custom.map(|agent| (agent.name.as_str(), agent.command.as_str()));

        built_in
            .chain(custom)
            .filter(|(name, command)| {
                installed(&AgentChoice {
                    name: (*name).to_owned(),
                    command: (*command).to_owned(),
                    model: None,
                    effort: EffortChoice::default(),
                })
            })
            .map(|(name, _)| name.to_owned())
            .collect()
    }

    /// These settings as planning reads them, so that it takes an agent found here with nothing
    /// set up first: with no agent turned on, the ones `installed` finds are, the first as the
    /// default. `picked`, the planner the engineer chose for one plan, is turned on too when it
    /// is found here. The slots of agents that are not here go, unless
    /// none is: starting one then says what is missing.
    pub(crate) fn for_planning(
        &self,
        picked: Option<&str>,
        installed: &dyn Fn(&AgentChoice) -> bool,
    ) -> Self {
        let mut raw = self.0.clone();
        let found = self.found_agents(installed);
        if raw.enabled_agents.is_empty() {
            raw.enabled_agents = found;
        } else if let Some(name) = picked
            && found.iter().any(|agent| agent == name)
            && !self.is_enabled(name)
        {
            raw.enabled_agents.push(name.to_owned());
        }

        let mut settings = Self(raw);
        let here: Vec<String> = settings
            .enabled_agent_names()
            .iter()
            .filter(|name| settings.choice(name, None).is_ok_and(|it| installed(&it)))
            .cloned()
            .collect();
        let Some(first) = here.first() else {
            return settings;
        };

        let raw = &mut settings.0;
        let is_here = |slot: &AgentSlot| here.contains(&slot.name);
        let tiers = &mut raw.model_tiers;
        for slots in [
            &mut raw.reviewers,
            &mut tiers.fast,
            &mut tiers.standard,
            &mut tiers.frontier,
        ] {
            slots.retain(is_here);
        }

        raw.planner = raw.planner.take().filter(is_here);
        raw.plan_judge = raw.plan_judge.take().filter(is_here);
        if !raw.agent.as_ref().is_some_and(is_here) {
            raw.agent = Some(AgentSlot {
                name: first.clone(),
                model: None,
            });
        }

        settings
    }

    /// The reviewers, in order, each with its command and model.
    ///
    /// # Errors
    ///
    /// None in practice: every reviewer is an enabled agent (`check_choices`). The `Result`
    /// is [`Settings::choice`]'s.
    pub(crate) fn reviewer_choices(&self) -> Result<Vec<AgentChoice>> {
        self.slot_choices(&self.0.reviewers)
    }

    /// `slots`, in order, each with its command: reviewers the engineer picked for one review.
    ///
    /// # Errors
    ///
    /// As [`Settings::choice`]: a slot names an agent that is not enabled, or a model id the
    /// settings would refuse to save.
    pub(crate) fn slot_choices(&self, slots: &[AgentSlot]) -> Result<Vec<AgentChoice>> {
        slots.iter().map(|slot| self.slot_choice(slot)).collect()
    }

    /// The agent `slot` names, running the slot's model, with its command.
    ///
    /// # Errors
    ///
    /// As [`Settings::choice`].
    fn slot_choice(&self, slot: &AgentSlot) -> Result<AgentChoice> {
        self.choice(&slot.name, slot.model.clone())
    }

    /// Whether `tier` has at least one configured `(Agent, Model)` entry.
    pub(crate) fn has_tier(&self, tier: CapabilityTier) -> bool {
        !self.tier_slots(tier).is_empty()
    }

    /// The raw slots assigned to capability `tier`.
    fn tier_slots(&self, tier: CapabilityTier) -> &[AgentSlot] {
        match tier {
            CapabilityTier::Fast => &self.0.model_tiers.fast,
            CapabilityTier::Standard => &self.0.model_tiers.standard,
            CapabilityTier::Frontier => &self.0.model_tiers.frontier,
        }
    }

    /// The resolved `(Agent, Model)` choices configured for capability `tier`.
    ///
    /// # Errors
    ///
    /// As [`Settings::choice`].
    pub(crate) fn tier_choices(&self, tier: CapabilityTier) -> Result<Vec<AgentChoice>> {
        self.slot_choices(self.tier_slots(tier))
    }

    /// The word the settings give `job`.
    pub(crate) fn effort_word(&self, job: EffortJob) -> EffortWord {
        let effort = &self.0.effort;

        match job {
            EffortJob::Plan => effort.plan,
            EffortJob::Judge => effort.judge,
            EffortJob::Build => effort.build,
            EffortJob::Review => effort.review,
            EffortJob::Map => effort.map,
            EffortJob::Triage => effort.triage,
        }
    }

    /// `choice` with the effort the settings give `job`.
    pub(crate) fn for_job(&self, choice: AgentChoice, job: EffortJob) -> AgentChoice {
        AgentChoice {
            effort: EffortChoice::Auto(self.effort_word(job)),
            ..choice
        }
    }

    /// Execution lane and Hub triage preferences.
    pub(crate) fn lanes(&self) -> &LaneSettings {
        &self.0.lanes
    }

    /// Proactive Hub sync, notifications, and Autopilot preferences.
    pub(crate) fn autopilot(&self) -> &AutopilotSettings {
        &self.0.autopilot
    }

    /// The command of the agent called `name`, when it is a custom one.
    pub(crate) fn custom_command(&self, name: &str) -> Option<&str> {
        self.custom_agents()
            .iter()
            .find(|agent| agent.name == name)
            .map(|agent| agent.command.as_str())
    }

    /// The agent called `name` running `model`, with its command.
    ///
    /// # Errors
    ///
    /// [`Error::BadRequest`] when it is not enabled or `model` breaks the model-id rule.
    pub(crate) fn choice(&self, name: &str, model: Option<String>) -> Result<AgentChoice> {
        check_model_id(name, model.as_deref()).map_err(Error::BadRequest)?;
        if !self.is_enabled(name) {
            return Err(Error::BadRequest(format!(
                "turn {name} on in Settings before sending to it"
            )));
        }

        let built_in = agents::built_in(name).map(|agent| agent.command);
        let command = built_in
            .or_else(|| self.custom_command(name))
            .expect("an enabled agent is a known one: the settings passed check_choices");

        Ok(AgentChoice {
            name: name.to_owned(),
            command: command.to_owned(),
            model,
            effort: EffortChoice::default(),
        })
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::try_from(RawSettings::default()).expect("the default settings keep every rule")
    }
}

impl TryFrom<RawSettings> for Settings {
    /// The rule `raw` breaks, in words for the dialog.
    type Error = String;

    /// Checks the rules in the module docs.
    fn try_from(raw: RawSettings) -> std::result::Result<Self, Self::Error> {
        if !FONT_SIZES.contains(&raw.code_font_size) {
            return Err(format!(
                "the code font size must be {} to {} px, not {}",
                FONT_SIZES.start(),
                FONT_SIZES.end(),
                raw.code_font_size
            ));
        }

        if !TAB_WIDTHS.contains(&raw.tab_width) {
            // Destructured, so a change to the offered widths fails to compile here until
            // the message follows it.
            let [narrow, middle, wide] = TAB_WIDTHS;

            return Err(format!(
                "the tab width must be {narrow}, {middle} or {wide}, not {}",
                raw.tab_width
            ));
        }

        raw.check_custom_agents()?;
        raw.check_choices()?;
        check_range(
            "lanes issueEvalIntervalHours",
            1..=168,
            raw.lanes.issue_eval_interval_hours,
        )?;
        let autopilot = &raw.autopilot;
        check_range(
            "autopilot syncIntervalSecs",
            30..=3600,
            autopilot.sync_interval_secs,
        )?;
        check_range(
            "autopilot maxConcurrentPipelines",
            1..=4,
            autopilot.max_concurrent_pipelines,
        )?;
        check_range(
            "autopilot quotaPauseThresholdPercent",
            10..=100,
            autopilot.quota_pause_threshold_percent,
        )?;
        if let Some(limit) = autopilot.daily_launch_limit {
            check_range("autopilot dailyLaunchLimit", DAILY_LAUNCHES, limit)?;
        }
        autopilot.check_check_commands()?;

        Ok(Self(raw))
    }
}

/// Checks that `value`, the setting called `name`, is in `range`.
fn check_range<T: Copy + PartialOrd + std::fmt::Display>(
    name: &str,
    range: std::ops::RangeInclusive<T>,
    value: T,
) -> std::result::Result<(), String> {
    if range.contains(&value) {
        return Ok(());
    }

    Err(format!(
        "{name} must be {} to {}, not {value}",
        range.start(),
        range.end()
    ))
}

impl RawSettings {
    fn check_custom_agents(&self) -> std::result::Result<(), String> {
        let mut names: Vec<&str> = BUILT_IN.iter().map(|agent| agent.name).collect();
        for agent in &self.custom_agents {
            let name = agent.name.as_str();
            if name.trim().is_empty() || name.trim() != name {
                return Err(format!(
                    "an agent name cannot be empty or start or end with a space: {name:?}"
                ));
            }

            if name.chars().count() > MAX_NAME {
                return Err(format!(
                    "an agent name can be at most {MAX_NAME} characters: {name:?}"
                ));
            }

            if names
                .iter()
                .any(|known| known.to_lowercase() == name.to_lowercase())
            {
                return Err(format!("there is already an agent called {name:?}"));
            }

            check_agent_command(name, &agent.command)?;
            names.push(name);
        }
        Ok(())
    }

    fn check_choices(&self) -> std::result::Result<(), String> {
        let known = |name: &str| {
            agents::built_in(name).is_some()
                || self.custom_agents.iter().any(|agent| agent.name == name)
        };
        for (index, name) in self.enabled_agents.iter().enumerate() {
            if !known(name) {
                return Err(format!("there is no agent called {name:?} to enable"));
            }
            if self.enabled_agents[..index].contains(name) {
                return Err(format!("{name:?} is enabled twice"));
            }
        }

        if let Some(agent) = &self.agent {
            self.check_slot(agent, |name| format!("notes cannot go to {name:?}"))?;
        }

        if let Some(analyzer) = &self.analyzer {
            self.check_slot(analyzer, |name| format!("{name:?} cannot analyze"))?;
        }

        if let Some(planner) = &self.planner {
            self.check_slot(planner, |name| format!("{name:?} cannot plan"))?;
        }

        if let Some(judge) = &self.plan_judge {
            self.check_slot(judge, |name| format!("{name:?} cannot judge plans"))?;
        }

        for reviewer in &self.reviewers {
            self.check_slot(reviewer, |name| format!("{name:?} cannot review"))?;
        }

        for (tier, slots) in [
            ("fast", &self.model_tiers.fast),
            ("standard", &self.model_tiers.standard),
            ("frontier", &self.model_tiers.frontier),
        ] {
            for slot in slots {
                self.check_slot(slot, |name| {
                    format!("{name:?} cannot be assigned to the {tier} tier")
                })?;
            }
        }

        Ok(())
    }

    /// Checks one slot: its agent is enabled, and its model id keeps the rule. `cannot` says
    /// what an agent of that name that is not enabled cannot do.
    fn check_slot(
        &self,
        slot: &AgentSlot,
        cannot: impl FnOnce(&str) -> String,
    ) -> std::result::Result<(), String> {
        if !self.enabled_agents.contains(&slot.name) {
            let cannot = cannot(&slot.name);
            return Err(format!("{cannot}: it is not an enabled agent"));
        }

        check_model_id(&slot.name, slot.model.as_deref())
    }
}

/// Checks the command of the agent called `name`: plain words (no quotes, split on
/// whitespace as it is) whose program is a name on the search path or an absolute path. The
/// rule for a custom agent's command, also applied to the wizard's unsaved custom agents
/// before their models are asked for.
pub(crate) fn check_agent_command(name: &str, command: &str) -> std::result::Result<(), String> {
    let Some(program) = agents::program_of(command) else {
        return Err(format!("the agent {name:?} needs a command"));
    };

    // A relative path would be looked up from Postil's working directory (`/` when
    // started from the Finder) but run from the project's, so it names two files.
    if program.contains('/') && !program.starts_with('/') {
        return Err(format!(
            "the program of {name:?} must be a name on the search path or an absolute path, \
             not {program}"
        ));
    }

    if command.contains(['"', '\'', '\\']) {
        return Err(format!(
            "the command of {name:?} cannot hold quotes or backslashes: it is split on spaces \
             as it is"
        ));
    }

    Ok(())
}

/// Checks the model id of the agent called `name`, when it has one (module docs). The id
/// travels to the agent as it is, so a stray space or newline from a hand edit would name a
/// model no agent offers.
fn check_model_id(name: &str, model: Option<&str>) -> std::result::Result<(), String> {
    let Some(model) = model else {
        return Ok(());
    };

    let length = model.chars().count();
    if length == 0
        || length > MAX_MODEL
        || model.trim() != model
        || model.chars().any(char::is_control)
    {
        return Err(format!(
            "the model of {name:?} must be 1 to {MAX_MODEL} characters, with no space at either \
             end and no control character: {model:?}",
        ));
    }

    Ok(())
}

impl Default for RawSettings {
    fn default() -> Self {
        Self {
            theme: Theme::System,
            // The size the code view had before it was a setting.
            code_font_size: 13,
            tab_width: 4,
            reopen_last_project: false,
            // On: a release may fix what an agent can reach, and the check sends nothing.
            check_for_updates: true,
            custom_agents: Vec::new(),
            enabled_agents: Vec::new(),
            agent: None,
            analyzer: None,
            planner: None,
            plan_judge: None,
            reviewers: Vec::new(),
            agent_memory: None,
            model_tiers: ModelTiers::default(),
            effort: EffortSettings::default(),
            lanes: LaneSettings::default(),
            autopilot: AutopilotSettings::default(),
        }
    }
}

/// An agent the engineer added.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CustomAgent {
    pub(crate) name: String,
    /// The command that starts it as an ACP server: a program and its arguments, split on
    /// whitespace.
    pub(crate) command: String,
}

/// The file: read with `S` = [`RawSettings`], written with `S` = `&Settings`.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SettingsFile<S> {
    version: u32,
    settings: S,
}

/// The settings in effect, and why the file was not used when it was not.
#[derive(Debug, Clone)]
pub(crate) struct Loaded {
    pub(crate) settings: Settings,
    /// Set when the file exists but cannot be used; saving is blocked until Reset.
    pub(crate) problem: Option<String>,
    /// A fingerprint of the file's text ([`revision_of`]), empty when there is no file or
    /// it cannot be read. A save names the revision it started from.
    pub(crate) revision: String,
    /// Whether no settings file exists yet, so the startup wizard opens on first launch.
    pub(crate) first_run: bool,
}

/// Reads the settings from `file`. Never fails: a file that cannot be used gives the defaults
/// and the reason (see the module docs).
pub(crate) fn load(file: &Path) -> Loaded {
    let (read, revision) = read(file);
    let (settings, problem, first_run) = match read {
        Ok(Some(settings)) => (settings, None, false),
        Ok(None) => (Settings::default(), None, true),
        Err(problem) => (
            Settings::default(),
            Some(format!(
                "{problem}. The defaults are in use, and saving is off until the file is fixed \
                 or reset."
            )),
            false,
        ),
    };

    Loaded {
        settings,
        problem,
        revision,
        first_run,
    }
}

/// The file's settings (`None` when there is no file) or why the file cannot be used, and
/// its revision.
fn read(file: &Path) -> (std::result::Result<Option<Settings>, String>, String) {
    match fs::read_to_string(file) {
        Ok(json) => {
            let revision = revision_of(&json);
            (parse(file, &json).map(Some), revision)
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => (Ok(None), String::new()),
        Err(error) => (
            Err(format!("{} cannot be read: {error}", file.display())),
            String::new(),
        ),
    }
}

/// A fingerprint of the file's text: FNV-1a, 64 bits, in hex. Not a defence against anyone;
/// it tells two versions of a small file apart, and is the same in every build, so two
/// Postil versions open at once agree on it.
fn revision_of(json: &str) -> String {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0100_0000_01b3;

    let hash = json.bytes().fold(OFFSET, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(PRIME)
    });

    format!("{hash:016x}")
}

fn parse(file: &Path, json: &str) -> std::result::Result<Settings, String> {
    let shown = file.display();
    let stored: SettingsFile<RawSettings> = parse_versioned(json.as_bytes(), VERSION)
        .or_else(|error| match error {
            Versioned::Other(version) if VERSIONS_BEFORE.contains(&version) => {
                parse_versioned(json.as_bytes(), version)
            }
            other => Err(other),
        })
        .map_err(|error| match error {
            Versioned::Other(version) => {
                format!("{shown} is {}", other_version(version, VERSION))
            }
            Versioned::Parse(error) => format!("{shown} is not valid settings JSON: {error}"),
        })?;
    Settings::try_from(stored.settings)
        .map_err(|problem| format!("{shown} breaks a rule: {problem}"))
}

/// Writes `settings` to `file`, if the file is still at `revision`: the one the change
/// started from. Another window, or a hand edit, may have changed it since, and saving the
/// whole settings over that would drop the other change without a word. The check and the
/// write are not one step: within a process saves take `Site`'s settings lock one at a time,
/// but two Postil processes saving in the same instant can both pass it, and the later wins.
///
/// # Errors
///
/// - [`Error::SettingsChanged`] when the file is no longer at `revision`; nothing is
///   written.
/// - [`Error::SettingsLocked`] when the file on disk cannot be used (see the module docs);
///   nothing is written.
/// - [`Error::WriteSettings`] when the file cannot be written.
pub(crate) fn save(file: &Path, settings: &Settings, revision: &str) -> Result<()> {
    let (read, current) = read(file);
    if current != revision {
        return Err(Error::SettingsChanged);
    }

    if let Err(problem) = read {
        return Err(Error::SettingsLocked(problem));
    }

    write(file, settings)
}

/// Writes the defaults to `file`, over whatever it holds, if it is still at `revision`, as
/// the engineer saw it: a fix made since by hand or in another window is not reset unseen.
/// A file that cannot be used is reset all the same: that is what Reset is for.
///
/// # Errors
///
/// [`Error::SettingsChanged`] when the file is no longer at `revision`, and nothing is
/// written; [`Error::WriteSettings`] when the file cannot be written.
pub(crate) fn reset(file: &Path, revision: &str) -> Result<()> {
    if read(file).1 != revision {
        return Err(Error::SettingsChanged);
    }
    write(file, &Settings::default())
}

fn write(file: &Path, settings: &Settings) -> Result<()> {
    let stored = SettingsFile {
        version: VERSION,
        settings,
    };
    save_json(file, &stored).map_err(|source| Error::WriteSettings {
        path: file.to_owned(),
        source,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    #[test]
    fn the_revision_is_fnv_1a_so_every_build_agrees_on_it() {
        // FNV-1a 64-bit of "" and "a" in the FNV reference test suite (test_fnv.c by Landon
        // Curt Noll, the fnv1a_64 vectors).
        assert_eq!(revision_of(""), "cbf29ce484222325");
        assert_eq!(revision_of("a"), "af63dc4c8601ec8c");
    }

    #[test]
    fn the_file_is_pretty_json_ending_in_a_newline_byte_for_byte() {
        let dir = crate::testing::TempDir::new("settings-bytes");
        let file = dir.path().join("settings.json");
        let raw: RawSettings = serde_json::from_value(serde_json::json!({
            "theme": "dark",
            "codeFontSize": 14,
            "tabWidth": 2,
            "reopenLastProject": true,
            "customAgents": [{ "name": "Local", "command": "local-agent --acp" }],
            "enabledAgents": ["Claude", "Local"],
            "agent": { "name": "Local" },
            "analyzer": { "name": "Claude", "model": "sonnet" },
            "reviewers": [
                { "name": "Claude", "model": "opus" },
                { "name": "Claude", "model": null },
            ],
            "agentMemory": true,
        }))
        .unwrap();
        let settings = Settings::try_from(raw).unwrap();

        save(&file, &settings, "").unwrap();

        let expected = r#"{
  "version": 9,
  "settings": {
    "theme": "dark",
    "codeFontSize": 14,
    "tabWidth": 2,
    "reopenLastProject": true,
    "checkForUpdates": true,
    "customAgents": [
      {
        "name": "Local",
        "command": "local-agent --acp"
      }
    ],
    "enabledAgents": [
      "Claude",
      "Local"
    ],
    "agent": {
      "name": "Local",
      "model": null
    },
    "analyzer": {
      "name": "Claude",
      "model": "sonnet"
    },
    "planner": null,
    "planJudge": null,
    "reviewers": [
      {
        "name": "Claude",
        "model": "opus"
      },
      {
        "name": "Claude",
        "model": null
      }
    ],
    "agentMemory": true,
    "modelTiers": {
      "fast": [],
      "standard": [],
      "frontier": []
    },
    "effort": {
      "plan": "deep",
      "judge": "deep",
      "build": "normal",
      "review": "normal",
      "map": "normal",
      "triage": "light"
    },
    "lanes": {
      "hardHumanGate": true,
      "autoTriage": true,
      "issueEvalIntervalHours": 24
    },
    "autopilot": {
      "enabled": false,
      "syncIntervalSecs": 600,
      "notifications": "highSignal",
      "maxConcurrentPipelines": 2,
      "quotaPauseThresholdPercent": 80,
      "dailyLaunchLimit": null,
      "autoReviewPrs": false,
      "autoPlanHighPriorityIssues": false,
      "autoFixMyFailingCi": false,
      "autoImplementLabel": null,
      "ignoreLabels": [
        "wip",
        "do-not-merge",
        "blocked"
      ],
      "checkCommands": {}
    }
  }
}
"#;
        assert_eq!(fs::read_to_string(&file).unwrap(), expected);
    }

    #[test]
    fn a_check_command_is_one_line_for_an_absolute_path_and_found_by_its_repository() {
        let settings = |path: &str, command: &str| {
            let raw: RawSettings = serde_json::from_value(serde_json::json!({
                "autopilot": { "checkCommands": { path: command } },
            }))
            .unwrap();
            Settings::try_from(raw)
        };

        let refused = |path: &str, command: &str| settings(path, command).unwrap_err();
        assert!(refused("api", "npm test").contains("absolute path"));
        assert!(refused("/work/api", " ").contains("cannot be empty"));
        assert!(refused("/work/api", "npm test\nrm x").contains("one line"));
        assert!(refused("/work/api", &"x".repeat(1001)).contains("at most 1000"));

        let dir = TempDir::new("settings-check-command");
        let link = dir.path().join("link");
        let real = dir.path().join("real");
        fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let set = settings(link.to_str().unwrap(), "npm test").unwrap();
        assert_eq!(set.autopilot().check_command(&real), Some("npm test"));
        assert_eq!(set.autopilot().check_command(dir.path()), None);
    }

    #[test]
    fn a_daily_launch_limit_is_one_to_a_hundred_or_none() {
        let settings = |limit: serde_json::Value| {
            let raw: RawSettings = serde_json::from_value(serde_json::json!({
                "autopilot": { "dailyLaunchLimit": limit },
            }))
            .unwrap();

            Settings::try_from(raw).map(|settings| settings.autopilot().daily_launch_limit)
        };

        assert_eq!(settings(serde_json::Value::Null), Ok(None));
        assert_eq!(settings(100.into()), Ok(Some(100)));
        for refused in [0, 101] {
            let why = settings(refused.into()).unwrap_err();
            assert!(why.contains("must be 1 to 100"), "{why}");
        }
    }

    #[test]
    fn issue_evaluator_prefers_fast_tier_then_analyzer_then_default_agent() {
        let with_fast: RawSettings = serde_json::from_value(serde_json::json!({
            "enabledAgents": ["Claude", "Codex"],
            "agent": { "name": "Claude", "model": "opus" },
            "analyzer": { "name": "Claude", "model": "sonnet" },
            "modelTiers": {
                "fast": [{ "name": "Codex", "model": "mini" }],
                "standard": [],
                "frontier": []
            }
        }))
        .unwrap();
        let settings = Settings::try_from(with_fast).unwrap();
        let candidates: Vec<_> = settings
            .issue_evaluator_candidates()
            .into_iter()
            .map(|c| (c.name, c.model))
            .collect();
        assert_eq!(
            candidates,
            vec![
                ("Codex".to_owned(), Some("mini".to_owned())),
                ("Claude".to_owned(), Some("sonnet".to_owned())),
                ("Claude".to_owned(), Some("opus".to_owned())),
            ]
        );

        let with_analyzer: RawSettings = serde_json::from_value(serde_json::json!({
            "enabledAgents": ["Claude"],
            "agent": { "name": "Claude", "model": "opus" },
            "analyzer": { "name": "Claude", "model": "sonnet" },
            "modelTiers": { "fast": [], "standard": [], "frontier": [] }
        }))
        .unwrap();
        let analyzer = Settings::try_from(with_analyzer)
            .unwrap()
            .issue_evaluator_candidates();
        assert_eq!(
            (analyzer[0].name.as_str(), analyzer[0].model.as_deref()),
            ("Claude", Some("sonnet"))
        );

        let default_only: RawSettings = serde_json::from_value(serde_json::json!({
            "enabledAgents": ["Claude"],
            "agent": { "name": "Claude", "model": "opus" },
            "analyzer": null,
            "modelTiers": { "fast": [], "standard": [], "frontier": [] }
        }))
        .unwrap();
        let fallback = Settings::try_from(default_only)
            .unwrap()
            .issue_evaluator_candidates();
        assert_eq!(
            (fallback[0].name.as_str(), fallback[0].model.as_deref()),
            ("Claude", Some("opus"))
        );
    }
}
