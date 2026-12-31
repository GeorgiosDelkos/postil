# Postil

[![test](https://github.com/GeorgiosDelkos/postil/actions/workflows/test.yml/badge.svg)](https://github.com/GeorgiosDelkos/postil/actions/workflows/test.yml)
[![check](https://github.com/GeorgiosDelkos/postil/actions/workflows/check.yml/badge.svg)](https://github.com/GeorgiosDelkos/postil/actions/workflows/check.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

Postil is a native macOS workbench for manual code review and everyday agentic engineering.
You can open local git repositories, read and search code, attach snippet-anchored notes or
read-only questions, send notes to coding agents over the
[Agent Client Protocol](https://agentclientprotocol.com) (ACP) in isolated git worktrees, and
triage GitHub Issues and Pull Requests through multi-stage Easy/Middle/Hard pipelines with Plan
Gates, PR diff review, and CI fix loops — all in one window.

A postil is a note written in the margin of a text.

![Postil's changes view: the diff a run made to two files, with the note it addressed under the
changed lines, and the Run tab on the right.](docs/screenshot.png)

Postil keeps you in control of review, planning, and shipping while coding agents handle the
edits in isolated worktrees (with an "Open in Editor" escape hatch whenever you want to tweak a
line directly).

> **Status:** early (0.1.0). macOS only. The app is built from source, and can be signed and
> notarized with your own Developer ID (see [Build and run](#build-and-run)); there is no
> published release yet.

## Contents

- [How it works](#how-it-works)
- [Requirements](#requirements)
- [Build and run](#build-and-run)
- [Agents](#agents)
- [Keyboard](#keyboard)
- [Where Postil keeps its data](#where-postil-keeps-its-data)
- [Development](#development)
- [Project layout](#project-layout)
- [License](#license)

## How it works

1. **Open** a repository: `postil .`, the Open Folder dialog, a recent project, or a folder
   dropped on the window. A folder that is not a repository is offered `git init`.
2. **Read** the code: a file tree, a fuzzy finder, and a code pane with syntax colors for Rust,
   JavaScript, TypeScript, Python, Go, JSON, TOML and shell (Bash).
3. **Note** a line range: select lines and press `c` (or right-click, Add note), type, and
   press `Cmd-Enter`. A note keeps the text of its lines, so it follows that text when the file
   changes. For a note on a whole file or folder, right-click it in the file tree and choose
   Add Note (or press `c` on its row). Like a line note, it is saved first so you can
   decide when and how to send it.
4. **Send** notes to an agent. The eye in the dock shows the exact prompt the agent will receive.
   A single note can also be sent from its card or its dialog. Each send starts a thread: the
   agent works in a git worktree of its own, on a branch `postil/r<n>-<slug>` that starts at
   your last commit, never in your working tree. The worktree gets your ignored build folders
   (`target/`, `node_modules/`) as copy-on-write clones, so it builds warm and takes no disk
   until a build changes them. The repository needs one commit before the first send.
5. **Watch** the run in the Run tab: the agent's plan, every tool call, its questions and its
   reply. Postil allows the agent's tool calls itself; only a question the agent asks waits for
   you.
6. **Verify** the result:
   - **Changes:** a run's dialog shows what the run changed as a diff per file, with your notes
     beside the changed lines. Postil commits the thread's worktree as each run ends, so each
     run is a commit on the thread's branch.
   - **Apply or Discard:** Apply in a run's dialog writes the thread's changes into your
     working tree, uncommitted and unstaged, all or nothing; Discard drops them. Either one
     deletes the worktree. The branch stays until the thread's last note is deleted.
   - **Follow-ups:** ask the same agent for more from the run's dialog. The follow-up goes to
     the same conversation while the agent is still running.
   - **Reviews:** send a run's work to a chain of reviewer agents. Every reviewer but the last
     proposes findings without changing files; the last judges them and makes the changes it
     accepts.
   - **Resolve** a note when you are done with it, or write a new note on the change itself.

Every view uses small cards; a card opens a dialog with everything about its note or run.

## Requirements

- macOS (the app uses the system WebKit through [wry](https://github.com/tauri-apps/wry)), in
  a logged-in desktop session: started over SSH, or anywhere else without a display, it says
  so and exits 1.
- [Rust](https://rustup.rs). The toolchain is pinned in `rust-toolchain.toml` (1.100.1);
  rustup installs it on the first build.
- git, on the `PATH`.
- macOS 15 or later for `scripts/install.sh`, which moves an older copy to the Trash with
  macOS's `trash`.
- [Node.js](https://nodejs.org) 21 or later, for the page's tests and for the agents started
  with `npx`. CI pins 26.13.0, and so does `.nvmrc` (`nvm use`): Node 22 stops the end-to-end
  tests after two minutes, as it counts a test's time limit against the whole file.
- At least one ACP agent (see [Agents](#agents)).
- Optional: the [GitHub CLI](https://cli.github.com) (`gh`), signed in, for pull requests,
  the Hub and Autopilot; and `hippius-mem` for team memory. Postil works without either and
  says what is missing where it would use it. The Hub's cards recall memories through Postil's
  persistent `hippius-mem` MCP server first and fall back to `hippius-mem recall` when the
  server is unavailable (docs/review-assist.md, "Postil shows memory").

## Build and run

```sh
git clone https://github.com/GeorgiosDelkos/postil.git
cd postil
cargo run --release -- /path/to/a/repository
```

`postil` with no folder shows your projects.

```text
usage: postil [DIR] [--bench FILE]
```

`--bench FILE` opens the window on `DIR`'s repository, shows `FILE`, scrolls through it, lays
out a 200-node map, prints the measurements (`launch_to_paint_ms`, then the page's report as
JSON) and quits: exit 1 when the map's layout misses its budget, or when the run does not
finish within two minutes. It brings its window to the front: WebKit gives a window hidden
behind others no frames to measure.

To build a macOS app bundle with the icon:

```sh
scripts/bundle.sh
open target/release/Postil.app
```

To build it and install it in `/Applications` (or `~/Applications` when `/Applications` is not
writable), moving an older copy to the Trash:

```sh
scripts/install.sh
```

These local builds are unsigned, and need no certificate: they run on the Mac that built them,
which is all a contributor needs. Only the official `Postil.app` on the releases page is signed
and notarized, and only the repository's owner makes it.

That official copy updates itself from the releases page: **Postil › Check for Updates…**, and
once a day in the background unless Settings turns that off. It installs a download only when
it is signed with the same Developer ID team as the running app and notarized; a copy you built
yourself only tells you that a release exists. [docs/updates.md](docs/updates.md) has the
checks.

### Releases (owner only)

Releases are built in CI: pushing a tag `vX.Y.Z` that matches the version in `Cargo.toml` runs
`.github/workflows/release.yml`, which signs and notarizes the app with the owner's Developer ID
and publishes a zip of it with its SHA-256 (`SHA256SUMS.txt`). Running the workflow by hand is a
dry run with no release. Three things keep this to the owner:

- a ruleset lets only the repository's admins create, move or delete a tag `v*`;
- the workflow's jobs run only in this repository and only for the owner's account, so they are
  skipped in a fork and for anyone else;
- the certificate and the notarization key are secrets of the repository's `release`
  environment, which the owner must approve for each run. They are not repository secrets, and
  no pull request's workflow can read them.

[docs/releasing.md](docs/releasing.md) has the steps, and [docs/updates.md](docs/updates.md) how to
go back to the previous version.

`scripts/sign.sh` is what that workflow runs. With a Developer ID certificate of your own it
signs a bundle on your Mac too, so that it opens on other Macs without a Gatekeeper warning, but
such a build is yours, not a release of Postil: do not hand it on as one. Store your App Store
Connect API key in the keychain once (keep the `.p8` file outside the repository, and delete it
after):

```sh
xcrun notarytool store-credentials postil \
  --key /path/to/AuthKey_XXXXXXXXXX.p8 --key-id XXXXXXXXXX --issuer xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx
```

Then set these, and `scripts/install.sh` signs and notarizes before it installs
(`scripts/sign.sh` signs a bundle on its own):

```sh
export POSTIL_SIGN_IDENTITY="Developer ID Application: Your Name (TEAMID)"
export POSTIL_NOTARY_PROFILE=postil
```

Without `POSTIL_NOTARY_PROFILE` it signs only.

## Agents

Postil talks to any agent that speaks ACP over stdio. It detects these on the `PATH` and lists
them in Settings (`Cmd-,`):

| Agent       | Command it runs                                |
| ----------- | ---------------------------------------------- |
| Claude      | `npx -y @agentclientprotocol/claude-agent-acp` |
| Codex       | `npx -y @zed-industries/codex-acp`             |
| Antigravity | `agy acp`                                      |
| Grok        | `grok agent stdio`                             |
| OpenCode    | `opencode acp`                                 |

Claude and Codex speak ACP through an adapter from npm. Postil installs each under
`~/.postil/adapters`, looks for a newer release as it starts and every hour, and starts the
agent from that copy in place of `npx`, so you update only the agent's own program. Until the
first install is done, or without `npm`, the command runs as the table shows it.

You can add any other agent by name and command in Settings. Settings also choose the agent
notes go to by default and the reviewers, in order, for a review, each with a model picked from
the list the agent itself reports ("Agent default" keeps the agent's own). A model the agent no
longer offers fails the run at start and says which ones it offers. Each agent signs in on its
own: if a run fails at start, run the agent's command in a terminal once.

## Keyboard

| Keys                 | Action                                                                         |
| -------------------- | ------------------------------------------------------------------------------ |
| `Cmd-1` / `Cmd-2` / `Cmd-3` | The timeline / The code / The map                                       |
| `Cmd-K`              | Find or do anything: work, files and commands                                  |
| `Space`              | On the timeline, open the next item that waits for you                         |
| `Cmd-O` / `Cmd-Shift-O`   | Open a folder / Switch project                                            |
| `Cmd-B` / `Opt-Cmd-B`     | Toggle the Files sidebar / Toggle the right-hand panel (Notes, Workbench) |
| `Cmd-P` / `Cmd-E`    | Find a file (`file:line`) / Recent files (MRU) switcher                        |
| `Cmd-F` / `Cmd-G`    | Find in current file or Changes diff (`Aa` / `.*`) / Go to line (`:line`)      |
| `Cmd-Shift-F`        | Search across the repository (`git grep`)                                      |
| `Cmd-Shift-M`        | Open or close the map                                                          |
| `Cmd-\`              | Focus mode: the code alone, centered                                           |
| `Cmd-click`, `Cmd-[` / `]` | Go to definition and navigate jump/file history                          |
| `j` / `k`, `v`, `gg` / `G` | Keyboard line cursor, visual line-range selection, top / bottom of file  |
| `c` / `q`            | Write a change note / Ask a read-only question on selected lines, a tree row or the file |
| `n` / `p`            | Next / previous step or hunk in Changes view                                   |
| `Cmd-Enter`          | Save a note; in a dialog, send it or save the edit                             |
| `Cmd-Shift-Enter`    | Open the send step; press again to send                                        |
| `Esc`                | Close a dialog, find bar, send step, or overlay view; stop the run the Run tab shows |
| Arrow keys, `Home` / `End` | In a set of choices (Issues / PRs, a setting's options, a time range), choose the next, previous, first or last |
| `Right Option` (hold)| On-device voice dictation / voice commands                                     |
| `Cmd-Shift-U`        | Usage and live provider quotas                                                 |
| `Cmd-,`              | Settings                                                                       |

## Where Postil keeps its data

Postil writes nothing into your working tree until you Apply a thread. Its files are plain
JSON, so a script or an agent can read and write them too.

| File                                   | What it holds                                  |
| -------------------------------------- | ---------------------------------------------- |
| `<git dir>/postil/review.json`         | The notes of the working tree                  |
| `<git dir>/postil/runs/R<n>.jsonl`     | Each run's log: its prompt and every event     |
| `<git dir>/postil/threads.json`        | Each thread's worktree, branch and state       |
| `<git dir>/postil/folders.json`        | The folders open in the file list              |
| `<git dir>/postil/analysis.json`       | The repository's diagrams and their citations  |
| `<git dir>/postil/pipelines.json`      | The Hub's pipelines, their stages and gates    |
| `<git dir>/postil/pipelines/<id>.diff` | A pipeline's pull request diff                 |
| `<git dir>/postil/owners/<pid>.lock`   | Cross-window pipeline ownership locks          |
| `<git dir>/postil/pr-reviews/PR<n>.json` | Draft review comments on a pull request      |
| `<git dir>/postil/hub-cache.json`      | The Hub's last snapshot of issues and PRs      |
| `<git dir>/postil/snapshot/index`      | The index Postil writes snapshots through      |
| `~/.postil/worktrees/<repo>-<id>/r<n>` | Each open thread's worktree                    |
| `~/.postil/trash/`                     | Worktrees of ended threads, being deleted      |
| `~/.config/postil/settings.json`       | Agents, the default agent, reviewers, the look |
| `~/.config/postil/layout.json`         | The widths of the panes                        |
| `~/.config/postil/panics.log`          | Errors in Postil's own code, secrets masked   |
| `~/.config/postil/quota.json`          | Each agent's last read account limits          |
| `~/.config/postil/recent.json`         | The projects, which the Hub follows            |
| `~/.config/postil/update.json`         | When GitHub was last asked for an update       |
| `~/.config/postil/usage.jsonl`         | Each run's tokens and cost                     |
| `~/.config/postil/usage-scan-cache.json` | Cached transcript scan summaries             |
| `~/.config/postil/hub.json`            | The repositories the Hub monitors              |
| `~/.config/postil/hub-events.json`     | The Hub's event feed                           |
| `~/.config/postil/plans.json`          | Hub Planning Mode sessions and drafts          |
| `~/.config/postil/autopilot-history.json` | What Autopilot did, and why (last 200)      |
| `~/.config/postil/autopilot-state.json` | Autopilot's pause, pending queue, dedup keys  |

`<git dir>` is the repository's `.git` directory, or the worktree's own git directory for a
linked worktree, so each worktree keeps its own notes. `~/.config` is `$XDG_CONFIG_HOME` when
that is set. A repository on another volume than your home folder keeps its worktrees in
`.postil/` at that volume's root instead, since clones work only within one volume. A run's
commits are on its thread's branch. Runs from before threads had worktrees snapshot as git
trees that no ref holds, so `git gc` may prune them after its prune period (two weeks by
default).

## Development

```sh
scripts/check.sh fast                # rustfmt, comment width, layout, oxlint, oxfmt, page tests
scripts/check.sh clippy              # clippy with all features and with none, warnings denied
scripts/check.sh test                # cargo test --locked --lib
RUSTDOCFLAGS="-D warnings" cargo doc --no-deps --locked --all-features
cargo test --locked --all-features   # Rust tests, and the page's tests through Node
cargo test --locked --no-default-features --test cli_errors
shellcheck scripts/*.sh .claude/hooks/*.sh   # 0.11.0
actionlint                           # 1.7.12
zizmor --offline .github/workflows   # 1.29.0
```

These are CI's commands, at the versions CI pins. `scripts/check.sh` holds most of them, each
part named in its header (`scripts/check.sh` alone runs `all`), and CI's jobs run the same
parts, so a command or a pinned version is changed there once. In debug builds you can also set
`POSTIL_UI_DIR=ui` to load frontend HTML/CSS/JS directly from disk without recompiling.

[prek](https://github.com/j178/prek) (`cargo install --locked prek`)
runs CI's lints (rustfmt, comment width, layout check, clippy, rustdoc, oxlint, oxfmt, shellcheck, actionlint, zizmor) on
every commit from
`.pre-commit-config.yaml`, once `prek install` has been run in the clone.

The Rust tests run end to end: they drive the app's HTTP routes against real git repositories
in temporary directories and a fake ACP agent (`tests/fake-agent.mjs`) over real pipes. One
ignored test runs a real agent:
`POSTIL_REAL_AGENT='<command>' cargo test real_agent -- --ignored`.

To see what a prompt, a model or an effort does to an agent's work, run the prompt set: 15 small
tasks with known answers (`tests/prompt-set/`), scored by the planted bugs found, false findings,
hidden checks passed, traps named and time. It is run by hand and uses the agent's quota, so it
only says what it would run until it is given `--go`:

```sh
scripts/prompt-set.sh --agent Claude --effort deep --task review
```

The window itself (the event loop, the webview, the menu bar) is built only on the main thread
of a logged-in macOS session, which `cargo test` does not run tests on. `tests/window.rs` opens
it for real through `postil --bench`, for a few seconds; it is ignored unless asked for. The
screen must not be locked: macOS draws nothing then, and the page never paints.

```sh
cargo test --locked --test window -- --ignored
```

CI runs it on the macOS runner's desktop session, in the same job as the other Rust tests.

The page's end-to-end tests (`tests/e2e/page.test.js`) click through the page in Playwright's
WebKit while a run streams, against real sites served over HTTP on localhost by
`src/site/tests/page_e2e.rs`. They catch clicks lost to a node the page replaced while it drew
the run again, which the page's unit tests cannot. They need Playwright and its WebKit build,
installed once into `tests/e2e/`, the one place in the repository with npm packages:

```sh
(cd tests/e2e && npm ci --ignore-scripts && npx --no-install playwright-core install webkit)
cargo test --locked page_end_to_end -- --ignored
```

They run one after another. `POSTIL_E2E_SHARD=1/3` in front of the command runs the first of three
parts, as CI does with the three side by side.

Before a pull request is marked ready, run mutation testing over its changes and kill or
explain each surviving mutant, with the cargo-mutants CI pins:

```sh
cargo install --locked cargo-mutants@27.1.0
git diff origin/main...HEAD -- src > /tmp/pr.diff
cargo mutants --in-diff /tmp/pr.diff
```

`.cargo/mutants.toml` leaves out the mutants no such run can catch, each with its reason: the
window's own code, which only `tests/window.rs` reaches, and one equivalent mutant. It also
leaves out the guard in `kill_group` (`src/child.rs`), whose mutants are never run: one
would signal the test's own process group, or every process the user owns.

CI runs formatting (on Linux), clippy and the tests (on macOS) for every pull request that is
ready for review, and `cargo deny` (advisories, licenses, bans, sources) when the dependencies
change and every night. A draft's jobs are skipped, and GitHub counts a skipped check as
passed, so `check` and `test` each end in a gate job (`gate / check`, `gate / test`) that posts
the commit status the ruleset requires, `ci-passed/check` or `ci-passed/test`: `success` only
when every job before it succeeded. A PR whose jobs were all skipped never gets the status, and cannot merge. To run
`cargo deny` here, with the version CI pins:

```sh
cargo install --locked cargo-deny@0.19.0
cargo deny --locked check
```

Every day CI also runs the tests on the nightly toolchain, and after `cargo update` with
deprecations denied (`.github/workflows/scheduled.yml`).

[`docs/design.md`](docs/design.md) is the design: the loop, the data structures, the ACP
integration, runs, reviews, follow-ups, the changes view, and the decisions with their reasons.
Read it before a change of any size.

## Project layout

| Path                   | What it is                                                         |
| ---------------------- | ------------------------------------------------------------------ |
| `src/main.rs`          | The `postil` command                                               |
| `src/shell.rs`         | The window, the webview, and the workers that answer the page      |
| `src/site.rs`, `src/site/` | The HTTP routes the page calls, and their tests                |
| `src/acp.rs`, `src/acp/` | The ACP client: starting an agent, prompts, permissions, questions |
| `src/run.rs`, `src/run/` | Runs: sending notes, the run log, follow-ups, snapshots          |
| `src/thread.rs`        | Threads: their worktrees, branches, record, Apply and Discard      |
| `src/clone.rs`         | Copy-on-write clones of build folders (one of three `unsafe` modules) |
| `src/review.rs`        | Review chains: prompts and findings                                |
| `src/notes.rs`         | Notes and `review.json`                                            |
| `src/repo.rs`, `src/repo/` | git: the file list, snapshots, bounded commands, diffs         |
| `src/anchor.rs`        | Finding a note's lines again in the file as it is now              |
| `src/highlight.rs`     | Syntax colors (single-file & batched) with a shared watchdog       |
| `src/definitions.rs`   | Go to definition: an index of where each name is defined           |
| `src/adapters.rs`      | Installing Claude's and Codex's ACP adapters and keeping them current |
| `src/agents.rs`        | Detecting the agents on the `PATH`                                 |
| `src/sandbox.rs`       | macOS Seatbelt wrapper for PRs, Autopilot's work and issue planning |
| `src/settings.rs`      | Settings and `settings.json`                                       |
| `src/analysis.rs`, `src/analysis/` | Diagrams of the repository: prompts, checks, updates   |
| `src/hub.rs`, `src/hub/` | The Hub: monitored repositories, cache, sync, scoring, events    |
| `src/plans.rs`         | Hub Planning Mode sessions, Judge reviews, and `plans.json`        |
| `src/autopilot.rs`     | Autopilot: what the Hub's events start without a click             |
| `src/lane.rs`          | Pipeline lanes and the agents each stage runs                      |
| `src/github.rs`, `src/github/` | `gh`: issues, pull requests, checks and reviews            |
| `src/memory.rs`, `src/memory/` | Team memory through `hippius-mem`                          |
| `src/usage.rs`, `src/usage/` | Tokens, cost and quota, Postil's and the agents' own         |
| `src/profile.rs`       | What a prompt says differently to each agent                       |
| `src/standards.rs`, `src/skills.rs` | The engineering standards and skills in agent prompts |
| `src/dictation.rs`, `src/dictation/` | On-device dictation (optional `dictation` feature, `unsafe` module) |
| `src/limits.rs`        | Raises the open-file limit agents inherit (another `unsafe` module) |
| `src/menu.rs`, `src/dialog.rs` | The menu bar and the Open Folder dialog                    |
| `src/update.rs`        | Updates from GitHub Releases, verified before they are installed   |
| `ui/`, `ui/styles/`    | The page: plain HTML, modular CSS partials, and ES modules         |
| `tests/`               | The fake ACP agent, and the command-line, window and page tests    |
| `scripts/bundle.sh`    | Builds `Postil.app`                                                |
| `scripts/install.sh`   | Builds `Postil.app` and installs it in `/Applications`             |
| `scripts/sign.sh`      | Signs `Postil.app` with a Developer ID, and notarizes it           |
| `scripts/oxlint-layout.mjs` | The layout rule's blank line before a return, for oxlint      |
| `tools/layout-check/`  | The same check for the Rust, a crate outside Postil's build        |

## License

MIT. See [LICENSE](LICENSE).
