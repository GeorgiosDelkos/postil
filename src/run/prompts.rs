//! The words Postil writes around the engineer's: what a fresh agent is told of a thread before
//! a follow-up or a memory draft (docs/design.md, "Follow-ups"), what a prompt of notes asked
//! once its fixed words are taken off, and a prompt as the ACP content an agent receives.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::path::Path;
use std::sync::Arc;

use crate::acp::ContentBlock;
use crate::notes::{self, Prompt};
use crate::profile::PromptProfile;
use crate::report;
use crate::run::log::Run;
use crate::run::pull;
use crate::skills;
use crate::standards;
use crate::thread::Mode;

/// The files a fresh agent's prompt links in a thread in `mode`: every file its runs edited.
/// Edits a read-only run made were undone: there is no file to link for them.
pub(super) fn thread_files(thread: &[Arc<Run>], mode: Mode) -> Vec<String> {
    match mode {
        Mode::Work => edited_once(thread),
        Mode::Read => Vec::new(),
    }
}

/// The files the runs of `thread` edited, each once, in the order first edited.
pub(super) fn edited_once(thread: &[Arc<Run>]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for run in thread {
        for path in run.state().edited_paths() {
            if seen.insert(path.clone()) {
                files.push(path);
            }
        }
    }

    files
}

/// What a memory draft asks before the note it drafts from (docs/review-assist.md, "Postil
/// writes memory"). The owner chose a draft over the note's raw text: a note written for one
/// agent in one moment does not stand on its own. The block's shape is what `run/log.rs`
/// (`draft_of`) reads.
///
/// `note` is quoted as a prompt quotes a note, and `profile` says how the agent may search.
fn draft_ask(note: &str, profile: PromptProfile) -> String {
    let read_only = profile.read_only_rule();

    format!(
        "The engineer wants to record what this work taught as a team memory: a note that \
         teammates and their agents recall later, without this conversation. Draft it from the \
         note below and what you know of the work on it.\nDo not edit, create or delete any \
         file, do not commit, and do not call any tool that writes team memory: the engineer \
         reads your draft, edits it, and saves it. {read_only}\nWrite one self-contained fact: \
         a decision, a convention, a gotcha, a reference, or context, with its reason and where \
         it applies. End your reply with a ```json block holding one object: \
         {{\"summary\": \"one line, with the words a teammate would search for\", \"body\": \
         \"the fact in full\"}}. When the fact is about a function or a type, name it in the \
         summary as the code spells it, in backticks, a method with its type (`Runner::send`): \
         Postil can then show the memory beside its definition.\n\n{note}"
    )
}

/// The prompt of a memory draft about `note` to a fresh agent of `profile` in a thread in
/// `mode`: the thread so far ([`thread_so_far`]), then [`draft_ask`].
pub(super) fn fresh_draft(
    thread: &[Arc<Run>],
    note: &str,
    mode: Mode,
    profile: PromptProfile,
) -> String {
    let mut prompt = thread_so_far(thread, mode, None);
    write!(prompt, "\n{}", draft_ask(note, profile)).expect("writing to a String cannot fail");
    prompt
}

/// The prompt of a follow-up that goes to a fresh agent in a thread in `mode`: the thread so
/// far ([`thread_so_far`], with `pipeline` when the thread is a pipeline's), then the
/// engineer's `text`, then the ask for a report ([`report_ask`]), or, in a thread that only
/// reads, the rule that nothing is changed ([`notes::ask_rules`], as
/// `profile` words it).
pub(super) fn fresh_follow_up(
    thread: &[Arc<Run>],
    text: &str,
    mode: Mode,
    pipeline: Option<&str>,
    profile: PromptProfile,
) -> String {
    let mut prompt = thread_so_far(thread, mode, pipeline);
    let ending = match (mode, pipeline) {
        // The whole ask: the thread's first run is a stage, whose prompt this agent is not
        // shown (`thread_so_far`), so there is no first request to be reminded of.
        (Mode::Work, Some(_)) => report::ASK.to_owned(),
        (Mode::Work, None) => report_ask(&thread[0].state().header.prompt).to_owned(),
        (Mode::Read, _) => notes::ask_rules(profile),
    };
    write!(prompt, "\nThe engineer now asks:\n\n{text}\n\n{ending}")
        .expect("writing to a String cannot fail");

    prompt
}

/// What a fresh agent is told of a thread in `mode` before what it is asked: each run's prompt
/// and reply in order. The diffs stay out: the agent reads the files as they are now, linked
/// after the text.
///
/// A pipeline's thread starts with `pipeline`, what its stages were given and left
/// (`Runner::pipeline_so_far`), in place of the thread's first run. That run is one stage of
/// several, whichever the follow-up named, and its prompt is that stage's alone: a reviewer's
/// tells it to change nothing, which is no word to an agent asked to go on with the work.
fn thread_so_far(thread: &[Arc<Run>], mode: Mode, pipeline: Option<&str>) -> String {
    // The page tells a fresh follow-up's prompt from a kept agent's by its start
    // (`ui/status.js`, `freshAgent`), whatever the sentence.
    let mut prompt = String::from(match (mode, pipeline) {
        (_, Some(_)) => {
            "You are continuing work other coding agents did in this repository, as the \
             stages of one pipeline; their conversations are gone. Here is the task they were \
             given and what they left, then what was asked of the work since and what was \
             answered, oldest first. Read the files for their current state.\n"
        }
        (Mode::Work, None) => {
            "You are continuing work another coding agent did in this repository; its \
             conversation is gone. Here is what it was asked and what it answered, oldest \
             first. Read the files for their current state.\n"
        }
        (Mode::Read, None) => {
            "You are continuing a conversation another coding agent had about this \
             repository; it is gone. Here is what it was asked and what it answered, oldest \
             first. Read the files for their current state.\n"
        }
    });
    if let Some(pipeline) = pipeline {
        write!(prompt, "\n{}\n", pipeline.trim_end()).expect("writing to a String cannot fail");
    }

    // A pipeline's stage run is told above; the follow-ups of it are the thread's own turns.
    let turns = &thread[usize::from(pipeline.is_some()).min(thread.len())..];
    for run in turns {
        let state = run.state();
        // Without the line about team memory or the previous agent's skill directive, which are
        // instructions to that agent and may not apply to this one.
        let asked = state.header.follow_up.as_ref().map_or_else(
            || {
                let without_skills = skills::remove_directive(&state.header.prompt);
                let without_standards = standards::remove_block(&without_skills);
                notes::without_team_memory(&without_standards)
            },
            |follow_up| {
                if pull::written_by_postil(&follow_up.text) {
                    standards::remove_block(&follow_up.text)
                } else {
                    follow_up.text.clone()
                }
            },
        );
        write!(
            prompt,
            "\n{} was asked:\n\n{}\n\nIt answered:\n\n{}\n",
            state.header.id,
            asked.trim_end(),
            state.reply().trim()
        )
        .expect("writing to a String cannot fail");
    }

    prompt
}

/// What ends a fresh agent's follow-up prompt, given the prompt the thread started with: a
/// reminder of the report that prompt asked for, or the whole ask when it holds no
/// `report::ASK` as worded now (a thread that started before a change to the wording).
fn report_ask(first_prompt: &str) -> &'static str {
    if first_prompt.contains(report::ASK) {
        report::ASK_AGAIN
    } else {
        report::ASK
    }
}

/// What a prompt of notes asks, without the words every such prompt starts with: the
/// introduction, the line about team memory and the ask for a report. A prompt that does not
/// start with them is given whole.
pub(super) fn notes_asked(prompt: &str) -> &str {
    prompt
        .strip_prefix(notes::INTRO)
        .map(|rest| rest.strip_prefix(notes::TEAM_MEMORY).unwrap_or(rest))
        .and_then(|rest| rest.strip_prefix(report::ASK))
        .map_or(prompt, |rest| {
            standards::strip_block(skills::strip_directive(rest))
        })
}

/// The prompt as ACP content: the text, then a link to each file with notes. Every agent
/// accepts both block types, so no capability check is needed.
pub(super) fn prompt_blocks(prompt: &Prompt, root: &Path) -> Vec<ContentBlock> {
    let links = prompt.files.iter().map(|path| ContentBlock::ResourceLink {
        uri: file_uri(&root.join(path)),
        name: path.clone(),
    });
    std::iter::once(ContentBlock::Text {
        text: prompt.text.clone(),
    })
    .chain(links)
    .collect()
}

/// A `file://` URI for an absolute path, with every byte outside RFC 3986's unreserved set
/// and `/` percent-encoded.
fn file_uri(path: &Path) -> String {
    let mut uri = String::from("file://");
    for &byte in path.as_os_str().as_encoded_bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/".contains(&byte) {
            uri.push(char::from(byte));
        } else {
            uri.push_str(&format!("%{byte:02X}"));
        }
    }
    uri
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh agent sees the thread's first prompt as history: a reminder suffices when that
    /// prompt asked for the report, and a thread whose first prompt holds no ask as worded now
    /// needs the whole ask.
    #[test]
    fn a_fresh_follow_up_of_a_thread_whose_prompt_holds_no_ask_gets_the_whole_ask() {
        let asked = format!("Address every note.\n{}\n[N1] a.txt", report::ASK);
        assert_eq!(report_ask(&asked), report::ASK_AGAIN);
        assert_eq!(report_ask("Address every note.\n\n[N1] a.txt"), report::ASK);
    }
}
