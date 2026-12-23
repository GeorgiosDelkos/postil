//! What a prompt says differently to each agent.
//!
//! The prompts of the stages (`lane.rs`, `review.rs`, `plans.rs`), of the asks, memory drafts
//! and analyses (`notes.rs`, `run/prompts.rs`) and of the Hub's evaluations (`hub/eval.rs`) are
//! the same for every agent and model. What an agent's own tools make different is here, so a
//! prompt never names an agent. An agent this file does not name, a custom one or one just added
//! to the catalog, gets the strict wording. It is wording alone: what an agent may do is decided
//! by the permission answers (`run/events.rs`) and the sandbox, whatever its prompt says.

/// The wording one agent's prompts take.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct PromptProfile {
    /// Whether the agent is told, in a run that only reads, that it may search with shell
    /// commands that read.
    reads_with_commands: bool,
}

impl PromptProfile {
    /// The profile of an agent nobody has checked. `agy acp` and Grok end their whole turn when
    /// Postil refuses a command (issues #335 and #295), so an agent is told to run none unless
    /// it is known to go on after a refusal.
    const STRICT: Self = Self {
        reads_with_commands: false,
    };

    /// The profile of the agent the settings call `agent`.
    pub(crate) fn of(agent: &str) -> Self {
        match agent {
            // Claude Code may have no search tool but its shell. It runs commands that only read
            // without asking, and goes on with its turn after a refusal (run logs of December
            // 2026: told to run none, planners reported that they could not search).
            "Claude" => Self {
                reads_with_commands: true,
            },
            _ => Self::STRICT,
        }
    }

    /// How the agent of a run that only reads may search the repository: whole sentences, for
    /// a prompt's opening paragraph.
    ///
    /// A command can fail to start inside Postil's sandbox when an organization keeps Claude
    /// Code's own on there (`sandbox_apply: Operation not permitted`), so the wording says how to
    /// go on. Claude Code runs `git log -S 'text'` without asking but asks for `git log -S'text'`
    /// and `git log -n3`, which Postil refuses (2.1.357), so the wording asks for the space.
    pub(crate) const fn read_only_rule(self) -> &'static str {
        if self.reads_with_commands {
            "Search with your file-read and search tools, or with shell commands that only read \
             (`ls`, `cat`, `grep`, `find`, `git log`, `git diff`, `git show`, `git blame`). Put \
             a space between a short option and its value (`git log -S 'text' -n 3`), or the \
             command may be refused. Run no command that writes a file, changes git or GitHub, \
             uses the network, or builds or tests the project. When a command is refused or \
             cannot start, go on without it."
        } else {
            "Do not run shell or terminal commands (`git`, `ls`, `find`, `grep`, `bash`, etc. are \
             disabled in read-only mode and will be automatically rejected); use only your \
             built-in file-read and search tools."
        }
    }

    /// What a run that only reads refuses its agent of commands, as one item of a list of what it
    /// may not do, for an agent that stopped on a refusal ([`crate::run::go_on_prompt`]).
    pub(crate) const fn refused_commands(self) -> &'static str {
        if self.reads_with_commands {
            "run commands that do more than read"
        } else {
            "run commands"
        }
    }

    /// [`Self::read_only_rule`] as one item of a list of what not to do, for the paragraph that
    /// names the agent's skills: a skill's own steps may run more than the stage allows.
    pub(crate) const fn read_only_skill_rule(self) -> &'static str {
        if self.reads_with_commands {
            "do not run commands that do more than read"
        } else {
            "do not run shell or terminal commands"
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only an agent known to go on after a refused command is told it may run any: every other
    /// built-in agent, and any custom one, keeps the strict rule.
    #[test]
    fn only_claude_is_told_it_may_search_with_commands() {
        for agent in crate::agents::BUILT_IN.iter().map(|agent| agent.name) {
            let strict = PromptProfile::of(agent) == PromptProfile::STRICT;
            assert_eq!(strict, agent != "Claude", "{agent}");
        }

        for custom in ["My agent", "claude", "Claude 2", ""] {
            assert_eq!(PromptProfile::of(custom), PromptProfile::STRICT, "{custom}");
        }
    }

    /// An agent that stopped on a refusal is not told its commands are all refused when its
    /// prompt let it run some.
    #[test]
    fn what_is_refused_after_a_stop_agrees_with_what_the_prompt_allowed() {
        assert_eq!(
            PromptProfile::of("Claude").refused_commands(),
            "run commands that do more than read"
        );
        assert_eq!(PromptProfile::STRICT.refused_commands(), "run commands");
    }
}
