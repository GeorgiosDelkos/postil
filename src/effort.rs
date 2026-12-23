//! How hard an agent thinks: the effort a run asks for, and how it becomes one of the levels
//! the agent offers (docs/design.md, "Effort per job").
//!
//! Effort belongs to the job, not to the model slot: one Frontier slot plans, judges and
//! builds. The settings give each job a word ([`EffortWord`]), and a run or a plan may pick an
//! exact level in its place ([`EffortChoice`]). The levels are read from the agent's own
//! `thought_level` select as a session opens ([`EffortOffer`]), since they depend on the model
//! and change with the agents' releases: none is written down here per model, only the order
//! of the names in use ([`ORDER`]).

use serde::{Deserialize, Serialize};

/// The level names Postil can put in order, from the least effort to the most. An agent's own
/// order says nothing: ACP makes it the agent's preference, and Grok lists the highest first.
const ORDER: [&str; 7] = ["none", "minimal", "low", "medium", "high", "xhigh", "max"];

/// The value Claude's and OpenCode's selects offer for "whatever the model recommends": it is
/// no level of its own.
const UNSET: &str = "default";

/// The longest level name taken, in characters. Arbitrary: far above any name an agent
/// reported on 2026-12-23 (the longest, `default`, has 7).
const MAX_LEVEL: usize = 40;

/// How hard a job is to be thought about, as the settings say it for every model at once.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum EffortWord {
    /// One level below the model's default.
    Light,
    /// The model's default: nothing is sent.
    #[default]
    Normal,
    /// One level above the model's default.
    Deep,
}

/// What a run is for, as far as its effort goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EffortJob {
    /// A Hard lane's plan, and Planning Mode's planner.
    Plan,
    /// The judge of a plan, of a lane's reviews, and of a review of notes.
    Judge,
    /// Writing the code: an implementing stage, a pull request's fixes, a run of notes.
    Build,
    /// A reviewer that proposes findings.
    Review,
    /// The analyzer that draws the map.
    Map,
    /// The Hub's evaluation of an issue.
    Triage,
}

/// The effort a run asks for. The default asks for nothing, as every run did before there was
/// a choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum EffortChoice {
    /// The job's word, made a level of the model's when the session opens.
    Auto(EffortWord),
    /// A level picked for this run or plan alone.
    Level(String),
}

impl Default for EffortChoice {
    fn default() -> Self {
        Self::Auto(EffortWord::Normal)
    }
}

impl EffortChoice {
    /// The level picked when there is one, else the job's `word`: the pick comes first. A
    /// blank pick is none.
    pub(crate) fn picked_or(level: Option<&str>, word: EffortWord) -> Self {
        level
            .map(str::trim)
            .filter(|level| !level.is_empty())
            .map_or(Self::Auto(word), |level| Self::Level(level.to_owned()))
    }

    /// Whether it is the default, which files leave out.
    pub(crate) fn asks_nothing(&self) -> bool {
        *self == Self::default()
    }
}

/// Checks a level picked on the page. Whether the model offers it is known only when the run
/// starts, and one it does not offer runs at the model's default.
pub(crate) fn check_level(level: Option<&str>) -> Result<(), String> {
    let Some(level) = level else {
        return Ok(());
    };
    if level.chars().count() > MAX_LEVEL || level.chars().any(char::is_control) {
        return Err(format!(
            "an effort level must be at most {MAX_LEVEL} characters, with no control character: \
             {level:?}"
        ));
    }

    Ok(())
}

/// The effort select a session offers for the model it is on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct EffortOffer {
    /// The option's id, which `session/set_config_option` names.
    pub(crate) id: String,
    /// The value in effect, when the agent says.
    pub(crate) current: Option<String>,
    /// The values offered, in the agent's order.
    pub(crate) values: Vec<String>,
    /// The level the agent recommends for the model, when it says.
    pub(crate) recommended: Option<String>,
}

impl EffortOffer {
    pub(crate) fn offers(&self, level: &str) -> bool {
        self.values.iter().any(|value| value == level)
    }

    /// The level the session runs at when nothing is sent: the current one, or the recommended
    /// one while the current value is only "default". `None` when neither names a level.
    pub(crate) fn default_level(&self) -> Option<&str> {
        self.current
            .as_deref()
            .filter(|current| *current != UNSET)
            .or(self.recommended.as_deref())
            .filter(|level| *level != UNSET)
    }

    /// The level to set for `word`; `None` to leave the session as it is. `Light` and `Deep`
    /// take the nearest level offered below and above the default, never `none` or `max`. With
    /// no step to take, a default that is not known, or a level offered whose place in the
    /// order is not known, nothing changes.
    pub(crate) fn step(&self, word: EffortWord) -> Option<&str> {
        let from = rank(self.default_level()?)?;
        let ranked = self
            .levels()
            .map(|level| Some((rank(level)?, level)))
            .collect::<Option<Vec<_>>>()?;
        let steps = ranked
            .into_iter()
            .filter(|(_, level)| !matches!(*level, "none" | "max"));

        match word {
            EffortWord::Normal => None,
            EffortWord::Light => steps.filter(|(at, _)| *at < from).max(),
            EffortWord::Deep => steps.filter(|(at, _)| *at > from).min(),
        }
        .map(|(_, level)| level)
    }

    /// The offer as the page shows it, before a run: what each word comes to, and the levels
    /// to pick from, the least effort first and the unknown names last.
    pub(crate) fn view(&self) -> EffortView {
        let mut levels: Vec<String> = self.levels().map(str::to_owned).collect();
        levels.sort_by_key(|level| rank(level).unwrap_or(ORDER.len()));

        let normal = self.default_level().map(str::to_owned);
        let step = |word| {
            self.step(word)
                .map(str::to_owned)
                .or_else(|| normal.clone())
        };

        EffortView {
            light: step(EffortWord::Light),
            deep: step(EffortWord::Deep),
            normal,
            levels,
        }
    }

    /// The values that name a level.
    fn levels(&self) -> impl Iterator<Item = &str> {
        self.values
            .iter()
            .map(String::as_str)
            .filter(|value| *value != UNSET)
    }
}

/// Where `level` is in [`ORDER`]; `None` for a name Postil does not know.
fn rank(level: &str) -> Option<usize> {
    ORDER.iter().position(|known| *known == level)
}

/// What a model's effort setting comes to, for the page. No levels: the model has none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub(crate) struct EffortView {
    pub(crate) levels: Vec<String>,
    /// The level each word runs at; `None` when the agent does not say which one that is.
    pub(crate) light: Option<String>,
    pub(crate) normal: Option<String>,
    pub(crate) deep: Option<String>,
}

/// The effort a session runs at once it is open. Empty for an agent that reports none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct EffortRan {
    /// The level in effect, as the agent reports it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) level: Option<String>,
    /// Why it is not the level asked for, when it is not.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) notice: Option<String>,
}

impl EffortRan {
    pub(crate) fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The session stayed at the level `offer` has as current, for the reason `why`: the
    /// model's default, unless it was `reopened`, which leaves it where it was.
    pub(crate) fn unchanged(offer: &EffortOffer, why: &str, reopened: bool) -> Self {
        let at = offer.default_level();
        let stayed = match at {
            Some(level) if reopened => format!("it stayed at {level}"),
            None if reopened => "it stayed as it was".to_owned(),
            Some(level) => format!("it ran at its default, {level}"),
            None => "it ran at its default".to_owned(),
        };

        Self {
            level: offer.current.clone(),
            notice: Some(format!("{why}, so {stayed}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(current: &str, values: &[&str]) -> EffortOffer {
        EffortOffer {
            id: "effort".to_owned(),
            current: Some(current.to_owned()),
            values: values.iter().map(|&value| value.to_owned()).collect(),
            recommended: None,
        }
    }

    /// The levels `Light` and `Deep` set.
    fn steps(offer: &EffortOffer) -> (Option<&str>, Option<&str>) {
        assert_eq!(offer.step(EffortWord::Normal), None);

        (offer.step(EffortWord::Light), offer.step(EffortWord::Deep))
    }

    #[test]
    fn light_and_deep_are_the_nearest_levels_offered_beside_the_default() {
        for (current, values, light, deep) in [
            // Grok's order, highest first.
            (
                "high",
                &["xhigh", "high", "medium", "low"][..],
                Some("medium"),
                Some("xhigh"),
            ),
            // Gaps are stepped over.
            (
                "medium",
                &["minimal", "medium", "xhigh"],
                Some("minimal"),
                Some("xhigh"),
            ),
            ("none", &["none", "high", "default"], None, Some("high")),
            // Never `none` or `max`, and no step past the last level.
            ("low", &["none", "low", "max"], None, None),
            ("high", &["low", "medium", "high"], Some("medium"), None),
            ("max", &["high", "max"], Some("high"), None),
        ] {
            assert_eq!(
                steps(&offer(current, values)),
                (light, deep),
                "{current} of {values:?}"
            );
        }
    }

    #[test]
    fn an_unknown_default_or_level_changes_nothing() {
        let levels = ["default", "low", "medium", "high"];
        assert_eq!(steps(&offer("default", &levels)), (None, None));
        assert_eq!(steps(&offer("turbo", &["low", "high"])), (None, None));
        assert_eq!(
            steps(&offer("medium", &["low", "turbo", "medium", "high"])),
            (None, None)
        );

        let silent = EffortOffer {
            current: None,
            ..offer("", &levels)
        };
        assert_eq!(steps(&silent), (None, None));

        // The agent's own recommendation says what its "default" is.
        let recommended = EffortOffer {
            recommended: Some("medium".to_owned()),
            ..offer("default", &levels)
        };
        assert_eq!(steps(&recommended), (Some("low"), Some("high")));
    }

    #[test]
    fn the_page_is_shown_the_levels_in_order_and_what_each_word_comes_to() {
        let view = offer("high", &["default", "max", "high", "turbo", "low"]).view();
        assert_eq!(view.levels, ["low", "high", "max", "turbo"]);
        assert_eq!(
            view.light.as_deref(),
            Some("high"),
            "an unknown name: no step"
        );

        let view = offer("high", &["max", "xhigh", "high", "low"]).view();
        assert_eq!(
            (view.light, view.normal, view.deep),
            (
                Some("low".to_owned()),
                Some("high".to_owned()),
                Some("xhigh".to_owned())
            )
        );
    }

    #[test]
    fn a_pick_comes_before_the_jobs_word() {
        let deep = EffortWord::Deep;
        assert_eq!(
            EffortChoice::picked_or(Some("low"), deep),
            EffortChoice::Level("low".to_owned())
        );
        for none in [None, Some(" ")] {
            assert_eq!(
                EffortChoice::picked_or(none, deep),
                EffortChoice::Auto(deep)
            );
        }
    }
}
