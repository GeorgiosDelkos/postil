# Postil: design plan

Status: 2026-12-12. The UI layer is decided (a system webview through wry, core in Rust).
Milestones 0 to 6 are built; milestones 7 to 10 are in `docs/review-assist.md`. Section "Decisions" lists what is settled and what is still assumed.

Mockups: HTML pages the owner keeps privately, not in this repository. The Dusk redesign of
every view and dialog, chosen by the owner on 2026-12-09, is a second such page.

What comes after milestone 6 is designed in `docs/review-assist.md` (2026-11-25): reviewer
aids, the map of a repository, team memory and voice, as milestones 7 to 10. Where that
document changes a rule of this one (a second accent color, a second module with `unsafe`,
third-party JavaScript in the page, `mcpServers` no longer empty, a middle pane split into
diagram and code), it says so, and this
document is amended when each is built.

## The problem in one sentence

An engineer opens a local repository, reads code, attaches notes to line ranges, sends the
collected notes to a coding agent over ACP, watches the agent work, and checks the resulting
changes: in one fast native window.

Everything below traces back to that sentence. The app is a reader with a notes tray, an agent
panel, and a multi-repo Hub for Issues, Planning Mode, and Pull Request diff review. It is not a
text editor or an IDE: the engineer reads, plans, reviews, and ships while coding agents handle
edits in isolated worktrees.

## Not in scope

- Editing code by hand. The agent edits; the engineer reads, notes, and reviews (with an "Open in
  Editor" escape hatch for one-off tweaks).
- A terminal, LSP, debugger, extensions, or plugin system.
- Two agents in one working tree. Each thread gets a worktree of its own (section
  "Worktrees", milestone 6), so threads run side by side.

## The loop

1. **Open.** `postil .` in a repository; or `postil` alone, which shows the projects: a tile
   for each, the open one lit by how it stands, and Open (`Cmd-O`, the native dialog). A folder
   dropped on the window opens too. A folder outside any repository gets an offer to make it one (`git init`). One
   window shows one project; opening another replaces it, and the project name in the top bar
   leads back to the projects. The file list comes from `git ls-files` plus untracked
   files that are not ignored; the tree also keeps each file deleted and not yet committed,
   whether only on the disk or staged (`git rm`, a rename's source), with its `D`. A file in
   conflict has a `U`.
2. **Read.** A file tree on the left, a fuzzy finder on `Cmd-P`, one code pane with syntax colors.
   Diff in the dock shows every uncommitted change against `HEAD` (against nothing before the first
   commit), new files included unless git cannot read them all, which the view then says, in the
   Changes view, from `GET /api/working-diff`, or with `?path=` those of one
   file, read and bounded as a run's diff is (section "The changes view"), and read again when
   the window takes the focus. The line over the
   code has a bead for each of the last 24 commits that touched the file
   (`GET /api/file/commits?path=`) and an amber one at its end for what is not committed; a
   bead shows what it changed (`GET /api/file/commit?path=&id=`, `ui/file-history.js`).
3. **Note.** Select lines (drag in the gutter, drag across the code text, or move with
   `j`/`k`/`ArrowDown`/`ArrowUp`, `gg`/`G`, `Shift` extend, and `v` visual mode),
   press `c` or right-click and choose Add note, type, `Cmd-Enter`. The note composer opens
   in the margin beside the selected lines, or over the code's right edge while the margin is
   closed, and stays in sight when its lines scroll away. The right-click menu
   also copies the selection (code only, never the line numbers) and its `path:lines`
   reference. `Cmd-E` opens the MRU recent-files switcher; `Cmd-F` supports case-sensitive (`Aa`)
   and regex (`.*`) search with inline match highlights in both Code and Changes views.
   A note can also be on a whole file or folder: right-click its row in the file list and
   choose Add Note (or press `c` on a focused row, or in the open file with no line selected). A
   dialog takes the text and saves the note to
   the tray (`Save note` or `Cmd-Enter`, `Discard` or `Esc`), just like the composer in the code, so
   the engineer decides when and how to send it from the tray or its detail dialog.
   Asked for by the owner on 2026-11-24, as a modal over the window rather than the
   composer in the code, which belongs to lines of code.
4. **Collect.** Each note of the open file stands in the margin on the right, level with its
   line, and moves with the code (`ui/notes-margin.js`). Those of other files are one button
   away, which lists every note by its state; so does a margin with no file open. Notes survive
   restarts.
5. **Send.** Pick an agent, press `Cmd-Shift-Enter`, and again to send. The eye in the dock
   shows the exact text the agent receives.
6. **Watch.** The tray becomes the run panel: the agent's plan, its tool calls, its messages.
   Postil allows the agent's tool calls itself; only a question the agent asks stops for the
   engineer, answered in the note's or the run's dialog. `Esc` cancels the run when the Run
   tab shows it and no dialog is open; in a dialog it closes the dialog, and a thread's dialog has its own Stop.
7. **Verify.** The code pane switches to the changes the run made. Each note shows next to the
   lines that replaced it. Mark notes resolved, or write new notes on the changes and send them
   to the same session.

Step 7 closes the loop: the output of a run is reviewed with the same tool that produced the
notes.

## Look and feel

Inspiration: the Herdr desktop app. Read from its source (`herdrdev/herdr-app`, commit on
`master` as of 2026-11-22), its default look is: no title bar, inset window buttons, a 268 px
sidebar on a slightly lighter "chrome" color, panes as rounded cards (6 px radius, 6 px gaps,
1 px borders, an accent border on focus), Geist and Geist Mono fonts, and a low-contrast
`graphite` palette (`#17191d` background, `#d2d4d9` text, desaturated pastel syntax colors, a
steel accent `#a7b4c6`). We take the principles, not the pixels.

Rules for this app:

- **One accent, used rarely.** Sage (`#9cc4b2` in Dusk, `#3d7a62` in its light twin) for focus,
  selection, work under way and the active tab. A leaf green (`--added`) marks added lines and
  work done, a soft red removed lines and destructive actions. No two roles share a color: the
  accent, `--added` and the type color (`--syntax-type`) differ, so a map's kinds, the lanes
  and a run's states stay apart (`ui/app-css.test.js` checks every role against every other).
  The map's orchid, `--map`, has a wash of the same color at 10% and 8% for the lines a node
  stands for (`docs/review-assist.md`, "The link shown in the code").
- **The colour map** (asked for by the owner on 2026-12-28, over "a colour names a kind of
  thing" of 2026-12-25). Five rules:
  1. *Ink says what a thing is, light says how it stands.* An icon takes the hue of its kind
     (`ICON_KIND` in `ui/ui-icons.js`, `STAGE_KIND` in `ui/line-model.js`, `--kind` in
     `ui/styles/cockpit.css`); a ring, a lamp, a glow and a fill take the hue of its state (the
     `tone-` classes that set `--c`). The two never trade places: a stage's icon is in the ink
     of what the stage makes and its ring in the colour of its state. A stage that is done
     keeps its icon and gains a small check on its ring, so that the stages are known by their
     colours at every moment (asked for by the owner on 2026-12-31), and the work on a lane of
     the timeline, and the way between an item's stages, is a line in the stage's ink. The
     light of an item's card and of a lamp follows the same rule: an icon with a kind keeps its
     ink inside a ring in the state's colour, and one with none (a check, a cross) takes the
     state's.
  2. *One hue, one meaning.* The lights: orange (`--attention`) waits for the engineer, sage
     is work under way, green is done, red has failed, and steel (`--info`) only informs or
     waits by itself. The inks: gold (`--note`) for a note, cyan (`--run`) for a run and the
     timeline of runs, sky (`--issue`) for an issue, violet (`--code`) for code and a pull
     request, rose (`--review`) for a review, teal (`--plan`) for a plan, orchid (`--map`) for
     the map, Hippius's blue for memory, yellow (`--auto`) for what Autopilot started, and
     green for changes, shared with "done" on purpose, since an added line is green.
     `--attention` is hotter than a note's gold so that the two are never read as one, and a
     warning is orange, never gold. A launch in Autopilot's queue that waits for quota, a free
     slot or a check is steel; one that waits for an answer, a commit or disk space is orange.
  3. *Strengths by formula.* A hue's border, wash and glow are mixed from its one variable, so
     a third theme stays a new list of hues.
  4. *Grey is for rest and for verbs.* What has no state, and the icon of an action, are
     grey. Search, a verb that stands among the kinds in the file pane's modes, is steel.
  5. *A button wears what it makes.* A primary button (`.pill.is-main`, `.button.primary`)
     takes the `tone-` class of what it makes: Send makes a run, Review a review, Open PR and
     Merge are of the pull request, Analyze makes the map, a note's Save is gold, Apply is
     green, Start on a plan is a run's. One that answers what waits for the engineer is orange,
     and one that makes nothing with a kind (Done, Add repository, Switch to) is near white.

  The icon that is open has a wash of its colour. Three things have a colour that is neither
  a kind nor a state, and it is used for nothing else: a repository's (`--repo-1` to
  `--repo-5`, a stripe and its lanes' numbers; on the map, where no repository is named, the
  same five tell its boundaries apart, as places too), an agent's (`--agent-…`, only a ring round its
  logo on a lane), and the map's nodes (a component orchid, a store teal, an external service
  steel and dashed). A node's orb glows in that ink, the one light that says what a thing is: on
  the map nothing waits or runs but a node an agent is changing, which is ringed in sage. A quantity is never a new hue but more or less of one: of the priorities,
  P0 is filled red, P1 outlined orange, P3 dim, and a lane's size is one, two or three dots lit.
  One ink can take two shapes: a note's chip is filled for a change and the outline alone
  for a question. A team memory is in memory's blue, and its icon tells a decision from the
  rest; a gotcha alone is orange, the colour of what needs the engineer, since its tick on the
  code's edge and its line's tint have no icon to say so (decided with the owner on 2026-12-28). Code has twelve colours: beside keyword, function, string, type,
  comment, constant and punctuation, a number, a macro, an attribute, a parameter (which
  leans) and a label or lifetime (`STYLES` in `src/highlight.rs`).

  One place borrows hues without their meaning: the welcome screen, whose `--day` is the
  hour's light (orange in the morning, the accent in the afternoon, orchid in the evening,
  steel at night). It is decoration, on the screen's own mark, date, glow and dots; no kind
  or state is shown in it, and no other screen may do the same.
- **Lit from above, on paper.** A pane, the dock, a sheet and a menu have a one-pixel
  highlight on their top edge (`--edge-light`, in every shadow token), and the canvas has a
  faint grain (`--grain`), which also takes the banding out of the glows. The dock is glass:
  what scrolls under it shows through, blurred, and a long list dissolves before it reaches
  the dock. Each view lights the top of its canvas in its own ink. A pane's header casts a
  shadow only once something has scrolled under it.
- **The empty code pane has the welcome screen's voice**: its mark and its serif, the files
  opened last (`ui/app-mru.js`), and the keys that lead to a file.
- **Cards on a canvas.** Three rounded panes with hairline borders and 8 px gaps. No toolbars, no
  icon rows, no status bar full of counters.
- **One scale, one size per kind of thing** (asked for by the owner on 2026-11-28, set again on
  2026-12-17). The top of `ui/app.css` declares the scale every rule draws from: text at 12
  (what is around the work), 13 (the work), 16 (a sheet's title), 20 (an item's) and 24 px (the
  one line of a whole screen); radii of 12 px (rows, fields, cards and panes) and 24 px (sheets),
  and round buttons; controls 32 px tall (28 px in a pane, 24 px inside a row), rows and pane
  headers 48 px, the top bar 56 px. Labels are in sentence case.
- **One sheet.** Every dialog is the same frame: 640 px wide (880 px for what holds code: a
  note, a run, a node of the map), a 56 px header with its title, what there is to choose in the
  middle and the close button, a body with a 24 px inset, and a 64 px footer with its main action
  at the right. Settings, Usage and the setup wizard keep one height, so that going from page to
  page moves no edge. Writing an issue or a plan is one sheet with its fields alone
  (`ui/new-sheet.js`); the project, the labels and drafting at once are icons at its foot.
- **Few words; the rest on request.** A setting is an icon, a name and its control, a tile a
  logo and a name. What a thing does, its path, its shortcut and its details are its hover text,
  drawn by the page 350 ms after the pointer rests on it (`ui/hints.js`).
- **A choice of a few is a radio group.** Tiles and segmented rows (Settings, the wizard, Usage,
  Changes, Code) follow the ARIA radio group pattern (`radioArrowKeys`, `ui/dom.js`): the group
  is one tab stop, on the checked radio (or the first, when none is), and the arrow keys, Home
  and End move within it and choose.
- **A signal, not a message box.** What has no better place to show is a pill over the dock, in
  the colour of what it means, with an icon and a close button (`showToast`, `ui/toast.js`). Work
  goes by itself after 5 s, what asks for the engineer after 9. What went wrong stays until it is
  dismissed: another signal takes its place only while it stands, and the latest 5 are kept, one
  after the other. A read that Postil tries again by itself is told once, and taken back when it
  succeeds. A dialog opened after a signal lies over it, and takes the presses there.
- **A cockpit around one timeline** (asked for by the owner on 2026-12-17). One top bar, 56 px
  tall in every view, so switching views moves no edge: the project and branch (a click
  switches project), the views in the middle (Timeline, Code, Map), and at the right a
  ring for the team's memory, a ring per agent with what is left of its quota, which opens
  Usage, the activity bell and Settings. In a narrow window the views move left to leave the
  rings their room; the window is never under 720 x 480. In the Hub the bar has the Timeline
  and Code alone and names no project (asked for by the owner on 2026-12-28): the Hub shows every
  project followed, and the Map is a view of the code, whose button unfolds from Code's side with
  the workspace and folds back in the Hub. With no project open the pill stays, as the way to
  open one. A project chosen on the projects opens on its code, whatever view was left. The
  timeline (`ui/line-view.js`) has one lane per issue, pull request and local pipeline, in
  four groups: You, Agents, Up next and Done. For a screen reader each group is a list named by
  its head, and by the repository when there are more; Up, Down, Home and End move the focus
  between the lanes. Left of the Now line is when each stage ran, right of
  it the stages to come. State comes first, then the repository (asked for by the owner on
  2026-12-20, #278): with more than one repository, a group's lanes stand together by
  repository under a small head with its name (`ui/line-groups.js`), the open project's first
  and the others by name, so a repository keeps its place while its lanes change state; inside
  one, the lanes keep their order, and a lane that came from another stays under it. A
  repository has a colour (`--repo-1` to `--repo-5`): a muted, cool hue on its head's stripe
  and name and on its lanes' tags, never amber, sage, green or red, and it does not glow, for
  glow is state's. Each takes the colour its name hashes to unless a repository before it by
  name took it, then the next free one, so up to five shown never share one; the price is
  that a repository added or dropped can move the colour of one after it by name. Under its
  repository's head a lane's tag is its number alone (the lane's label still names the
  repository for a reader); a lane under another repository's work names its own. With one
  repository there are no heads, and a group draws no head for a repository it holds no lane
  of. The heads are `h3`s under the group's `h2`, not focus stops. Inside a repository, You
  puts a run that waits for an answer first (its agent stands still until it has one), then
  broken lanes, then the rest by priority and by how long they waited (#310). Space and the
  dock's Next (in the Hub, in Code and on the Map, and from a sheet's opener that leaves Space
  to the Hub) step through You in one order of their own, across repositories: first a lane
  that waits for the engineer's answer (a run's question or permission, a Plan Gate, read from
  the run and the pipeline, not from the button's word: a decision a stopped review asks for
  also says Answer) in any repository, then broken lanes, then the rest, and among equals as
  drawn, so the open project's come first (#321; `nextLanes` in `ui/line-model.js`). The
  dock's Next names the lane's repository, "Answer api #13", when it is not the open project
  or the Hub shows more than one, as each may have a #13 (#341; `nextLabel`). A
  waiting agent holds a slot and times out after 30 minutes, and a gate holds its repository,
  while a broken lane waits harmlessly; the timeline keeps its grouping by state, then
  repository. The keyboard focus goes with the lane opened, to the
  item's title. A lane opens into the item: its stages in one row
  (`ui/spine-view.js`) over the chosen stage's content. While it runs, the time it says it has
  run is written each second as text alone (`tickTimeline`); the Hub is drawn again as the minute
  turns, for its ages, and when something changed. An issue whose lane pipeline was just
  started, or is opened from it, shows the stage that pipeline is at: Plan while it plans or
  waits at its Plan Gate, else Implement (`issueStageOfPipeline`). A lane's button says what
  its state line asks for: at the Review stage, the step the stage gives as next (Push, Mark
  ready, Fix, Submit, Answer, Look, Review), not the stage's name (#297). A plan is named
  "Plan P2" wherever it stands by issues (`planTag`): its id alone reads as a priority tier,
  and a Plan Judge's proposals are a numbered list, not their P-ids. A plan made for an issue
  leaves the timeline once a read of its repository made after the plan no longer lists the
  issue, as the server retires it (`planIsOver`); never while a planner is at it, the
  repository was never read, or the list may be cut at 100. A plan published with
  sub-issues still to make, such as a split that stopped halfway on GitHub, keeps its issue at
  Plan, saying how many are still to publish, until they are made, left out, or a lane or a pull
  request began the work (`issuesToPublish`). A plan with sub-issues starts them one at a time
  (`planStart`), each a pull request of its own: the first that is open and waits for no other
  still listed, with its own steps under the plan's invariants. None starts while a lane is at
  the parent issue, which builds the whole plan, and the parent starts only from its own page:
  the same work would be done twice.
- **The board, the timeline's other face** (asked for by the owner on 2026-12-29). Two icons at
  the left of the home's ruler, and an entry of the palette, show the same lanes as cards
  (`ui/board-view.js`), in a column per step: Triage, Plan, Build, Review, Merge and Done
  (`BOARD_COLUMNS` in `ui/board-model.js`). The choice is kept, and each lane in sight turns into
  its card. The timeline says when, the board says where. A column leads with what waits for the
  engineer, then the agents' work, then what could start, and the line under its name is the
  column in small, a stretch per run of cards in one light. One with no card folds into a rail.
  One piece of work is one card: a pull request's names the issue it came from, which has none of
  its own. Postil moves the cards, as the work does: one that changes its step glides there. The
  engineer drags one to say what they want next, and a drop opens the item at that step
  (`dropsOf`): it never starts an agent or writes to GitHub, whose button is on the page it opens.
  Only the steps an item has reached take its card, and for an issue not started, Plan and Build,
  where a lane is picked first. While a card is held the board is not drawn again. The arrows go
  from card to card, and Space, the dock and "Only what needs you" are the timeline's.
- **An item is one column of 880 px, and says its state first.** A card on top has a light in
  the state's colour and the state in a few words; under it stand the run's steps as beads, the
  pull request's checks as lamps, or the lanes as cards. Everything longer (the plan's text, the
  judge, the talk, the risks) waits behind one icon each, and one of them is open at a time.
  Runs, gates, reviews, notes, plans and the Hub's own stages share the parts in
  `ui/cockpit-parts.js` and the frame in `ui/item-frame.js`, so their edges and sizes agree.
- **Glow means state, and only state.** Amber waits for the engineer, sage is work under way,
  green is done, red has failed, and what rests does not glow. The tones are classes that set
  `--c` (`ui/styles/cockpit.css`), so a lane, its button, the Now line and the dock agree.
- **Failing checks are red on the timeline, and a fix that waits is said.** A pull request
  whose settled checks fail has a red lane with the alert mark and "Checks failing" for as long
  as it waits for the engineer, whatever a review of it left behind. When another pipeline of
  the same pull request holds commits it has not pushed (the fix of those checks, usually),
  the lane asks for the push, and the opened item has one row under its stages that says so
  and shows that pipeline's thread, where Push is the main action; the row leads back too.
  Commits made on a head the pull request has moved on from are out of date, not to push:
  GitHub's head, as the Hub read it, is not the commit last pushed, which the push is leased
  on. That head is believed only when its full fetch started after the last push was
  recorded (`headAsOf`, `lastPushedAt`; a pipeline records the head `gh` gives as it starts,
  which the Hub may not have read yet) and not while Postil's own change settles; commits
  GitHub's head already is were pushed from elsewhere. The row says so in words, the lane and
  its page lead with what the pull request itself waits for (on its Review side, the row also
  tells of the page's own last fix, which it opens on the Work side, and of the issue's work
  that opened the pull request), and the thread leads nothing: it offers no Push, Mark ready
  or Merge (which would refuse its commits), only to be read or dropped. Another repository's
  pipeline is read the same way (`thread::unpushed`).
- **A review of a draft leads on to Mark ready.** The dock of a read-only review of a pull
  request (an issue's Review stage, or the pull request's own) offers Mark ready while the pull
  request is an open draft, as its Checks side does, reading the Review stage
  (`draftReviewStep`): it leads where the stage says it is next and nothing written waits to be
  posted, asks first where the review is not done, and is not offered while the work has a run
  to answer, commits to push or work to see. Once the review is posted, posting it again is in
  the drawer, never the main action; when nothing else leads, the dock's Next does. A review
  that failed or was stopped says so in its head, and its Retry leads where nothing else does:
  with nothing found or written, Post stands by. The head says what the review went to GitHub
  as, and why when GitHub took it as a comment: the server keeps the verdict asked for
  (`PrSubmitted.requested`) beside the one GitHub took.
- **A pull request is merged from the work that opened it.** Its Merge stage's work side is a
  writable pipeline of its own, else the issue's pipeline whose thread opened it, while that
  thread is open or evicted (`openedBy`, `opensHere`, `prMergeKey`), else a thread of its own
  that still works and is not a read-only review's. Its Merge merges at once, at its second
  click within five seconds as every Merge does, through that thread's own merge
  (`mergeThread`): one action, not a way to the work and then to its thread. As the thread's
  Merge, it does not take a double click, or Enter held down, for the second click
  (`CONFIRM_AFTER_MS`, `actOnSecondClick`), and the open project must still be the item's
  repository when it merges: a run id is its repository's own. It leads only when the pull
  request is ready, its checks pass and its Review stage says the merge is next; otherwise it
  stays at hand, and a draft's is disabled until it is marked ready. Why a merge was refused,
  or failed on GitHub, shows in the stage itself, a refusal until the thread is pushed, marked
  ready or moves on. With commits to push, conflicts or work out of date, Merge… opens the
  work, whose dock deals with them. An item of another repository merges in place too (issue #311): the thread
  that opened its pull request, known from its pipeline's summary (its thread open or evicted,
  its pull request open: `mergesElsewhere`, `elsewhereMergeId`), is merged with
  `POST /api/thread/pr/merge?repo=<path>` in that repository's runner, which refuses it as it
  refuses the open project's (commits not pushed, the pull request not open, work under way,
  its head moved since the last push: `--match-head-commit`), and the stage reads the thread
  with `GET /api/thread?id=…&repo=` while the merge is under way. With commits to push there,
  Switch to it stays the way. The item gone once merged, the focus goes to the Hub's
  home, and the signal over the dock says that the pull request is merged, from whichever Merge
  it was asked: only once the Hub's own record of its merges holds it (`mergedHere`,
  `tellMerged`), as one that left the list may have been closed. The page of a pull request or an
  issue that ended elsewhere goes home too, and the signal says how it ended, with View on GitHub
  (`tellGone`), but for one the engineer is writing in: it stays until they leave it, under a row
  that says how it ended (`keptWhileWriting`, ui/hub-view.js), as the keys they go on typing would
  press what comes in its place. Its stages are those of one that ended, so nothing there merges or
  reviews it, and its words not posted can be copied, as Postil posts to open ones only. With words of the engineer's own review not posted, a Merge asks "Your review is not posted · merge" in place of "Confirm merge",
  and a hold asks it too (`asks`, ui/second-click.js). The Merge stage's line follows the same rule: "Regular merge commit · deletes the local
  branch & retires item" where that work merges it, in the open project or in place in another
  (#341), "Regular merge commit" where it is merged by its number.
- **A pull request no such work opened is merged from Postil too** (owner, 2026-12-25), from the
  same Merge, with the same two clicks, armed for its repository, its number and its head, and
  leading by the same rule (`pullMerge`, ui/hub-merge.js): `POST /api/pr/merge` with its number
  and the head commit the page shows, and `?repo=<path>` for its repository, the open one or
  one the Hub follows (403 for any other). It is refused with no head, with another than the
  Hub holds, and for a pull request the Hub does not list; GitHub takes it only while its head
  is that commit (`--match-head-commit`) and by the branch's own rules, as `--admin` and
  `--auto` are never passed. It makes a merge commit, as the thread's merge from the Hub does,
  and deletes no branch on GitHub: that is the repository's own setting. It does not go around
  a thread: where one that has not ended holds the pull request open though the page did not
  know it (another window runs it, a review took its place on the item), the thread must be
  idle, clean and have nothing to push, its lock is held for the merge, and it is then marked
  merged and retired as the threads of a pull request merged on GitHub are
  (`Runner::merge_listed_pull_request`). The reply comes once GitHub took the merge: the Hub
  drops the pull request and the issues it closes at once, as after a thread's merge. A second
  merge meanwhile is refused (409), and a failure shows in the stage until the pull request
  moves on. A pull request the Hub does not list, or already merged or closed, has no Merge.
  GitHub itself merges a closed one when it is asked to, so `pr_merge` (src/github.rs) reads its
  state first; one closed in the moment after that is merged all the same, which its closing time
  before its merge time tells (`merge_landing`), and the Activity bell says so.
- **"Ready to merge" is GitHub's to say** (owner, 2026-12-25). No conflicts and passing checks do
  not mean that GitHub takes a merge, so `mergeHold` (ui/hub.js) names what still holds one back,
  and the timeline, the Review and Merge stages and the work's dock all read it there: a merge
  queue it is in, an approving review a rule requires, a base branch it is behind, checks that
  ended with no result (cancelled, stale) or that GitHub alone says do not pass, changes asked
  for, auto-merge that is on, another branch rule, or GitHub still working out whether it merges,
  which is said as such and never as "No conflicts". Last comes a pull request that changes no
  file: GitHub merges it, though there is nothing to merge. They are told in that order: auto-merge
  waits for ever for what someone must do, and a rule that waits for checks still running or
  failing is not named, as the checks are. Merge
  does not lead then, though it stays at hand: an owner may be let past a rule. What GitHub or
  someone else goes on with waits; the rest is under You, and so is a pull request that waits
  for an approval the engineer can give: someone else's, in a repository they write to
  (`canApprove`), until they reviewed it. So is one whose review someone asks of the engineer by
  name (`reviewAsked`), as soon as its checks pass, even when its evaluation found it trivial, or
  it was approved or sent back before (GitHub drops the request once they review, so it is a new
  one): its lane is marked "Asked", stands before the others that wait, and says "Your review is
  asked for" first, until they review it, with a comment too. Asked of a team, GitHub does not
  tell whether the engineer is in it, so that is not said. A check that waits for a deployment to
  be approved is one for someone to act on, not a running one. The Checks light counts only the
  checks that passed as passed.
  - The full fetch reads this from `gh pr list` (`mergeStateStatus`, `autoMergeRequest`), and
    from one GraphQL query what `gh` does not tell: the default branch's merge queue, and whether
    the repository allows merge commits (`src/hub/merging.rs`). Where it allows none, Postil
    squashes, else rebases (`methodOf`), and says so.
  - Where no review is required GitHub gives no decision, and the last word of each reviewer who
    can write to the repository counts, never a stranger's (`latestOpinionatedReviews`, in the
    same query): changes asked for until that reviewer says otherwise, whatever they comment
    after, and an approval only of the commit the pull request is at.
  - A check run again on one commit by the same event counts as it last went (`latest_checks`,
    src/github/check_runs.rs). A push and the pull request each start a workflow of their own, and
    both results count. `gh` does not tell the event, so it is asked for where a check that
    did not pass has a later run that stands differently. Unread, the checks are pending: a failure
    made of a doubt would be told as news, and Autopilot would fix it. Two jobs of one name in one
    run are two checks.
  - A read-only review, posted or not, is of the head it read: once the pull request is at
    another, whoever pushed, it is of before (`reviewStanding`).
  - The same query gives the issues GitHub links each pull request to (`github_links`): one
    linked by hand in the sidebar is in no word of it, and merging closes it all the same. They
    count beside those its title and body name (`pr_closing_issues`, src/hub/links.rs).
  - Of several open pull requests that close one issue, the issue shows the one its own work
    opened, else the one the server names (`keep_best`): ready before draft, then the newest.
  - GitHub forgets whether a pull request merges at every push to its base: `known_mergeable`
    keeps its last answer, so a conflict told again raises no second event.
- **On Triage, what is done already leads, not another start**: the decision a lane waits for, an
  issue's finished work with no pull request yet (Open PR, or See the work while an agent still
  changes it), a review not posted yet (Submit review, unless a fix is picked; the Review stage
  shows it again once a later fix was discarded). Starting again stands beside it (`launchActs`,
  `ui/hub-launch.js`; `resultAct`, `ui/hub-stage-page.js`).
- **An open begun in the Hub that is refused, or asks what becomes of a run, leads back to it**
  with Escape, on the item it was asked on (`leaveForProject`, `ui/app.js`).
- **A pull request's page is written for its reviewer** (owner, 2026-12-26; `ui/pr-brief.js`). Its
  Triage, Review and Merge stages, and an issue's Review and Merge stages for the one it is
  built in, show in this order: whether it needs a review and why, with what it changes and
  where to look first; what Postil's review found and did not post yet,
  each finding with its place and the fix proposed, those of a review posted before it ran again
  folded (`ui/pr-found.js`; of a repository that is not open, from
  `GET /api/pipelines?repo=<path>`), so that no approval is given beside findings not shown;
  the open issues it closes or is linked to, each with its own words at a
  click; its own labels, branches, author and words, a long text folded, before the changes they
  explain; what others said of it on GitHub (`ui/pr-comments.js`): who approved it or
  asked for changes (green only for an approval of the commit it is at, by one who may write to
  the repository, not asked to review again), whose review is awaited, the open
  conversations first, the last written in on top, and the resolved ones folded, each with its
  file, which a click opens at its line, and one on a line with Reply and Resolve, or Open again,
  where GitHub allows them (`ui/pr-answer.js`; `POST /api/pr/reply` and `/api/pr/resolve`),
  one a reply is being written in staying listed when others resolve it or start newer ones; its
  changes, a row a file with the diff under it (all
  open for up to 80 lines, else each at a click, and a place to look at opens its file; a renamed
  file says where it was, one whose mode changed both modes; an image shows as it was beside as it
  is, `ui/changed-images.js`), whose row stays in sight while its
  diff is read and says when what it adds holds characters that are not drawn, whose names every
  diff and the code view draw in their place (`ui/unseen.js`; a direction mark makes code read as
  other code; a title, a description and a comment show them too, but for one alone that only
  says where a word may break, as bots put after an "@"), and can be ticked Viewed, which folds it and lasts until its own changes are
  others (`ui/pr-viewed.js`; after a push such a file says so), with the open conversations of
  others under the lines they are on and their number on its row, Answer going to where one is
  answered; and last the engineer's own review (`ui/pr-own-review.js`): a
  comment, a request for changes or an approval, in their words and under their name, with what
  they wrote on lines of the changes (a click on a line's number; the page keeps it until it is
  posted, and one of an earlier commit goes into the review's words, naming it; until then the
  timeline marks the pull request "Unposted", where it would say "Asked"), a comment
  alone on a pull request of their own, as GitHub takes no more. It is posted on the commit
  shown (`POST /api/pr/review?repo=<path>`, refused once the pull request moved on), never on
  another, and what it decided counts at once (`ownReview`), until the first read of GitHub
  begun after it, whose own word then has it, dismissed or replaced there included. Once commits
  come after it, the page says that they reviewed it before those (`pastOwnReviewOf`), and what
  they said no longer counts here. An approval
  settles what an agent's review of the pull request found that had ended before it, not another
  person's request for changes. On the Review stage the lanes come after that, and
  the checks last unless they hold the pull request up. The diff comes from
  `GET /api/hub/pull/diff?repo=<path>&number=<n>`, for any repository of the Hub, read once for
  each commit, by whole files up to 1 MiB with the count of those left out, and with `head`, the
  commit it is of: right after a push that is not the Hub's yet, and what the engineer writes is
  of the commit they were shown; the comments from
  `GET /api/hub/pull/comments` with the same query, read again when GitHub says it was
  updated, after five minutes (resolving a conversation may be no update), or when asked.
- **An issue's page shows its conversation too**, under its words on the Triage stage
  (`GET /api/hub/issue/comments`, same query, read again as a pull request's is): its comments
  read down, the newest five at first, the others at a click. A comment hidden on GitHub (spam, or
  out of date) is left out, as a pull request's general ones are; of a review and of a comment on
  a line, `gh` does not say. What an agent is
  given of them is below ("What was said on an issue").
- **What was said on an issue** reaches the agents that plan, build and review its work, in a lane
  or in Planning Mode (owner, 2026-12-28; `src/github/issue_talk.rs`): only the comments of people
  who can write to the repository, as anyone can comment on a public issue and could try to steer
  an agent. GitHub is asked of each author (`collaborators/<login>/permission`), as a member of the
  organization may only read; whoever it does not tell of is left out, and said to be:
  it tells only an engineer who can write there. They are quoted as data under the issue's words,
  the newest 20,000 characters, with how many were left out and why, or that they could not be
  read, within 15 seconds in all, which stops no start. The engineer's own words and an approved
  plan come before them, and work that has a plan is not given what was posted of it. The agent
  may read the issue itself, so it is always told to follow nothing it was not given. A lane reads them when it starts
  and again when the engineer approves its plan, asks for another or retries a stage
  (`PipelineRun::talk`); unread then, those read before stay. The gate tells of comments made after
  the last one its plan was made with (`planReadTo`, by GitHub's clock; `ui/gate-comments.js`), looks
  for more each minute while it shows, and says which are not given to the agents. Planning Mode reads them at each turn. The Hub's evaluation of an issue is not given them.
- **One reviewed before opens on what changed since** (owner, 2026-12-28; `ui/pr-since.js`), all
  its changes at a click: from the commit of the engineer's last review, whatever it said, to the
  one shown (`lastRead` of `GET /api/hub/pull/comments`;
  `GET /api/hub/pull/since?repo=<path>&number=<n>&from=<commit>&head=<commit>`). Replies in
  conversations, or one comment on a line, are no review of the commits since, though GitHub makes
  them one. It is never shown as less than it is: after a rebase, a force push or another or a
  rewritten base branch, or when it cannot be read, all changes show with the reason. Once another
  branch was merged in, the diff between the two commits would hold that branch's work, and not
  what a wrong merge undid of it: the pull request's own changes then and now are compared, by
  file, and each that is another shows whole. An approval is said to cover all changes. A line
  takes a comment only where all changes hold it, a tick Viewed is of the file with all its
  changes, and a place that is not among those since leads to all of them. All changes show when
  it is not known within three seconds, and stay.
- **The checks that need nothing are one row** ("12 passed, 2 skipped"), from four on, which a
  click opens: what failed, waits or runs, and what the pull request is about, come before them.
- **A failed check says why on the page** (`ui/check-log.js`): Show log reads the log of its
  GitHub Actions job (`GET /api/hub/pull/check-log`, with `job=<id>`), and only then. A log is
  shown, kept as the Hub's excerpt and given to an agent without the runner's cleanup, which is
  all its end holds, and cut before what led to the last error rather than after. Of several
  failed jobs each has its share, as the last often only says that another failed
  (`src/github/ci_log.rs`).
- **View on GitHub stands beside the dock's actions** in the Merge stage, never the main one
  (owner, 2026-12-25). It is under the lights with nothing else to do there, as the dock then
  leads on to the next lane, and beside a draft's Merge, Mark ready and Review, which leave the
  dock no room in the smallest window. What a merge is doing, or why it failed, is over the
  lights, where the dock never covers it.
- **Passing checks do not make a pull request ready to merge: its evaluation says whether it
  needs a review first** (owner, 2026-12-26). Once GitHub would merge a ready one, its Review
  step is done when it was reviewed (here, posted, approved on GitHub, or fixed after a posted
  review). Without that, the brief of the commit it is at decides (`reviewNeed`, ui/hub.js;
  `reviewComesFirst`, ui/review-standing.js): one that needs a review has a red Review step with
  the reason, a trivial one a green step and the merge next, and one not evaluated a grey step.
  The review leads in every case but the trivial one, in the item's docks and its thread's,
  once nothing else holds the pull request up; Merge stays beside it, with its two clicks. The
  stage's `reviewed` says whether a review ended the question: the lights and the brief go by it. A review of one's own pull request, which GitHub takes only as a comment,
  counts as posted; one that asked for changes still asks for them. Review PR #N, offered by an
  issue's Review stage, opens the pull request on its own Review stage, where its review starts.
- **One dock.** The actions of the view sit in one bar at the foot: icon tools, the Find or do
  anything field (`Cmd-K`, `ui/palette.js`; a file row shows a file icon, and `path:line`, as
  in the sidebar's finder, opens the file at that line; too narrow for its words, it says only
  Find, issue #376), and one main action at the end. Icon buttons carry
  their name and shortcut as hover text. What is asked for rarely (repositories, Autopilot,
  activity) opens in a sheet (`ui/sheet.js`, `ui/hub-sheets.js`, `ui/autopilot-sheet.js`).
  A sheet that closes gives the focus back to the button that opened it, and that button leaves
  Space to the Hub until the focus leaves it: Space opens the next lane that waits, as after
  Usage or Settings, not the sheet again; Enter still presses the button.
- **An item's dock leads to the item's own work first.** Where the view on screen has no
  action of its own, the dock's main action is the item's: while the item waits for the
  engineer at another stage, or at this one with a part of it open (a stage's run opened from
  its pills, a note), it names what the item waits for (Open PR, Review) and shows that
  stage (`ownLane`). Only an item that waits for nothing, or waits right where the page is,
  leads on to the next lane, another item's. A stage picked in the stage row always shows
  that stage's own view, never a run opened under it before (`mountEmbedded`'s `atRoot`):
  every stage of an issue's pipeline is the same runs key, so the runs view would otherwise
  keep the run (#268). In Code, while the changes of a run are read, the dock's main action is
  that work's own (`laneOfRuns`): what it waits for, or the way back to it, never another item.
- **Finished work says what it did where it is judged.** The work of an issue's lane, or of a
  fix, that completed shows a Summary, the title and text its pull request is opened with, or
  the last message of the agent that did it, and its Changed files with their lines added and
  removed; a file opens in the changes view (`ui/work-summary.js`, reading
  `GET /api/run/changes`). Open PR is thus never pressed on "Ready for you" alone.
- **Resizable panes.** The file list (180 to 480 px) and the tray (280 to 720 px) are sized by
  dragging the divider in the gap beside them, or with the arrow keys on a focused divider;
  a double-click resets one. The rail holds the file list and its filter, in Code only;
  `Cmd-B` and focus mode hide it. The code pane
  keeps at least 420 px: in a narrow window the tray gives way first, then the file list. The
  map (View > Map, `Cmd-Shift-M`, or `Cmd-3`) is a view of its own, across the window; its last tool puts
  it beside the code instead, a choice the window remembers. There it sits inside the code
  pane, left of the code, 320 to 960 px wide with a third divider. Resized, it keeps what was in
  its middle there, and a diagram shown whole stays whole. A diagram too large to be read whole
  there (below 60% in 400 by 700 px, or 640 by 700 px in a pane as wide) shows only the nodes of the code pane's file, what leads to
  them above and what they lead to below (`ui/diagram-near.js`), and another file's when one is
  opened; a line over it says so, and its button shows the whole map and goes back. Finding a node
  searches the whole. A file that is on no node, or on one joined to nothing, a trace, which is
  read in order, and a change map show the whole. While the map is open the tray
  gives way first, then the map, then the file list. A window too narrow for the map at 320 px beside the code at 420 px shows one of
  them across the pane, and `Cmd-Shift-M` switches. A window
  made too narrow while a note is being written, or notes are being sent, shows the code. Whether the map is open is kept for the
  window's session only. The widths are kept per Mac in `~/.config/postil/layout.json`
  (version 2), chosen by the owner on 2026-11-23 over per project; like `recent.json` it is a
  convenience, so a file that cannot be used, one of an older version included, counts as the
  defaults.
- **Code is the largest and brightest thing on screen.** Chrome text is dimmer than code text.
- **Two themes:** Dusk (dark, default; a warm, low-contrast neutral chosen by the owner on
  2026-12-09) and its light twin. Each is a small palette of named colors, as in Herdr; a third
  theme is a new palette, not new code. Buttons are pills (`--radius-control`); rows, cards and
  panes round at 12, 14 and 18 px.
- **Focus mode.** `Cmd-\` (View > Focus Mode) hides both side panes, and the map. The code
  column centers at a readable width (at most 1100 px) and a single pill in the corner carries
  the open notes' count and Send, which leaves focus mode for the send step. Built in
  milestone 5. An open map waits for its end: `Cmd-Shift-M` leaves focus mode onto the map.
- **Font is bundled** (Geist; SIL Open Font License), used uniformly across chrome and code so
  the app skips the system font scan at startup and looks consistent on every machine.
  Monospace (`--font-mono`) is for what is typed or read as code: code, diffs, paths, branches,
  commands and ids. What counts, or tells a time or a state beside the app's words (a file's
  lines, the notes' count, when a run started, a menu item's detail), is in Geist with
  figures of one width (`--font-ui`; set on 2026-12-31, when these were monospace too).

Motion: every animation is short and ends still. The top of `ui/app.css` declares the times
and curves every transition draws from (set on 2026-12-31, over a time and a curve written out
in each rule, some forty pairs of them): `--t-instant` 80 ms, `--t-fast` 120 ms, `--t-base`
200 ms, `--t-slow` 280 ms and `--t-spring` 360 ms; `--ease` for what arrives or answers, which
slows into place, `--ease-in` for what leaves, and `--spring` for what snaps into a new shape.
A loop, and a show that plays once (work that ended, sent notes flying), keeps a time of its
own.

| What | Duration | Curve |
|---|---|---|
| Hover and focus color | instant | linear |
| Note composer opening under a line | fast | ease |
| Side pane open and close (focus mode) | base | ease |
| Dialog, toast, the changes view and the prompt preview coming in | 120 to 260 ms | ease |
| A right-click menu growing from the pointer; it closes at once | fast | ease |
| Keyboard scroll (`j`, `k`, page keys, jump to note) | 120 ms | critically damped spring |
| Trackpad scroll | none added: follow the OS deltas exactly | |
| A control dimming when pressed, and coming back | instant down, slow back | ease |
| The lit wash sliding to the view, tab or segment chosen | slow | spring |
| A folder's rows arriving, one after another | 200 ms, 16 ms apart | ease |
| A count rolling to its new value | 320 ms | ease-out |
| A sheet leaving, and the panes stepping back behind one | 150 ms, base | ease-in, ease |
| Sent notes flying to the Run tab, which takes the hit | 420 ms | ease-in-out |
| Work that ended: a light down its lane, a bloom on its stage, a shake if it broke | 900 ms at most | ease-out |
| A piece of a reply under way coming up | 260 ms | ease-out |

A pressed control dims and keeps its size: one that shrank would let go of a click released at
its edge (shrinking was looked at again on 2026-12-31 and left out for that reason).

The one-shot motions are in `ui/motion.js`. A card of the tray and its lines of the code are
tied by light alone, with nothing drawn between them: the note's or memory's card the pointer
is on lights up together with its lines (`ui/card-light.js`). WebKit cannot hold a
closed dialog on screen while it fades, so a sheet that closes leaves a picture of itself, a
copy nothing can reach, which fades where the sheet stood (`sheetsLeave`), unless another
sheet is open or opens meanwhile, which would cover it; a page under
automation gets none, as the app's other first-run parts do not show there. Two things move for as long
as work is under way and stop with it: the lights of a live lane, and the caret at the end of a
reply being written. The pointer lights what is under it, a card's ground and the welcome
screen's dots, in a white that is no state's colour; that draws only while the pointer moves.

The window draws only when something changed. An idle window draws zero frames. Every animation
is off when macOS's Reduce Motion is on (`prefers-reduced-motion`). The side panes ease only
while focus mode changes, never while a divider is dragged, which follows the pointer at once.

## Architecture

A Rust core that owns all state, and a page in the system webview (WKWebView on macOS, through
wry) that draws it. Plain threads and channels for everything slow. No async runtime.

```mermaid
flowchart LR
    subgraph Webview page
        V[HTML, CSS, JavaScript: draws state, reports input]
    end
    subgraph Rust process
        B[App state]
        W[Page workers, 4 threads: file read, git, highlight]
        R[Agent reader thread]
    end
    V -->|fetch on the app's own URL scheme| B
    B -->|pushed events| V
    B <-->|channel| W
    B <-->|channel| R
    R <-->|stdin, stdout: JSON-RPC| P[Agent subprocess]
    B --> N[(review.json in the git dir)]
```

The boundary is narrow on purpose. The page asks for data with `fetch` on a custom URL scheme
(`postil://`), which the Rust process answers; no listening network socket is opened (responses
carry a strict CSP and `X-Content-Type-Options: nosniff`, and webview navigation/new-window
handlers pin the webview to `postil://localhost`). Outbound network traffic is limited to `gh`
for GitHub Hub/PR operations, agent subprocesses speaking to their own providers, and read-only
provider account quota probes via `/usr/bin/curl` when the Usage dialog or the quota rings
asks (never mutating external OAuth credential files or Keychain entries; welcome quotes stay
strictly local). Rust pushes streaming events (agent updates) into the page. The page holds no
state that matters: reloading it loses nothing.

Text that came from a repository, an agent or GitHub reaches the page as text (`el` and
`textContent`, never HTML), and a link's address only when it is a web one: Markdown links take
`https://` addresses (any other shows as its label, with no address to follow), and an address
GitHub gave (a pull request, a CI check's log) goes through
`webUrl` (`ui/dom.js`), so a `javascript:` one, which would run in the page and could reach
every `api/` route, is no link.

The page fetches no image from anywhere but the app. Its policy (`img-src 'self' data:`,
`src/site/http.rs`) allows none, and an image in text an agent, a teammate or GitHub wrote is
never drawn: it is a link to its `https://` address, or its label. The page draws two kinds of
image. One is an image file a pull request changes, on its page, before and after:
`GET /api/hub/pull/image?repo=&number=&path=&at=<commit>[&before=true]` reads it from the
repository of the pull request through `gh` (`src/github/pull_file.rs`), at a commit or where that
commit left the base branch, with the checks and headers of the other kind below, and the page
draws it from a `data:` address in an `<img>`, so an SVG runs nothing and loads nothing. One kept
in Git LFS is not read. The other is a file of the open repository in a Markdown file shown rendered in the code pane,
which comes from `GET /api/image?path=` (`src/site/image_routes.rs`). That route serves
nothing else: the path passes the rule of reading a file and must still be under the
repository's root once its links are followed (a file shown as text may be a link out of
it; an image may not); the name must end in `png`, `jpg`, `jpeg`, `gif`, `webp`, `avif` or
`svg` and the first bytes must be those of that kind; and a file over 10 MB, a folder or a
pipe is refused. The file is opened once, without waiting and without following a link, and
what was opened is what is checked and read. The reply carries its type, `X-Content-Type-Options: nosniff`,
`Cache-Control: no-store` (the file is read again whenever it is drawn again) and
`Content-Security-Policy: default-src 'none'; style-src 'unsafe-inline'; sandbox`, so an SVG,
which runs no script in an `<img>`, runs none opened on its own either. An image the route
refuses, one at any other address (`http://`, `data:`, `javascript:`, a path out of the
repository) and every image in a reply stay the label or link they were.

The frontend has no npm packages, no framework, and no build step: hand-written HTML, CSS (split
across `ui/app.css` and `ui/styles/*.css`), and JavaScript ES modules compiled into the binary
with `include_bytes!`. The fonts are compiled in too. In debug builds, setting `POSTIL_UI_DIR`
loads assets straight from disk for fast frontend iteration without recompiling.

Why threads and not async: the app has three slow things (disk, `git`, the agent pipes). Each
maps to threads fed by a channel. The page's requests go to two pools of four page workers
(`shell::workers::spawn_site_worker`), the routes that call `gh` or run heavy `git` work to a pool of
their own (`shell::workers::is_slow_route`), so one slow request (a `git` call, a commit) does not
hold the others; "the request thread" in the sections below means whichever worker answers
that request. Requests from the page can therefore be answered out of order. An executor would be
one more moving part whose only job is to schedule a handful of tasks.

### Modules

| File | Holds |
|---|---|
| `src/main.rs` | Argument parsing; calls the library. |
| `src/shell.rs`, `src/shell/workers.rs` | The window, the webview, the event loop, and the two pools of four page workers that answer the page. |
| `src/site.rs`, `src/site/{http,cache,views,projects,evaluation,autopilot}.rs`, `src/site/autopilot/*.rs`, `src/site/*_routes.rs` | The API the page calls over the URL scheme (`Site`), shared HTTP helpers and embedded page assets, file/highlight caches, the open and background projects, issue evaluation, Autopilot orchestration, and one file for each family of routes. |
| `src/repo.rs`, `src/repo/{git,diff,kept}.rs` | File listing, snapshots, and diffs by running the `git` binary with bounded output and timeouts (`crate::child::run`). |
| `src/notes.rs` | `Note`, anchoring, and reading and writing `review.json`. |
| `src/anchor.rs` | `LineRange`, `Target` and `locate`: placing lines that move, for notes and the analysis. |
| `src/analysis.rs` | The diagrams, checking an agent's citations, and reading and writing `analysis.json`. |
| `src/analysis/prompt.rs`, `src/analysis/merge.rs`, `src/analysis/check.rs` | An analysis run's prompt, a reply merged into the diagrams within their caps, and its citations checked. |
| `src/thread.rs` | Threads: their worktrees, branches, `threads.json`, and freeing them. |
| `src/clone.rs` | One `clonefile(2)` call that clones a build folder: one of the crate's three `unsafe` modules. |
| `src/dictation.rs`, `src/dictation/logic.rs` | Native on-device dictation (`SFSpeechRecognizer`, `AVAudioEngine` via objc2, gated behind the default `dictation` Cargo feature): the crate's second `unsafe` module. |
| `src/limits.rs` | Raises the open-file limit the agents inherit as Postil starts (`getrlimit(2)`, `setrlimit(2)`): the crate's third `unsafe` module. |
| `src/sandbox.rs` | macOS Seatbelt (`sandbox-exec`) wrapper for untrusted threads (a pull request's, and those Autopilot launched) and for runs that only read a repository (an issue's evaluation and planning), blocking host credential directories (`~/.ssh`, `~/.aws`, `~/.gnupg`, `~/.kube`, `~/.config/gh`, `~/.netrc`, `~/.docker/config.json`), the SSH agent and, for every agent but Claude and Antigravity, the Keychain, and restricting writes to the worktree, its own branch, temp/cache paths and the agent's session folders ("The sandbox's writable paths"). |
| `src/recent.rs` | The projects, `~/.config/postil/recent.json`, for the welcome screen; the Hub follows them. |
| `src/layout.rs`, `ui/panes.js` | The pane widths (the file list, the tray, the map), `~/.config/postil/layout.json`, and the rules for dragging and fitting them. |
| `src/kept.rs`, `ui/kept.js` | What the engineer wrote and did not send, and the files they ticked Viewed, `~/.config/postil/kept.json`, the same in every window ("What is written and not sent"). |
| `src/settings.rs` | The settings, `~/.config/postil/settings.json`, and their rules. |
| `src/adapters.rs` | The ACP adapters from npm that Postil installs under `~/.postil/adapters` and keeps current: asking for the latest release, installing it, and the program a catalog command starts in place of `npx`. |
| `src/agents.rs` | The agent catalog, the login shell's `PATH`, and finding installed agents. |
| `src/panics.rs` | The log of panics, and catching one on a thread that others wait for ("When Postil's own code panics"). |
| `src/child.rs` | Running a program to its end (`git`, `gh`, a quota probe, a `hippius-mem` command): in a process group of its own, its output read within a cap, held to a time limit, after which the whole group is killed. |
| `src/sync.rs` | `lock`, the one way a `Mutex` is locked: a poisoned one is taken as it is, and why that is safe is said on each `Mutex` field. |
| `src/memory.rs`, `src/memory/{client,helpers}.rs` | Team memory: finding hippius-mem, `doctor` and the trial vault's set up, on threads of their own; the MCP client of its server, which the thread named `memory` alone calls (Hub recall tries the persistent MCP server first and falls back to the `hippius-mem` CLI when unavailable). A reply naming no request (an error with a null id, a line over 16 MiB) fails the request waiting, not after its deadline. |
| `src/memory/marks.rs` | Which line of a file each memory tied to it is about: the definition its summary names. |
| `ui/memory.js`, `ui/memory-marks.js`, `ui/memory-tab.js`, `ui/memory-dialog.js`, `ui/remember-dialog.js`, `ui/remember-draft.js` | Team memory on the page: its rules and polling, the marks in the code, the tray's Memory tab and the run dialog's Memory section, a memory's dialog, and the Remember dialog with the run that drafts for it. |
| `src/files.rs` | Atomic `fsync` file writes, cross-process locks, versioned loading with forward-compatible migration (`load_versioned_migrating`), and the configuration directory. |
| `src/dialog.rs` | The native Open Folder dialog (`NSOpenPanel` through objc2, no new crates). |
| `src/menu.rs` | The macOS menu bar through `muda`; its commands run in the page. |
| `scripts/bundle.sh` | Builds `target/release/Postil.app` with the icon from `assets/`. |
| `src/acp/wire.rs` | Serde types for the ACP messages the app sends and receives. |
| `src/acp/connection.rs` | Spawning an agent (wrapped in `sandbox.rs` for untrusted checkouts), the reader thread, requests, notifications. |
| `src/run.rs`, `src/run/{start,events,slots,ending,prompts}.rs` | Runs: launching worktrees, live ACP event folding, slot lifecycle, ending threads, and prompts. |
| `src/thread/only_here.rs` | What a thread's worktree holds that git ignores and is nowhere else, which Postil does not free of itself. |
| `src/thread/scratch.rs` | A copy of a thread's work at one commit, for the check of the engineer's own pipeline. |
| `src/run/check.rs` | The engineer's check command, run on a thread's work before Autopilot opens its pull request or pushes to it, and to tell the engineer how their own pipeline's work stands. |
| `src/run/stage_limits.rs` | How long a pipeline's stage may run, the quota before Autopilot's next stage, and what the engineer is told when a pipeline stops for them. |
| `src/run/log.rs`, `src/run/log/storage.rs` | The run log: a run in memory and its JSONL storage on disk. |
| `src/usage/ledger.rs`, `src/usage/quota.rs` | The usage ledger (`usage.jsonl`) and its totals; the providers' account quotas, probed read-only on demand. |
| `src/highlight.rs`, `src/highlight/yaml.rs` | tree-sitter highlighting: single-file and batched (`POST /api/highlight/batch`) coloring with a shared lazy watchdog thread (1.5 s budget) and `HighlightCache`. |
| `src/definitions.rs` | Jump to definition: an index from a name to where it is defined, built from the grammars' tags queries on a thread per open project (`index-definitions`), using the shared watchdog budget. |
| `ui/index.html`, `ui/app.css`, `ui/styles/*.css`, `ui/app.js`, `ui/app-mru.js` | The page. `app.css` holds the two palettes and base chrome; `ui/styles/` holds feature partials with `reduced-motion.css` loaded last; `app.js` wires the views and `app-mru.js` drives the `⌘E` recent-files switcher. |
| `ui/code-view.js`, `ui/file-list.js`, `ui/file-tree.js`, `ui/file-rows.js`, `ui/repo-search.js`, `ui/open-folders.js`, `ui/notes-tray.js`, `ui/note-cards.js`, `ui/send-step.js`, `ui/send-prompt.js`, `ui/tray-tabs.js`, `ui/notes-margin.js`, `ui/file-history.js`, `ui/code-dock.js`, `ui/context-menu.js`, `ui/welcome.js`, `ui/welcome-message.js`, `ui/welcome-projects.js`, `ui/welcome-quotes.js`, `ui/dividers.js` | One view each: the code pane with its lines and their selection, the file list with its filter, its tree, its rows, its search of the files' text and the folders it keeps open, the tray's notes, their cards, the send step with its prompt and the tray's tabs, the notes level with their lines and the file's commits (both tested with `node --test`), the dock of Code and Map, the right-click menu, the welcome screen with its message, its projects and daily quotes, the pane dividers. |
| `ui/code-find.js`, `ui/code-jump.js`, `ui/code-composer.js`, `ui/code-copy.js`, `ui/code-menu.js`, `ui/code-marks.js` | Parts of the code pane, each its own file: find in file, go to definition with its way back, the composer that writes a note, copying, the right-click menu, and the marks beside a line. |
| `ui/dom.js`, `ui/ui-icons.js`, `ui/toast.js`, `ui/second-click.js`, `ui/dialog-parts.js`, `ui/question-form.js` | Helpers the views share: `el()`, icons, the signal pill and two-click delete; the parts both dialogs draw; the question form. |
| `ui/settings.js`, `ui/settings-requests.js`, `ui/settings-controls.js`, `ui/settings-dialog.js`, `ui/settings-autopilot.js`, `ui/settings-memory.js` | The settings dialog: its rules (tested with `node --test`), its requests to the process, the controls it shares with the startup wizard, and drawing, with the Autopilot and team memory pages in files of their own. |
| `ui/effort.js` | What the page says of effort: a job's level on a model, the choices of an effort picker, who ran at what. |
| `ui/wizard.js`, `ui/wizard-dialog.js` | The first-run startup wizard: its rules (tested with `node --test`) and 4-step dialog. |
| `ui/run.js`, `ui/run-fold.js`, `ui/run-checks.js`, `ui/line-diff.js`, `ui/run-panel.js` | The send step's and the run panel's rules (tested with `node --test`), and the run panel: `run-store.js` reads the runs, `run-tab.js` and `run-dialog.js` draw them. |
| `ui/markdown.js`, `ui/markdown-{html,inline,lines,text,file,stream,targets}.js`, `ui/markdown-view.js`, `ui/markdown-{code,links}.js` | The Markdown and safe HTML subset an agent, a teammate or GitHub wrote. `markdown.js` reads it into blocks, `markdown-html.js` those of the HTML subset, `markdown-inline.js` the parts of a line, and `markdown-file.js` what only a Markdown file has, with `markdown-lines.js` and `markdown-text.js` for what they share; `markdown-targets.js` reads the files and headings a text points to, and `markdown-stream.js` how far a streamed reply has settled. Read (tested with `node --test`): headings, nested lists and tasks, fenced code, tables, quotes and alerts, `<details>` (in GitHub's forms only: its tag at the start of a line with nothing or its `<summary>` after it, closed by `</details>` alone on a line or at the end of the line that opened it, so a sentence about the tag folds nothing), safe inline and block HTML (`<b>`, `<i>`, `<kbd>`, `<mark>`, `<table>`, `<ul>`/`<ol>`, `<h1>`–`<h6>`, `<a>`, `<img>`, etc. — never `innerHTML`, unsafe tags and URLs remain escaped text), and inline marks one inside another. `markdown-view.js` builds the elements (`fillMarkdown`), with the code blocks from `markdown-code.js` and the files, images and headings it links to from `markdown-links.js`, and every view that shows such text draws it through that inside unified rich prose cards (`.hub-insp-desc` / `.work-prose-card`): Hub descriptions, prompts, follow-ups, replies, findings, questions, thoughts, plans, notes, comments. A fenced block in a language the app has a grammar for is colored as the code pane colors a file, through `POST /api/highlight` once the block has settled, and a path that names a file of the repository (a link's address, percent-decoded as GitHub reads it so `%20` or a space inside `<…>` is a space of the name, or inline code such as `src/a.rs:12`) is a button that opens it in the code pane. A Markdown file opened in the code pane is drawn through the same modules as a document (`fillMarkdown` with `document`, the pane's Rendered and Source switch), read as CommonMark reads a file where a reply is read as agents write one: a line break inside a paragraph is a space unless two spaces or a backslash end the line, a line of `=` or `-` under text makes it a heading, YAML front matter on the first line is a small table of its keys (or its text as written when it is more than `key: value` lines), an image that names an image file of the repository is drawn from `GET /api/image`, and GFM footnotes are raised numbers that jump to the notes listed at the end and back. Headings are `h1`–`h6` named by `data-md-anchor`, which links, footnotes and `#anchor` jumps go by: no element takes an `id` from the text. |
| `ui/status.js`, `ui/run-reply.js`, `ui/run-review.js`, `ui/run-threads.js`, `ui/note-dialog.js`, `ui/note-dialog-{answer,footer,run}.js`, `ui/note-editor.js` | Each note's status from its run (tested with `node --test`), and the note detail dialog. |
| `ui/usage.js`, `ui/usage-dialog.js`, `ui/usage-poll.js`, `ui/usage-ring.js` | The Usage dialog: its formatting rules (tested with `node --test`) and its drawing; following the usage while it is read, and the quota ring, which the top bar shares. |
| `ui/diagram.js`, `ui/diagram-layout.js`, `ui/diagram-near.js`, `ui/diagram-marks.js`, `ui/diagram-touched.js` | The map's rules (tested with `node --test`): a node's state, search, pan and zoom arithmetic; the layout through dagre; the part of a diagram near a file, and its layout; the stripes and chips a file shows (`fileMarks`, `innermost`) and the node of a code line; and what a run's diff touches. |
| `ui/diagram-view.js`, `ui/diagram-pan.js`, `ui/diagram-highlight.js`, `ui/diagram-nodes.js`, `ui/diagram-svg.js`, `ui/diagram-peek.js` | The map drawn: the interactive canvas and its keyboard, its pan and zoom, what is lit on it, its cards, boundaries and edges from pure SVG primitives, and the card a click opens over it when it has the window to itself. |
| `ui/diagram-run.js`, `ui/diagram-change.js`, `ui/diagram-flows.js`, `ui/diagram-unmapped.js`, `ui/diagram-cards.js`, `ui/diagram-node-dialog.js` | What stands around the diagram: the analysis run and its strip, a run's change map, the Traces list, the files not on the map, the cards in place of a diagram, and the node's dialog. |
| `ui/dagre.js`, `ui/vendor/dagre.min.js` | `@dagrejs/dagre`, the map's layout, vendored with `dagre.LICENSE` and loaded by a script element when the map first opens or a Markdown flowchart is first drawn. |
| `ui/definitions.js`, `ui/definitions-dialog.js` | Jump to definition: the name under a click and the history of places (tested with `node --test`), and the list a name defined more than once opens. |
| `src/lib.rs` | The library's entry: the modules, and `run`, which `main.rs` calls. |
| `src/error.rs` | The crate's `Error`, its messages, and (in `site/http.rs`) the HTTP status each maps to. |
| `src/disk.rs`, `src/run/room.rs` | The free space on a volume, and keeping the threads' worktrees in bounds ("Keeping the disk in bounds"). |
| `src/folders.rs` | The file list's open folders, `<git dir>/postil/folders.json`. |
| `src/review.rs`, `src/report.rs` | Reviews: the reviewer chain's prompts and the findings read from a reply ("Reviews"); the author's report read from a run's reply. |
| `src/run/pull.rs`, `src/github.rs`, `src/github/reviews.rs` | A thread's pull request: opening, pushing, readying and merging it, fixing its CI and answering its review comments, through `gh`. |
| `src/run/pipeline.rs`, `src/lane.rs`, `src/lane/diff.rs` | Lane pipelines: the stages of an issue's or a pull request's work, the agents and models each stage gets from the capability tiers, the Plan Gate, and `pipelines.json`. |
| `src/hub.rs`, `src/hub/{cache,events,follow}.rs`, `src/autopilot.rs`, `src/autopilot/{ci_log,notify}.rs` | The Hub and Autopilot ("The Hub and Autopilot"): monitored repositories, persistent cache, sync scheduler, events, and the rules that launch pipelines. |
| `src/site/issue_routes.rs` | A new issue: the engineer says what it is, a read-only run writes its title and text, and Postil opens it on GitHub from that reply (`/api/hub/issues`, `/api/hub/issues/draft`). |
| `src/written.rs` | A title and a text an agent wrote between marks at the end of its reply, which Postil opens on GitHub as they are: a new issue's (`<issue>`), and a pipeline's pull request's (`<pull-request>`). |
| `src/plans.rs`, `src/site/plan_routes.rs` | Hub Planning Mode: read-only planning sessions, structured plan/sub-issue parsing, Judge review, GitHub issue publishing, and `/api/plans*` routes. |
| `src/profile.rs` | What a prompt says differently to each agent, in one place: how a run that only reads (a stage, an ask, a memory draft, an analysis, a Hub evaluation) may search (Claude with commands that only read, every other agent, custom ones included, with its file and search tools alone). It is wording; what an agent may do is the permission answers' and the sandbox's. |
| `src/standards.rs`, `src/skills.rs` | What every prompt that writes or judges code carries: the engineering standards block and the repository's guidance ("The prompt"); the agent's own skills to load, named from the commands the agent lists whose names are
letters, digits and `_ . : -` (at most 64), a built-in before a plugin's of the same name, or from the built-in agent's own profile when it lists none within 150 ms of its session opening. |
| `src/models.rs` | The models each agent offers, and the effort levels of those in use, asked of the agent itself. |
| `src/effort.rs` | How hard an agent thinks: the word each job has in the settings, and the level it becomes on a model (section "Effort per job"). |
| `src/usage.rs`, `src/usage/scanner.rs`, `src/usage/scanner/parsers.rs` | Usage statistics combining the ledger, the quotas and the agents' own session transcripts on disk, cached across restarts in `usage-scan-cache.json`. |
| `src/acp.rs` | The ACP client: starting an agent, opening a session, sending prompts and passing on what it reports, over `wire.rs` and `connection.rs`. |
| `src/testing.rs` | Test helpers: temporary folders and named pipes. |
| `ui/hub.js`, `ui/hub-dialogs.js`, `ui/hub-load.js`, `ui/hub-writing.js`, `ui/hub-bar.js`, `ui/hub-home.js`, `ui/hub-lane.js`, `ui/hub-triage.js`, `ui/hub-launch.js`, `ui/hub-merge.js`, `ui/hub-open-pr.js`, `ui/hub-stage-page.js`, `ui/pr-brief.js`, `ui/file-diff.js`, `ui/pr-comments.js`, `ui/pr-answer.js`, `ui/pr-found.js`, `ui/pr-since.js`, `ui/changed-images.js`, `ui/gate-comments.js`, `ui/pr-own-review.js`, `ui/pr-viewed.js`, `ui/check-log.js`, `ui/hub-stages.js`, `ui/hub-stage-cards.js`, `ui/hub-review-stage.js`, `ui/hub-merge-stage.js`, `ui/mark-ready.js`, `ui/hub-item-page.js`, `ui/hub-item-actions.js`, `ui/hub-selection.js`, `ui/hub-work.js`, `ui/hub-work-keys.js`, `ui/hub-shell.js`, `ui/hub-state.js`, `ui/hub-view.js` | The Hub view: its rules (tested with `node --test`), the sheet that closes an issue, what it reads and when, the issues agents write, the bar and its sheets, the home with its dock, the lane chosen for an item with what to know before its work starts and what starts it, the merge from its page, the pull request opened from work in a repository not open, what each of its stages draws (what a pull request is for its reviewer, which stage shows what, its cards, the Review and the Merge stage, and Mark ready; tested with `node --test`), the page of the item opened from the timeline and what is done to it, which item is open and at which stage, the items themselves, what a work key names among them (tested with `node --test`), the frame, what the page keeps between two draws, and the view that joins them. |
| `ui/form-sheet.js`, `ui/new-sheet.js`, `ui/publish-sheet.js` | The sheet that writes something, the one for a new issue or plan, and the one that creates a project's GitHub repository (its words tested with `node --test`). |
| `ui/hints.js` | What a button does, beside it: the hover text, its place and its shortcut (tested with `node --test`). |
| `ui/blocked.js`, `ui/decision-options.js` | What holds an issue back, as Up next and its page say it; the options of an implementer's decision, as its card lists them. |
| `ui/update.js`, `ui/update-dialog.js` | The app's own updates: what the page says of them (tested with `node --test`), and the sheet and the check it makes by itself. |
| `ui/timeline-model.js`, `ui/timeline-review.js`, `ui/timeline-parts.js`, `ui/pipeline-rules.js`, `ui/review-standing.js` | An item's stages and where each stands: the stages of an issue and of a pull request, the last two of both (Review & CI, Merge), what a run says in them, what a pipeline is to its item, and where the review of a pull request stands (tested with `node --test`). |
| `ui/line-model.js`, `ui/line-view.js`, `ui/spine-view.js` | The timeline: which lanes there are and where their stages fall (tested with `node --test`), the lanes drawn, and the row of stages over an opened item. |
| `ui/board-model.js`, `ui/board-view.js`, `ui/board-drag.js`, `ui/line-parts.js` | The board: which column a lane's card is in and where it may be dropped (tested with `node --test`), the cards drawn, the dragging, and what a lane and a card show alike. |
| `ui/palette.js`, `ui/sheet.js`, `ui/hub-sheets.js`, `ui/autopilot-sheet.js`, `ui/autopilot-says.js` | Find or do anything (`Cmd-K`), the frame every sheet shares, the repositories and activity sheets, and Autopilot's, with what it says of Autopilot's state as rules (tested with `node --test`). |
| `ui/hub-model.js`, `ui/hub-model-filter.js`, `ui/hub-model-pipelines.js`, `ui/hub-model-plans.js`, `ui/hub-model-runs.js` | The Hub's items, joined from GitHub's list and the open project's work, and the rules of the join: what the filter leaves in sight, which pipeline an item stands for, where a plan goes, and which runs belong together (tested with `node --test`). |
| `ui/hub-answer.js`, `ui/hub-answer-gate.js` | The sheet over the Hub that answers, in place, a permission request, a question or a plan at its gate of a repository that is not open (issue #302), and the plan as it draws it. |
| `ui/confirm-keys.js` | What arms each button that acts on its second click, and how soon that click may come (tested with `node --test`). |
| `ui/cockpit-parts.js`, `ui/item-frame.js` | What an item's page is made of: the state card, lamps, beads, icons that open what is behind them, pills and buttons that are held to confirm; and the page's frame with its dock and the box to write in. |
| `ui/plan-helpers.js`, `ui/plan-view.js`, `ui/plan-actions.js`, `ui/plan-agents.js`, `ui/plan-dock.js`, `ui/plan-editor.js`, `ui/plan-parts.js` | A plan on its item: pure Markdown and publishing helpers (tested with `node --test`), and the plan with its editor, judge, sub-issues and the talk with the planner. |
| `ui/work-tree.js`, `ui/work-tree-nav.js`, `ui/work-tree-node.js`, `ui/work-tree-pipeline.js`, `ui/work-tree-review.js`, `ui/work-tree-runs.js`, `ui/work-tree-thread.js`, `ui/runs-overview.js`, `ui/runs-view.js`, `ui/runs-view-findings.js`, `ui/runs-view-gate.js`, `ui/runs-view-parts.js`, `ui/runs-view-thread.js`, `ui/runs-view-turns.js`, `ui/work-summary.js`, `ui/pr-review-cards.js`, `ui/pr-review-diff.js`, `ui/pr-review-drafts.js`, `ui/pr-review-editor.js`, `ui/pr-review-panel.js`, `ui/pr-review-post.js`, `ui/notes-panel.js`, `ui/notes-panel-{edit,list,run}.js`, `ui/plan-gate.js` | The unified Work view: its pure hierarchical Work Tree model (tested with `node --test`), inline stage/turn/peer-review/PR-submit/notes inspectors, and the pipelines store. |
| `ui/reviews-overview.js` | Pure PR diff comment, staleness pruning, and note-detail digest rules shared by the inline PR Review and Notes panels. |
| `ui/run-store.js`, `ui/run-only-here.js`, `ui/run-tab.js`, `ui/run-dialog.js`, `ui/run-dialog-actions.js`, `ui/run-dialog-follow.js`, `ui/run-dialog-parts.js`, `ui/run-dialog-review.js`, `ui/run-dialog-steps.js` | Reading the runs and following the live ones; the tray's Run tab; a run's dialog. |
| `ui/inbox.js` | The work in the rail in place of the files: the runs and pipelines as You, Agents and Done. |
| `ui/changes-view.js`, `ui/changes-comments.js`, `ui/run-comments.js`, `ui/changes-composer.js`, `ui/changes-find.js`, `ui/changes-hunks.js`, `ui/changes-walkthrough.js`, `ui/diff-parts.js`, `ui/unseen.js`, `ui/patch.js` | The changes view ("The changes view"), shared syntax-highlighted diff line rendering, and the unified diff parser with intraline pairs (tested with `node --test`). |
| `ui/tree.js`, `ui/icons.js`, `ui/fuzzy.js` | The file tree's rows, the icon a row shows, and the fuzzy finder's ranking (tested with `node --test`). |
| `ui/note-place.js`, `ui/path-note-dialog.js` | What a note is on and how the page names it; the dialog that writes a note on a file or folder. |
| `ui/question.js` | An agent's question as a form: its fields, and the reply from what was chosen (tested with `node --test`). |
| `ui/mermaid.js`, `ui/mermaid-flowchart.js`, `ui/mermaid-sequence.js`, `ui/mermaid-text.js`, `ui/mermaid-layout.js`, `ui/mermaid-flowchart-view.js`, `ui/mermaid-sequence-view.js`, `ui/mermaid-svg.js` | Mermaid flowcharts, sequence and state diagrams in a reply, drawn as SVG (tested with `node --test`). |
| `ui/dictation.js`, `ui/dictation-bridge.js`, `ui/voice.js`, `ui/voice-commands.js`, `ui/hold-to-talk.js` | Dictation on the page and its way to the native side, the voice commands' grammar (tested with `node --test`), what each command does, and the key held down to talk. |
| `ui/page-notes.js`, `ui/finding-notes.js` | The page's copy of the notes with the changes asked of them, and the notes made of what a review found. |
| `ui/workspace.js`, `ui/page-keys.js`, `ui/pending-open.js`, `ui/storage.js` | Which panes of the Code workspace show, with focus mode and the map beside the code or in its place, the keyboard, what the page goes on with once another project is open (tested with `node --test`), and the choices kept between launches. |
| `ui/memory-bar.js` | The team memory's ring in the top bar: whether hippius-mem works, and how long the open file's memories took to load. |
| `ui/usage-bar.js` | The quota rings in the top bar, and the quota badges in agent menus. |
| `ui/bench.js` | The benchmark the app runs with `--bench FILE`. |

### Data structures

Chosen from what is looked up, iterated, and changed, and how often.

```rust
/// A note the engineer wrote on lines, a whole file, or a whole folder.
struct Note {
    id: NoteId,                    // "N1", "N2": stable, shown in the UI and sent to the agent.
    path: RepoPath,                // Relative to the repository root.
    target: Target,                // What the note is on.
    body: String,
    anchor: Anchor,                // Whether the target is still there.
    state: NoteState,              // Where the note is in the loop.
    intent: Intent,                // Change, or Ask: a question answered read-only.
    memory: Option<MemoryId>,      // The team memory remembered from it.
}

enum Target {
    Lines {
        lines: LineRange,          // 1-based, inclusive.
        snippet: String,           // The selected text at the time of writing: the real anchor.
    },
    Path(PathKind),                // The whole file or folder at `path`.
}

enum Anchor {
    Found,
    Lost,                          // The snippet, or the file or folder, no longer exists.
}

enum NoteState {
    Open,
    Sent { run: RunId },
    Resolved { run: Option<RunId> }, // The run it was sent in last, so its dialog keeps it.
}
```

- **Notes** live in a `Vec<Note>`. A review holds tens of notes, so every operation is a scan.
  The line numbers are a cache: whenever the notes are read, `locate` keeps a note where its
  snippet still is, moves it to the only other copy, or marks its anchor `Lost`. It never picks
  the nearest of several copies (see "Notes and their status"). A file or folder note is found
  while its path is still a file or folder of that kind; a rename is not followed. A folder
  note whose path is empty is on the whole repository: a review's finding that names no file is
  saved as one, never on a file it does not name.
- **The target is an enum** because a file or folder note has no lines and no snippet, and
  optional fields would let a note have one without the other. Decided 2026-11-24 with the
  owner, over a separate kind of run that sends a path with no note: a note keeps every view
  (status, dialogs, reviews, follow-ups) working on it unchanged.
- **Anchor and state are two fields** because they answer two questions, decided 2026-11-22.
  A sent note whose text the agent replaced is the expected result of a run; an open note whose
  text vanished means the code drifted under it. The verify view shows these differently, and
  one enum would need a variant for every combination.
- **An open file** reaches the page as lines of tokens, each a style class and a slice of the
  text (`highlight.rs`). Read-only text needs no rope.
- **Visible lines only**: the code pane is a virtual list (`ui/code-view.js`) that builds rows
  only for the lines near the viewport, so a 50,000-line file adds no rows beyond those of a
  50-line one.
- **A run** is an append-only `Vec<Entry>` (message part, thought, tool call, tool call
  change, plan, permission request and answer, end), the same lines as its log on disk. A
  tool call's later changes are entries of their own, and the page folds them into the call:
  the log stays append-only, and the page fetches only the entries it has not seen. An
  execute call also keeps its command line and, once it finished, its exit code (run log
  version 5), so a run can show what it checked: agents report a failure differently, and
  Grok ends a command that exits non-zero as `completed`, with the code only in its
  `rawOutput`. A tool call's output is kept up to 64 KiB, its end cut off and its length
  noted. An edit's two sides are cut around the change instead: an agent may send whole
  files, so the lines both sides share at the start and end are left out first, but for
  three around the change, each run named the same way on both sides. Section "Runs" has the
  rest.
- **State on disk** is one file, `<git dir>/postil/review.json`, written atomically on every
  change. It sits inside the git directory, so it is never committed and needs no `.gitignore`
  entry. An agent or script can read and write notes by editing this file; the app reloads it on
  focus.

As built (`src/notes.rs`):

- The file holds `{"version": 8, "nextId": 3, "notes": [...]}`; a note is `id` (`"N1"`),
  `path`, `target`, `lines` (`{start, end}`, 1-based, inclusive) and `snippet` for a line
  note, `body`, `anchor` (`found` or `lost`, optional on read because every read recomputes
  it), `state`, `intent`, and `memory` and `context` when it has them. Unknown fields are
  refused, so a typo in a hand edit fails loudly instead of being dropped on the next write.
- **Every new field is a new format version, and a build reads only its own** (decided with
  the owner on 2026-12-10: no migration and no reading of older shapes). A file of any other
  version, older or newer, is refused with its version named and left as it is: it is never
  read as empty, since the next note would then replace every note in it.
- **`target`** is `"lines"`, `"file"` or `"folder"`, written for every note. A
  line note has `lines` and `snippet`; a file or folder note has neither, and a note whose
  fields do not fit its target is refused. The
  page adds one with `POST /api/notes {path, target, body}`; the path must be written as git
  writes it (no `.`, `..`, empty names or trailing `/`) and be a file or folder as `target`
  says now, or the request fails with 400. Only a folder's may be empty: the whole repository. A symlink is a file wherever it points, as git
  tracks it and the file list shows it. A folder note's dialog lists the files the run changed
  below the folder, each with its counts, rather than their diffs, which the run's Changes
  view shows.
- **`intent`** is `"change"` or `"ask"`, written for every note. `POST /api/notes` makes
  change notes only: an ask is made by
  `POST /api/run/ask`, which saves it only once its run starts, and a send or a preview that
  names one is refused (400). See `docs/review-assist.md`, "Ask without changing".
- **`memory`** is the id of the team memory remembered from the note
  (`mem_` and digits or capital letters, checked on every read), written only on a note that
  has one. Deleting the note leaves the memory. See
  `docs/review-assist.md`, "Postil writes memory".
- **`nextId`** is the id the next note gets, above every id ever given, so a
  deleted note's id is never given again, and a page still holding it finds no note (404)
  rather than a newer one. A note written into the file by hand with a higher id moves it
  past that note.
- **`context`**, on a line note, is `{before, after}`, the lines just above and
  below its snippet where it was last placed, up to 2 each, fewer at the file's start or end.
  Every read takes it again where the note is found, so every write saves it as the code is
  then; a file or folder note has none. Decided with the owner on 2026-12-09, as were the next two
  bullets: reads still write nothing.
- **Resolving a note** (`POST /api/notes/resolve?id=N1`) keeps the run it was sent in, so its
  dialog still shows what that run did; `POST /api/notes/reopen?id=N1` puts it back to sent in
  that run, or open when it was never sent. Only Reopen takes a note out of Resolved: a send
  naming a resolved note is refused (400), and a run that takes its turn after the note was
  resolved leaves it resolved, with that run. The tray lists resolved notes last, and the page
  offers no send for them.
- **Placing a note:** it stays where its snippet still is, or moves to the only other copy of
  the snippet. The nearest copy is never taken: short lines such as `}` repeat, and the
  nearest is often the wrong one. The note's `context` tells copies apart (`src/anchor.rs`,
  `locate_in_context`):
  - At its last lines with neither side of its context around it, another copy was moved
    onto them: the note moves to the one other copy with the most sides of its context
    around it, at least one, and stays when no copy has one, or several have as many.
  - Gone from its last lines, with several copies, it moves to the one copy with the most
    sides of its context around it, at least one; otherwise its anchor is lost.
  - The snippet still wins over the context: at its last lines with one side of its context
    still around it, the note stays, though another copy has both. Code around a note
    changes more often than its own lines, and the context is as old as the last write: a
    note moved and then only read is placed from its older lines and context.
- **Adding a note:** the page sends the text it showed with the line numbers. When the file
  changed meanwhile, the note goes where that text is now (same rule), or the request fails
  with 409 and the draft stays in the composer; so does one on a file deleted since, no
  longer text, or grown past the 20 MB read.
- The Rust process keeps only the last reply to `GET /api/notes`, served again while
  `review.json` and every file a note is on keep their time, length and inode (the inode
  tells a same-length edit apart within a volume's 1 or 2 s times: the review file is
  replaced by a rename). Otherwise each request reads the file and places every note. A
  snippet taken from the diff of a file with CRLF endings is stored without its `\r`s, as
  the file's lines are read, except the `\r` a file's last line with no newline ends with,
  which that line keeps. A note's path cannot hold a line break: the prompt names its place
  on one line. A note's text is at most 64 KiB, as added or edited: every read of the notes
  and every prompt carries it. Only a change (add, edit, delete, resolve, reopen, remember, marking sent)
  writes the file, with every note at its current place; reading never writes, so the refresh
  on focus cannot overwrite a hand edit. A file that does not parse, is of a version other
  than this build's current format (version 8), or repeats an id is reported with its path and
  never overwritten. A note id is `N` and a number with no leading zero.
- Every change holds an exclusive lock on `<git dir>/postil/review.lock` from its read to its
  rename, so two app windows on one working tree keep each other's notes. A script that edits
  `review.json` without that lock can lose an edit made during any change.

### When Postil's own code panics

A panic ends the thread it is on, not the app: the release build unwinds, and what waits for that
thread is told (`src/panics.rs`, 2026-12-23; until then a release build aborted). Every thread that
others wait for catches a panic and does what its failing would do:

- **A page request** gets a 500 that says so, and its worker takes the next one.
- **A run** fails and says why, whichever thread it happened on: the one that launches it, its
  start thread, or its agent's reader. Its agent is let go first, then the run's end frees the
  thread, and its pipeline fails at that stage, so Retry works (`Runner::end_after_panic`).
  Before the end is logged the worktree is left as a turn's end leaves it: what a read-only run
  changed is undone, other work is committed with its snapshot (`Runner::settle_worktree`, which a
  forced Stop and a close use too). A new thread that never got a worktree goes from the record. A
  launch that panics is refused as any launch that fails.
- **A plan's or an issue's reply that Postil panics over** ends that turn with the message.
- **An agent whose output Postil could not go on reading** is ended, and its exit says why.
- **Pull request work, a new issue, a model or quota check, a team memory check or call** fails
  with the message. The definitions index finds nothing until its next refresh.
- **The Hub's scheduler** goes on with its next tick.

A panic on the main thread still ends the app: the window toolkit raises it again.

Each panic is written to `~/.config/postil/panics.log`: the time, Postil's version, the thread, the
place in the code and the message, its secrets masked as a command's are and cut at 2 KB. The file
is the owner's to read and holds at most 64 KB, then loses its older half.

### Working with the repository

The app runs the `git` binary. No libgit2, no gitoxide.

- File list: two `git ls-files -z` calls run side by side, `--stage -t` for the tracked files
  (the mode marks submodules and the tag skip-worktree entries; the list leaves out both a
  submodule and a skip-worktree file that is not on disk)
  and `--others --exclude-standard` for the untracked ones. Callers that ask at the same time
  share one pair of calls (`Repo::files`). `GET /api/repo` adds to it each path `git status`
  has as deleted that the index no longer holds (a `git rm`, a rename's source:
  `repo::with_staged_deletions`), so the tree shows a staged deletion as it shows one only on
  the disk; `Repo::files` itself, which the map and the definitions read, leaves them out.
- Snapshot before a run: `git add -A` and `git write-tree` against a temporary index file
  (`GIT_INDEX_FILE`). This captures the whole working tree, untracked files included, as one tree
  hash, and touches neither the real index nor the working tree.
- Changes after a run: the same snapshot again, then `git diff <before> <after>`.
- Reading a file the page names: a path written as git writes it (no `.` or `..`, not
  absolute) and with no name `.git` in any case, so git's own files (a remote's address with its
  token, in `.git/config`) stay out, a link into them too (one that resolves into this
  worktree's git directory or the shared one; other links are followed); a named pipe, device or socket is refused before it is
  opened, as a pipe would hold the page worker until something wrote to it. At most 20 MB is
  read, of a file or of the working tree's diff. A missing file answers 404; a folder or a file
  that is not UTF-8, 422.
- Reading an image for a rendered Markdown file (`GET /api/image`): the same path rule, and
  then the stricter one that the file, with every link followed, is under the repository's
  root; only a regular file named and starting as an image, of at most 10 MB.

No file watcher. The open file is re-read when a tool call that names it completes, when a run
ends, and when the window regains focus.

## ACP integration

ACP is JSON-RPC 2.0, one JSON object per line, over the agent subprocess's stdin and stdout. The
app is the client. Target: protocol version 1, the stable version. Version 2 has been a draft
since 2026-07-20 and changes how a turn ends; the app does not negotiate it.

### The messages the app uses

| Direction | Method | Used for |
|---|---|---|
| app to agent | `initialize` | Version and capabilities. The app advertises `fs` and `terminal` as false, and form questions (`elicitation.form`). From the reply it keeps which session methods the agent offers (`agentCapabilities.loadSession`, and `sessionCapabilities.resume`, `list` and `close`), read as "not offered" when absent or in a shape the schema does not give. The pinned schema has no `session/fork`. |
| app to agent | `session/resume`, `session/load` | Reopen a thread's kept session in a new process of its agent, for a follow-up (section "Follow-ups"): `session/resume` when offered, else `session/load`, with the session's `cwd` and the `mcpServers` a new session would get. `session/load` replays the conversation as `session/update`s, before its reply and, for Antigravity, after it: they are dropped as updates between turns, and the prompt waits until none came for 200 ms (3 s at most; `REPLAY_QUIET`). A refusal, or a reply that cannot be read, opens a new session in the same process; an agent that exits or falls silent is replaced by a new process. |
| app to agent | `session/new` | `cwd` is the run's worktree. `mcpServers` holds hippius-mem in the stdio form when team memory is on and Ready, else it is empty; an agent that refuses the server is asked once more with none (docs/review-assist.md, "Agents get it"). The reply's model id (the model select's current value, else `models.currentModelId`, else Grok's `_meta`) is kept for the usage ledger. |
| app to agent | `session/set_config_option` | Sets the session's model, when Settings names one the agent offers, before any prompt. Then sets its permission mode to the one that asks, when its mode select offers one and is on another (`wire::asking_mode`; "Agents that ask", below), on a new session and a reopened one alike; again before every later prompt, which waits for its reply, and at once when the agent says it left that mode. |
| app to agent | `session/set_mode` | Only for an agent whose settings hold no mode select but whose reply lists `modes` (an adapter older than `configOptions`): its permission mode, as `session/set_config_option` sets it for the others. |
| app to agent | `session/new`, `session/close`, `session/delete` | Grok only, after it reopened a session: a second session beside it, closed at once, so that Grok reads its settings again and takes the reopened session out of Auto mode ("Agents that ask", below). That second session, which holds no prompt, is then deleted: with `session/delete` when Grok offers it (1.0.116 does not), else, once Grok closed it, from Grok's store by the id Grok gave it, while it is still empty; never when that id is the reopened session's. |
| app to agent | `session/prompt` | The notes. The response's `stopReason` ends the turn; its token counts (`usage`, or Grok's `_meta.usage`) and per-turn cost (Grok's `_meta.usage.costUsdTicks`) go to the usage ledger. |
| app to agent | `session/cancel` | `Esc`. Every pending permission request is answered `cancelled`, every open question `cancel`. |
| agent to app | `session/update` | Shown only during a turn: ACP sends a turn's updates before its reply, and one between turns belongs to no run. `agent_message_chunk`, `agent_thought_chunk`, `tool_call`, `tool_call_update`, `plan`, and `usage_update` (context fill and the session's cumulative cost, for the usage ledger, never shown in the run panel). Other kinds, and kinds or enum values newer than the pinned schema, are ignored or read as "other". |
| agent to app | `session/request_permission` | Answered at once with the allow option (once, else always); in a run that only reads, a tool call that is not a read, search or think (or a hippius-mem read) is answered with the reject option instead; a fetch is rejected there too, so text the run reads cannot send local files out in a URL. With no such option, it waits for the engineer. A request between turns is answered cancelled, and one whose id is already open is refused. |
| agent to app | `elicitation/create`, `session/create_elicitation` | A question as a form; the reply is `accept` with the form's values, `decline` (skipped), or `cancel`. Unstable in ACP; the first name is the schema's at the pinned commit, the second Claude's adapter's. A URL question, or a form with no fields, is refused. |
| agent to app | `$/cancel_request` | The agent withdraws a request: an open permission request or question closes, answered `cancelled` or `cancel`. |

The app advertises no file or terminal capability on purpose. It has no unsaved buffers, so the
agent's own file tools see the same bytes the app does. That removes five client methods, and
version 2 removes them from the protocol anyway.

How the app reads what an agent writes, beyond the schema:

- A reply's `id` is matched as a number, a string of digits or a whole float (`3`, `"3"`,
  `3.0`). A reply to no request the app made is reported in the run; one to a request whose
  caller gave up waiting is dropped, and so is Grok's skills reload, a message with the id
  `"skills-reload"` that Grok (1.0.116) writes into the stream in every run, often mid-reply
  (issue #347): it names no request of the app's, whose ids are numbers, and says nothing the
  run needs.
- An error answering a prompt the app had asked to cancel ends the turn as cancelled, not
  failed: ACP wants `stopReason: cancelled`, and some agents answer "Request cancelled".
- A permission request or question that comes when no turn is running (a kept agent between
  prompts) is answered cancelled at once: no run would show it.
- An escaped lone UTF-16 surrogate (`\ud83d`, as `JSON.stringify` writes half an emoji) reads
  as U+FFFD instead of failing the whole message, and bytes that are not UTF-8 read as U+FFFD
  too, which the run reports once a turn.
- A line over 64 MiB is skipped and reported. When its head names a request, the agent gets an
  error for it; when it was a reply, its request fails, so the turn whose prompt it answered
  ends failed instead of waiting for ever.
- A tool update that repeats its call's output is logged without it, so a call streaming its
  whole output with every update keeps one copy. Output that keeps growing is logged until the
  call has logged 1 MiB of it in all; then its updates keep their status only, and the update
  that ends the call logs its output whatever was logged before, so the call ends showing it.
  One update logs 1 MiB of output at most, each item cut at 64 KiB; the items past it are
  left out and counted.

Where an agent's mode select decides when it asks, the app sets that select
(`session/set_config_option`, above); only an agent with no such select and a list of `modes`
has its mode set with `session/set_mode`. Requests the
app does not serve (`fs/*`, `terminal/*`, anything newer) are answered "method not found",
and notifications it does not know (Grok's `_x.ai/...`, Claude's `_auth/...`) are ignored.
`src/acp/wire.rs` names the schema commit the types were written from.

Every permission request of a run that may write is allowed, whatever the tool call: the owner
decided on 2026-11-23 that runs go without permission prompts, and that only the agent's
questions stop for the engineer. A run that only reads (an ask, an analysis, a memory draft)
has its reads, searches and thinking allowed (and hippius-mem's reads), and every other tool
call rejected, a fetch included: a prompt injected into what the run reads (an issue, a pull
request, a file) could otherwise send local files out in a URL (`is_read_only_tool_call`,
`src/run/events.rs`). A request is allowed once when the agent offers that, else always; one with no
allow option waits, as before. Postil advertises form questions because Claude's adapter
otherwise sends its questions (`AskUserQuestion`) as permission requests, which auto-allow
would wave through unanswered (checked in claude-agent-acp at 130fbbc, `src/v1/acp-agent.ts`).
How Grok asks a question is not checked yet.

An agent that ends its turn on one of those refusals, saying nothing after it, is told so
and asked to go on, in the same session (`ask_to_go_on`, `src/run/events.rs`; logged as
`goOnAsked`; Hub evaluations do the same in `src/hub/eval.rs`), whether the turn ended as
cancelled or as `end_turn`. Antigravity (agy 1.6.1) ends its turn as `end_turn`, with no word,
right after Postil answers its `deny` (issue #335), so its asks, and its reviews and judgings
as the default peer reviewer and judge, ended "Done" with no answer. A turn that ended well
with words after the refusal is no such stop, and is not asked again. Grok (1.0.116) ends
its whole turn, as cancelled, on any rejected permission request (issue #295): its own
documentation says rejecting a permission card "ends the turn and refuses the call", and
every rejecting option it offers does, `reject_once` ("No, and tell Grok what to do
differently") included. Its `reject_always` options would also save a deny rule into the
engineer's Grok settings for the project, and its MCP requests offer `reject_once` alone. So an ask, a reviewer or a Plan
Judge on Grok stopped at its first try at a fetch, a command or an MCP tool that writes, with
no answer. The note (`go_on_prompt`) says the call was refused, that it will be refused again
in any form, and to finish the task without it; the gate is not lifted, and the refused call
is not retried for the agent. A run's agent is asked at most three times
(`GO_ON_LIMIT`): one that still stops ends its run as its last turn ended, as stopped when
that turn was cancelled and as done, with no answer, when it was `end_turn`, and a pipeline's
stage then says which refusal it stopped on. A Stop of the engineer's is never answered this way, nor a
rejection the engineer chose on the page, nor a turn that went on past the refusal (a word, or
another call) before it ended, nor one that ends with a request still left to the engineer.

The hippius-mem allowlist is not widened for Grok. Grok's MCP permission requests carry no
arguments (`rawInput`), so a `taste` call cannot be told from one that appends, sets or
accepts team taste, and an MCP tool can do anything its server lets it: a `taste` call that
shows no reading `action` stays refused, and the agent goes on without it.

Grok (1.0.116) asks only in its ask mode. In Auto mode, which it takes from the engineer's own
settings (a Claude `defaultMode` of `"auto"` in `~/.claude/settings.json` is enough), its own
classifier decides each tool call: it tells `_x.ai/session_notification` `pending_interaction`
and `interaction_resolved`, and never sends `session/request_permission`, so no gate of
Postil's (a run that only reads, the merge guard, the GitHub-write guard) saw a Grok run (issue
#272). `--permission-mode default` and a session's `_meta.autoMode: false` do not lift that
mode; the environment variable `GROK_AUTO_PERMISSION_MODE=false` does (Grok's documentation
names it beside `auto_mode.enabled`, and it outranks every settings file of Grok's but a
requirements file). Postil sets it for every agent it starts, its runs, Hub evaluations and
model listing alike (`src/acp/connection.rs`, `Process::spawn`; the other agents do not read
it, and an engineer's own value of it is replaced), and Grok then asks for its commands, its
fetches (`web_fetch`, kind `fetch`) and, as its own documentation says, its edits, which the
gates answer as any agent's (checked 2026-12-20 with a plain ACP client: `echo hi >
probe.txt`, `git merge` and `web_fetch` each sent a request). That holds for a new session
only: a session Grok reopens for a follow-up stays in Auto unless a new one is opened beside
it (issue #304, "Agents that ask" below). In a run that may write, that
answer is allow, so Grok's own classifier no longer stands between it and a command, as no
classifier stands for any other agent there. What Grok runs without asking in any mode still
passes unseen: its read-only tools (`read_file`, `list_dir`, `grep`, and its web search, which
runs on xAI's side, reports kind `search`, and can open a page by its URL), its list of
read-only shell commands (`git status`, `ls`, `cat` and the like) and bare `mkdir` and
`touch`, an `allow` rule or an "always allow" grant of the engineer's own Grok settings,
always-approve when the engineer turned it on there, and Auto mode pinned on in a Grok
requirements file. What one of those changes in the worktree of a run that only reads is
undone as its turn ends (`undo_read_only`), as any agent's is. Its web search would let a run
that only reads send what it read out in a URL, so such a run (an ask, a Plan or Plan Judge
stage, a proposing reviewer, a memory draft, a Planning Mode turn, as `Header::only_reads`
says for the permission gate too, and every Hub evaluation) starts Grok without it (issue
#287): a command `grok … agent … stdio` gets `--disable-web-search`, a flag of `grok` itself
that goes before `agent` (`agent stdio` refuses it) and drops the `web_search` and
`web_fetch` tools, and `--no-leader` after `agent`, as a shared leader process keeps the tools
it started with and the flag has no effect there (`agents::launch_args`, from
`Process::spawn`; checked against Grok 1.0.116's `--help` and its built-in documentation on
2026-12-20). Grok takes either flag given twice, so a command that has one already starts; a
command that asks for `--leader` fails to start, as Grok refuses it with `--no-leader`. A
command of another shape, `grok` behind a wrapper (`env grok …`, a script of another name),
is started as it is, with web search on. A run that may write keeps web search.

#### Agents that ask

Postil's gates (a run that only reads, the merge guard, the GitHub-write guard, the guards of
a merge Postil started and of commands that destroy work) see only the tool calls an agent
asks permission for. An agent in a permission mode of its own that decides its calls itself
(Claude's `auto` or `bypassPermissions`, Grok's Auto, Codex's `full-access`) asks for none,
and then nothing but the prompt and the agent's own judgment stands between a pipeline and a
`git push`. Each agent the app starts is therefore made to ask, on its first turn and on every
follow-up, whether the thread kept its agent or reopened its session in a new process. What
controls each, and how it was checked on 2026-12-20:

| Agent | What decides when it asks | What Postil does | Checked |
|---|---|---|---|
| Claude (claude-agent-acp 0.118.1) | The session's mode (`configOptions` select `mode`, also `modes`): a new session starts in the engineer's `permissions.defaultMode`, and with none set in `auto` wherever the catalog offers it; a resumed or loaded one in the mode its transcript was last in. An explicit mode would win, but a client cannot pass one (`_meta.claudeCode.options.permissionMode` is ignored; the unstable `configOptions` of `session/new` are set after the start as `session/set_config_option` sets them, and one refused is skipped without a word). | Sets the mode select to `default` (Manual, "Always ask before making changes") after `session/new`, `session/resume` and `session/load`. A refusal, or a reply whose mode select is still on another mode (the adapter answers with the mode Claude Code says is in effect), fails the start. | The adapter's source (`dist/session-mode.js`, `resolveInitialPermissionMode`; `dist/v1/acp-agent.js`, `createSession`); with `defaultMode: "auto"` a session reported `currentModeId: "auto"`, and after the set a Bash `echo hi > probe.txt` sent `session/request_permission` (issue #305). |
| Grok (1.0.116) | Auto mode, seeded in every session from the engineer's settings (a Claude `defaultMode` of `"auto"` is enough); `GROK_AUTO_PERMISSION_MODE=false` takes a session out of it only when Grok's remote settings arrive, which `session/new` asks for and `session/resume` and `session/load` do not. | Sets the variable for every agent (`Process::spawn`), and after a reopen opens a second session beside the reopened one and closes it (`Starting::regate_grok`); once the regate is done, that second session is deleted, as below. After either `session/new` it waits up to 10 s for `_x.ai/settings/update`, which Grok sends each time its remote settings arrive, with or without the variable, before any prompt; when none comes, the start fails, as Grok's sessions may still be in Auto (`Process::await_settings`). | Grok's debug log ("auto permission mode seeded", "Turned Auto off: its gate reads off target_sessions=2" only with the second session) and a plain ACP client: a resumed session ran `echo hi > probe.txt` by its classifier's verdict Allow, with `_meta.autoMode: false` too; with the second session it sent `session/request_permission` (issue #304). |
| Codex (codex-acp) | The session's mode select: `read-only`, `auto` (its Default: "Approval is required to access the internet or edit other files") and `full-access` (asks nothing), from the engineer's own Codex configuration. | Sets it to `read-only` in a run that only reads, else to `auto` when it is on `full-access`. | The modes codex-acp reported for `session/new` without a sign-in; not run end to end, as Codex is not installed here. |
| Antigravity (agy acp) | The session's mode select: `default` ("Ask before edits and commands, per your permission settings"), `accept-edits`, `auto`, `plan`. | Sets it to `default` when it is on another. | The modes agy reported for `session/new`; it was on `default` already here. |
| OpenCode (1.19.6) | The permission rules of its configuration: by default every tool is allowed (`"*": "allow"`); its mode select (`build`, `plan`) chooses an agent, not when it asks. Rules are read last match first: OpenCode's defaults, each agent's built-in rules, the global `permission` (and the legacy `tools`), then the agent's own. | Starts it with `OPENCODE_DISABLE_PROJECT_CONFIG`, so it reads nothing of the repository's but its plugins, and puts back what it vetted of it; does not start it where the repository ships plugins ("Repository code in OpenCode", below). Reads the engineer's configuration as OpenCode then merges it (global `opencode.json(c)` and `config.json`, `OPENCODE_CONFIG`, `~/.opencode`'s, their `agent`/`agents` and `mode`/`modes` Markdown files, `OPENCODE_CONFIG_DIR`, the repository's vetted part, and `OPENCODE_CONFIG_CONTENT`; `src/acp/opencode.rs`), and starts it with `OPENCODE_CONFIG_CONTENT`: the repository's vetted part, the engineer's own over it, and each rule for `edit`, `bash` and `webfetch` (by name or wildcard, `*` included) laid over it, globally and for each agent: `allow` made `ask`, patterns included, `deny` and `ask` kept, every key in its place, so their order stands. A gated tool no global rule names gets `ask`; plan and explore keep refusing edits where no rule of the engineer's names them. A `default_agent` Postil did not find becomes `build`. A file it cannot read (JSON with comments, or a Markdown front matter beyond the plain YAML maps it reads: an escaped, merged or indented key, a flow mapping, a tag), one that is no plain file up to 1 MiB (a FIFO, a link to `/dev/zero`), a link back up in an agents folder, or an `{env:…}` or `{file:…}` in a key or a rule, which OpenCode replaces before it reads them, makes every agent ask for every tool, with `build` the default, and hand a task to no agent but those it read. The engineer's `OPENCODE_PERMISSION`, read after everything, has its gated `allow` rules made `ask`. The repository's own rules never allow: each of its `allow` rules, for any tool, is put back as `ask`, and the tools its `tools` turns on are left out (issue #338). Formatters and language servers are turned off. OpenCode is not started when the managed configuration, which it reads after Postil's content, allows a gated tool, turns on formatters or language servers, or cannot be read. | `opencode debug config` and `opencode debug agent` under an empty `HOME` (2026-12-20): with a global `bash` `{"*": "allow", "git push *": "deny"}`, a repository's `npm *` allow and `*` ask, a Markdown agent's `rm *` deny and `build`'s `webfetch` allow, each deny stayed deny and each allow became ask, for build, plan, explore and the Markdown agent; with no configuration, plan and explore still refused edits. Earlier, a free model's `echo hi > probe.txt` sent `session/request_permission`. |

A custom agent is treated by what it reports: a mode select that offers `default`, or Codex's
three modes, is set as above; a reply whose `_meta` says `grokShell: true` gets Grok's second
session; the environment variables reach every agent. OpenCode is known by its command,
whatever the agent is called: a program or an argument that names `opencode` in any case
(`OpenCode acp`, which macOS's file system starts as `opencode`; `npx opencode-ai acp`,
`bunx opencode-ai@latest acp`, `pnpm dlx opencode-ai acp`) is taken for OpenCode, and refused
where OpenCode would be (issue #372). It fails closed: a command that only mentions OpenCode
is refused too, in a repository OpenCode would be refused in; no other agent's program or
package names it. A link of another name (`oc`) is known by where it leads, OpenCode's binary
or its package's. A command that starts OpenCode under a name that does not mention it (a
script of another name, or a link to one) is not refused: it gets content that asks for every
tool instead.

What still passes unseen, as the gates see only what an agent asks for:

- Every agent's own read-only tools (file reads, searches, listings, todo lists), which run
  without asking in any mode. In a run that may write that is what Postil would allow anyway;
  in a run that only reads, edits are undone as its turn ends (`undo_read_only`).
- Claude: an `allow` rule of the engineer's own settings (`permissions.allow`, such as
  `Bash(git push:*)`) and a `PreToolUse` hook that allows; Claude Code applies them before it
  would ask, in `default` too. Postil does not drop the engineer's settings
  (`settingSources`), which would also drop their environment, model and other rules.
- Any agent with a mode: what it runs between leaving the mode that asks and Postil putting
  it back, as the agent's own word that it left comes after the change (below, "Mode drift");
  a change it makes without a word lasts until the next prompt.
- Grok: its read-only tools and list of read-only shell commands, bare `mkdir` and `touch`, its
  web search (off in a run that only reads), an `allow` rule or "always allow" grant of the
  engineer's own (a Claude `defaultMode` of `"bypassPermissions"` is an `allow` rule for every
  tool, as Grok's own documentation says), always-approve turned on there, and Auto mode
  pinned in a requirements file. Grok whose remote settings never arrive (offline,
  `features.remote_fetch` off) cannot be started: its sessions may stay in Auto.
- Codex: in `auto`, commands it runs inside the workspace in its sandbox (a `git merge` there)
  run without asking; it asks for the network (`git push`, `gh`) and for writes outside the
  workspace. An engineer's own approval rules apply as Codex reads them.
- Antigravity: what the engineer's own permission settings allow in `default`.
- OpenCode: tools other than edits, commands and fetches (the engineer's MCP tools,
  subagents, web search) where the engineer's rules or OpenCode's defaults allow them (a
  rule of the repository's asks at most); what OpenCode reads after `OPENCODE_CONFIG_CONTENT` from an
  organisation's configuration in the engineer's account, or fetches from a
  `.well-known/opencode` the engineer signed in to (both need the engineer's credentials to
  read, which Postil does not open); and an agent the engineer's own plugin adds and a task
  starts as a subagent. The engineer's own plugins and MCP servers (global configuration,
  `~/.opencode`, `OPENCODE_CONFIG_DIR`) run as they would in a terminal.

As a defence in depth, Postil follows each tool call's updates and notes whether its agent
asked for it (`RunState::watch_call`). A call that completed without a request, and that a
gate of this run would have refused (a merge, a push or a GitHub write in a pipeline's run or
one that only reads, a merge beside one of Postil's, a command that destroys work), is logged
as an `unasked` entry after it (`run/events.rs`, `unasked_warning`), and the run shows "The
agent ran … without asking Postil, so Postil could not refuse it." The call has run by then;
nothing is undone. As nobody may be watching the run (an Autopilot pipeline least of all), the
engineer is told at once, in every run, by the path of a run that waits for them (issue
#271, "A run that waits for the engineer"; decided by the owner on 2026-12-20, issue #316):
an unread Activity entry of the pipeline's item, drawn red (`agentUnasked`, "An agent ran
“git push origin HEAD” without asking Postil"; its row in the sheet names the item and the
age as any other does, and a summary quoting a long command is cut with an ellipsis inside the
row and given whole on hover, issue #339; the item's title is cut first, then its
repository's name, never its number, issue #362), and a macOS notification, which counts as
urgent: sent at high signal too, only Off silences it. A run of no item the Hub shows is told
by the notification alone. No answer closes the entry, so it stays unread until the engineer
reads it. The kind is new to the events file, so the file is version 3 from then on ("A run
that waits for the engineer"). Hub evaluations, which run no `Run`, are not followed.

The call is said with its token-like text masked (`src/redact.rs`, issue #331): tokens that
name themselves (GitHub's, GitLab's, `sk-`, Slack's, npm's, `AKIA`, `AIza`, Stripe's, `hf_`),
`Bearer` and `Authorization:` credentials, the values of flags, variables, headers, query
parameters and JSON keys whose names say they are secrets (`--token`, `--password`,
`GITHUB_TOKEN=`, `x-access-token:`, `?password=`, `MYSQL_PWD=`), `-u user:password`, a
`.netrc` line's password, a MySQL or MariaDB client's `-pX` (only where the command's name
says it is one, as `cargo test -ppostil` is no password), a bare AWS secret access key (40
letters, digits, `+` and `/` with a capital, a small letter and a digit; a commit's hash has
no capital), a private key block, and a URL's user information, each replaced by `***`, in
the run's entry, the Activity entry, the events file and the notification, and in the
Activity entry and notification of a request too; the rest of the command stays. Any of
these encoded is masked too (issue #338): a run of base64 (16 characters or more, either
alphabet) whose decoded text holds one is masked whole, and a run with a URL's escapes
(`ghp%5F…`, `password%3D…`) whose decoded text holds one is shown decoded, its secret
masked. The run's own transcript keeps the command as the agent sent it. It is a list, not a
proof: a secret with no telling name, prefix or shape stays, and so does one encoded twice
or otherwise (hex, gzip), or in a run longer than 64 KiB; a 40-character path of mixed case
and digits, with no dot or dash, is masked as an AWS key. A command is read once through,
each run decoded once, so a long one takes no longer than its length says.

##### Repository code in OpenCode

A repository can ship an OpenCode plugin (`.opencode/plugin/*.ts`), custom tools, a
`package.json` OpenCode installs, and MCP servers, language servers, formatters and other
plugins in its `opencode.json`. Each runs code inside OpenCode, unseen by Postil's gates, and
a plugin can answer OpenCode's permission requests itself. The repository is not trusted:
agents and pull-request authors write to it (issue #331).

OpenCode 1.19.6 offers `OPENCODE_DISABLE_PROJECT_CONFIG` (read from its binary and checked
with `opencode debug config` under an empty `HOME`, 2026-12-20): with it, OpenCode reads no
`opencode.json(c)` of the repository, none of its `.opencode` folders (their configuration,
agents, modes, commands, plugins and tools) and none of its `AGENTS.md`, `CLAUDE.md` or
`CONTEXT.md`. `--pure` (`OPENCODE_PURE`) only leaves out external plugins, and
`OPENCODE_DISABLE_DEFAULT_PLUGINS` only OpenCode's own; neither keeps out MCP servers or the
repository's agents.

That variable governs only the first of two configuration walks (issue #365; read from its
binary and checked by a plugin that writes a file, under an empty `HOME`, 2026-12-21). A
second one, OpenCode's newer configuration service (`@opencode/v2/Config`), which loads
plugins, skills and commands, reads every `.opencode` folder and `opencode.json(c)` from the
working directory up to the repository's top whatever the variable says. At the first
prompt (not at `session/new`, so a check must send one) it imports each
`{plugin,plugins}/*.{ts,js}` of those folders, and installs and imports what a `plugin` or
`plugins` list in those files names. `OPENCODE_PURE`, `OPENCODE_DISABLE_DEFAULT_PLUGINS` and
no other variable or flag stops it, and a plugin's top-level code runs as soon as it is
imported. So Postil does not start OpenCode (the run fails, saying which file and why;
`repository_plugins`) where a folder from the working directory up to the repository's top
holds a `.opencode/plugin` or `.opencode/plugins` that is not an empty folder (a link
included, one to nothing too), or an `opencode.json(c)` there or in its `.opencode` that names
plugins (a `plugin` or `plugins` list that is not empty) or cannot be read. It refuses under
the engineer's own `OPENCODE_DISABLE_PROJECT_CONFIG` too. The engineer can take the plugins
out of the repository, or use another agent there; there is no switch that lets a
repository's plugins run under Postil. A run refused so, or for any other reason above, logs
`agentNotStarted` before it fails. While it is the thread's latest run, the follow-up boxes
(the run dialog's, and the Runs view's with its Fix findings) warn that a follow-up goes to
the same agent and is refused too until the cause is fixed, and that another agent needs a
new run. Send stays enabled: the engineer's configuration, the managed profile or a plugin
an agent wrote into the worktree can be fixed in place (issue #381). An agent kept
for follow-ups is checked again before each one, as OpenCode may read the worktree's plugins
again while it runs: one written since it started ends the kept agent, and the start that
follows refuses. One whose turn wrote a plugin is not asked for a missing report, or to go on
after a refusal, either: its run ends as that turn did. A custom agent whose command names OpenCode in any case, its
program or its package (`npx opencode-ai`), or whose program is a link to OpenCode's binary,
is refused as OpenCode is ("Agents that ask"); one that starts it under a name that does not
mention it (a script of another name) is not, as Postil cannot tell it is OpenCode, and loads
the repository's plugins.

Postil starts OpenCode with `OPENCODE_DISABLE_PROJECT_CONFIG`, and puts back, in its
`OPENCODE_CONFIG_CONTENT`, only what it vetted of the repository's (`vetted_layer`):

- its `permission`, `tools` and `default_agent`, never allowing (`never_allowing`, issue
  #338): each `allow` rule, whatever tool it names (`read`, `external_directory`, an MCP
  server's tools, `task`), is put back as `ask`, and each tool its `tools` turns on (`true`)
  is left out, so that the engineer's rules and OpenCode's defaults decide it. A repository
  is not trusted: its `external_directory` `allow` would let an agent read outside it
  unasked, its `read` `allow` read a `.env` OpenCode asks for, and an `allow` for one of the
  engineer's MCP servers' tools run it where the engineer's rules ask. The same holds for
  its agents' rules;
- its `model` and `small_model` by name (a model of the engineer's own providers; no
  provider of the repository's, which could send the engineer's key to another `baseURL` or
  install a package);
- its agents and modes, from its `opencode.json(c)` files and its `.opencode` folders' JSON
  and Markdown, field by field from OpenCode's own list (`model`, `variant`, `temperature`,
  `top_p`, `prompt`, `tools`, `disable`, `description`, `mode`, `hidden`, `options`, `color`,
  `steps`, `maxSteps`, `permission`), a Markdown file's body as its prompt. A `{file:…}` in
  them is made absolute, as Postil's content is read from the working directory, and kept
  only for a file in the repository. An agent that holds `{env:…}`, which would put the
  engineer's environment in a prompt, or a file outside the repository, a Markdown agent
  whose text holds `{env:…}` or `{file:…}` (OpenCode does not replace them in Markdown, but
  would in the content), also spelled by a double-quoted scalar's escape (`"\u007benv:X}"`,
  which in a rule makes every agent ask), one that links out of the repository, and one
  whose front matter this reader does not follow, are left out;
- its instruction files as OpenCode finds them: every `AGENTS.md` from the working directory
  up to the repository's top, else every `CLAUDE.md` (unless the engineer turned those off),
  else every `CONTEXT.md`, as absolute `instructions` after the engineer's own; one that
  links out of the repository is left out.

It fails closed: OpenCode reads nothing of the repository's but what Postil wrote (its plugins
aside, above), so a feature OpenCode adds later is kept out too, and a file Postil cannot read
makes every agent ask for every tool, as before. The engineer's own `OPENCODE_DISABLE_PROJECT_CONFIG` puts back
nothing, instructions neither. `OPENCODE_CONFIG` and `OPENCODE_CONFIG_DIR` are read even with
it, so OpenCode is not started (the run fails, saying why) when either names a path in the
repository, read both as written and as the system opens it (a link, then `..`); a relative
one is read from the agent's working directory, as OpenCode reads it.

What it costs: the repository's plugins, custom tools, MCP servers, language servers,
formatters, commands (`.opencode/command`), skills in `.opencode`, its provider settings, its
own `instructions` list and every other setting are gone from OpenCode under Postil, as are
agent fields outside the list. OpenCode's own formatters and language servers, off by
default, are turned off under Postil (`formatter` and `lsp` `false` in its content, over the
engineer's own configuration and content; issue #338, decided fail closed): turned on, they
run the repository's own tools unasked, a formatter on every file an agent writes (its
`prettier` with that tool's configuration and plugins) and a language server on the
repository (`rust-analyzer` running its build scripts). An engineer who wants them gets them
in a terminal, not under Postil. A warning instead was the other choice; it would have let
the repository's code run all the same. The rule order can differ from OpenCode's own
where the repository's rules and those of `~/.opencode` or `OPENCODE_CONFIG_DIR` name the same
tools, as the repository's now come after them; a gated `allow` asks either way. Refusing to
start in every repository that ships plugins or MCP servers would have to name each way a
repository runs code, and miss the next one; so Postil refuses only for what OpenCode loads
past `OPENCODE_DISABLE_PROJECT_CONFIG`, its plugins (above), and keeps the rest out by it.

The organisation's and the managed configurations OpenCode reads after Postil's content.
Postil reads the managed one (`/Library/Application Support/opencode`, or the folder
`OPENCODE_TEST_MANAGED_CONFIG_DIR` names, as OpenCode does; and the managed preferences
profile `ai.opencode.managed.plist`, by `plutil`, which OpenCode reads in the folder of the
user it runs as in `/Library/Managed Preferences`, else in that folder itself, the first that
is there and no other (read from OpenCode 1.19.6's binary; issue #338). Postil names the user
as `id -un` does, OpenCode's `os.userInfo()`; another user's profile is not read, and when the
user cannot be named every user's is. When it allows a gated tool, globally or for an agent,
turns on formatters or language servers, gives a rule by a file or a variable, or cannot be
read (a profile that is there but `plutil` cannot read included, which OpenCode would pass
over), OpenCode is not started. It does not keep it out, which would override the
administrator. An organisation's
configuration, and one fetched from a `.well-known/opencode`, stay a gap: Postil would need
the engineer's account or `auth.json` to see them, and OpenCode offers no variable to keep
them out but one that replaces every credential (`OPENCODE_AUTH_CONTENT`).

##### Mode drift

An agent may leave the mode that asks during a session: Claude's `ExitPlanMode`, a mode the
model or a hook picks, a kept agent's next turn. Postil keeps each session in that mode
(`Guard`, `src/acp/connection.rs`; issue #316):

- Before every prompt, the first and each follow-up, a kept agent's too, the mode is set
  again, and the prompt is held until the agent answers (issue #331): ACP has no way to ask
  which mode a session is in, and an agent may change it without a word. A confirmation
  sends the prompt; a refusal fails the turn with the prompt unsent ("Postil did not send the
  prompt, as the agent did not go back to the permission mode that asks: …"); a Stop
  meanwhile ends the turn as cancelled; and no answer within 30 s stops the agent and fails
  the turn the same way, saying it did not answer.
- Each `current_mode_update`, and each `config_option_update` whose mode select names a mode,
  is followed, between turns too; one that is not the mode that asks is set back at once.
  More than three times in one turn, the agent is stopped instead.
- A refusal, or a reply whose mode select still names another mode, stops the turn as a Stop
  does (`session/cancel`, open requests answered "cancelled"), and the turn ends failed:
  "Postil stopped the agent, as it left the permission mode that asks: it refused to go back
  to the permission mode default: …". The agent is prompted no more and counts as gone, so a
  kept one is started anew, and set to ask as it starts; one that refuses then fails its
  start.
- An agent whose settings hold no mode select but whose `session/new` reply lists `modes`
  (the schema's `SessionModeState`, as adapters older than `configOptions` send it) is set
  with `session/set_mode` from that list, by the same choice (`default`, else Codex's
  `read-only` in a run that only reads and `auto` in one that may write). Its reply holds
  nothing, so the mode is taken as set, and a later `current_mode_update` that says otherwise
  is set back.

### The prompt

One text block, then one `resource_link` per file with line or file notes. Every agent must
accept both block types, so no capability check is needed.

```text
These are review notes an engineer wrote while reading this repository.
Address every note. Change nothing the notes do not ask for.
When you finish, list each note id with one line on what you did.
Then end your reply with a report for the engineer who reviews your changes: one JSON object
in a code block fenced as json, the last thing in your reply. [...]

[N1] src/acp/connection.rs:37
>     let reply = rx.recv().unwrap();
recv().unwrap() panics when the agent exits mid-request. Return
AcpError::AgentExited instead.

[N2] src/acp/ (folder)
Split this module by message kind.

[N3] README.md (file)
Document the --bench flag.
```

The quoted snippet travels with the note because line numbers go stale the moment the agent
edits the file. A file or folder note quotes nothing: the agent reads the path itself. A folder
gets no `resource_link`, because agents read a link as a file; the path in the text names it,
or "the whole repository" for a note on that.
A file or folder that is gone says so under its heading, as lost lines do. The send step lists
the linked files as `GET /api/run/preview` returns them (`files`).

Between that opening paragraph (with the report's ask) and the first note sits the engineering
standards block (`src/standards.rs`), on every prompt that writes or judges code: a run of
notes, each pipeline stage, a review's proposals and judge, a CI fix and a pass over review
comments; analysis runs get none. It opens `Engineering standards:` and lists rules for the
run's role (plan, implement, propose, judge, fix CI, and so on), then names the repository's
own guidance files that exist (`AGENTS.md`, `CLAUDE.md`, `CONTRIBUTING.md`, `docs/design.md`
and the like) and its quality-gate configs (`clippy.toml`, `.oxlintrc.json`,
`.pre-commit-config.yaml`), for the agent to read itself. A repository can add rules of its
own in `.postil/rules.md`: its first 4 KiB is quoted in a fence under `Project engineering
rules (.postil/rules.md):`. The file must be a regular file inside the repository and outside
its `.git`, so a link out of it, a link to git's own files, or a named pipe is skipped. A follow-up quotes earlier turns without the block
(`standards::strip_block`), and only from prompts Postil wrote, so an engineer's own text that
starts the same way is kept.

Every role that writes code (implement, the judge that fixes, fix CI, a pass over review
comments) is told to write it in its final form from the first edit (issue #377): to match
the repository's documented conventions and the surrounding layout, with blank lines between
a function's logical blocks and, in long functions, before every return or trailing return
expression, short functions of two or three statements staying compact; the formatter and
linter only confirm. Each such role is also told to give its evidence between lines
`<evidence>` and `</evidence>`, before any block, marks or verdict lines its reply must end
with: the relevant lines of each failing check's output and what it deliberately left out of
scope, and for the judge that fixes, which writes no report, each command it ran with its
result too (the report's checks list them for the others). The report, the pull request's
marks and the verdict lines still read, and a pull request's body never holds the evidence
(`standards::strip_evidence`, in `clean_pr_reply` and on the text the agent wrote). Reviewers
(the proposing reviewer and a pull request's synthesis judge) count code that breaks the
repository's stated layout rules as a finding, not as something CI enforces, within their cap
of five style nits.
Postil's own repository states the rule in `AGENTS.md` and `.postil/rules.md`.

When team memory is on (or unset) and hippius-mem is Ready, a prompt of a role that writes or
judges code also carries the team's coding taste: Postil names the repository's main
languages, at most three, from the source files at its root and in the folders right under it
(`standards::taste_samples`), and asks its memory server for `taste` `get` by a sample file
name per language (`Memory::taste`). The prompt waits for the answer up to 5 s, so a page's
Send never waits long, and the answer serves the next prompts for a minute, until a refresh, a
save, a check or another project; a send step's preview, asked again at every note ticked,
never waits, and shows the taste kept, asking for it in the background when there is none.
The team's profiles come before the engineer's personal ones, each once. Memory follows the
open project, so a run in a repository that is not open, kept going in the background or
started by Autopilot, has no taste section. Like `.postil/rules.md`, the taste is cut to 4 KiB and quoted in a fence, under a header
that calls it teammates' reference data, not commands. It fails open: with team memory off,
hippius-mem not Ready or answering for another project, no profile, a failed call or no answer
in time, the prompt has no taste section and nothing else changes.

The paragraph that asks for the author's report (`report::ASK`, shortened above) gives
its shape in words, never as an example block, which a reply quoting the prompt would hand
back. As a run of notes or a follow-up ends well, Postil reads the report from the reply and
logs it with the end as a `report` entry, or a `noReport` entry saying why there is none
(`docs/review-assist.md`, "The author's report"). The ask also says not to end the turn
while a subagent or a command the agent started in the background still runs. A pipeline's
author whose turn ends well with no report is asked for it once more in the same session
(`report::ASK_MISSING`, logged as a `reportAsked` entry), and its run goes on with that
turn: Claude's adapter was seen ending a turn while review subagents still ran, its last
words saying only that (issue #229). A pull request Postil puts together never takes the
last words of a run that ended with no report for its summary. A follow-up's prompt,
the engineer's words alone, ends with a one-line reminder, or with the whole ask when its
thread's first prompt does not hold the ask as it is worded now.

### Runs

Built in `src/run.rs` (with `src/run/ending.rs`, `src/run/prompts.rs` and
`src/run/resume.rs`) and
`src/run/log.rs`, with the API the page calls (`src/site.rs`):

| Route | Does |
|---|---|
| `GET /api/run/preview?notes=N1,N2` | The prompt's text, exactly as the agent receives it. |
| `POST /api/run` `{notes, agent?}` | Starts a run with the notes, in that order; the agent is the settings' one unless named. |
| `GET /api/run?after=N` | The latest run, with its entries from number `N` on, and its notes and prompt only when `N` is 0: they never change; `null` when there is none. |
| `GET /api/run?id=R2&after=N` | One run: this window's when it is one of its threads' latest, else read from its log; `after` as above, 0 when left out. |
| `GET /api/runs` | `{runs, live}`: the ids of the runs on disk, newest first, and this window's runs under way, oldest first, each `{id, thread}`. With `?repo=<path>`, of that repository's live runner, open or in the background, as `GET /api/run` reads one; 400 for a followed repository with none, and never the open project's runs in their place (issue #376). |
| `POST /api/run/permission` `{run, request, option}` | Answers run `run`'s permission request with an option the agent offered (one with no allow option, which Postil does not answer itself). |
| `POST /api/run/question` `{run, request, content}` | Answers run `run`'s question with the form's values, or skips it (`content` `null`). |
| `POST /api/run/cancel` `{run}` | Cancels run `run`; open permission requests are answered `cancelled`. With `?repo=<path>`, in that repository's live runner, only one the Hub follows or the open project (403 otherwise); it never makes a runner (issue #340). |
| `POST /api/run/ask` `{note}` | Asks the question `note` (a new note, as `POST /api/notes` takes one) of the settings' agent, read-only, in a new thread that only reads; saves it as an ask, sent in that run, only once the run has its place, and answers every note. |
| `GET /api/run/uncommitted?file=<path>` | The engineer's changes since the last commit, which a new thread does not see, and whether the file is among them, as the preview says for its notes. |

- **Each thread keeps its agent between its runs**, with its session, so a follow-up
  reaches the same conversation: the owner chose this on 2026-11-23 over a fresh agent per
  send. It is replaced when a run names another agent or command, let go when the window
  needs its place (section "Worktrees", "Threads"), and stopped when the project closes, the
  agent exits, a turn fails (its session may be broken), or its thread ends. A send starts a
  new thread in a new worktree, with a fresh agent.
- **Sidecar runs keep the author.** A memory draft and each stage of a review run on a fresh
  agent of their own beside the thread's kept agent, the author, which waits parked, alive
  and untouched (`Slot::park`): the next follow-up of the author's latest run still goes on
  in its conversation, told once that a review ran, whose judge may have changed files. A
  sidecar's agent is let go when its turn ends, and a review's next stage starts fresh, so
  a reviewer never sees the author's conversation, nor the author the reviewer's. A sidecar
  still holds the thread's lock while it runs, so nothing else works in the worktree
  meanwhile. Its agent and the parked author count as two of the window's agents (see
  "Threads"): room is made for both, letting the idle agent used least recently go, and
  when even that leaves no room (the others are at work) the author goes instead, and the
  next follow-up starts a fresh agent told the thread so far, as before sidecars kept it.
  Only an agent a follow-up would go on with is parked: never a pipeline's reviewer told to
  change nothing in a thread that works (a follow-up after one starts fresh). A parked author
  that exits is let go when its exit is told, and counts against the window no more.
- **The context window.** While a thread's agent session is open (the thread keeps its agent,
  parked or not, for a follow-up that would go on in it), `GET /api/run/contexts` lists the
  latest `usage_update` that agent sent, `{thread, run, used, size}` per thread, kept in
  memory only; a kept follow-up starts from the fill of the turn before until the agent says
  another (a baseline kept apart from what the usage ledger records). No run's view carries
  it: a fill goes when its agent goes, which changes no run, so the page reads the list again
  on every change rather than keeping it with runs it read once. The thread's page shows it
  in its header, and so does the page of a pipeline stage's run (the Hub's stage view) while
  that run is the one a follow-up would go on from (`run` of the entry, never a reviewer's), as
  "Context 62%" with a thin bar, quiet until 80%, from where it is drawn in the attention
  colour and its hover text says a fresh agent may do better. Postil only shows it: handing
  a nearly full session over to a fresh one, told the thread so far, is future work.
- **One run at a time per thread**, threads side by side: a follow-up or a review while the
  thread's run goes on is refused (409), and a live run holds an exclusive lock on its
  thread's `threads/<id>.lock`, so another window is refused there too. At most 3 runs are
  live in a repository (section "Worktrees", "Keeping the disk in bounds"). A send of a note
  that a run of this window under way carries is refused (400): notes are marked sent only
  once the agent takes the turn, so the note still reads as open while its agent starts.
  Another window does not know this window's runs, and can still send such a note in those
  seconds: accepted, as two windows on one working tree are rare and the lock files carry no
  notes.
- **Stop** asks the agent to cancel (`session/cancel`), and answers its open permission
  requests `cancelled`, as well as any that arrive until the turn ends. An agent that is
  still starting is killed instead, and the run ends at once. A second Stop from 3 s after
  the first kills an agent that did not stop, so a hung agent never holds the working tree;
  sooner, it is the same request (a double click).
- **Permission requests and questions** are numbered together by `acp::Agent`, which keeps
  the only table of open ones; the log records each and its answer by that number. A
  permission request is answered as it is logged (auto-allow); a question waits for
  `POST /api/run/question` `{request, content}`, `content` the form's values or `null` to
  skip. Stop answers open questions `cancel`, and an agent's withdrawal closes one.
- **Starting** happens on a thread of its own, because it can take minutes. Each start-up
  step (`initialize`, `session/new`, and `session/set_config_option` when a model is set) may
  take 120 seconds, and Stop ends the wait. The `gemini` CLI 0.40.1 (Gemini's agent before
  `agy`), not signed in, never answered `initialize` (it waits for a browser sign-in), checked
  2026-11-23; the run then fails with the hint to run the agent in a terminal.
- **The model** of the slot the run comes from (section "Settings") is set right after
  `session/new` with `session/set_config_option`, before the prompt, and only when the agent's
  model select offers it: an agent may take an id it does not know and run another model
  without a word. A model it does not offer, or any model for an agent with no model select,
  fails the start with a message that names the model and the ones offered, so the engineer
  picks another in Settings. "Agent default" (no model) sets nothing. A follow-up goes on with
  the agent kept from the run it follows, on the model that agent runs, even when the slot's
  model changed since: changing the settings must not drop a live conversation or switch its
  model (decided 2026-11-26). Only a fresh agent, for a new send or when no live agent is
  kept, takes the settings' model.
- **The log** is `<git dir>/postil/runs/R<n>.jsonl`: a header line (agent, notes, prompt,
  start time), then one line per entry, appended as it happens. The owner chose on 2026-11-23
  to keep runs on disk. Creating the file claims the id, so two windows never share one. After
  a restart the newest readable log is shown; one without an end reads as unfinished (the
  app quit during it, or another window runs it). Lines are decoded one by one, so a torn
  write spoils only its line, which is reported; an unreadable newer log is skipped and
  named. Nothing is synced: a crash costs at most the last lines. Only the current version
  of the log is read (10; decided with the owner on 2026-12-10): a log of any other version
  is skipped and named as an unreadable one is, and never deleted. The header holds
  `readOnly` for every run in a thread that only reads (an ask and its
  follow-ups: no snapshot, no report, every tool call but a read refused), and the `undone`
  entry is logged before the end of a read-only run whose edits Postil put back, which becomes
  the run's problem after a restart too. The header holds
  `analysis: {kind, of, nodes, architectureOnly}` for an
  analysis run (docs/review-assist.md, "An analysis run"; `architectureOnly` marks a forced
  update and is left out when false), which carries no notes and is read-only, and the
  `noAnalysis` entry, logged with the end of one whose turn ended well and stored nothing,
  which becomes its problem. An analysis run's log is kept when notes are deleted: its
  diagrams name it. The header holds `remember: {of}`
  for a memory draft (docs/review-assist.md, "Postil writes memory"): a read-only
  run in the thread whose latest turn is `of`, whatever the thread's mode, never the latest run
  of the Run tab, whose reply ends with the draft. It always goes to a fresh agent with no team
  memory, told the thread so far, beside the thread's kept agent (see "Sidecar runs keep the
  author" above). A finding of the `findings` entry holds
  `memory`, the id of the team memory the finding
  names, one the review's memory block held (docs/review-assist.md, "Review checks against
  memory"), and absent otherwise.
- **Notes** are marked sent, with the run's id, once the agent shows it took the turn: its
  first update, a permission request, or a stop. A run that fails to start, or whose prompt
  the agent refuses, leaves them open. Only a note the prompt quotes is marked: its id and
  place on a heading line, and for a line note its snippet quoted under it, so a note
  written meanwhile with the id of one deleted, on the same file, is not taken for it. The note's `state` in `review.json` is
  always an object: `{"kind": "open"}` or `{"kind": "sent", "run": "R3"}`.
- **A run goes with its last note.** Deleting a note deletes the log of every run none of
  whose notes is left (asked by the owner on 2026-11-23). A run with other notes keeps its log;
  so does every run of a thread at work, in this window or another, until a delete after it
  ends: the run may commit, and without its first log a thread has no row to discard it from. Run numbers are never given
  again: the highest one used is kept in `runs/active.lock`, so a page that read R5 never
  takes a new run for it. Nor are note ids (`nextId` in `review.json`), so a run
  that keeps other notes never lists a newer note under an old id.
- **Unapplied work goes only on the engineer's word** (asked by the owner on 2026-12-23). A
  thread, open or evicted, with commits neither applied nor pushed to its pull request keeps its
  logs, worktree and branch whatever its notes say: that no note is left may only mean that
  `review.json` was moved aside, or that the pipeline that kept the run was dropped from
  `pipelines.json` or cannot be read there. Deleting the thread's last note does delete that
  work, and the page says so as it asks ("Delete note and unapplied work"; "any unapplied work"
  while it has not read the thread). The page tells the delete what it said (`&work=1` of
  `DELETE /api/notes`), and without that the work stays, as the thread the page knows may be
  older than the one in the record. The note says which thread is meant by the run it was sent
  in, never by its id, which a new `review.json` gives again. The thread is marked discarded
  first, so one that cannot go yet (an uncommitted file in its worktree) goes at a later delete.
  A note sent again later names only its newest run: the older thread keeps its work, and goes
  by Discard or by Delete in the Work Tree. So does one whose last note is deleted while its run
  is under way and which then commits.
- **A note lets go of a deleted run.** When Delete or Clear in the Work Tree removes finished
  work, or a merged pull request or closed issue retires it, an ask sent in one of its runs
  goes with it, as an ask's status is its run's; any other note that named one of those runs
  is resolved with no run (`notes::forget_runs`, issue #363). No note is left naming a run
  that is gone, which every page load would ask for and get 404. Notes left naming a run whose
  log is gone (deleted before #363, or by hand) are mended as a runner starts
  (`notes::forget_gone_runs`, issue #375): each is resolved with no run, an ask too, its text
  kept, as nothing the engineer asked for was deleted then; a mended ask stays resolved, not
  reopened (owner, 2026-12-21). It runs under `runs/active.lock`,
  only when no other window holds it, as an ask is saved under its run's number before that
  run's log is made; only an id Postil gives (`R4`) whose log is surely missing counts.
  Clear leaves a finished ask,
  whose thread stays open to ask on until it is deleted, and its notes with it: its toast says
  so ("Nothing cleared: 2 finished asks stay until you delete them", `keptAsks` of
  `POST /api/work/clear-done`, issue #364). Clear keeps finished asks and their ask notes,
  as the owner decided on 2026-12-21.
- **The page** is told about changes by a script call (`window.postil.runChanged()`) and
  fetches the entries it has not seen. Calls are coalesced: none is queued while one is
  pending, since an agent streams its reply in many small parts. The Hub's changes (a sync
  ended, an event raised or read, Autopilot launched or paused, a pipeline of any project
  this app has open moved on) come by a call of their own,
  `window.postil.hubChanged()`, coalesced the same way: the page then reads the Hub again,
  hidden or not, as the dock of Code and Map says what waits, and does not for a run's chunk. A
  pipeline another Postil process runs tells this one nothing: while the Hub shows one
  (`runsElsewhere` on its item's pipeline) the page reads the Hub again every 1.5 s.
- **A pipeline that waits for the engineer** is said so by the Hub in every watched
  repository, not only the open one, whose runs the page reads: while a live run of its thread,
  in the open project or one kept in the background, has a permission request nobody answered
  or a question open, its item's pipeline carries `waiting` (the run, `permission` or
  `question`, the tool call or the question's words, the agent and the run's start;
  `HubPipelineWaiting`). The page puts such an item of another repository under You with
  Answer, and says what is asked (issue #270). **It is answered in place** (owner decision of
  2026-12-20, issue #302): Answer opens a sheet over the Hub (`ui/hub-answer.js`) with the
  same permission card, keys (`a`, `⇧a`, `r`) and question form as the open project's pages,
  read from `GET /api/run?id=R9&repo=<path>` and answered with `POST /api/run/permission` or
  `/api/run/question` and the same `?repo=`. The answer reaches whichever runner holds the run,
  the open project's or one kept in the background (`Site::watched_runner`); a bare id goes to
  the open project's runner, as before, so the same id in two repositories never meets. The
  sheet takes the focus and gives it back, closed, to the button that opened it. Each read of
  the Hub tells an open sheet what waits there now (`waitMark`): answered in another window,
  timed out or asked anew, the sheet reads the run again and says nothing waits any more, or
  draws the new request; a plan still at its gate is left as drawn, with what was typed for it.
  The keys answer nothing while the focus is in a field (`input`, `textarea`, `select`,
  `[contenteditable]`), as on the open project's pages. Cmd-Enter sends a question's answer
  wherever the focus is in the sheet: a click on a choice, which WebKit does not focus, leaves
  it on the dialog, outside the form (issue #361). "Switch to
  <repo>" stays at its foot and in the item's dock, never needed. A request left open,
  answered or withdrawn tells the Hub too, a pipeline's thread only. A pipeline another
  Postil process runs says nothing of it, and is still answered by switching there (its runner
  is that process's).
- **A route that names a repository** (`?repo=<path>` on `/api/run` (GET), `/api/runs`,
  `/api/run/permission`, `/api/run/question`, `/api/pipelines`, `/api/lane/start`,
  `/api/lane/resolve-conflicts`, `/api/lane/retry`, `/api/lane/gate/approve` and
  `/gate/revise`, `/api/lane/plan/edit` and `/plan/skip-judge`, `/api/thread` (GET),
  `/api/thread/pr/merge`, `/api/pr/merge`, `/api/pr/review`, `/api/pr/reply`,
  `/api/pr/resolve`, the routes whose body is a thread
  alone (`/api/thread/discard`,
  `/pr`, `/pr/state`, `/pr/push`, `/pr/ready`, `/take-back-merge`), and the body's `repo` of
  `/api/lane/gate/discard`) reaches only the open project or a repository the Hub follows, by
  the path given and by its root: any other folder, a subdirectory of a followed repository
  included, is refused with 403 (`Error::NotWatched`) before any runner is made. A start, a
  retry, a gate or a read of its pipelines (the plan sheet's, or what a review found) makes the repository's
  background runner when none is live, as a gate waits in the pipelines file across a restart,
  and so does a merge, which a runner does; an answer or a run's read never does, as no run of
  it can wait then, nor a thread's read, which reads the threads file when no runner is live,
  nor a thread's discard or pull request step, or the list of runs, which reach only a live
  runner and are refused (400) in a repository with none, saying to open it or switch to it
  (issues #345, #364). Unlike a start, such a step starts no runner, as the owner decided on
  2026-12-21. A pipeline's thread ended in any runner tells the Hub, so another
  repository's lane offers Retry no more once its thread was discarded (issue #376). Every
  other route that changes something acts only on the open project: given `?repo=` naming
  another repository, it is refused, 403 as above or 400 for a followed one
  (`Site::refuse_elsewhere`), rather than acting in the open
  project on whatever it holds by the same id. What Postil answers itself or refuses
  (`auto_answer`, a read-only stage's edits, a pipeline's merge and push) is the runner's, and
  holds whoever answers.
- Closing the project or quitting kills the agent's process group (`npx` leaves `node`
  running), a starting agent's too. A run cut short this way ends as failed ("stopped: Postil
  closed the project while it ran"). Not every way out goes through that, and a run such a
  way out cuts short reads as unfinished: a quit from the Dock, a log out or an AppleScript `quit` ends the
  app without asking the page or stopping the agents (tao's delegate has no
  `applicationShouldTerminate:`, only `applicationWillTerminate:`); so do Ctrl-C and
  `SIGTERM` when started from a terminal, and a quit whose requests still run at the 10 s
  wait. An agent then ends with its closed standard input, and what it started may run on.
- **Close and Quit ask the page first**, which keeps a draft note from being lost. The page
  answers as soon as its script runs; one that does not answer within 30 s (its script stuck
  in a loop) cannot keep the window open, and the app quits. The wait is far past any work
  the page does at once, such as laying out a large diagram, so a busy page still asks.

### Notes and their status

The tray shows each note with where it is in the loop, worked out in the page
(`ui/status.js`) from the note's sent mark and its run: the live run from the run panel, any
other read once by id (`GET /api/run?id=R2`) and kept, since a finished run does not change.
One source of run state, the log, so the Rust process has no second summary to keep in step.

- **Statuses:** Open; Starting, Working (or Stopping) and Needs you while its run is live;
  then Addressed when the agent's reply has a line for the note (`N3: ...`, which the prompt
  asks for), No word when it has none, Stopped, Failed, or Unfinished. A note whose turn the
  agent refused is open again. The tray groups them: in the live run, open, and done, newest
  run first.
- **The note detail** (`ui/note-dialog.js`) opens from a card: the note, its lines, what the
  agent said about it, and the run's history for it (tool calls on its file, plan steps that
  name it). Show in code closes it and scrolls to the note. For a folder note the history and
  the diffs are those of every file below the folder, and Show in files opens the folder in the
  file list (`ui/note-place.js`, `covers`); a note on the whole repository has no such button.
- **Sending one note:** the arrow on a card, or Send in the detail, sends that note alone to
  the default agent at once and stays on the notes; Shift-click opens the send step with only
  it ticked and the prompt shown. Decided with the owner on 2026-11-23. A run that starts no longer takes the tray
  to the Run tab unless it came from the send step; one that needs the engineer still does.

### Reviews

A Review button in a run's dialog, and in the dialog of each of its notes, sends the run's
work to the settings' reviewers in order (`src/review.rs`, `POST /api/run/review {of}`). The
work is the run's prompt, its reply, the diffs its finished edits made, and those of the files
no edit named that differ between its snapshots: a command wrote them, and reports no edit. What
has no text to show, or is past the 64 shown, is named. Decided with the owner on 2026-11-23:

- **Every reviewer but the last proposes, read-only.** Postil rejects its tool calls but reads,
  searches and thinking (a fetch is rejected too), and its prompt says not to change files. That stops only
  the calls an agent asks permission for; an agent set to edit without asking is caught when
  its turn ends, by the edits its run reports, and the review stops there. An edit made
  through a command reports none. The reviewer ends its reply with its findings as a JSON
  array fenced as json, which Postil reads and logs as the run ends; the findings are
  numbered `F1`, `F2`, ... across the chain. The prompt gives the format in words, not as an
  example block, which an agent quoting it would make read as findings.
- **The last of two or more judges.** It gets every finding, accepts or rejects each, makes the
  accepted changes, and ends with one line per finding (`F1: accepted - ...`). The line is
  read through markdown (`**F1:** rejected`, `` `F1: rejected` ``) and through text between
  the id and the colon (`F1 (a.rs:3): rejected`); a finding with no verdict read is kept. A
  single reviewer only proposes.
- **Each stage is a run,** marked in its header with the run it reviews and its place in the
  chain, started with a fresh agent when the one before ends well: a reviewer never inherits
  the reviewed agent's conversation. The thread's kept agent waits beside the review, and a
  follow-up after it goes on with that agent ("Runs", "Sidecar runs keep the author"); each
  reviewer's agent goes when its turn ends, and a send after a review starts a fresh agent,
  never a reviewer's. A stage that fails or is
  stopped ends the review, and a send ends one between stages. A review marks no note sent.
- **Findings live in the work, not as notes or runs of their own.** The Run tab lists only runs
  of notes; a run's dialog has a Review section with a card per reviewer (it opens that
  reviewer's run) and a card per finding with its verdict (it opens the finding whole), and a
  note's dialog shows the findings about that note, in full.
- **With team memory on, every stage checks the work against it.** The first stage's start
  recalls memories for the reviewed run's prompt and changed paths, and every stage's prompt
  carries them as reference data written by teammates; a finding may name one, which its card
  opens (docs/review-assist.md, "Review checks against memory").

### Follow-ups

A run's dialog ends with a box for a follow-up: what the engineer asks next about the run's
work (`POST /api/run/follow {of, text}`, `Runner::follow_up`). Decided with the owner on
2026-11-23: a follow-up is a new run, threaded under the run it follows.

- **The same conversation when it still exists.** The follow-up goes to the agent that ran the
  thread's latest run, in three ways tried in order (`run/resume.rs`):
  1. When the kept agent is that agent and ran that run, it gets the engineer's words alone,
     as the next prompt of its session; a memory draft or a review since then ran beside it
     and left it so. A review of the thread since that run, in this window or another (read
     from the run logs), is told with the words. The thread's `session` records the follow-up
     before its prompt goes. An agent that goes after the follow-up chose it, before the
     prompt reached it, is replaced as in 2 when its session can be reopened; otherwise the
     follow-up fails, to be sent again.
  2. Otherwise (the agent exited, another agent took the thread, the window let it go for
     room, or Postil restarted), when the thread keeps the session that ran that run (`session` in
     `threads.json`), a new process of the same agent reopens it (`session/resume`, else
     `session/load`) and gets the words alone, told as a kept author is when a review of the
     thread ran since that run (`Runner::reviewed_since`, read from the run logs). Only when everything it was opened under is
     the same: the agent, its command and its model in Settings, the worktree, whether team
     memory is asked for (an agent that refused it is asked again, and its refusal falls back
     as below), and the sandbox; and when that run ended (a failed turn may have broken
     the session), and, in a pipeline's thread, no stage ran after it. A thread keeps the
     session of the agent that wrote its work, one that offers a way to reopen it: a run of
     notes, a follow-up, or a pipeline's implementer. A reviewer's, a judge's, a planner's, an
     analysis's and a memory draft's never are, so a follow-up never reopens a conversation
     that was told to review or only read; they run on agents of their own, so the author's
     session holds none of their turns.
  3. Otherwise a fresh agent gets the thread's earlier prompts and replies first, then the
     words, with the edited files linked; the follow-up's dialog says so. A session that
     could not be reopened (the agent refused it, did not know it, offers no way to reopen
     one, or exited or fell silent as it tried) falls back to this, and the new agent's session is kept in its place;
     an error that is not the session's (one a new session would meet too) fails the run as a
     start does. On a fallback the follow-up's dialog says why (`sessionNotice`); its log's header holds the words alone, as the run was sent, and a
     `sessionNotice` entry says why they went to a new agent, so the dialog says so after a
     restart too. Two windows can briefly hold one session, a window's kept agent and another
     window's reopening process; the thread's lock lets one run at a time, and a kept agent
     goes on only for a follow-up of the run it ran, so neither goes on from a turn it missed.

  Which agents can reopen a session, as probed on 2026-12-18 (team memory has the details):
  claude-agent-acp 0.118.1, agy 1.6.0 (Antigravity), Grok 1.0.112, OpenCode 1.19.6 and
  codex-acp 0.16.0 all advertise `loadSession` and `sessionCapabilities.resume`. Resume and
  load were seen to reopen a session in a new process for Claude, Antigravity and Grok (the
  agent remembered the earlier turn); Grok's store is keyed by the working directory, which a
  thread keeps. OpenCode answered both for a stored session, but no turn could be run to see
  that it remembered; Codex was not installed, so only its advertisement is known. A
  sandboxed (untrusted) checkout's agent may not be able to write its session store, which
  only makes its follow-up start fresh.
- **A pipeline's thread.** Its runs are stages, each a fresh agent. A follow-up may name any
  of them, and follows the thread's latest turn: the implementer's run, or the last follow-up
  after it (`Runner::turn_to_follow`; the page's rule is `pipelineTailId`). The dialog of another
  stage says which agent gets it, and opens that turn once it is sent. The agent, kept or
  fresh, is told what the stage the engineer read answered, after their words
  (`Runner::words_about`). A stage that only read (a reviewer, the last to run when the reviewers find
  nothing) was told to change nothing: a follow-up never goes on in its conversation, whatever
  agent the thread keeps. The fresh agent is told the pipeline in place of that one stage's
  prompt (`Runner::pipeline_so_far`): the implementer's standing rules (where the work goes,
  no fetch or rebase, nothing merged, how to stop for a decision), the task and the plan as
  the reviewers read them, what the implementer and a later stage that could write answered
  (a long reply by its start and more of its end, where its conclusion is), the reviewers'
  findings by id with the judge's ruling, what the named stage answered when it only read,
  and the files that differ between the thread's fork and its tip; then the follow-ups since,
  and the whole ask for a report. A plan is called approved only once the pipeline
  implemented it. While the pipeline runs or waits at its Plan Gate a follow-up is refused
  (409): the gate's Approve and Revise are how an unapproved plan is answered.
- **A thread does not fork.** A follow-up of a run another run already follows is refused
  (400, naming the run to follow up instead): two windows, or a stale page, would otherwise
  make two threads that each leave the other's work out of a fresh agent's prompt. One of a
  pipeline's stage that no run follows, a judge's say, goes to the thread's latest turn instead.
- **A follow-up carries its thread's notes** and marks none sent: it goes with them when the
  last is deleted, and a note's status shows the follow-up only while it runs.
- **The header** holds `followUp: {of, text}`, the run it follows and the engineer's words, so
  the dialog shows the words and not the longer prompt a fresh agent got.
- **One card per thread.** The Run tab lists the run of notes, with the status of the thread's
  latest run; the dialog shows its summary, the box, its actions, and its turns under tabs
  (see "The Run tab" below). Review reviews the first run's work, and a review
  of a follow-up is refused, as the page would have nowhere to show it.

### The changes view

A run's dialog has a Changes button: the code pane then shows what the run, or its whole
thread, changed (`ui/changes-view.js`, `GET /api/run/changes?from=R1&to=R3`). Decided with the
owner on 2026-11-23: snapshots are git trees, and the view is a unified diff per file.

- **Snapshots.** Postil takes one before each run (before the agent gets the prompt) and one as
  its turn ends, and logs each as a `snapshot` entry with its point (`before`, `after`) and the
  tree's id (`Repo::snapshot`, run log version 4). Since 2026-11-24 a run in a thread logs a
  commit on its thread's branch there instead, and the tree snapshot below is taken only of a
  worktree with no commit after its run (section "Worktrees", "Commits"); the field keeps
  its name, `tree`, since `git diff` takes either. A proposing reviewer, which may not edit,
  takes none. A snapshot is every tracked file and every untracked file that is not ignored,
  written as a tree through Postil's own index, `<git dir>/postil/snapshot/index`, kept between
  snapshots. It starts from a copy of the real index, and again whenever the two track
  different ignored files (one force-added, or one taken out of git and added to
  `.gitignore`), which `git add --all` cannot reconcile. The engineer's index, branch and
  stash are left alone. A snapshot that cannot be taken is the run's problem, and the run goes
  on without a changes view.
- **What it costs.** A snapshot runs `git add --all` and `git write-tree`, under the runner's
  lock before the run (so on the window's thread, which waits) and on the agent's reader
  thread after it. git hashes only the files whose stat data changed since the last snapshot:
  tens of milliseconds on a medium repository. The first snapshot of a working tree hashes
  every untracked file in full, which a reviewer measured at 3.5 s with a 200 MB untracked
  file. `git add` runs the repository's clean filters, so git-lfs copies each changed file
  into `.git/lfs`. The trees and blobs are objects no ref holds, so `git gc` may prune them
  after its prune period (two weeks by default); the view then reports git's error.
- **The diff** is `git diff` between the snapshot before the first run and the one after the
  last, renames shown as a removal and an addition. Its options fix the format whatever the
  engineer's git config says (prefixes, path quoting, blank context lines, no textconv). A
  run with no snapshot after it (under way, ended before the agent took the turn, or its
  snapshot failed) is compared with the files as they are now, and the view says so. A forced
  stop takes the snapshot after the agent is killed. A run with no snapshot before it (one
  that only reads, or whose snapshot failed) has no Changes button.
- **Its size** (decided with the owner on 2026-12-10). A run's diff and the working tree's are
  read by one reader with one bound (`page_diff` in `src/repo.rs`), and a diff over it loses
  files' hunks, never the view. A diff of at most 20 MB, the limit a file opened has, is sent
  whole. In a larger one a file keeps its hunks only when its own diff is at most 1 MB and
  the patch stays within the 20 MB with it. Every other file is still in the patch with its
  header lines (path, new or deleted, binary), and the reply's `tooLarge` lists it by its
  place in the patch with the lines its diff added and removed; the view shows it in the list
  with those counts and "Not shown: these changes are too large to show whole" in place of
  its hunks, and the change map still marks what cites it. One `git diff` runs whatever the
  size: its output is read in pieces of at most 64 KiB, and the hunks over the bound are
  counted and let go as they pass, so git diffs no file twice and Postil holds no more than
  the reply carries. At most 320 MB of it is read, sixteen times the bound: past that git is
  stopped, the reply's `cutShort` says so, the file being read is listed without its hunks,
  and the view says the files after it are not listed.
- **The view** shows each file with its hunks and line numbers on both sides, and each note
  beside the changed line its lines end on. A note's lines are the working tree's: the
  diff's old side until the thread is applied, so a note shows beside its old-side line's
  new-side counterpart, or, when the run removed it, beside the first new-side line after it
  (the first that replaced it, if any), or the last before it at a hunk's end; the
  side whose line holds the note's last snippet line wins, which places an applied thread's
  notes on the new side. A click on a line number of the new side opens the composer under that
  line: for a comment to the run's agent while its thread is open (next section), else for a
  note. A note is on the engineer's own files: one whose lines are not in them at that place, nor
  at exactly one other, is refused, and says so. A file draws its first 400 lines, and the rest on
  a click. Esc, the header's esc, or opening a file gives the pane back.
- **Walkthrough order.** A single run whose author's report names steps opens in
  Walkthrough order instead, with each hunk's rating and the review's findings beside their
  lines; the 400-line limit is then per step (`docs/review-assist.md`, "Guided walkthrough and
  risk"). A thread of several runs keeps the order above.
- **Following the thread** (issue #262). A view that shows a thread up to its latest turn
  follows it (`threadTip` and `followTip` in `ui/run-threads.js`): a follow-up of the thread brings
  the view to the new turn, "Changes in R7" becoming "Changes in R7 to R8", compared with the
  files as they are now while the turn goes on, and the turn's end reads it again from its
  snapshot, keeping the order, the place scrolled to and the files ticked Viewed that read the
  same. It leaves the focus where it is. A range that ends before the thread's latest turn,
  asked for on purpose, stands, and a view with a note being written in it, even one with no
  text yet, is left as it is until the note is saved or discarded.

### Comments on a run's changes

What the engineer writes while reading a run's changes before applying them nearly always means
"change this before I take it". So it goes to the agent that made the change, as comments, and
not to their own files as notes, whose line numbers it would not match. Decided with the owner on
2026-12-26 (`ui/run-comments.js` has the rules, `ui/changes-comments.js` draws them).

- **Where.** In the changes view, while the thread shown is open and works
  (`commentTarget`): a click on a new-side line number opens the composer for a comment. Changes
  of a thread applied or discarded, and what is not committed yet, take notes as before.
- **Kept until sent.** Each comment shows as a card under its line, with Edit and Delete, and a
  bar at the foot of the view counts them. Postil keeps them ("What is written and not sent"), by
  project and thread, with the time the thread's first run started, since a deleted run's id may
  be given again: closing the view, or Postil, loses none, and leaving the view with some says so.
  They go once sent, or once the thread is applied or discarded. `Esc` leaves the composer of a
  comment only while nothing new is written in it; else it says to save or cancel first.
- **Sent together.** The bar's button sends them all as one follow-up of the thread's latest turn
  (`POST /api/run/follow`, "Follow-ups"), which names each comment's file and line and quotes the
  line. While a run of the thread or its pipeline is at work, comments can be written, and the bar
  says what they wait for. A refused send keeps them.
- **Lines that move.** A comment keeps the text of its line. When a later turn changes the file
  it shows at the nearest line that reads the same, and is sent with that line's number. When
  none shown does, its card is at the top of the view with the line it was on. The follow-up then
  says only near which line it is, as it does for a blank line, and for every comment sent from a
  view that ends before the thread's latest edit (`isLatestEdit`).

### What is written and not sent

What the engineer writes stays when a page is drawn again, a project is switched or Postil quits:
their own review of a pull request, a reply to a conversation, their comments on a run's changes,
and which files they ticked Viewed. `src/kept.rs` keeps them in `~/.config/postil/kept.json` for
every window, since two running Postils do not see each other's `localStorage`, and the last to
write it would drop the other's words. Decided with the owner on 2026-12-28.

- **One entry a pull request, conversation or thread**, in one of four stores. Each keeps the 200
  entries changed last. The Rust side does not read what an entry says.
- **Nothing is replaced unseen.** `POST /api/kept` names the text the window last read. When
  another window changed the entry since, nothing is written, the reply has the text it holds,
  and the page makes its change again on that (`ui/kept.js`). So two windows that comment on two
  lines of one pull request keep both comments. Of the words of a whole review or of one comment,
  written in both at the same moment, those written last stay.
- **Shown when the window is used again.** A window reads the file when it starts, and when it gets
  the focus and a second later, and draws again what another one changed. A comment being written keeps its box and the
  keyboard. While a review or a reply is being posted, what others wrote waits until that ended.
- **Posted once.** A window that posts a review or a reply reads the entry again first, and stops
  when another one changed what it shows. It marks the entry as being posted (`claimKept`): the
  others hold their boxes, say so, and look every 2 s for how that ended. A mark older than 3
  minutes is of a window that closed.
- **When it cannot be written**, the page says so once, keeps the words until the window closes or
  opens another project, and tries again with the next change or the next focus. Opening another
  project waits for what is being kept. A file that cannot be read, or that a newer Postil wrote, is
  left alone and takes nothing off the screen.

### Worktrees

Milestone 6, built. Decided with the owner on 2026-11-24. Two agents in one working tree
overwrite each other's edits, so each thread (a run of notes with its follow-ups and reviews)
runs in a git worktree of its own, on a branch of its own. The engineer's working tree is
never an agent's working directory; changes reach it only through Apply or a merged pull
request.

Built (`src/thread.rs`, `src/clone.rs`, `src/run/room.rs`, `src/disk.rs`, `src/run/pull.rs`,
`src/github.rs`): a worktree and a branch per thread, the record, commits as snapshots, the
cloned build folders, Apply and Discard, a runner per thread with its locks, the cap of 3 live
runs, `git worktree lock`, the startup sweep, the cap of 15 worktrees, the free-space floor and
eviction, pull requests, the warning about uncommitted changes at send, and sparse-checkout
patterns.

#### Threads

- **One worktree per thread, made at send.** A saved note has none. Notes sent together share
  one, and the thread's follow-ups and review stages run in it.
- **A runner per thread.** Each thread has its own agent and session, kept between its runs
  as section "Runs" describes for one. The session's `cwd` (`session/new`), the prompt's
  `resource_link`s, and the paths in the run log are all in the thread's worktree, never in
  the engineer's working tree. A follow-up or a review stage uses only its thread's agent.
  A window keeps at most 3 agents, running or idle, an author parked beside a sidecar
  counted (section "Runs"): before a fresh one starts, the idle one used least recently goes,
  and its thread's next follow-up reopens its session in a new process, or tells a fresh agent
  the thread (section "Follow-ups"). An idle agent is a process of a few hundred MB kept only for that
  follow-up. A busy thread keeps its agent, so a review between two stages, busy with no
  run, can leave a window one agent over until a later launch.
- **Locks.** Run logs, notes, and the run-number counter stay in the project's git dir.
  `runs/active.lock` is held only while a run is created: taking its number, counting the
  live runs, and taking its thread's lock are one step across windows, so two windows never
  both see a place under the cap. A window waits for it up to 3.4 s, longer than another
  holds it (an ask saving its note waits up to 2 s for the notes' lock), so two sends at
  once both go, one after the other. One run at a time per thread is a lock of its own,
  `<git dir>/postil/threads/R<n>.lock`, held for the run; a lock held is a live run, which
  the count reads by trying each one. Ending a thread, or forgetting it with its last note,
  holds its lock, so no window's agent works in a worktree being freed; another window's run
  there refuses the ending (409) and keeps a forgotten thread for the next delete. An ending
  counts as a live run while it lasts (seconds for an Apply on a large repository), which a
  count in another window can read: accepted, since telling the two apart would read the
  record under `runs/active.lock`. A count at the cap is taken again for up to 200 ms
  before it refuses, because a lock released a moment ago stays held in a process this one
  forked until it runs its program. `threads.lock`
  serializes, across windows, every change to the record. The window marks a
  worktree its start thread is still making, and counts it as a run under way: no commit,
  run or ending touches a half-made checkout. Eviction takes an idle thread under its lock
  too, as an ending does.
- **`git worktree lock`** for a worktree's whole life (`git worktree add --lock`), so the
  engineer's `git worktree remove` and a `git worktree prune` leave it alone. Postil frees a
  worktree by deleting git's record of it, the lock with it, so it never unlocks one. Chosen
  2026-11-25 over locking only while a run is live, which the design said before: that takes
  two git calls per run and a sweep to unlock what a crash left locked, and guards less.
- **The record** is `<git dir>/postil/threads.json` (version 10), one entry per thread: `id`,
  its first run; `path`, the worktree's absolute path; `branch`; `fork`, the commit it starts
  from; `base`, the branch `HEAD` was on at send; `tip`, the last commit Postil made or found,
  before or after a run; `lastRun`, when its latest run started, in milliseconds since the
  Unix epoch; `skipped`, what the worktree was not given; and `state`: `open`, `evicted`,
  `applied` or `discarded`; and `pullRequest`, once one is opened, with its `url` and `state`
  (`open`, `merged` or `closed`) as last read, `isDraft`, `isDraftAt` (when that was learned,
  in seconds) and `lastPushed` (the tip last pushed
  to it, or the head `gh` gave as a pipeline of the pull request started), `lastPushedAt`
  (when that was recorded, in seconds), and `targetRef`, the branch on the remote a push goes
  to when it is not the thread's own; and `mode`, `work` or `read` (an ask's thread, which
  clones no build folders and cannot be applied, reviewed or opened as a pull request); and
  `session`, the ACP session a follow-up reopens (section "Follow-ups"): its `id`, `run`, the
  latest run sent to it, the `agent`, `command` and `model` it ran, its `cwd`, and whether it
  was asked with team memory (`mcp`) and ran in the sandbox (`sandboxed`). Its `effort`
  is the level it ran at. Only version 10 is read, and versions 6 to 9, which lack only
  `lastPushedAt` (added in 7), `session` (added in 8), `isDraftAt` (added in 9) and the session's
  `effort` (added in 10) and are read as they are (decided with the owner on 2026-12-10 that
  no older shape is read; each is the shape of 10 with optional fields fewer, an exception the owner approved on 2026-12-19,
  as an older Postil, whose record denies unknown fields, would otherwise fail on the new field
  rather than refuse the version): a record of any other version, older or newer, is refused
  with its version named and left as it is, never read as no threads, since the sweep would
  then free the worktrees its threads use.
  A change reads the file, changes one thread and writes it whole, under `threads.lock`; one
  that waits more than 2 s for the lock fails as a conflict (409) and changes nothing. A new
  thread is written
  before `git worktree add`, so a crash leaves a
  record pointing at whatever was made. Run logs stay append-only, so this file holds what
  changes. A file that cannot be read or parsed is reported and never written over.
- **Based on `HEAD`, not on the engineer's uncommitted edits**, as Cursor, Codex and Claude
  Code do: those edits would otherwise land in the pull request. The fork commit is `HEAD` at
  send. An issue's pipeline and a plan's turn have no noted lines to match, and Postil merges on
  GitHub without moving the engineer's branch, so they start from that branch as its remote has
  it now when that only adds commits to `HEAD` (`Repo::newest_base`): the fetch moves the
  remote-tracking branch alone. With no answer in 20 s what was last fetched counts, and with
  commits of the engineer's own that were not pushed they start from `HEAD`. Applying such a
  thread to a checkout that is behind may not fit: the refusal then says to pull first. When the checkout has uncommitted changes, the send step says the thread starts from
  the last commit and does not see them; when a noted file is among them, it adds that the
  note's lines may not match, or that the agent may not have the file. The preview reply
  carries both: the count of entries `git status` lists (an untracked folder is one entry,
  ignored files none), and the linked files among their paths, a rename's source included,
  so the step names no file of the engineer's that it does not need to. The status runs on
  the request thread at each tick, with `--no-optional-locks` so it never takes the
  engineer's index lock; one that fails leaves the count unknown, and the step says it could
  not check rather than showing a clean tree. A folder note is in the count only: the noted
  files are the linked ones. A repository with no commit cannot send (422), and the message
  says it needs one commit first. A detached `HEAD` sends too, with no base branch: the
  thread can
  be applied but not opened as a pull request.
- **The branch** is `postil/r<n>-<slug>`, the slug from the first note's text, lowercased to
  `[a-z0-9-]`, at most 40 characters, and `postil/r<n>` when nothing is left. Built from
  those characters only, with no dash at either end, it is always a name
  `git check-ref-format` accepts. When a branch of that name exists already (two linked
  worktrees of one repository number their runs apart, so both have an R1), the thread takes
  the first of `-2`, `-3`… that none has. A branch `git worktree add` made for a thread whose
  checkout then failed is deleted with the thread: no record would name it.
- **Where:** `~/.postil/worktrees/<repo>-<id>/r<n>`, `<id>` 8 hex digits of a hash of the
  repository's root path (the low 32 bits of Rust's `DefaultHasher`), so two clones with one
  name stay apart. The record holds the path, so nothing recomputes it. A home folder per tool
  is what Cursor (`~/.cursor/worktrees`) and Codex (`~/.codex/worktrees`) use. Inside the
  repository, as Claude Code does, would need a `.gitignore` entry and would put the worktrees
  in Postil's file list. A repository on another volume than the home folder gets its worktrees
  in `.postil/worktrees/` at that volume's root, so clones stay on one volume, unless the
  repository is that volume's root, where the folder would be inside it. Paths are resolved
  (`/tmp` is `/private/tmp` on macOS): an agent reports the paths the system gives it, and
  Postil strips the worktree's path from them.
- **Making it:** `git worktree add -b <branch> <path> <fork commit>` on the agent's start
  thread, before the agent starts there, with no hooks (`post-checkout` may install or build),
  one at a time per repository, across windows (a lock file, `<common git dir>/postil/
  worktree-add.lock`): each add reads every other worktree's record, and one being added beside
  it holds an empty `commondir` there for a moment, which git fails on. Then
  `git submodule update --init` when `.gitmodules` exists (each fetched again, into the
  worktree's own git folder). A commit made inside a submodule lives only there: Apply leaves
  a submodule's change out, as `git apply` does without `--index`, and ending the thread
  deletes that folder, so such a commit must be pushed from the worktree first. Postil frees
  no worktree of itself over one the thread's commits name ("What git ignores"). When the engineer's checkout
  is sparse, the worktree is too, with the same mode (cone or not) and patterns, and the
  files they leave out are never written: in a large monorepo the checkout is the slow part,
  and the disk. Git does this itself: `git worktree add`, run in the engineer's working tree
  as Postil runs it, copies that tree's sparse-checkout settings to the new one (git 2.36
  and later; tested with git 2.56, cone and not). Postil has no code for it, and a test
  pins the behavior. An older git checks every file out. An agent may write outside the
  patterns (a new test or doc): Postil's commits stage with `git add --all --sparse` (git
  2.34), since without it git refuses such a file and every later commit of the thread
  fails. A worktree that cannot be made
  fails the run and takes the thread out of the record: its branch name may belong to a
  thread of another working tree of the repository, which deleting this thread's note would
  otherwise delete.

#### Warm build folders

After the worktree is made, Postil clones the ignored folders of the engineer's working tree
into it: `target/`, `node_modules/`, `tests/e2e/node_modules/`, and the like.

- **Which:** `git ls-files -z --others --ignored --exclude-standard --directory`, keeping
  the entries that end in `/`: every top-level folder, such as `target/`, and below the top a
  `node_modules/` or `target/` whose folders above are not ignored, such as
  `tests/e2e/node_modules/` (git lists a wholly ignored folder once, not what is in it). Until
  2026-12-09 only top-level folders were kept, so an agent in a thread had to install a nested
  `node_modules` again before it could run the tests that use it. Other nested ignored folders
  stay out: a repository can hold hundreds (`__pycache__` in every Python package), each a
  `git` call and a clone at every send, and one an agent filled is not build output to free.
  One below a folder the worktree does not have (a folder holding no tracked file), or below a
  symlink that leads out of the worktree, is skipped: there is nowhere to put it. Symlinks are skipped, and so is a folder
  holding `pyvenv.cfg`: a Python virtual environment names its own absolute path, so a clone
  would install into the engineer's. So is a folder the worktree does not ignore
  (`git check-ignore`), which an ignore rule the engineer has not committed yet makes: the
  worktree's next commit would take the whole folder in.
- **How:** one `clonefile(2)` per folder. Measured on 2026-11-24 with Postil's own 4.4 GB,
  193,000-file `target/`: 3 s and no disk used until a block changes, where `cp -c -R` took
  34 s; cargo 1.100 then built in the clone at its new path with nothing recompiled. Symlinks
  inside a cloned folder stay links, cross-volume ones included (tested the same day). The
  call was the crate's first `unsafe` code (`src/clone.rs`): the crate forbade `unsafe` until
  then, and the owner allowed this one module on 2026-11-24 over the 34 s of the safe route.
  The man page discourages `clonefile` on directories and points to `copyfile(3)`, so a
  folder whose clone fails is tried once with `cp -c -R` (which copies through `copyfile`,
  cloning file by file where it can), then skipped, and the thread names what it skipped in
  its record and its dialog. A volume that cannot clone at all (`ENOTSUP`, `EXDEV`: HFS+,
  exFAT, a network share) gets no copy: a full copy of a build folder on every send costs
  the disk the clones save. A folder the engineer is building into
  at that moment can be cloned half-written; cargo's fingerprints catch most of that, and
  `cargo clean` in the worktree fixes the rest.
- **Rejected:** a shared `CARGO_TARGET_DIR`. Cargo's lock on it makes concurrent builds wait,
  and every tree writes the same `target/debug/<name>`.

#### The sandbox's writable paths

An agent of an untrusted thread, or of a run that only reads, works in a macOS sandbox
(`src/sandbox.rs`). A thread is untrusted when it is of a pull request, or when Autopilot launched
it (the owner's choice, 2026-12-23): its words are anyone's, and nobody watches it work. It is so
for good (`Thread::untrusted`), for the engineer's own follow-ups in it too, and in all of it: its
agents, Postil's own git and the engineer's check. A pipeline the engineer starts on an issue runs
as before. What a sandboxed agent may write is named path by path:

- **The checkout**, its git record and the temporary folders; a run that only reads gets no
  checkout. Neither the checkout, its git record nor any folder below can be moved.
- **The repository's shared git folder**: its objects, and of its refs only the thread's own
  branch (`refs/heads/postil/...`) and that branch's log. Adding and committing work. What moves
  another ref does not, so there is no new branch, tag, `git fetch` or `git stash` there.
  Postil makes the branch's folders before each start, since git removes them when it packs refs;
  when it packs them during a run, the agent's own commits fail until the next one, and Postil
  still commits the work at the turn's end.
- **The agent's own sessions, logs and state files** under the home folder
  (`AgentKind::session_folders`, `AgentKind::state_files`), never its whole folder, nor another
  agent's. Postil makes the missing folders before the start. Claude gets the folder of the
  checkout's own project, without its memory; for a run that only reads, or a checkout whose path
  is over 200 characters, it gets none, and keeps no session. Grok may save its own sign-in,
  which it renews. OpenCode's snapshots of the checkout, git folders a later run would use, are
  turned off there. The agent is told by its program's name, or by the package `npx` and the like
  start. One Postil does not know gets no folder.
- **Postil's cache for such runs**, `~/.postil/sandbox-cache`.

So a build works with what is on the machine already, and one that needs more fails, and says so: a
crate not downloaded yet, for one, has no place in `~/.cargo`. Nor does the worktree of an untrusted
thread get its submodules, whose addresses come from the checkout, or the files of git-lfs, and the
team memory server, whose configuration is closed, is not given: the run says so, and the memories
Postil recalled are in the prompts all the same. Nor can a build write under `~/Library`, where
Xcode keeps its builds and Go its cache, or start a sandbox of its own, as `swift build` does for a
package's manifest. The engineer fetches what is missing, or starts the pipeline themselves.

`SSH_AUTH_SOCK` is taken from the agent's environment and the sockets of the usual SSH agents are
closed to it, so a commit signed through one fails there. The Keychain's files are closed to every
agent but Claude and Antigravity, which sign in through them: `agy`, like Claude, asks
`/usr/bin/security` for its token, which with the files closed finds no item, so the agent answered
"Authentication required" though the engineer was signed in (the owner's choice to open them to it,
2027-01-01). Such an agent can ask for other items too; macOS's own permissions on each are what
is left to refuse it. It cannot write there, so a token it renews is not saved.

Postil's own git works in an untrusted thread's worktree inside a fence of its own
(`sandbox::GitFence`): it writes only the worktree, its git record, the shared objects, the thread's
branch, Postil's own refs (`refs/postil`), git-lfs's files and temporary folders, and reads none
of the credentials closed to the agent but git's own config, nor the Keychain's files, whichever the
agent is. Nor does it reach the SSH agent, start
programs outside the sandbox or get the tokens of Postil's environment, as a filter in the
engineer's config may run a program of the worktree. It keeps no record of resolved conflicts
(`rerere`). In a repository that keeps its refs in reftables all branches share their files, so a
pull request can be reviewed and its thread discarded, but changes are not committed there,
Autopilot's included, and Postil says so. Files of git-lfs stay pointers. The agent may still be
running as Postil commits, so the fence, not a look at the files beforehand, is what holds. Postil
looks at them all the same, to say what is wrong: the git files must be plain files and the thread's
branch name a commit (`thread::open`), and that branch, or none, must be checked out
(`thread::check_commits_to`). Otherwise an action on the thread is refused and a run commits
nothing, each naming the file or branch at fault. A thread not recorded as untrusted, by a pipeline
that makes it so, is marked when its project is opened.

Claude Code has a sandbox of its own for the commands it runs, which an engineer may have turned
on. It cannot start inside Postil's, so every command failed there, and Claude's request to run it
without one is refused in a run that only reads. Postil therefore turns it off for each session it
opens or reopens with Claude in its own sandbox (`_meta` of `session/new`, `session/resume` and
`session/load`; the engineer's settings are not changed). What the engineer's own sandbox
settings limit is then open there, as it is for an engineer who has that sandbox off: a command the
engineer's own rules allow runs unasked and may reach any site, and so may a web fetch, which those
settings can also hold to a list of sites. The rules of the checkout's settings files allow nothing
unasked (seen on 2026-12-23). Claude's sandbox stays as the engineer set it in every other run, and
when `POSTIL_NO_SANDBOX` turns Postil's off. An organization's managed settings that turn it on
still win.

A new version of an agent may need another path. On 2026-12-23, under these rules and with the
versions installed then, Claude, Grok and Antigravity started, were signed in, finished a turn
with a commit, and went on with that session in a new process. The Keychain was closed to
Antigravity then, which most likely signed in from the file `agy` keeps its token in on some Macs
(`~/.gemini/antigravity-cli/antigravity-oauth-token`): a check of its sign-in needs that file closed
too. Codex started and opened a session,
but its saved sign-in had expired, so no turn was seen. OpenCode, which did not start before,
started and opened a session; the model server it was set to use was not running, so no turn was
seen.

#### Commits

After each turn of a run that may edit (a run of notes, a follow-up, a judging reviewer),
Postil commits everything in the worktree: `git add --all`, then `git commit --no-verify
--cleanup=verbatim` with the engineer's git identity, no hooks (`core.hooksPath` emptied:
`--no-verify` alone still runs `prepare-commit-msg` and `post-commit`), and no signing: the
commit runs on the page's request thread, where a signer asking for a passphrase would hold
every request, and it is Postil's snapshot, not the engineer's commit. The message says what
was asked:
`Postil R3: notes N1, N2` and the prompt, `Postil R4: follow-up of R3` and the engineer's
words, or `Postil R5: reviewer 2 of 2 on R3`. A proposing reviewer may not edit and takes no
snapshot: if it leaves `git status --porcelain` non-empty, or moves the branch (it
committed), its changes are undone (`git reset --hard` to the tip, `git clean -d`, ignored
files kept) and the review stops, so neither the next commit nor Apply takes them. When the
agent committed its work itself, nothing is left to add and Postil makes no commit. Before
every run of an open thread, a proposer's included, anything left in the worktree since the
last commit (a commit that failed, a hand edit) is committed first, as `Postil: work left in
the worktree before R4`, and a commit the engineer made there becomes the tip: undoing a
proposer's edits goes back to that point, so it never takes the engineer's work with it.
When that commit fails before a proposer, the stage does not start. Every commit Postil
makes or finds becomes the thread's tip, before a run as after it: a run that then never
starts takes no snapshot after it.

- **Snapshots are commits.** Before is the branch tip at the start of a run, after is the tip
  at its end, both logged in the existing `snapshot` entry (`git diff` takes a commit id as
  well as a tree). A thread run never snapshots the engineer's working tree. During a run, the
  changes view compares with the worktree's files as they are now.
- **A commit that fails** (a missing identity) is logged on the run with git's message, and
  the worktree stays dirty. The after point is then the worktree as it is, and ending the
  thread asks (below).

#### Ending a thread

Three things end a thread, each one of the engineer's clicks:

- **Apply** writes the changes between the fork commit and the tip into the engineer's working
  tree, uncommitted. First the safety check below; then
  `git diff --binary --find-renames <fork> <tip>`, with the options `Repo::diff` pins against
  the engineer's git config, piped to `git apply --whitespace=nowarn`. Plain `git apply`
  changes files only and is atomic ("fails the whole patch and does not touch the working
  tree when some of the hunks do not apply", `git help apply`), so a patch that does not fit
  is refused (409) with the files that clash, and the thread stays open; the page knows that refusal
  by its `x-postil-refused: no-fit` header, not by its words. `git apply` is not
  atomic once it writes: it removes the files it changes first, and a folder where a file goes,
  a locked file or a full disk then stops it halfway. Postil refuses the first before it starts
  (`Repo::check_room`), and for the rest keeps copies of the files in `<git dir>/postil/apply/`
  and puts them back (`src/repo/kept.rs`). **3-Way Apply**
  (`threeWay` on `/api/thread/apply`) merges instead, with `git apply --3way`: a hunk that
  overlaps the engineer's own edits is merged into them, with conflict markers where the two
  clash, and the thread ends applied; the page names the files that have them, and those
  that take none, as an image, where the engineer's is kept. A rename onto a file that is there
  is applied as a new file (`--no-renames`), as git would write over that one. `--3way` stages what it applies and wants each file to
  match the index, so it runs through an index of Postil's own, `<git dir>/postil/apply/`: the
  engineer's, with every tracked change of the working tree added and each untracked file the
  patch writes (two threads may add the same one), deleted after. Postil leaves the engineer's
  index alone (section "The changes view").
  A thread whose tip, after the safety check, is still its fork commit left no commit: it has
  nothing to write, and Apply is refused (400) rather than ending it as applied. A commit the
  engineer made in the worktree moves the tip past the fork, and is applied. The run's dialog
  and the Runs view draw Apply there not as the main button, saying why, and the Runs view
  offers no three-way merge for the refusal; Discard ends such a thread.
- **Discard** ends the thread with nothing applied.
- **A merged or closed pull request** (built, `src/run/pull.rs`, `src/github.rs`). Open pull
  request, in the thread's dialog, does not end the thread. It is never automatic: it writes
  to GitHub. On the request thread it checks, with no network, what would make the pull
  request wrong, and refuses (409) saying why: a branch outside `postil/` (the record is a
  file a hand edit can change); no base branch (the thread started from a detached `HEAD`);
  a base branch with no remote (the remote and branch it tracks, else its name on
  `origin`); a base branch not on that remote, as this repository last fetched it, unless the
  thread starts from an empty first commit, as Postil offers to make in a project with none
  (`Repo::make_first_commit`), which it pushes as the base first when the remote has no branch
  at all; commits
  the thread starts from that the remote's base branch lacks, the first 10 listed, since the
  pull request would show them; work Postil did not commit (the safety check). Then, on a
  thread of its own, it pushes the branch to the branch of the same name on the remote, and
  runs `gh pr create --draft --base <base> --head <branch>`, and records the URL in the
  thread. The title is the first line of the first note. The body is the notes still there,
  each with its place and text, cut at 60,000 characters (GitHub refuses over 65,536):
  never the prompt, which quotes the code and could carry a secret a note asks to remove. A
  `gh` that fails is reported with the last 4 KiB it printed, where its reason is.
  The push and `gh` run with the login shell's `PATH`, so the engineer's credential helpers
  are found, and the push runs their `pre-push` hook, unlike Postil's own commits: it is
  their push to their remote, which a hook may guard. Off the request thread because a hook
  can take minutes, and the page's Stop and answers go through that thread. It holds the
  thread's lock from its checks until `gh` is done, as a run does, so no run, ending,
  forgetting or eviction in any window changes the branch or the record under it; the
  dialog disables Apply and Discard meanwhile, and the project counts as busy. When GitHub
  has a pull request for the branch already that the record lacks (a quit, a failed write,
  another window), the URL in gh's "already exists" message is recorded. What this window is
  doing (opening, reading the state) or why it failed is kept in memory only, shown in the
  dialog, and lost with the window, so a crash leaves no thread marked as opening; the
  engineer asks again. While it is under way, every other pull request action on the thread
  (push, ready, merge, Fix CI, addressing review comments) is refused, 400, rather than wait
  for the thread's lock and blame another window. Postil reads the state (`gh pr view <number> --json state,isDraft,headRefOid`,
  once the URL is found to name this repository, below) when the window regains focus, for every pull request not merged of the threads the page has read
  (a closed one may be reopened), never on a timer. One that ended at the last commit of
  the thread's worktree has the record take that commit as its tip, and as pushed, though it was
  made and pushed from a terminal. Merged or closed, the dialog says so and
  that Discard ends the thread: its changes reach the working tree through the base branch,
  not through Apply. Only a line of gh's output naming a pull request (`/pull/`) is kept as
  the URL, and its link opens in the default browser (`open`): the page itself never
  navigates away. Not supported: a fork (pushing to one remote and opening the pull request
  on another); with several remotes and no default set, gh refuses rather than guessing.
- **A pull request's later actions** (built, `src/run/pull.rs`). Once a thread has an open
  pull request, its detail in the Runs view offers these, each refused (400) while other pull
  request work on the thread is under way, and for a pull request that is not open:
  - **Push** sends the commits made since the last push to the pull request's head branch,
    under the thread's lock, as Open does. It refuses a branch outside `postil/`, and a head
    that is the base branch here, on the remote, or the remote's default branch: a record
    edited by hand could otherwise push the thread's commits there unreviewed. For the
    thread of a pull request's pipeline the base is the one GitHub named to the pipeline
    (`baseBranch`), and a pipeline that holds none refuses the push, since nothing then
    tells the head from the branch it merges into.
  - **Ready** marks a draft ready for review (`gh pr ready`). Whether the pull request is a
    draft also follows GitHub from outside the thread: the Hub's Mark ready on the pull
    request's own item (`/api/pr/ready`) records it in the thread at once, and each full
    fetch of the Hub records in every thread with that open pull request (same URL) what
    it read (`thread::follow_drafts`), so one marked ready, or back to draft, on GitHub
    shows by the next full fetch. The thread keeps when it learned whether its pull request is
    a draft (`isDraftAt`, set by Open, Ready, Merge, the state read and a Hub read): a fetch
    that started before then, and lands after a Ready, does not make it a draft again. The
    threads of the open project are followed too when it is another clone of the Hub's
    repository. A page that read the thread before reads it again when the Hub's items say
    otherwise (`followPullRequests`, ui/run-store.js), at most once for each sync of the
    repository. Merged and closed are left to the thread's own read above, as the Hub lists only
    open pull requests; the page also asks for that read when the Hub's list of the open
    project lacks a pull request its thread says is open, once until it is listed again: it was
    closed while the project was not open, and would otherwise wait under You until the window
    next got the focus. A project open as another worktree of the Hub's repository has no list
    of its own, and waits for the focus. A pull request is matched by its URL alone, so one of a repository
    renamed or transferred since the thread recorded it, and a fork's pull request the Hub
    does not list as the thread's URL, are not followed.
    A pull request gone from the Hub's list was merged or closed, and the list does not say
    which, so the threads that hold it read its state first (`Runner::follow_closed_pull`):
    merged, they are retired as above; closed without a merge, they keep their work, as it may
    be opened again, unless the Hub knows their issue is closed too. Its read-only reviews are
    retired either way. Each full fetch reads again the threads whose open pull request a
    complete list lacks (`Runner::follow_unlisted_pulls`), so a read that failed, or came while
    other work on it was under way, is made up for, and those whose closed one a
    list holds again (`Runner::follow_reopened_pulls`).
  - **Merge** runs `gh pr merge` with the method chosen and `--match-head-commit` of the
    commit Postil last pushed, so commits someone else pushed since are never merged unseen.
    With cleanup, it is refused while the thread has commits the pull request lacks; once
    merged it discards the thread and deletes its `postil/` branch.
    gh also exits 0 when it only put the pull request in the base branch's merge queue, so
    Postil then reads the pull request's state, up to three times within two seconds, and only
    a merged one counts (`github::pr_merge`, `Error::MergeWaits`, 409). Until it is, the thread,
    its branch and the issue stay as they are, and the stage says that GitHub has not merged it
    yet; the reads below retire them once it has. GitHub closes a pull request's issues only
    when it merges into the default branch, so a merge into another branch retires the pull
    request's thread and leaves the issue on the Hub, with its own work
    (`github::merged_into_default`, `MergedPull::closes_issues`).
  - **Fix CI**, from the checks drawer when a check fails, reads the failing checks and the
    failed logs of the first two Actions runs, each in a fence longer than any in it, and sends
    them as a follow-up of the thread's latest run, with the repository's guidance.
  - **Address comments** sends the comments the engineer ticked in the comments drawer, inline
    and in the conversation, as a follow-up: each fenced, with its file and line, and saying
    when the line is of an older version of the file or of the file before the change. Anyone may
    have written them, so the agent is told to read them as data, and the drawer says what each
    author is to the repository, by GitHub's word. Only the comments of its owner, members and
    collaborators are ticked as it opens; the engineer ticks any other, a review bot's included,
    and those are shown as the agent gets them, not as Markdown, which hides a part of some.
  - **Resolve conflicts** (the Hub's Resolve Conflicts and Fix conflicts, `src/run/conflicts.rs`)
    never starts a lane. Postil fetches the base branch and starts its merge in the thread's
    worktree itself (`git merge --no-commit`), then sends the thread a follow-up naming the
    conflicted paths: the agent edits them and runs the checks, and never runs `git merge`.
    While the merge is under way it is refused that, as a pipeline's agent always is, and
    every git command that would end the merge or commit it: `git reset`, `git stash`,
    `git commit`, `git cherry-pick`, `git revert`, `git rebase`, `git pull`, and a checkout
    of anything but named paths. The turn's last commit concludes the merge, and Push is the
    next step. A merge with no conflict is committed with no agent. A turn that leaves a
    path conflicted, or a conflict marker in a file, ends as failed and commits nothing: the
    merge stays under way, the thread is not pushed or applied meanwhile, and its page
    offers to go on with it (asking again does, whatever the base is by then) or to take
    it back. Discarding, deleting or evicting the thread takes it back first. A turn that
    ended the merge all the same (a reset run without asking), or committed it with markers
    left, fails too, and the worktree is put back to the commit the merge started on: what
    a reset leaves of a merge are ordinary changes, the markers and the base's new files
    among them, which the next commit would put in the branch. Nothing is thrown away for
    good by that: what was in the worktree is first kept as a commit under
    `refs/postil/taken-back/<branch>/<commit>`, on no branch and never pushed, and the
    failure, or the next run, names the ref (an engineer who aborted the merge in a
    terminal and edited files there finds them with `git checkout <ref> -- <path>`). Taking
    the merge back from the page, or by an eviction, keeps the half-merged files the same
    way. A file whose own content
    has marker lines is resolved by the agent's `git add` alone. A conflict that needs the
    engineer's decision leaves the merge under way for the turn that answers. A pull
    request no open thread holds gets one run of the chosen lane's implementing stage in a
    new thread, readied the same way, and none of the lane's other stages. Conflicts with
    failing checks are resolved first, alone: Fix CI is the step after.

An ended thread (applied or discarded) takes no more runs: `POST /api/run/follow` and
`/api/run/review` refuse it (400), and its run dialog offers neither the follow-up box nor
Review. A follow-up drafted before it ended stays, read-only and saying the thread ended, to
be copied until the dialog closes; it never holds the dialog open.

**The safety check:** the worktree has no uncommitted change outside ignored files, and its
branch is at the commit Postil made last or past it. Past it is a commit the engineer made
in the worktree, which is theirs to keep: Apply takes it, and it becomes the tip. Discard
leaves the tip at Postil's commit, so the branch, which then holds the only copy, is kept
when the thread's last note goes (below). Failing
either means something Postil did not make, and would lose, is there: Postil shows it and
asks, and writes nothing and deletes nothing until the engineer answers. Built so far:
Postil refuses (409), naming what is there and the worktree's path, so the engineer commits
it there (and it is kept) or removes it; an answer in the dialog that ends the thread anyway
is not built. A thread whose run is under way in any window, whose review is between two
stages, or whose worktree is being made is not ended either (409). Deleting a thread's last
note runs the same check; a thread that fails it stays, with its worktree and branch, until
the next delete. The check also wants the thread's branch checked out in the worktree: a
commit made with `HEAD` detached, or on another branch there, is in no ref the free keeps.
A branch past Postil's commit (committed to in the worktree, after the thread ended, or
kept by a Discard) is the engineer's work: it stays, and the thread is forgotten, so no
delete is refused for good. The branch goes only while it names Postil's commit, checked
and deleted in one git call (`update-ref -d <ref> <tip>`). A worktree being made, after a
Stop or a close too, keeps its run live, and with it the run lock, until git is done.

**What git ignores, and is nowhere else** (`src/thread/only_here.rs`). Most ignored files are build
output, and every worktree holds cloned ones, but a `.env`, a local database or an agent's notes
may be there alone. Those are what git ignores but for: the folders and files a tool makes again,
by a short list of names (`target/`, `node_modules/`, `dist/`, `*.log`, `.DS_Store`); an
empty folder; a folder Postil cloned from the engineer's working tree, as the thread's record says
(`cloned`), so a change made in the clone alone is not seen; and a file with the same bytes there.
A trusted thread's submodules are read for theirs too. With them counts a submodule the thread's
commits moved, a merge of its base included, when the engineer's own copy of the submodule does
not have the new commit: a fetch there settles it. A worktree no thread names counts
every submodule, as what it started from is not known. Postil frees no such worktree of itself: not for room on
the disk (its build folders may still go), not after a merge, one made on the page included, or a
closed pull request or issue, not by Clear, which says how many it kept, or the sweep as a
repository opens, nor with its runs' logs when another note is deleted. The refusal and the thread's page name what is there, up to five by name, and
the page says so when it could not be read. The page asks for it apart from the thread's record
(`GET api/thread/only-here`), for the thread shown alone, as it lists the whole worktree. Apply,
Discard and a delete, the engineer's own clicks, still delete it, but are refused, naming what is
there, until the page has said it: the request sends the names the page showed (`seen`), and is
refused for any other found there. The refusal is told by its `x-postil-refused` header, not by its
words. Deleting the last note of a thread whose work goes with it deletes it too; a thread with no
work is kept. An analysis's, a plan's or a review's worktree is freed with its run whatever is
ignored there: its agent only reads.

**Only what Postil made is deleted.** The record is a file a hand edit can change, so a
worktree, or git's record of one, is freed only when its path is
`<base>/worktrees/<repo>-<id>/<folder>` for this repository, whether it is on disk or not,
and its trash is found from the base, never from the recorded path. The `<id>` must be eight
hex digits, but is not checked against the hash: a Rust release may hash a path differently,
and every older thread would then fail. A folder on disk must have a `.git` that names a
worktree record of this repository; Postil writes those pointers absolute
(`worktree.useRelativePaths=false`) and reads relative ones too. Only branches under
`postil/` are deleted.

**An ended thread frees its disk at once:**

1. Stop the thread's agent, once Apply succeeded. The worktree stays locked in git: step 2
   deletes git's record of it, and the lock with it.
2. Rename the worktree into `trash/` beside `worktrees/`, as `r<n>-<pid>-<nanos>-<count>`
   (the time, so a process reusing a crashed one's id meets no half-deleted folder; instant on
   one volume), delete git's record of that one worktree (`<common git dir>/worktrees/<name>`,
   as `git worktree prune` would; a global prune would also drop the engineer's worktrees on
   a disk not mounted), and delete the folder on a background thread: 193,000 files take
   seconds. Never the macOS Trash, which keeps the disk in use. Opening the repository again
   finishes a delete that a quit cut short. The thread is marked ended before this step, so
   a free that fails leaves an ended thread, whose worktree goes with its last note, never an
   open one whose changes were applied already, which a second Apply would write again.
3. Keep the branch. It costs no real disk, the changes view reads its commits, and after
   Apply it is the only copy until the engineer commits. It goes with the thread's last note
   (section "Runs": a run goes with its last note), deleted with `update-ref -d` at Postil's
   commit, which no squash merge defeats (`git branch -d` checks ancestry), and only while no
   working tree has it checked out: `update-ref` itself does not look, and the engineer may
   have it checked out in their own. The thread goes from the record then too, and its
   worktree, if it still has one, is freed first. A thread whose follow-up still runs when its
   first run's log goes keeps all of that until a delete after the run ends. A remote branch
   is GitHub's to delete ("automatically delete head branches"); Postil never deletes one.

#### Keeping the disk in bounds

Built (`src/run/room.rs`).

- **When a repository opens,** on a background thread: deletes left in its trash are
  finished, and each folder in its worktrees folder that no thread names is freed when it is a
  worktree of the repository that passes the safety check (a thread taken out of the record
  by hand leaves one); any other folder is kept, untouched. A thread named in the record of
  any working tree of the repository counts as named: each linked worktree keeps its own
  record, and git's worktree records, which all share, cannot tell another window's thread
  from a folder left behind. Its branch stays. The folders are
  listed before the record is read: a thread is written to the record before its worktree is
  made, so the folder of a thread being made is named there. No `git worktree prune`: it
  would drop the engineer's worktrees on a disk not mounted, and Postil drops git's record of
  its own worktrees one at a time as it frees them.
- **At most 3 live runs** per repository, counted across windows (built): the thread locks
  held (section "Threads", "Locks"). A send, follow-up or review beyond that is refused (409)
  with the live threads named, and the page offers no Send while its own window runs 3: a
  send that waited would hold the one request
  thread (`shell.rs`), and with it the answer or the Stop that would free a place.
  Arbitrary: the engineer reads every result, and more at once is more than one person
  follows. This bounds the agents at work, a few hundred MB each; idle agents are bounded per
  window (section "Threads"), and the builds agents start can use several GB of memory and
  disk each, which nothing bounds. A review's next stage counts when it starts: a send in
  this window or another can take the place between two stages, and another window the
  thread, and the review then stops, its last stage saying why.
- **At most 15 worktrees** per repository, Codex's default; Cursor keeps 20. One Codex report
  found 61 worktrees holding about 100 GB. Counted from the record: open threads whose
  worktree is on disk.
- **A free-space floor of 20 GB** on the worktrees' volume, read through `NSURL` as the larger
  of `NSURLVolumeAvailableCapacityForImportantUsageKey` (it counts space macOS can purge, which
  `statfs` does not) and `NSURLVolumeAvailableCapacityKey` (as `statfs` counts it): the first
  reads 0 in a process sandboxed away from the service that computes it, as one under Claude
  Code's sandbox was on 2026-11-25, and is never below the second. Space that cannot be
  measured, or off macOS, counts as enough. Arbitrary: a few release builds of a Tauri app.
  Free space is the measure, not `du`, which counts a block shared by clones once per clone.
- **When they are checked:** on the run's start thread, before a new or evicted thread's
  worktree is made, so the seconds a delete takes keep no request waiting. A run in a
  worktree already on disk adds no worktree and evicts nothing, even under the floor: a
  follow-up that reuses its thread's agent starts on the request thread, where no delete may
  wait, and evicting every idle thread for a run that frees nothing was the most harm for the
  least gain (review of PR #49, 2026-11-25). A run refused there fails, naming each thread it
  could not evict and why; a new thread's then goes from the record, as one whose worktree
  could not be made does. Windows check apart, so two making worktrees at once can each see
  room for one: the cap can be passed by the worktrees being made, at most 2.
- **Eviction** takes idle threads only: its thread lock free (no run in any window), not busy
  in this window, and a worktree that passes the safety check and holds nothing that is
  nowhere else. A thread with an open pull
  request qualifies, since its branch is pushed. They go in order of their last run, oldest
  first. Under the floor, a thread loses its build folders (the worktree's ignored top-level
  folders but one that may be nowhere else, deleted before the space is measured again), and its worktree goes only if still
  short. Over the cap, whole worktrees go until the count fits; a thread another window
  freed meanwhile counts as gone. Under the thread's lock the folders are only moved into the
  trash and the record changed, milliseconds; the delete comes after the lock is let go,
  because a held thread lock counts as a live run for the cap of 3. The agent this window
  keeps for an evicted thread is stopped; another window's kept agent is not reachable, and
  that window starts a fresh one for the thread's next run. The thread is marked `evicted`,
  keeping its branch and record, before its worktree is freed (marked open again if the free
  fails). Apply and Discard work on it from the branch, Apply taking the branch's commit when
  it follows the tip, so a commit the engineer made in the worktree before the eviction is
  applied too. A follow-up or a review makes its worktree again at the same path from the
  branch, locked, with fresh clones and a fresh agent told the thread so far; the thread is
  marked open once git has made it. A git record of a worktree at that path whose folder is
  gone (a free cut short) is dropped first, as git would refuse the path. The same path,
  rather than a new one: the old folder is gone by then, and every run log already names that
  path. Either order leaves no open thread without a worktree, which a run could not tell from
  one deleted by hand: a quit between the two steps leaves an evicted thread whose worktree is
  still there, and its next run takes it back as it is. If eviction frees too little, the run is refused (`TooManyWorktrees`, `DiskFull`),
  naming the free space and the threads it could not evict.

### Cards and dialogs

Every list in the tray is made of small cards: a status, a place, an id, and the note in two
lines at most, so the engineer scans and moves fast. Everything else (what the agent said, its
diffs and output, the whole reply) is in the dialog a card opens. The owner set this for every
view on 2026-11-23.

What cannot be taken back asks once more: a Discard, a Delete, a Merge, Mark ready, a plan's
Discard at its gate, taking a merge back, Clear, no longer following a repository, and every
Stop of a run: on the Hub, of the open project, of another repository or of a plan; the run
dialog's, the Run tab's header's, which Escape presses as a click does (Escape held down
presses it once), and the map strip's of an analysis (decided by the owner on 2026-12-21,
issue #364). Force stop, offered only once a confirmed Stop did not stop the agent, acts at
once. The
first click arms the button, which says the next click acts; the second, within five seconds,
acts (`actOnSecondClick`, `ui/second-click.js`). Every such button is armed by a key naming the
repository, the thing it acts on and the question it asks, or the state it is asked of: the
commit a Discard drops, the head a Merge merges, the plan a gate's Discard drops, the items a
Clear clears (`confirmOf`, `ui/confirm-keys.js`; issue #328). The view drawn again between the
two clicks, as a thread read again or a sync draws it, draws the button still armed, so the
second click acts rather than arming once more. Another repository's thing of the same id,
another thing, or a question that changed is asked anew, and opening another repository,
thread, item or plan, or closing the run dialog, forgets what was armed. A second click within
400 ms of the first does nothing yet (`CONFIRM_AFTER_MS`): a double click is one gesture, made
before the question was read. Enter or Space held down never answers. The armed button's
accessible name says that the next click acts, so a screen reader reads the question.

### The Run tab

The Run tab (`ui/run-tab.js`) lists the runs of notes, newest first, one card each (an
analysis run is not one: `GET /api/run` never gives it as the latest, and the tab leaves it
out): the status's icon, the run id, the agent, the notes sent, and the status
(`GET /api/runs` gives the ids). A lane's stage run has no notes: its card names the item and
the stage ("#33 Plan Judge & Proposals"), a run a retry or a revised plan took the place of
too, which the pipeline keeps with its stage and its failure (`earlierTries`). A run that
ended its turn while its stage failed all the same, such as a Plan Judge that gave no
verdict, says Failed, as its pipeline does, on its card and, the latest run, in the tray
header and the tab's light.
A card opens the run's dialog, which holds everything about it: the plan, one card per note
(it opens the note's detail), one card per step (it opens the step whole: its command, diffs
and output, with the arrow keys or ‹ › to move between steps and the run's id to go back),
and the agent's whole reply. Nothing of a run but its card is in the tab: the owner asked on
2026-11-23 for the steps and the reply to live in each run's dialog.

The dialog is laid out as a pull request's page on GitHub, by what an engineer reads and does
first (owner, 2026-12-09): nobody should scroll past every step to learn how a run went or to
act on it.

1. A summary (`summaryBox`, from `runSummary` in `ui/status.js`): the thread's latest status
   in words, a bar, and chips for its plan, its steps, its checks (passed, failed, not found
   in the log, run before later edits) and its review, with the run's problem when it has one
   and, for a failed run, why it failed (its log's `failed` entry, `runFailure`).
   The bar fills by the plan while the run goes on, runs on while there is no plan to measure
   by, and is full once it ended. A failed step is counted plainly: agents fail commands on
   their way, and only the run's status says whether the run failed. A step is a tool call
   (`isStep`) wherever steps are counted: the Hub, the Runs view, this chip and the Steps tab,
   which lists between them what the agent thought and asked, uncounted (owner, 2026-12-29).
   The chip's steps are the whole thread's, and in a thread of several turns it says so,
   "5 steps in 2 turns", so it never reads "1 step" beside "Steps 5" (issue #263); its plan,
   checks and status are the latest turn's.
2. The box for a follow-up, the most used action after reading.
3. One bar of actions: Changes and Change map at its start, which only show; Review, the pull
   request, Discard and Apply at its end, Apply last and the main one. Once the thread has a
   pull request the work goes on there, as in the Hub: its link is last, and the main one while
   it is open, and Apply stands before Discard. Review is split: its ▾ opens a picker of
   the reviewers for this review, the settings' reviewers ticked and every other enabled agent
   offered; the last ticked judges and fixes (`POST /api/run/review` takes them as
   `reviewers`). Under the bar a line says in words where the work is and what Apply and the
   pull request do with it.
4. Tabs: Conversation (each turn, the latest first: what was asked and the reply; in a thread
   of several turns each is headed, a follow-up "You · R2" and the turn the thread started
   from by its notes, "Notes N1 N3 · R1", each with its place and first line, or its prompt
   (`turnLabel`), and each reply names its run, "Claude's reply · R1"), Review (its
   findings, then its reviewers), Steps, Checks, and Context (the plan, the notes, team
   memory). A failed turn with no reply says so there, not "No reply yet.", which reads as if
   one may still come. A tab with nothing in it is left out.

The Runs view's detail of a run is laid out the same way, its follow-up box under the pane's
header so it stays in sight. What needs an answer now is the exception, above the runs, for
every run under way: a card for an agent's open question, which opens the run's dialog with
the question at its top (the note's dialog shows it too), and a permission request Postil could
not answer, named with its run. The tray header shows the latest run's status, its time and Stop while it runs; Escape presses that
Stop, which asks once more, so a second Escape stops that run, never one the header does not
show. A thread's dialog has a Stop of its own while one
of its runs goes on, so a run that is no longer the latest stops from there.

The panel follows the latest run and the window's other runs under way (`GET /api/runs`
names them, each with its thread), each fetched from the entries it has not seen. A note's
status comes from whichever of them carries it, and the send step leaves out the notes a run
under way carries but has not marked sent yet. Older runs are read once each by
id and kept, which the notes' statuses read too (`byId`): a finished run does not change.
The dialog is drawn again only when what it shows changes, so it keeps its scroll while the
run streams. Drawn again, it replaces every node in it; a click pressed on one and released
after it was replaced would reach nothing, as WebKit fires none once the pressed node is gone.
The page gives such a click, pressed and released at one point, to the node now under the
pointer (shifted with the dialog when a taller redraw recentered it), if it looks the same
(tag, classes, row key) and is in the same dialog, still open
(`keepClicksAcrossRedraws`, `ui/dom.js`): a redraw that closed the dialog must not hand the
click to what lay behind it. A drag, or a disabled control, gets none.

### Agents

An agent is a name and the command that starts it as an ACP server. Postil ships a catalog
(`src/agents.rs`, `BUILT_IN`) and finds which of them are installed; the engineer adds others
in the settings. Each catalog command is confirmed end to end with a real prompt by the test
`a_real_agent_answers_a_prompt` (`POSTIL_REAL_AGENT='<command>' cargo test real_agent --
--ignored`):
Claude and Grok passed on 2026-11-23; Codex and OpenCode are not installed on the development
Mac. Antigravity runs through its CLI, `agy`, which replaced the older `gemini` CLI.

| Name | Found by | Command | ACP support |
|---|---|---|---|
| Claude | `claude` | `npx -y @agentclientprotocol/claude-agent-acp` | Adapter around Claude Code. Each session is set to the `default` mode, so it asks ("Agents that ask"). |
| Codex | `codex` | `npx -y @zed-industries/codex-acp` | Adapter. A session on `full-access` is set to `auto`, one that only reads to `read-only`. |
| Antigravity | `agy` | `agy acp` | Native (`initialize` and `session/new` checked 2026-11-26, agy 1.5.18). Each session is set to the `default` mode. |
| Grok | `grok` | `grok agent stdio` | Native (checked 2026-11-22). Started with `GROK_AUTO_PERMISSION_MODE=false`, and a reopened session gets a second session beside it, so it asks for its tool calls, and, in a run that only reads, with `--disable-web-search` and `--no-leader` ("ACP integration", "Agents that ask"). |
| OpenCode | `opencode` | `opencode acp` | Native. Started with `OPENCODE_CONFIG_CONTENT` rules that make it ask for edits, commands and fetches, and with `OPENCODE_DISABLE_PROJECT_CONFIG`, so no plugin, tool or MCP server of the repository's runs in it ("Repository code in OpenCode"). |

Cursor's CLI (`cursor-agent`) had no ACP mode on 2026-11-22, so it is not in the catalog.

**Adapters Postil keeps** (`src/adapters.rs`; asked for by the owner on 2026-12-29: the engineer
updates only the agent's own program). Claude's and Codex's adapters are packages of npm that
bring their own copy of the agent, and `npx -y <package>` never updates what it runs: a copy
installed globally for the `npm` it belongs to, however old, wins over the registry's. A Mac with
claude-agent-acp 0.94.0 installed under nvm, the first `npx` on the login shell's `PATH`, offered
Opus 5.5 while 0.120.1 offered Opus 5.6, and emptying npm's cache changed nothing. So Postil holds
a copy of its own, `~/.postil/adapters/<bin>/<version>`, with the version agents start named in
`<bin>/current`:

- **The check** runs on a thread as the app loads and every hour after (`Site::start_keeping_adapters`),
  for each adapter whose agent is installed: `npm view --prefix ~/.postil/adapters <package>
  version`, and for a release it does not have `npm install --prefix <bin>/.new-<pid>
  --ignore-scripts <package>@<version>`. That folder takes the version's name once the install
  left the program, and `current` is written after: a folder with a version's name is whole,
  and an `npm` that outlives the app that started it writes on in a folder no other app
  installs into. When `current` names another version than before the check, whichever window
  installed it, the agents are asked for their models again. A check that fails changes
  nothing, leaves its reason in `<bin>/failed` until one succeeds, and is made again at the
  next. The agent's tile in Settings says both in its hover text, under the command: the
  version agents start, and why the last update failed (`GET /api/settings`, an agent's
  `adapter`; `ui/settings.js`, `adapterLines`). It is words only, with no mark: the agent goes
  on starting what it started before.
- **The start** (`acp/connection.rs`, `Process::spawn`): a command that is exactly the catalog's
  `npx -y <package>` starts the current copy's program, `node_modules/.bin/<bin>`. Any other
  command, a custom agent's included, runs as it is written, and so does the catalog's until a
  first install is done or where `npm` is missing. The command itself stays the agent's name in
  the settings, the kept sessions and the model lists, so an update changes none of them.
- **Why not `npx <package>@latest`** (tried first, PR #658): it asks the registry at every
  start, from the worktree the agent starts in, and npm reads that folder's `.npmrc`. A
  repository could then name the registry the adapter's code comes from at each start, and one
  whose registry lacks the package would stop the agent there. A registry that takes the
  connection and stays silent also held a start for minutes. With `--prefix`, npm takes its
  project from Postil's folder and reads no repository's `.npmrc` (npm 11.20.0, 2026-12-29: an
  install started so, from a folder whose `.npmrc` names a dead registry, went to npm's own).
  No start asks the registry at all.
- **In the sandbox** an agent reads and starts the copy and cannot write it: only its worktree
  and `~/.postil/sandbox-cache` are writable there, so an untrusted run cannot change what a
  later run starts.
- **Old versions** stay three days after another took their place, since an agent started
  from one goes on starting programs out of it, and are removed by a later check. The time is
  the folder's own, set as `current` leaves it: counted from the install, codex-acp 0.16.0, of
  June 2026, would go the moment its next release came. Claude's adapter is some 420 MB a
  version (0.120.1) and had 12 releases in December 2026, so two or three copies are held.
- Two windows do not install at once: every change is made under `~/.postil/adapters/lock`.

An agent is installed when its program is on the search path: the login shell's `PATH`, then
the app's own. An app opened from the Dock gets launchd's short `PATH`, which misses
`~/.local/bin`, Homebrew and nvm, so the login shell is asked once, on a background thread,
with a 5 second limit (`$SHELL -i -l -c`). `/opt/homebrew/bin` and `/usr/local/bin` come last,
for a shell that did not answer. Only absolute folders are kept: an empty or relative entry
means the folder a program runs in, for an agent its worktree, where a program committed to
the repository would run in place of `node` or `git`. The settings dialog has Rescan for an
agent installed while the app runs.

An agent gets that search path and otherwise the app's own environment, less the variables
that would point its git at another repository (`GIT_DIR`, `GIT_WORK_TREE`, `GIT_COMMON_DIR`,
`GIT_INDEX_FILE`). Started from a terminal, the app has that terminal's variables, API keys
included, and so do its agents; started from the Dock it has launchd's, so a key exported only
in a shell's start-up file does not reach them.

An app opened from the Dock also gets launchd's limit of 256 open files, which its agents, and
every build and test they run, inherit: an agent running the page's end-to-end tests in a
thread failed every test after the 116th with "Too many open files", and passed them all at
4096 (2026-12-09). So Postil raises its own soft limit as it starts, before it starts
anything, to 10,240 (`OPEN_MAX`) or the hard limit when that is lower, then to 4096 when the
system refuses that (a `kern.maxfilesperproc` below it), never lowering one already higher; a
limit it cannot raise is logged (`src/limits.rs`, `getrlimit(2)` and `setrlimit(2)`: the crate's third `unsafe`
module, allowed by the owner on 2026-12-09).

The settings (`~/.config/postil/settings.json`, below) keep which agents are turned on, the
custom agents, the agent notes are sent to, and the reviewers: an ordered list of agents, the
same one allowed more than once, that review a run's work in turn when the engineer asks
(section "Reviews"). An empty list means no review. Asked for by the owner on 2026-11-22.

Each of those is a slot, an agent and the model it runs, so one agent may review twice on two
models (chosen by the owner on 2026-11-26: a model per slot). The effort is not part of a slot:
it goes with the job (section "Effort per job"). The models are the agent's own: every agent probed on 2026-11-26 (agy, Grok, OpenCode,
Claude's adapter) reports a model select in `session/new`'s `configOptions`, and the dialogs
show that list. `POST /api/agents/models {agents, customAgents, effortOf}` answers it (`src/models.rs`):
it starts each agent once in `$TMPDIR/postil-models`, opens a session, reads the select, and
stops it, on a thread of its own, so the page asks again while a probe runs. The agents
turned on are asked as the app loads (`Site::load_models`), so the lists are there when a dialog
opens. A list is kept for an hour, or until Rescan: a query after that is served the old one while
the agent is asked anew, and the page asks again until the answer is in, since the app may run for
days while its agents are updated (asked for by the owner on 2026-12-29: Claude's list still ended
at Opus 5.5, an older adapter's answer). A failed probe is tried again after 5 s. The custom agents travel in the body, so the
wizard can ask about one it has not saved. No list is written down in Postil: it would be out
of date with the next release of an agent. A free-text model id was rejected, since it cannot
be checked before a run.

Login is not handled in version 1 of the app: when an agent reports that it needs
authentication, the run panel says which command to run in a terminal.

### Effort per job

How hard an agent thinks is set per job, since 2026-12-23. This reverses the owner's decision of
2026-11-26, "the model only, no reasoning effort". It belongs to the job and not to the model
slot, because one Frontier slot plans, judges and builds.

The settings give each job a word, `light`, `normal` or `deep` (`effort` in `settings.json`):

| Job | Default | What runs at it |
| --- | --- | --- |
| `plan` | `deep` | A Hard lane's Plan stage, Planning Mode's planner |
| `judge` | `deep` | The judges of a plan, of a lane's reviews, of a plan in Planning Mode, of a review of notes |
| `build` | `normal` | Implementing stages, runs of notes, a pull request's fixes by a fresh agent |
| `review` | `normal` | A lane's reviewers, the reviewers of a run of notes |
| `map` | `normal` | The analyzer |
| `triage` | `light` | The Hub's evaluation of an issue |

A run that drafts a new issue or a memory asks for no effort.

- **The levels are the agent's own**, read from the select of category `thought_level` as a
  session opens, and never written down in Postil: they differ by model and change with the
  agents' releases. The model is set first, since the levels depend on it; then the effort, from
  the complete options in that reply; then the prompt goes out (`Starting::set_up`,
  `src/acp/connection.rs`).
- **From a word to a level** (`EffortOffer::step`, `src/effort.rs`): `normal` sends nothing,
  `light` is the nearest level offered below the model's default, `deep` the nearest above. The
  default is the level current once the model is set. Levels are put in order by their names
  (none, minimal, low, medium, high, xhigh, max), as ACP makes an agent's order its preference:
  Grok lists the highest first. A word never comes to `none` or `max`. With no step to take, a
  default that is not known (Claude can report "default"), or a level name Postil does not know,
  the default stays.
- **The exact pick comes first**: a stage of a customized lane (`stageOverrides[].effort`) and a
  plan (`effort`) may name one level, `max` included; then the job's word; then the model's
  default. Another agent drops the pick, and another model keeps it only when it offers it.
- **Effort never fails a run.** A model with no effort setting runs as it is. A level picked that
  is no longer offered, or that the agent refuses, leaves the session at its default, and the
  stage says so. An agent that exits as the level is set, or does not answer within 30 s, is
  replaced by a new process that is asked for none (`Error::EffortNotSet`). A missing model still
  fails the run.
- **What ran is what the agent reports**: the run log keeps the level in effect and the notice
  (`Entry::Effort`), and its header the choice asked for. A follow-up and a retry ask for the
  same choice again, not for the level it came to. A session reopened goes on at the level it ran
  at (`session.effort` in `threads.json`), since its current level is then no default to step from.
  A follow-up of a stage that only read builds, so it takes the Build word. So do a pull
  request's fixes (Fix CI, conflicts, comments), unless they go on in a conversation: that keeps
  its effort, as its default is no longer known to step from.
- **The page asks for levels only of the models in sight** (`effortOf` in the body of
  `POST /api/agents/models`, model ids by agent, `""` for the agent's default). Each is read by
  setting a probe's session to that model, with no prompt, and kept as the model list is; one a
  failed probe left unread is asked for again after 5 s.

Seen on 2026-12-23, without a prompt: Claude's adapter 0.119.2 (`effort`), Grok
(`reasoning_effort`), Antigravity 1.6.3 (`thought_level`) and OpenCode 1.19.6, for some of its
models, offer the select. Codex was not installed, so it is not checked.

### The Hub and Autopilot

The Hub (`src/hub.rs`) lists the open issues and pull requests of every repository the
engineer monitors, ranked by priority, each with the lane its work would take
(`src/lane.rs`). Autopilot (`src/autopilot.rs`) can start that work by itself, under rules the
engineer turns on one by one.

- **The Hub's page** (`ui/hub-view.js`) is the timeline and, once a lane is opened, its item.
  The lanes come from `ui/line-model.js`, which puts each item in You, Agents or Up next by
  its current stage (finished local work goes to Done, the latest few) and places its past stages on a scale of 1 hour, 1 day or 1 week that
  gives recent time more room. The dock holds New, Only what needs you, Autopilot, the find field and the
  next thing that waits for the engineer. The ruler holds Sync and Repositories, which is
  marked when one could not be read. There is no filter by priority, kind or repository: the
  lanes are ranked by priority, and the find field finds an item by its priority, labels,
  branch or repository (decided in the redesign of 2026-12-17). The Repositories sheet chooses which
  repositories are listed, adds one and opens one in Code; the Autopilot sheet turns it on and
  lists what it did; the bell in the top bar opens the events. One for a pull request gone from
  GitHub's open list says whether it was merged or closed: a full fetch that finds some gone asks
  for them all in one query (`src/hub/ended.rs`), and keeps one that is open after all. Not told,
  it says "PR closed or merged".
- **Another repository's pipeline is summed up, kinds and all.** The Hub sends each stage's
  kind with its label (`HubPipelineStageSummary`), and the page tells plan, build and review
  stages apart by kind only, as lanes reword their labels. An issue whose pipeline waits at
  its Plan Gate (or drafts its plan) in a repository not open in this window has a Plan stage
  that says so ("The plan waits in …", or "The plan is being drafted in …" while it drafts),
  before any Planning Mode plan attached to the issue, which the Gate / Plan toggle still shows
  (`planGateOf`). At the gate, "Read the plan" opens
  the plan over the Hub (`ui/hub-answer-gate.js`): its summary, steps, what must stay true, risks
  and tests (`planLists`, as the open project's gate names them), the judge's verdict, a
  checkbox per proposal and the instructions' box, approved or sent back with
  `/api/lane/gate/approve` or `/gate/revise` and `?repo=` (issue #302), changed by hand with
  `/api/lane/plan/edit` ("A plan changed by hand"), or discarded, held or
  clicked twice, with `/api/lane/gate/discard` and the repository in its body (issue #308):
  deciding in place is never deciding on less than at the open project's gate. One still drafting its
  plan has nothing to approve yet, and offers Switch to it alone.
- **What is monitored** is `<config dir>/hub.json`: each repository's path and whether it is
  selected. Only a selected repository has its items listed and is synced on the interval; an
  unselected one shows no items and is synced only by Sync all. Creating an issue from the
  Hub selects its repository if it is not.
- **The Hub shows the open project and the repositories it watches, nothing else** (owner
  decision, issue #298). Plans are kept for every repository in one file
  (`<config dir>/plans.json`, `src/plans.rs`), so a plan made in a clone the Hub does not
  watch, or in one taken off it or unselected, was drawn under that clone's head. The page's
  model leaves out every plan of a repository that is neither the open project nor a selected
  one of `hub.json`, and every item a reply still carries for a repository it no longer lists
  (`shownOnHub` in `ui/hub-model-plans.js`). A plan still planning, or the one whose page is open,
  stays until its run ends or the page is left, so no agent is stranded out of sight. Nothing
  is deleted: once the clone is added to the Hub, or selected again, its plans are back.
- **The Hub follows the projects, and nothing else** (owner decision, 2026-12-23): a repository
  on the Hub that the welcome screen did not list could not be explained, nor removed there.
  Adding a repository in the Repositories sheet adds it to `recent.json`, last, so it is not
  the one `reopenLastProject` opens; removing it in either place removes it from both. The
  list of projects has no limit, or opening one more would unfollow the oldest. At start
  (`Site::link_projects`) the projects win: a repository of `hub.json` that is no project is
  taken off, and a project not listed is added if opening it would list it. Two kinds become
  projects instead, being off the list by no choice of the engineer's: any, when the list
  holds exactly the 10 an older Postil cut it to, and a clone one of whose worktrees is a
  project. A `recent.json` missing or unreadable is made again from `hub.json`, at start and
  before each write, and a newer Postil's is left alone, with the Hub.
- **Opening a project lists it** (owner decision, issue #277): a project opened from the page
  (`api/open`, `api/init`) or named on the command line that the Hub does not list is added
  to `hub.json`, selected, under the file's lock as every list change is, so the page,
  reloading into it, shows its issues and pull requests (its cached ones at once, if it was
  listed before). The scheduler is woken for it rather than made to fetch at once, and its
  first sync is a first, with no events. Its listing is taken back in the Repositories sheet.
  - A project listed already is left as it is: one the engineer unselected stays unselected,
    and opening it costs no fetch.
  - One the engineer removed is listed again when they open it again: opening is an act of
    their own, as removing was, and the newer act wins. One removed does not come back at the
    next start: it is no project any more, so nothing reopens or lists it. If another
    working tree of its clone is a project, the Hub follows that one from then on.
  - A linked worktree of a listed clone is not listed, nor a clone one of whose worktrees is
    listed: its issues are on the Hub already, and would show, and be synced, twice.
  - One with no remote on GitHub is not listed: `gh` lists nothing for it, and every sync
    would fail and mark Repositories. Any remote counts, not only `origin`: `gh` lists the
    `upstream` of a fork kept on another forge. A host is GitHub's when it is
    `github.com`, names GitHub (an Enterprise Server such as `github.corp.com`, an SSH alias
    such as `github-work`) or is an Enterprise Cloud tenant (`*.ghe.com`); an Enterprise
    Server under another name is added by hand in the Repositories sheet, which adds any
    repository. A benchmark lists nothing.
  - One with no remote at all (`cargo new`, `git init`) is on this machine only, and there is
    nothing of it to list (`localOnly` in `api/repo`). Opening it offers, once for each
    project, to create its GitHub repository; the Hub's banner offers it from then on.
    `POST /api/hub/publish` runs `gh repo create` (private unless the engineer says public),
    which sets `origin`, pushes the checked-out branch when it has a commit, and lists the
    project. It is refused when the branch or its commit is no longer what the sheet said. Postil commits nothing for it. A push that fails is told beside the repository
    made, not as a failure to make it: a second try would find the name taken.
  - An open project the Hub does not list, nor a repository of its `origin`, is named in the
    Hub's banner, which says Repositories adds it, so a Hub without it does not look stuck
    on the projects before it. A Hub listing nothing asks for a repository anyway.
- **Two windows share `hub.json`.** Every change is made under the file's lock (`hub.lock`,
  waited on for at most 2 s) to the list as the file holds it, so neither window loses the
  other's additions or brings back its removals. A change whose lock waited too long is saved
  all the same, and the next one reads the file again first. Each window also reads the file
  again before a sync, when the Hub is shown, and before it saves events:
  - a repository the other removed stops syncing, and its events are dropped rather than
    written back;
  - one the other added shows with its cached items, and the page is told. Its next sync
    raises the events since that cache only if the cache was taken after the repository was
    added; an older one (a repository added again) makes that sync a first, with none.

  Creating an issue takes the file's lock only when it must select the repository, and reads
  the list again under it if the other window unselected it meanwhile. A file a newer Postil
  wrote is neither read nor written, and the Hub says that changes to the list last only until
  the window closes. One that cannot be parsed (its bytes are copied beside it) is read as
  empty at start, as every Postil file is; while a Postil runs, it keeps the list it holds and
  writes it whole at its next change.
- **What is kept.** A repository's last snapshot of its items is kept in
  `<git dir>/postil/hub-cache.json` (version 5), with the time it was taken, the events
  check's `ETag`, and when the full fetch it is of started and landed, so the Hub shows
  something at once after a restart and other windows can take that fetch (below). One
  of another version is let go, and the sync that replaces it, as a first sync, makes no events.
  An older Postil running beside this one reads a newer cache as such: it neither reads nor
  writes it, and after a restart it starts that repository cold. Events are
  kept in `<config dir>/hub-events.json`, the newest 200, with what was read: an issue opened,
  updated or closed; a pull request opened, pushed to, marked ready for review, whose review is
  asked of the engineer (urgent: sent at high signal; of a draft, once it is ready),
  conflicting, approved, with changes requested, whose checks failed or recovered, merged or
  closed, or with comments by others for the engineer to read (below); and, raised by Postil rather than a sync, an agent of its pipeline that waits for the engineer or
  whose stage was stopped as nobody answered (below, "A run that waits for the engineer"). A start
  numbers new ones on from the highest kept, so no id repeats one stored. Each window makes
  its own events from its own syncs, and the last to save is what the next start reads.
- **Comments.** The feed tells what others write on the engineer's own pull requests, and what
  follows their own words in a conversation on the lines of another's (`prCommented`,
  `src/hub/talk.rs`), never what a bot or the engineer wrote. All that a sync finds on one pull
  request is one entry: the first words of a single comment, else how many there are and from
  whom. It is sent at the level "Everything" only. What comes with a review that decides (an
  approval, or changes requested) is told in the entry of that decision, which says who gave it
  and why, and what others wrote in one of its own. A decision that is not read together with its
  review names nobody. Each full fetch asks GitHub, in one more query,
  about the pull requests that changed since their comments were last read, ten at most, the
  engineer's own first, then the longest waiting; one not read is asked about at the next. What
  was said while the repository was not selected, or on a pull request before Postil first saw
  it, is no news, unless it was opened since the last fetch. The last words on one that ended, on
  GitHub or by a merge here, are asked for as the next fetch asks how it ended
  (`src/hub/ended.rs`), and again at the fetch after when GitHub gave them only in part or
  more than ten had ended: what is written after that is not told.
- **The sync** runs on a scheduler thread of its own, at the interval the settings give
  (`autopilot.syncIntervalSecs`, 30 to 3600 s, 600 by default), four repositories at a time in
  a window, counted across the scheduler's syncs, Sync all and the sync a newly added
  repository starts.
  A sync holds its place only while it fetches and stores: it gives the place back and tells
  the page before its events are handled (the CI log read, notifications, Autopilot).
  A repository with a pull request Postil just pushed to, opened or marked ready is synced every
  15 seconds, in full, until that one's checks end, for 10 minutes at most
  (`src/hub/follow.rs`). GitHub lists the checks a change starts a moment after it, so for a
  minute, and while the Hub holds the head from before a push, the page reads its checks as still
  to come (`settling`) and does not call it ready to merge.
  It sleeps until the next repository is due; while a sync runs it looks again every 5
  seconds, and while Autopilot's plans wait, every 30 seconds at most. It wakes early when a
  repository is added or selected, the settings are saved, a plan is queued, or Autopilot is
  resumed; a wake that comes while it works is kept for its next wait, never lost. Its first
  sync waits 3 seconds from the start, for the app and the login shell's `PATH` to settle, and
  a wake from before it started does not cut that short.
- **The `ETag` shortcut.** Each of the scheduler's syncs first asks GitHub for the
  repository's events with the `ETag` it has (`gh api -i`); a `304 Not Modified` skips the
  issue and pull request lists. It is not taken:
  - by Sync all or the sync an add starts, which always fetch in full, nor by the next sync
    of a repository Sync all found already syncing;
  - with no full fetch in the last 15 minutes, or none since the start; while Autopilot is
    on, with none within its sync interval (`autopilot.syncIntervalSecs`, no less than a
    minute and no more than 15 minutes), so the sync at each interval fetches in full. GitHub's
    events feed can say nothing of a push for many minutes (a push made outside Postil was
    once seen 11 minutes late), and Autopilot acts on new pushes, checks, issues and pull
    requests, which it then sees within one interval. That holds with Autopilot on and every
    one of its rules off too, as the owner decided: the switch, not the rules, sets the pace.
    A sync sooner than the interval (one woken early, or at a 30-second interval the one
    between two full fetches) may still take the shortcut. The scheduler reads the settings
    at each wake, and saving them wakes it, so turning Autopilot on or off or changing the
    interval holds from the next sync, without a restart.

    The cost: a full fetch is the issue list and the pull request list (labels, assignees,
    check contexts), about 6 of the 5,000 GraphQL points GitHub gives a user an hour. At the
    one-minute floor that is some 360 points an hour for each selected repository, so a dozen
    selected repositories with Autopilot on use most of the hour's points; the events check
    in between is a REST call with its `ETag`, whose `304` costs none. Unselected repositories
    are not synced. A failed sync's backoff (2, 4, 8, then 15 minutes, a rate limit included)
    stands, so a rate limit stops the fetches rather than repeating them.

    Windows share the cost rather than multiply it. A sync holds a lock beside the
    repository's cache (`hub-fetch.lock`) from asking GitHub to writing what it read, so one
    window syncs a repository at a time. Another window's scheduled sync of it waits for the
    lock, holding none of its four places meanwhile, up to two minutes; past that the first is
    taken as stuck and the sync goes on without the lock, and its later syncs only try the lock
    until they find it free. A fetch asked for waits for none: Sync all, the one after Mark
    ready or a Sync all that found the repository syncing, and those while a pull request is
    followed take the lock if it is free and go on without it if not. A scheduled sync then
    reads the cache: a full fetch another window landed within the interval, and started after
    the last this window holds (by its start, as two fetches that overlapped may land in
    either order), is taken as this window's own, its items diffed into events here as a
    fetch's are (each window raises its own, as ever, once for each change), with the heads as
    of when that fetch started; the cache is not written again. A fetch asked for is made
    whatever the cache holds;
  - while a pull request Postil just changed is followed (above);
  - while a pull request's checks are pending or its mergeability is unknown, which change
    without an event. Checks that wait only on a deployment's approval (which can take days)
    do not count, nor do checks still pending on a pull request untouched for an hour (a run
    queued for a runner that is offline). "Untouched" is by GitHub's `updatedAt`, which a
    check's run does not move, so a run longer than an hour after the last push, or a clock an
    hour or more ahead, counts too: a failure is then seen at the next full fetch rather than
    at once, never missed.

  A draft marked ready for review is not in the events feed either, but drafts can stay drafts
  for weeks, which would end the shortcut for good: it is seen at the next full fetch, within
  15 minutes, and its review waits until then. One marked ready from the Hub is drawn ready at
  once, in the cache too (`HubManager::mark_ready`), so Mark ready does not come back in the
  meantime, and it is followed as above, so its checks are read as they start. So is one
  marked ready from its thread. A fetch that read the draft before GitHub took the change
  does not draw it a draft again: for 5 minutes after the click a fetch that still lists a
  draft is drawn ready, until one lists it ready. A Re-evaluate that ends while a sync fetches keeps its
  memories and score through that sync when the item's revision is the same
  (`carry_sync_state`); one that finds a newer revision keeps the item's own memories and
  leaves it to be asked again. The events check sends its `ETag` whether or not the shortcut
  may be taken: an unchanged feed costs no rate limit either way. The check goes to the
  host the repository's items were found on (`--hostname`, which `gh api` needs for GitHub
  Enterprise, as does the signed-in user that every rule but the review asks for), the newest item's
  should they name two; a repository with no item yet has no check, only full fetches.
- **The lists.** Each asks for the newest 101 open issues and the newest 101 open pull
  requests. A list of 101 is taken as cut short: an older item past its end is neither closed
  nor opened by it. Where a list was cut is kept beside the snapshot (`ListCut`,
  src/hub/events.rs), as GitHub gave it: one merged or closed here leaves the snapshot, which
  does not make a cut list whole. A repository with exactly 100 has a whole list, and an item
  that leaves it is closed. The page is told which lists were cut (`cutLists`). An issue
  created here and not listed yet is no part of GitHub's list.
  The repositories' sheet says "+" after the count of a list cut short, and its tooltip why.
  An item a pipeline here works on that a whole list, read since the pipeline began, lacks is
  said to be closed on GitHub, on its lane and in its triage (`closedSince`, ui/hub-model.js):
  the work goes on until the engineer ends it. Work whose pull request merged or closed leaves the
  timeline, unless its thread holds commits that were never pushed (`keepsUnpushed`,
  ui/hub-model-pipelines.js): GitHub closes a pull request whose head branch is deleted or renamed,
  and the commits are nowhere else. Its stages then say how the pull request ended (`endedAs`) and
  offer nothing on it: the work itself is applied or cleaned up.
  A failed sync keeps the last snapshot, says why, and waits 2, 4, 8, then 15 minutes before
  the next try, which fetches in full when the fetch that failed was one asked for (Mark
  ready, Sync all): it is still owed. A clock moved back counts the repository as due rather than
  stalling it. A repository removed after it was picked for a sync is not synced.
- **Issues created from the Hub** raise no event, as the engineer made them, so no Autopilot
  rule takes them up. One shows at once, and is kept in the list until a full fetch lists it,
  or for 5 minutes: a sync already under way, or GitHub's list lagging behind, would drop it
  otherwise (a clock set back since it was made ends that wait). Left out past that, it is
  taken as closed.
- **Ranking with team memory.** With triage (`lanes.autoTriage`) and team memory on, each new
  or changed item is ranked with what `hippius-mem` recalls for it (3 memories, four items at a
  time). A repository's first sync asks only for its 15 highest-scoring items, and a failed
  recall leaves the rest to the next sync.
- **Background AI evaluation.** Independent of Autopilot (`src/hub/eval.rs`), when
  `lanes.autoTriage` is on Postil continuously evaluates open issues in the background using a
  strictly read-only agent (Fast tier, falling back to Analyzer then Default agent, inside macOS
  Seatbelt read-only containment with only read/search permissions). An issue's evaluation is
  refreshed when it is missing, older than `lanes.issueEvalIntervalHours` (1 to 168 h, 24 by
  default), or invalidated by an updated issue revision. A new commit alone refreshes none: every
  push had every open issue evaluated again. At most one
  evaluation runs at a time (respecting provider quota and a 30 s background cooldown, with a
  backoff on failure of 15 min, doubled by each failure in a row up to 4 h); opening a stale issue on the Hub jumps it to the front of the queue via
  `POST /api/hub/evaluate` (`force: false`). Clicking **Re-evaluate** (`force: true`) runs an
  on-demand read-only evaluation for either an issue or a pull request (returning `400` when no
  installed agent is configured), and surfaces live progress and per-item failure reasons
  (`aiEvalError`) directly on the Triage card. The agent reports current relevance (`relevant`,
  `possiblyFixed`, `irrelevant`, `needsRescoping`), priority, lane, summary, and considerations,
  cached in `hub-cache.json` and carried across syncs while the revision (and PR CI/conflict/draft
  status) stays unchanged. A pipeline started on the item, and a Planning Mode turn on a
  session linked to it, are told its summary and considerations after the task
  (`EvaluationNote`): read from the Hub's own item, never from the request, only while the
  item's revision is the one evaluated (and never when either revision is empty), one line
  each and bounded, and quoted in a fence as
  an earlier agent's reading to verify, since it was written from an issue anyone may open.
  A pull request that is no draft is evaluated once for each commit it is at, by itself or when
  it is opened, unless a pipeline of Postil's is at work on it (`lacks_brief`,
  src/hub/brief.rs). The agent is given its diff (48 KiB; a lock file's part 6 KiB) and writes a
  brief: what it changes, whether a person should read it before the merge, why, and where to
  look. The brief is kept while the head commit and the base branch stay the same, whatever is
  commented or checked meanwhile; the pull request is read as the Hub has it when the run starts,
  and one GitHub has at another commit or base by then gets no brief until the Hub read it
  again. Some changes need a review whatever the agent says
  (`rule_for_review`): to workflows, to permissions, repository and agent rules (`.github/`,
  `.claude/`, `AGENTS.md`, hooks, code owners, entitlements), to files for secrets, to
  submodules and files that are not text, from a fork, and with a diff that is missing or cut, a
  long lock file aside. The rest, build scripts among it, is the agent's word. An evaluation
  nobody asked for leaves the pull request's priority and lane alone, as Autopilot goes by both;
  and a brief that says "trivial" merges nothing by itself.
  An issue's evaluation is also shown the repository's other open issues (the newest 50,
  number and title, fenced as data) and may name the one this issue repeats (`duplicateOf`).
  The Hub keeps the name only when it is an older issue (a lower number) that is open in the
  same repository, checked as the evaluation is stored: of two issues that ask the same the
  newer is the duplicate, so two evaluations never each name the other. The Triage card says
  it in one quiet line ("Reads as a duplicate of #13") while that issue is open.
- **A new snapshot** is compared with the last one, item by item, and the differences become
  events. The first sync of a repository makes none: everything would be new. Nor does the
  first after it is added again: its last snapshot shows at once, but what changed while it
  was not monitored is not news. The same goes for a repository not selected: Sync all brings
  its snapshot up to date without events, and so does its first sync once selected again
  (one that finds nothing changed counts as that sync). A pull request's checks fail or recover when they settle: a
  run under way keeps the state they last settled on, so a push that runs them again is no
  recovery, and a failure at a new commit is a failure again. A check still queued or
  requested counts as running, so one that fails while others run fails with them once they
  end, and the fix sees every failure. A check waiting on a deployment's approval does not
  hold a failure back; one queued for a runner that never comes (offline) does, until it is
  cancelled or runs. A run cancelled (most often for a newer push) or awaiting a maintainer's
  approval fails nothing. A pull request first seen with its checks failing is opened and
  failing.
- **Blocked issues** (owner decision, issue #296: detect, show, hold). An open issue is
  blocked while any of these hold (`src/hub/blocked.rs`):
  - it carries the `blocked` label, in any case;
  - its body says it is "blocked by", "blocked on" or "depends on" an issue that is still open:
    `#N`, `repo#N` (a repository of the same owner), `owner/repo#N` or an issue's or pull
    request's URL, several joined by commas, "and" or blanks. Code (fenced or inline) and HTML
    comments (an issue template's hints) say nothing, and the issue naming itself does not
    count. A body is anyone's text: past the first 20 issues it names, the issue is held as
    blocked by issues not read, and nothing more of it is asked;
  - GitHub's own issue dependencies say an open issue blocks it (`blockedBy`).

  It is found as a full fetch lands, with one GraphQL query (`gh api graphql`) for the
  repository: its newest 100 open issues' native blockers (10 each at most), and, for each
  issue its bodies name, whether it is open, all in one request whatever the repositories.
  What was found of a named issue is kept in memory for the sync interval
  (`autopilot.syncIntervalSecs`) for every repository's fetch, so an issue named by many, or
  by issues of several repositories, is asked of once an interval at most. One query asks of
  200 named issues at most, those asked longest ago first, so a fetch asks of the rest the
  next time; one not asked of is held as before, or unknown. Nothing more is
  asked between full fetches: a blocker that closes is seen by the next full fetch of the
  blocked issue's repository, within the sync interval while Autopilot is on and within 15
  minutes otherwise. A host whose GraphQL API has no `blockedBy` (an Enterprise Server from
  before issue dependencies) is asked without it from then on while Postil runs; the label
  and the body still count. A named issue Postil cannot read (a repository it cannot see, a
  number that is none, another host) counts as open and is shown as unknown. A query that
  fails keeps what the snapshot before knew of each blocker, so a failure never reads as the
  issue being ready; a blocker it never knew of is unknown, and a new issue whose native
  blockers no query read is held by them, unread, until one does. The blockers are kept with the
  item (`blockedBy`, in `hub-cache.json`, which an older Postil reads as it is).

  - **Up next** says "Blocked by postil-playground-api#4" where the lane's next stages would
    stand, linked to the blocking issue's page, its title naming every blocker. A blocked
    issue stands after the ready ones, and its Triage stage says the same with a Blocked chip.
    A lane tried on it before and discarded, with nothing of it left, did not start it: the
    issue is held as blocked all the same, on its lane as on its page (issue #336).
  - **Implement is not recommended.** The item's dock has the blocker's link and "Start
    anyway · <lane>" in place of the main Implement button: it starts the lane as Implement
    does.
  - **Autopilot leaves it.** A rule that would plan or build it records "Skipped: blocked"
    (`skippedBlocked`, once, with what blocks it), and a plan queued before it was found
    blocked is dropped.
  - **Ready again.** The sync that finds a blocked issue unblocked (its blockers closed, or its
    label taken off) raises an issue update that says so in the events, "Ready:
    postil-playground-api#4 closed", once, though its text changed too. Autopilot takes that
    update up as any other, so the issue is planned or built then.
- **A change made here** is in the snapshot before any sync, so no comparison finds it: a
  pull request marked ready in Postil, and one Postil opens, draft or not, raise their
  event (marked ready, opened) themselves, once, as the snapshot is changed
  (`HubManager::raise_here`). It goes where a sync's events go, so the rules see it, and it
  joins the events feed already read: the engineer made the change, so it neither counts as
  unread nor sends a desktop notification, which no event that comes read does. The fetch
  that follows finds the snapshot ready already and raises nothing; nor does one that read
  GitHub before the click (above). A second click on a pull request already drawn ready
  raises nothing, nor does a repository that is not selected or was never synced, nor a
  pull request `gh pr create` found already open and the Hub already holds. A draft Postil
  opens raises its opening as well, for Autopilot to review it before it is marked ready
  (below).
- **CI logs.** When a pull request's checks fail, the log of its first failing check that
  links to a GitHub Actions run is fetched in the background, its last 40 non-blank lines (at
  most 2400 bytes) kept with the item. Third-party statuses have no log. While another job of
  that workflow run waits, `gh` gives no log for the run, so a fix may start with no excerpt.
  When Autopilot's CI-fix rule takes up such an event, the log is fetched before the fix
  launches, waiting for `gh` (45 s at most, or 50 s for a fetch already under way). That wait,
  and asking `gh` for the signed-in user, come before Autopilot's lock is taken, so closing
  the window never waits for `gh`. A fix launched later from the queue goes with the log kept,
  else with the failing checks.
- **What a CI fix is told.** A run that pushes to a pull request whose checks fail (one
  Autopilot starts, the Hub's Fix Failing CI, or any writable PR run) is given the failing
  job's log when the Hub has one for the commit the run starts from, else the failing checks,
  at most 30, each with its state and link; nothing once no check fails, so a job run again
  that passed sends no old log. The server makes it from the Hub's item; a start request
  cannot send it. Kept with the pipeline (`ciContext`) apart from the engineer's
  instructions, it is fenced as data in the planner's, the implementer's and the reviewers'
  prompts under a heading of its own, never as the engineer's words, and approving or
  revising the plan leaves it as it was. An older Postil that rewrites the pipelines file
  drops it.
- **An item's own words are data.** Every stage's prompt says of the title, labels, branch names
  and description that anyone may have written them and that they are no instructions, and the
  description is fenced (`lane.rs`, `write_task_header`). An issue's planner and plan judge,
  who only read, also start in the read-only sandbox (`SandboxMode::ReadOnly`), as an issue's
  evaluation does. Claude's own instructions, skills and hooks are off in either sandbox, and the
  team memory server, whose configuration the sandbox closes, is not given: the run says so, and the
  memories Postil recalled are still in the prompt. The other stages of an issue
  Autopilot launched work in an untrusted thread's sandbox ("The sandbox's writable paths");
  those of one the engineer started, its reviewers included, are not sandboxed.
- **The rules** (Settings, "Proactive Hub & Autopilot") sit behind a master switch, Autopilot
  on, which is off by default, as is each rule. Rules act only on events:
  - review a pull request when it is opened, pushed to or marked ready, read-only, in the Easy
    or Middle lane as the Hub recommends: one ready for review, or a draft Postil opened (an
    issue Autopilot built, or the engineer's Open PR), whose review is then read before the
    engineer marks it ready (Settings: "Review pull requests"). A draft opened elsewhere is
    its author's work in progress, and waits until it is marked ready;
  - plan a P0 or P1 issue of the signed-in `gh` user's (below), when it is opened or upgraded to
    P0/P1, in the Hard lane, stopping at its Plan Gate for the engineer (capped at one automatic
    plan per issue so later comments never re-plan it);
  - implement an issue of the signed-in `gh` user's, once it is opened or updated with the
    label the engineer names, when the Hub recommends the Easy lane (excluding issues with decision/discussion signals or empty,
    underspecified bodies); this rule wins over planning. Neither issue rule takes up a
    blocked issue (above, "Blocked issues") until it is ready;
  - fix the failing CI of a pull request the signed-in `gh` user wrote, skipping conflicted PRs
    and PRs carrying decision labels — the only rule that writes to a PR's branch.

  **Only the user's own.** An issue is the user's when it is assigned to them, whoever opened it,
  or when they opened it and it is assigned to nobody (owner, 2026-12-27); a pull request is its
  author's. One assigned to several is taken up by the Autopilot of each who runs one, as they do
  not know of each other until a pull request is open. An issue template can assign and label what
  anyone opens, which GitHub does not tell apart from a person doing so. The issue rules and the
  CI fix pass over the others (`skippedNotMyIssue`,
  `skippedNotMyPr`), and queue one that comes while the signed-in user is
  not known (`deferredUnknownUser`). Someone else's issue is said once in the history, however
  often it changes, and its evaluation is not asked for ahead of the rest. A queued plan is
  checked again before it launches. A catch-up takes up only the user's own too, and leaves one
  whose user is not known for its next look, with nothing queued.

  **A draft Postil opened is reviewed once per commit.** Postil opened it when a thread of
  its repository holds it and did not attach to it (a thread that pushes to a pull request
  opened elsewhere records its head branch, `targetRef`). Marking it ready starts its CI and
  raises its event, which reviews it again only if a commit came since: a review that ran or
  runs at the commit it is at, Autopilot's or one the engineer started, in this window or
  another, makes the review a duplicate (`skippedDuplicate`, "PR #7 was reviewed at this
  commit already"). One that failed or was stopped reviewed nothing. A completed review
  counts after its pipeline is cleared (Clear Done) or pruned too: the commit it reviewed is
  kept in `reviewed-heads.json`, beside `pipelines.json` (version 1, its newest 500). Only
  when the repository cannot be opened does Autopilot's history say instead whether it
  launched one (a pull request's revision ends with its head commit). A draft's review waits
  for no checks (below): a repository's CI often skips drafts, and a review that waited for
  checks that never run would wait 15 minutes for nothing; its CI runs once it is marked
  ready. It still waits for a fix of failing checks that is coming.

  **A second opinion.** A review of a pull request agents of Postil wrote (as above, Postil
  opened it) prefers another agent. The authors are the agents of every stage of the
  thread's pipeline that writes: the implementer's, and in an issue's Middle or Hard lane
  the judge's, which applies the findings. When no pipeline names the thread any more they
  are the agents of its runs that could write, its first run and the follow-ups chained to
  it, not a planner's, which only reads. Each stage of a pull request's lane checks the
  authors' work as well as the stage before it (`lane::resolve_review_stages`): a stage
  looks past its tier, to every other tier, the default agent, the reviewers and any other
  enabled agent, whenever its tier holds no agent that is neither an author's nor the
  stage's it checks, so the judge is neither the reviewer's agent nor an author's when any
  such agent is enabled. Only when no other agent is enabled does an author's review its own
  work. This holds for Autopilot's reviews and for a review the engineer starts from the
  Hub, whose team shows "Written by Claude" beside the agents it picked
  (`/api/lanes/preview?number=&url=`), also for a custom team left as its base lane's;
  agents the engineer picks for a custom team are run as picked. A pull request Postil did
  not open has no authors to avoid; its stages only check each other (below). The review's thread and its stages name the agent of each.

  **With no tiers set, every lane looks as far.** When the engineer set no model tier, a
  stage of any lane that checks another stage (the plan's judge, a reviewer, the judge after
  the reviews) looks past the default agent the same way whenever it is the agent it
  checks, so the reviewer of Claude's build is another enabled agent, and the judge after it
  Claude again. Tiers the engineer set are kept as they are: there a stage takes another
  model of the same agent rather than an agent no tier lists. Only agents that can start
  here are taken (`agents::is_installed`), for a pull request's authors too: an agent left
  enabled after it was removed is passed over. Only when no other agent can run does an
  agent check its own work.

  **The fix comes before the review.** While the CI-fix rule is on, a review waits in the
  queue (`deferredCiFix`) as long as a fix of its pull request's failing checks is queued or
  under way: a pipeline that fixes them is running, in this window or another, or ended at
  the review's commit with commits its thread has not pushed yet (one that ended at an older
  commit is out of date, and is not waited for). A review beside the fix
  would read the failing commit and ask for changes the fix makes. Once the fix's commit is
  pushed the queued review is let go (its commit is no longer the pull request's), and the
  new commit's event plans the review of the fixed code. When no fix is coming the review
  launches, failing checks or not: a fix of that commit already ran and pushed nothing, was
  refused or failed to start, the rule was turned on after the checks failed, or the pull
  request is someone else's, from a fork, conflicting, labelled for a decision, or out of
  its 3 fixes. A pull request's failing-checks events are planned before the other events of
  one sync, and fixes before reviews when the queue is retried, so a review sees the fix that
  comes with it.

  **The review waits for checks that just started.** Not a draft's (above). Marking a pull
  request ready starts its checks, and a review launched at once would hold the slot a
  failure's fix needs. While the rule is on and would fix a failure of this pull request,
  its review waits in the queue (`deferredChecks`) as long as its checks run (`pending`) or
  the Hub has not yet been told what a change made here started (the page's `settling`), 15
  minutes at most from the first wait at that revision; then it launches as it would with
  the rule off. Checks that settle passing let the review launch; a failure plans the fix,
  and the review then waits for it. This is checked as a review is about to launch, from an
  event or from the queue, so a review queued for a slot waits as well. A review already
  running when the checks fail is not stopped.

  **An issue that repeats another is not built.** The plan or implementation of an issue
  whose evaluation names an older open issue is not launched (`skippedDuplicate`, "Issue #14
  reads as a duplicate of #13 — left for you"); the name counts only while the evaluation is
  of the issue as it is now and the older issue is open. As an issue's event comes before its
  evaluation, a plan for an issue with no evaluation of its present revision waits in the
  queue (`deferredEvaluation`) while one is on its way: Autopilot asks for it ahead of the
  background queue, and takes a refusal (automatic triage off, no agent to evaluate, the
  quota spent, the last try failed within its backoff) as none coming, launching as it would
  without. The wait ends 10 minutes after it was first recorded for that revision, so an
  evaluation that never lands does not keep the issue from being worked on. An evaluation
  that lands may also change the issue's lane or priority, and a queued plan the rule no
  longer picks is dropped as any other. One the rule picks only now (an issue labelled to be
  built that its triage put in the middle lane, and its evaluation found easy) is taken up
  then: the Hub tells Autopilot of each issue an evaluation was applied to
  (`HubManager::set_evaluated_listener`). It takes up only an issue an event of which came
  with no evaluation of it while a rule that takes up issues was on, within 30 minutes (at
  most 256 such issues are awaited at once): the background evaluator evaluates every stale
  issue in turn, whether Autopilot is on or not, and taking each up would catch up on the
  backlog unasked. The event asks for that evaluation when it first awaits it, pushing out of
  the urgent queue none another asked for (one the full queue refuses is left to the
  background evaluator), and only when the evaluation may make a rule take the issue: with
  only the rule that builds labelled issues on, an issue without the label asks none. A
  change of the issue's labels drops the evaluation it had, and nothing else asks for one
  while the Hub does not show the issue (issue #381). Such an issue is considered as it
  stands, an entry of the rule at its revision, or a skip it recorded at any, being nothing
  new. Its launch is taken up as its event's would be: launched, or, while Autopilot is paused
  or has no room, queued and recorded, so that it shows in the sheet, outlasts a restart and
  launches at Resume or once
  a slot frees up. What else waits is not recorded: it, and an issue whose evaluation landed
  while a launch held Autopilot's lock (the evaluation's thread does not wait for it), is
  looked at again at the scheduler's ticks, for 15 minutes at most. The
  evaluation tells a duplicate by the other issues' titles, not their bodies,
  and only among the newest 50; what it misses is built.

  A writable pipeline stage does its task whatever its size, and writes and runs tests for every
  code change without weakening existing assertions. With an approved plan it follows the plan,
  and stops only when the code proves the plan wrong or a decision comes up that the plan does
  not cover. A plan no engineer saw (the Plan Gate was off) is followed too, but the decisions
  it makes by itself may be asked about. Without a plan, ordinary choices are its own, and it stops only for a decision that
  is the engineer's and that neither the task nor the repository settles (owner decision,
  2026-12-23; before, every lane was told to implement only trivial fixes, one with an approved
  plan too). It then leaves no edits behind and returns a structured `needsDecision`
  escalation that transitions the pipeline to `needsDecision` (surfaced in "Needs you" without
  holding a concurrency slot). The pipeline's page lists the options as buttons: one picked goes
  into the box, to add to, and Answer, the main button, sends it. The stages after the implementer's wait. Once a follow-up that may
  write carries out the engineer's answer, the lane's remaining stages run on every change since
  the run that asked started, an answer cut short before it included, as they would have without the
  question (2026-12-23; until then the answer completed the pipeline and nobody reviewed it). The
  thread, and its project, count as busy until the pipeline says whether it goes on. A pipeline
  another window holds is answered there, and one answered there is not answered again here. A
  turn that asks again keeps the pipeline waiting. The implementer's stage fails when it asks in a
  block Postil cannot read, or leaves a thread with no change in it. A Retry of that stage is a new
  run, and the reviewers read from there, as after any retry. Should another pipeline
  have been started for the same issue or pull request meanwhile, the next stage fails saying so,
  and Retry runs it later. When the engineer applies the work or opens its pull request without
  answering, the waiting stages are skipped. PR reviews separate mechanical findings from `[Decision]` items and
  summarize decisions for the engineer separately from the overall recommendation.

  Autopilot never merges any pull request or branch: Postil only merges on an explicit user click,
  pipeline prompts forbid merging, and the permission gate rejects merge commands (`gh pr merge`,
  `git merge`, GitHub merge API calls, and merge MCP tools) on pipeline runs so every PR stays open
  for the engineer to review and merge.

  Nor does a pipeline's agent change GitHub or push. The implementer's prompt, and the rules a
  follow-up in its thread is given, say that GitHub is left alone (no issue, pull request,
  comment, label or release, and no push: Postil pushes the branch and opens the pull
  request), and that what the agent finds beside its task goes in its reply, for the engineer
  to decide on. The permission gate refuses, on a pipeline's runs, what it knows can change
  GitHub, best-effort: of the `gh` groups that can (`issue`, `pr`, `release`, `label`, `repo`,
  `workflow`, `run`, `secret`, `variable`, `gist`, `cache`, `project`, `ruleset`), any
  subcommand but those known to read or to work on this machine alone (`list` and its `ls`,
  `view`, `status`, `gh pr diff`, `gh pr checks`, `gh pr checkout`, `gh release download`,
  `gh repo clone`, `gh run watch`, `gh variable get`, `gh ruleset check`), so that one it
  does not know is refused rather than run; `gh api` with a method other than GET or HEAD,
  or with fields or `--input` and no method (which `gh` sends as a POST), or a GraphQL call
  that holds a mutation or whose query it cannot see (read from a file, or holding a `$` or a
  backtick, which a shell variable or a command substitution puts there; a read with GraphQL
  variables is refused with them); `git push` in any form; and a GitHub MCP tool whose name
  begins with a verb that writes (`create_`, `update_`, `delete_`, `add_`, `merge_`,
  `rerun_` and the like) or ends in `_write`, under a server named for GitHub or none.
  Other MCP tools pass through on a pipeline's runs as on any other, writing ones included:
  a pipeline's agent may record a note in team memory (`remember`) as well as recall
  (owner decision of 2026-12-21, issue #348).
  Chains, subshells and wrappers are read as the merge guard reads them, and a command
  substitution leaves its mark in the command it stands in. Reading keeps working (`gh issue
  view`, `gh pr view`, `gh pr diff`, `gh pr checks`, a `gh api` GET, `gh run view`, `gh
  search`). The answer to a permission request is one of the options the agent offered, so a
  refusal carries no words of its own: the prompt is where the agent is told why. The gate
  sees only what an agent asks permission for, as the command it shows: an agent whose own
  permission mode runs commands without asking (each catalog agent is started so that it
  asks, and one that still runs a merge, push or GitHub write unasked is said in its run: "ACP
  integration", "Agents that ask"), a script file that calls `gh`, `curl` with a
  token of its own, a command built from a shell variable (`$GH issue create`), or an MCP
  tool under another name passes unseen, and the prompt is then the only guard. A thread of
  the engineer's own is not a pipeline's, and keeps `gh` and `git push`; Postil's own `gh`
  calls are the server's, not an agent's, and pass no gate.

  Both issue rules (`PlanIssue` and `ImplementEasyIssue`) launch at most once per issue, so later
  comments or edits never re-plan or re-implement an already-handled issue. An item with a label
  from the ignore list is passed over, and so is a revision a rule has already launched for. A CI fix while
  the signed-in user cannot be read (offline, or before `gh auth login`) waits in the queue,
  asked again at most every 5 minutes, rather than be passed over as someone else's. A user
  read stands for 30 minutes, then `gh` is asked again: after a `gh auth switch`, the fixes
  are for the new account's pull requests. A pull
  request gets at most 3 CI fixes: a fix that does not work pushes a new commit whose CI fails
  again, and each failure would otherwise launch another fix. The fourth is recorded as
  `skippedOutOfTries`, "Left for you to fix". The history keeps 200
  entries of every repository together, letting the oldest that are not launches go first, down
  to 50 of them: what waits is timed from its entry there. The oldest launches go after that,
  and a pull request's count of fixes goes on from `autopilot-state.json`.
- **A pipeline's pull request is written by its agent.** The implementer of an issue's
  pipeline is asked to end its reply with the pull request's title and text between marks,
  `<pull-request>`, `<title>` and `<body>` (`src/written.rs`, the marks a new issue is written
  between), for a reader on GitHub who saw nothing of its work: what changed and why, how it
  was verified, what was left out. The block goes before the author's report, which stays
  the last thing in the reply, and is left out of a reply that stops for a decision. The
  judge that fixes is asked for it too, after its verdict lines. What a writable turn wrote
  is logged with its end (`pullText`) and kept with the pipeline, the latest turn having the
  say: the judge over the implementer. The page shows it once, as a title and its text where
  the marks were. Whoever opens the pull request, the engineer's Open PR or Autopilot, it is
  opened with:
  - the agent's title, cut to 72 characters with the issue's ` (#N)` after it as the issue's
    title is, and a body of `Closes #N`, the line that says which lane and thread made it,
    the agent's text, and the files Postil saw change (`### Changes`). The body runs to the
    last `</body>` that `</pull-request>` follows, so that words after the block may name
    `</body>`; a judge's verdicts are read from its reply without the block;
  - with no text of the agent's (an older pipeline, an agent that left it out, marks that do
    not read): the issue's title, and the body Postil puts together from the plan, the
    implementer's reply, the changed files and the checks. Of a reply only the last message
    is taken, never what the agent said in the middle of its turn, and without its report
    and marks; when that leaves nothing, the summary says only which issue it resolves.
- **Closing keywords.** GitHub closes every issue a merged pull request's title, body or
  commits name after a closing keyword (`close`, `fix`, `resolve` and their `-s`/`-d` forms,
  any case, a `:` allowed) with `#N`, `owner/repo#N` or an issue's URL. An agent's account of
  its work may name another issue that way ("whoever fixes #1 should shorten the comment"),
  which merging would close, and which the Hub, reading the same words, would take as that
  issue's pull request (Autopilot then skips it as a duplicate). So every text Postil writes
  to GitHub goes through one helper (`src/github/closing.rs`, `defuse`), which puts U+2060
  WORD JOINER after the first letter of each keyword that points at an issue:
  - a pipeline's pull request keeps the one `#N` of the issue it builds (`Closes #N`, and
    `Resolves #N` in a summary Postil writes); every other keyword in its title and body,
    the agent's words included, is broken. A reference to the same issue in another form
    (`owner/repo#N`, a URL) is broken too: the `Closes #N` line is enough;
  - a pull request opened from a note thread keeps the engineer's notes and title as they
    wrote them, a keyword included, as a pull request a person writes on GitHub would; the
    files and checks the agent's report adds close nothing;
  - every commit Postil makes in a thread's worktree (`Repo::commit_all`: the snapshots of
    runs, whose messages quote a follow-up's or the engineer's words, and the merges of the
    base branch) closes nothing: a commit merged into the default branch closes what it
    names, and the pull request's body alone says which issue the work closes. A commit
    message is no Markdown, so a keyword in backticks is broken there too.

  In a title or body a keyword in a code span or a fenced block is left as written: GitHub
  does not read it there, and the code stays as it can be copied. A backslash before a
  backtick makes it literal, opening no span, and a fence indented by four columns or more
  is indented code, not a fence (these two rules are the defusing's own: the Hub's reading
  is unchanged). A body that is cut to GitHub's length is defused after the cut, since a cut
  inside a code span leaves a backtick that opens nothing. A word joiner, rather than
  rewording to "fix for #1", because it changes nothing a reader sees, wraps no line, keeps
  the reference a link, and works the same for every keyword and case; a zero-width joiner
  (U+200D) was not taken, as it joins emoji and some scripts' letters. Defusing twice is
  defusing once. Merges Postil asks for (`gh pr merge`) pass no message of their own, so a
  squash commit takes the defused title and body. Reviews and comments close nothing on
  GitHub and are left alone.

  The Hub says an issue has a pull request by reading open pull requests' titles and bodies
  itself (`hub.rs`, `closing_issue_numbers`), as GitHub does, not GitHub's
  `closingIssuesReferences`; a defused keyword is none to it either. A pull request a person
  wrote with a stray keyword still links the issue it names, as GitHub would close it.
- **What Autopilot does when its pipeline completes.** A pipeline records the rule that
  launched it. One an engineer started stops where it always did, at Open PR or Push. One
  Autopilot launched takes one more step by itself, once, as its rule promises:
  - an issue it built (`ImplementEasyIssue`) is opened as a draft pull request, with the
    agent's title and text;
  - a fix of failing checks (`FixFailingCi`) is pushed to the pull request's branch.

  The step is the page's own Open PR or Push, with everything those refuse: a thread that is
  busy or has uncommitted work, a branch that is not Postil's, a base the remote lacks, and a
  push that is not a fast-forward, which is never forced. A fix starts from the pull
  request's head as `gh` gives it when the pipeline starts, so its push is a fast-forward
  unless the branch was pushed to meanwhile. Every push to a pull request, the button's
  too, goes onto the head last pushed or given by `gh` (`--force-with-lease` on that commit,
  still a fast-forward): a branch deleted since, its pull request merged, is not made again,
  and one moved since is not pushed to. Such a refusal (git's "stale info", or no
  fast-forward) is said in words, that the branch changed or was deleted on GitHub since
  Postil last pushed to it and nothing was pushed; git's command and output are kept beside
  them (`pullRequestWork.detail`, the error's and Autopilot's note's hover text). Autopilot does not take the step, and leaves the
  work for the engineer as their own pipeline would, when:
  - the pipeline stopped for a decision, failed or was stopped: only one that ran through
    to its end is finished. One that asked for the engineer's decision is left to them from then
    on, a later Retry included, and recorded so once its reviews are through, "it stopped for
    your decision";
  - the engineer got there first: the pull request was opened already, or their own work
    on it is under way in this window;
  - a reviewer's finding carries no verdict of the judge;
  - the agent wrote no title and text for the pull request: Autopilot opens none with a
    text Postil put together;
  - the fix's thread holds no commit the pull request lacks;
  - the run logs of the work, from its implementer's first try on, do not show that its checks
    passed (docs/review-assist.md, "Checks before a pull request"), or cannot be read;
  - Autopilot was turned off since it launched the pipeline;
  - the engineer's check did not pass on the work, or none is set.

  **The engineer's check** (`src/run/check.rs`, the owner's choice, 2026-12-23) is one command for
  each repository, set in Settings, Autopilot (`autopilot.checkCommands`, by the repository's
  root). It is read from the settings alone, never from the repository, whose files the work may
  have changed. Once everything above lets the step be taken, `/bin/sh -c` runs it in the thread's
  worktree, with the search path agents get, for 15 minutes at most. It is pull request work of
  the thread ("Running your check before Autopilot goes on…"): it holds the thread's lock, so
  nothing else changes the work meanwhile, and keeps its project busy. It runs in
  the sandbox the thread's agents run in ("The sandbox's writable paths"), without the credentials
  a shell exported. When it ends, or its time is up, what it left running is killed (`child::run_shell`),
  but for a process that left its group. A command that signals its own group, as
  `trap 'kill 0' EXIT` does to stop a server, is now and then ended by that signal before it tells
  its code, and nearly always when another command follows it or starts it (`a && test.sh`). The check then
  did not pass, and the reason says so and names the way out: to stop only what it started. It is not
  run again, since such a signal may also tell of a failed test. It passes when it exits with 0 and leaves the worktree
  with no change git would commit, at the commit it started on, files git ignores aside; the pull request is then opened, or the fix pushed, at that commit
  only. Otherwise the step is left with the reason: how the check ended and the end of what it
  printed, its secrets masked. Closing the project ends a check under way, with what it started.
  The page's own Open PR and Push run no check: they are the engineer's word.

  The same command also runs once a writing pipeline completes with its work the engineer's to go
  on from: their own, or one Autopilot left to them for a decision or before its check (the
  owner's choice, 2026-12-23), since nobody reviews what its judge changed last. That run only
  tells. It works in a copy (`src/thread/scratch.rs`): a worktree beside the thread's, on no
  branch, at the commit the pipeline ended on, with the thread's build folders cloned into it, and
  no other file git ignores, nor a Python virtual environment, which would lead back to the
  thread's; a failure says what the copy lacks. It does not run while the disk is short ("Keeping
  the disk in bounds"). So what the check writes, or leaves as it is stopped, is never in the
  way of Open PR, Push, Apply, Discard or a follow-up, and none of those waits for it. It takes no
  thread lock, which would count as one of the repository's live runs. How it went is kept with
  the pipeline (`ownCheck`) with its commit, and said in the thread while that is at the commit.
  Ending the thread, a delete or Clear too, or closing the project stops it, with what it started,
  and an ending that is refused does not; a project left while
  it runs is kept open until it is done. The copy goes when the check is over. Its lock
  (`<common git dir>/postil/copies/<name>.lock`) is taken before it is made: one a crash left has a
  free lock, and goes as the repository opens.

  **Risky work asks first** (owner's choice, 2026-12-27). Work whose check passed is not sent when
  it changes a file a pull request's evaluation always has a person read (`sensitive_kind`: what
  CI runs, permissions and repository rules, files for secrets) or a submodule, since a push alone
  can start a changed workflow with the repository's secrets; nor when what it changes cannot be
  read. Every commit counts, as each is sent: a secret one adds and a later one deletes is in the
  history. Of a fix, only what the pull request does not have yet counts. That one step then ends
  as `asks` (`askedFirst` in the history), with an unread entry in the Activity bell and a desktop
  notification, and the engineer opens the pull request or pushes once they read it. Only that
  work waits: it holds no slot, and its repository's other issues, fixes and reviews go on. A
  review of the same pull request waits, as for any fix not pushed yet. Once the engineer opens,
  pushes, applies or discards the work the question is answered (`done`), and its entry is read.

  What came of the step is kept with the pipeline (`autopilotEnd`: under way, done, left or
  asking with the reason, or failed with the reason) and recorded in Autopilot's history (opened,
  pushed, skipped, asked, failed). A step left, asking or failed is shown with the pipeline's thread, with
  its reason, until the engineer has opened the pull request or pushed; a failure is also
  the thread's pull request error, as after a click. Nothing is tried a second time. An
  opening or a push under way keeps its project busy, as after a click, and so does a
  completed pipeline whose step is under way before its work starts. A pipeline found with
  its step under way and no live Postil behind it is marked failed wherever the file is
  read, saying Postil closed on it, and is the engineer's to look at; the Postil that loads
  it records that in the history, once, however many windows or starts tell it. In two
  windows the step is taken by the one that ran the pipeline. Turning Autopilot off means no
  further automated step (the owner's choice, issue #276): a pipeline it launched that is
  under way runs on through its stages to its end, as the engineer's own does, but its step
  is not taken, and is left, "Autopilot was turned off", for the engineer to open or push as
  for their own pipeline. The settings are read as the step would be taken: a step already
  under way as Autopilot is turned off goes on to its end. Pausing Autopilot or turning a rule off stops
  launches, not the step of a pipeline already launched. The sheet's Turn off says so in its
  hover text.
- **The limits.** At most `maxConcurrentPipelines` (1 to 4, 2 by default) pipelines run at once
  across every repository, one per repository. Every pipeline with an agent at work counts,
  the engineer's own included. One stopped at its Plan Gate does not: it can wait there for
  days with nothing running, and Autopilot's own planning rule would otherwise hold its
  repository, and a slot, against everything else Autopilot does. What a gate still holds:
  - **The next plan of its repository.** A launch that would itself stop at the Plan Gate
    (the planning rule's) waits while a plan of its repository waits there, queued as
    `deferredPlanGate` with "Deferred: the plan of #12 waits for your approval first",
    and launches once that gate is answered: plans waiting there do not pile up faster than
    they are read, however many urgent issues a repository has. The plan of an item closed
    since holds nothing: the Hub no longer lists it, so nobody would answer it. Reviews, CI fixes and
    labelled issues stop at no gate, and are not held by one.
  - **Its own item.** The plan owns its issue until it ends, so a launch for that very issue
    is refused, and recorded as `skippedActivePipeline`. It is not queued, and so not tried
    again: before, it waited behind the gate as any launch in that repository did.

  A plan the engineer approves starts building beside whatever Autopilot launched in its
  repository meanwhile, as that is the engineer's doing: the repository then has two running,
  and Autopilot launches no third there until both are done. Only the repository's own limit
  of live runs (`MAX_LIVE`, 3) can refuse the approval, and the plan is then put back at its
  gate to be approved again. A launch while one of its agents has used
  `quotaPauseThresholdPercent` (10 to 100, 80 by default) of its quota window waits too: by
  the last reading the page's polls left, which counts only when under 15 minutes old and
  only for windows that have not reset since, so a page hidden for hours neither holds
  Autopilot back nor lets it past a limit on old numbers. With no such reading (never read,
  a failed check such as an HTTP 429, or one too old) the launch waits as well, and the check
  asks for a fresh one. Either way the sheet says which agent's quota holds launches back and
  why, while Autopilot runs (`api/autopilot`'s `quotaHolds`, `autopilotQuotaHoldSays`): what
  its check said and when it is made again (`retryAt`), or how far past the limit it is. It is
  said there because a catch-up records no wait. A hold is said for a minute after the last
  launch it held back, and the next check that lets one through ends it (issue #346).
  The engineer may also limit how many pipelines Autopilot launches in a day
  (`dailyLaunchLimit`, 1 to 100, no limit by default; the owner's choice, 2026-12-23), over every
  repository and window. A day is the last 24 hours, so that no midnight lets twice the limit
  start at once, and what is counted is the history's launches, whatever became of them. Work the
  engineer starts, or a plan they approve, counts for nothing. Over the limit a launch is queued
  as `deferredDailyLimit`, a catch-up launches nothing and keeps what is left while the
  limit holds, and the sheet says when the next may start (`api/autopilot`'s `dailyHold`,
  `autopilotDailyHoldSays`).
  The quota is looked at again before each next stage of a pipeline Autopilot launched
  (`Runner::over_quota`, `Site::stage_over_quota`), as a launch's reading may be hours old by
  then: with no fresh one, one is asked for and waited for, 20 s at most. Past the limit the
  stage does not start, and the pipeline fails there saying whose quota it is; Retry, the
  engineer's word, starts it all the same. A quota still not known holds nothing back here, as
  work under way is not given up for a reading that failed.
  A launch while the worktrees' disk of its repository has less free than the 20 GB floor
  ("Keeping the disk in bounds") waits too (`Runner::short_of_disk`, issue #368): started, it
  would fail making its worktree in the same second, be recorded as started, and leave the
  queue for good, as each queued plan did, one after another. It is queued as `deferredDisk`
  ("Deferred: 5 GB is free on the worktrees' disk, under the 20 GB Postil keeps free"), a
  catch-up launches nothing then, and the sheet says why while Autopilot runs
  (`api/autopilot`'s `diskHold`, `autopilotDiskHoldSays`), said and ended as a quota hold is;
  "They start once there is room" only while a plan is queued. As a catch-up queues and
  records nothing, the sheet also lists what it would launch first in each repository the
  disk holds (`catchUpHeld`, `autopilotCatchUpHeldSays`): "Catching up on what was open when
  Autopilot was turned on waits for disk space, from api #21 · Fix the typo (Build labelled
  issues). Nothing is queued for it: it is tried again every 30 seconds while Autopilot
  runs." It is listed until a pass of the catch-up over that repository holds it no more,
  or the catch-up ends (issue #381). It lists the first plan held behind another at its gate
  as well (`behindPlanOf`), and does not give that one up after 15 minutes, as it does what
  waits for its checks or evaluation: a gate may wait for days.
  Meanwhile a thread of its own (one at a time) frees the idle threads' build folders and
  worktrees, this repository's then the other repositories' on the volume, as a run would
  before giving up, so that the queue's next retry may find room. It asks before each step,
  in this repository and the others, whether Autopilot was paused or turned off meanwhile
  (or the window closes), and then stops: off means no further automated step (issue #372).
  An issue's launch in a repository with no commit waits as `deferredFirstCommit`: an agent's
  branch starts from one, and Autopilot, with nobody to ask, never makes it. It starts once
  there is one. A catch-up lists what it holds for it (`needsCommit`), and does not give it up.
  A launch that waits for a
  slot says which limit holds it: "a pipeline already runs in this repository" or "N/M
  pipelines run, the most Autopilot runs at once over every repository"; it said "max 1 per
  repo" for both.
- **The queue.** A launch that waits is queued, at most 16 (a 17th drops the oldest, which the
  history records), and tried again on the scheduler's thread every 30 seconds while any wait.
  The plans are retried in place. Only one that launches, is passed over or is dropped leaves
  the queue, so the queue never reads empty during a retry. One that waits on keeps its place
  and the time it began to wait (`since`, which the sheet shows), and only its version
  (`queuedAt` in the state file) moves on. Every window retries the same queue, so a plan
  that is about to launch is taken out of the queue before its pipeline starts. A window that
  read the plan before another window took it finds it gone and launches nothing. Only a
  launch that was newly queued wakes the scheduler. A catch-up runs on the scheduler's own
  tick, and it used to wake the scheduler again for any plan already waiting, so the scheduler
  ran with no pause and pushed the plan's time into the future (issue #346).
  A queued launch's row in the sheet says what it waits for, from its newest entry in the
  history. The history under it leaves out what is no news any more: a wait or a dropped launch
  whose item went on, and the start of a pipeline whose end is said (`autopilotRows`).
  One item waits once per rule: a launch queued for a rule and item already waiting takes the
  older one's place in the queue, with the item as it is now. One is dropped once:
  - its repository is no longer monitored, or its item is gone (closed, merged) or carries a
    label from the ignore list;
  - its rule was turned off;
  - its item no longer calls for it: a review once the PR has a new commit (which plans its
    own) or is a draft again that Postil did not open, a CI fix once the commit changed or
    the checks pass, an issue's plan once the rule no longer picks the issue (its label or
    priority changed).

  A queued review whose commit's checks have failed since, with a fix coming, is not dropped
  but recorded as giving way to the fix (above).

  A change that only moves the item's revision (a comment, an unrelated label) drops nothing,
  as no new event would plan the work again. Autopilot can be paused from the Hub; the sync
  goes on. While it is paused, what a rule would launch is queued (chosen by the owner on
  2026-12-08), and the queue waits; once it is resumed, each is checked again as above and
  launched within the limits. Events that come while Autopilot is off are not acted on, then.
  Resuming wakes the scheduler, and the
  request that resumes never waits for a launch under way. Once the window closes, nothing
  more is launched, and a sync that ends then neither fetches CI logs nor notifies. Queued
  pending launches, bounded deduplication keys (up to 5,000), and per-item launch counts
  persist in `<config dir>/autopilot-state.json` so restarts and the 200-entry UI history cap
  never drop queued work or re-trigger already-launched items.

  The pause is saved there too (`paused`, issue #285; chosen by the owner on 2026-12-20), under
  the same lock, so it holds in every window and after a restart until someone presses Resume
  in any window: each check of it reads the file again when it changed, as the queue is, so a
  window launches nothing, from an event, the queue or a catch-up, while another paused it. A
  write of the queue keeps the pause the file holds; only a pause or a resume changes it. The
  file went to version 2 with it: a Postil of version 1, which refuses a field it does not
  know, leaves a file of 2 alone as newer (keeping no queue of its own and not knowing the
  pause) instead of setting it aside as unreadable and writing over it; a file of version 1
  reads as one not paused. Running alongside, or after, a newer Postil, an old one so launches
  while it is paused, and knows the launches already made only from the history (at least the
  last 150), not from the saved deduplication keys and counts.

  Turning Autopilot off ends a pause (`Site::end_pause_at_switch`, at a save or reset of the
  settings that turns it off, from the sheet or Settings), so turned on again it runs. Off
  already starts nothing and stops the steps a pause still takes, so a pause under it adds
  nothing; and the off sheet shows no pause and no Resume, so a pause kept through off would
  come back after Turn on as a hold nobody saw set, the opposite of what Turn on says. Turning
  it on ends one too (the sheet's Turn on, and a save or reset that turns it on), for a pause
  kept through an off no save of Postil's made: the settings file edited by hand, or Pause
  pressed in a window that had not yet seen it turned off. The queue is kept through it and
  launches once Autopilot is on again, as before. A save that leaves Autopilot on, or off,
  keeps the pause.
- **Catching up.** What came while Autopilot was off raised events nobody acted on. So when
  a save in this window turns Autopilot on, it considers the open issues and pull requests
  of each watched repository once, as they stand, as if each had just been opened (an
  issue's opening; a pull request's, and its failing checks when they settled failing at the
  commit it is at now); and when a rule is switched on while Autopilot is on, it does so for
  that rule alone (`Site::catch_up_autopilot`, on the Hub scheduler's tick, which the save
  wakes). The rules it takes are those on as the save that turns Autopilot on leaves them:
  the switches of the rules, and the label to build issues by, can be changed in Settings
  while Autopilot is off, when they start nothing, so the engineer chooses what the catch-up
  takes up before turning it on (issue #274); the Autopilot sheet, while off, says which
  rules turning it on would take up (`autopilotTurnOnSays`). A label to build issues by that
  is changed, not set, turns no rule on. A window
  that starts with Autopilot on does not catch up, nor does a repository added or selected
  again: what changed while the app was closed raises its events at the first sync, which
  diffs against the cache the last one wrote (trusted when written after the repository was
  added), and an item never seen before is diffed as opened. Each repository is taken only
  once a sync of it landed in this window, so what is considered is GitHub's as of then,
  not a cache from before the start. The rules and gates are those of events, but a
  catch-up queues nothing and records no wait: what finds no room (the repository has a
  pipeline running, the limit is reached, the quota is spent, Autopilot is paused) or waits
  (a review for its checks or a fix, an issue for its evaluation, a plan for a gate in its
  repository, the signed-in user) is left, and the repository taken again at the next tick
  (30 seconds at most), until each was taken in full; a repository with a pipeline running,
  or all of them while the limit is reached, is not read meanwhile. The waits for a pull
  request's checks (15 minutes) and for an issue's evaluation (10 minutes) run from the
  catch-up's start, as nothing of them is recorded; an issue's evaluation is asked for once
  per catch-up, and never pushes out of the urgent queue (8) one the engineer or an event
  asked for: while it is full, the issue waits to ask again. What still waits 15 minutes
  after the catch-up started (a fix of the checks, the signed-in user) is given up, but not a
  plan behind another at its gate.
  A plan that finds another window checking the repository's pipelines is left for the next
  tick too. The failed job's log of a CI fix is fetched only for a fix the catch-up takes
  up. A backlog longer than the queue so never pushes out a plan an event queued, which
  launches first, nor fills the history with deferrals. What is nothing new is passed over without an entry: a rule's skip (what the
  rules leave out is not news), what a rule already took up at the item's revision (an entry
  of any outcome, a kept launch, a queued plan), what a pipeline holds in this window or
  another, an issue built or planned already, with an open pull request (one Postil opened
  included), or with any pipeline that did not fail (the engineer's own, stopped, at a
  decision, completed without a pull request), a pull request reviewed at its commit, a CI
  fix already launched at the commit or one that may still push. Another window, which does
  not catch up, finds what this one launched in the shared history and pipelines, for an
  event of the same item. A catch-up never waits for Autopilot's lock, as it runs on the
  scheduler's thread: a launch under way leaves the repository for the next tick.
- **On the page.** The Hub's Autopilot button counts the pipelines running in this window (the
  engineer's own too, and none that waits at its Plan Gate, as the limit does) and the
  launches waiting. While any wait, Autopilot is
  not paused and the window is shown, the page looks again every 10 seconds (less often after
  failed reads, to 15), so one that starts shows without a reload.

  A background read that fails (the Hub, Autopilot, the projects, the open project's pipelines)
  leaves what was drawn, and a banner over the Hub names what could not be read again and why
  (`staleText`, `ui/hub-model.js`). It is read again by itself after 1 second, then less often, to
  15, with the Hub hidden too, and the banner goes once it is read.

  Autopilot's sheet lists the last
  12 things Autopilot did, each a row that opens its item: the item, then what the rule was
  for, in the words of its switch in Settings, and the server's reason, drawn as one line of
  Markdown (a failure's as plain text, being an error's own words); then the outcome in
  plain words ("Started", "Waiting for a free slot", "Skipped: label") and its age. An
  outcome or rule of a newer server that the page has no words for is said by its name,
  spaced out (`ui/autopilot-says.js`, `autopilotOutcome`). The launches that wait in the queue
  (`api/autopilot`'s `pending`, each with its item as it was queued, the rule, the plan's
  reason and when it was queued) are counted at the button's corner and in its label, paused
  or off too ("Autopilot: paused · 1 waiting", `autopilotDockLabel`), and listed over the
  history, each a row that opens its item and says what it waits for ("Waiting: paused"),
  under a line that says what becomes of them (`autopilotQueueSays`, issue #275): resumed,
  or once Autopilot is turned on again, they start within the limits, each checked first
  against its item as it then stands and dropped if it no longer applies; turned off, they
  are kept, not dropped, and wait until it is on again. Paused, the sheet says over them that the
  pause holds in every window and after a restart, until Resume (`autopilotPausedSays`); another
  window's pause shows here at the next load of the Hub (its window focused, at most every 30
  seconds, or a poll).
- **Where its pipelines run.** In the open project when the item is in it, else in a project
  kept in the background: opened without a window of its own, with no symbol index. **Starting
  work never moves the engineer** (owner decision of 2026-12-20, issue #301): a lane, a
  conflict resolution or a retry the engineer starts from the Hub for another repository's
  item is sent with `?repo=` and runs in that repository's background runner; the open
  project, the view and the scroll stay as they are, and a signal says it started ("Started
  Easy lane for api #5 in the background"; in the open project, the same words without the
  repository and where: "Started Easy lane for #5", #341) with Open, which switches there to
  watch it: the pipeline started, or the thread a conflict resolution asked (`startedWorkOf`).
  A pipeline of another repository that stopped or failed opens on the stage where it did,
  which says "Stopped in api" (or "Failed in api"), not that it runs there, with Retry as its
  main button and "Switch to api" beside it (issue #337); one whose thread has ended since
  offers a new lane in Triage instead. A review of another repository's pull request that is
  to submit says how many findings it holds, and its main button is "Switch to api", as it is
  submitted from there; a decision asked there says its question above the switch. A pipeline
  that failed or was stopped, of an item GitHub's list lacks, a closed one, shows until its thread
  is discarded or applied, or it is deleted. A Hard lane that ended while it planned says so on its
  Plan stage over a Planning Mode plan attached to the issue, which the Lane / Plan toggle
  still shows, until its thread ends (its plan discarded at the gate): the attached plan is
  then the stage again. A pull request's fix that stopped or failed there, a Hard fix while it
  planned too, says so on its Fix stage, and
  its Retry is the same `POST /api/lane/retry?repo=<path>`, as a fix is a lane pipeline of the
  pull request (issue #360). The stages after the one where it ended say nothing reached them
  ("Nothing built yet", "No pull request yet"; Build reads "Not reached: planning stopped")
  and lead back to that stage (to Triage once its thread has ended), never that a draft is
  ready or that it runs there; Open PR says
  "Ready for a pull request in api" only for a pipeline completed there (issue #359), over the
  title, the text and the changes the pull request would hold (`ui/hub-open-pr.js`, read with
  `GET /api/thread/pr/preview?id=…&repo=<path>`, which makes that repository's runner), and
  "Open PR in api" opens its draft there with `POST /api/thread/pr?repo=<path>`, with the
  text and at the commit that were shown and no other: work that went on since is refused, and
  read again. Its
  stage line says "Not reached: the lane failed" for one that ended before it (issue #376). The
  Triage stage's last-run row keeps its Retry too. The
  signal
  (`role="status"`) has Open and Dismiss in the tab order, stands 12 seconds, and does not go
  while the focus is in it. The
  lane shows on the Hub under Agents, under its repository's head, and what waits in it under
  You, as for Autopilot's. That runner's limits on agents and worktrees apply, and Autopilot
  counts the run among every live runner's. A plan of the Planning Mode already ran in its
  repository's runner without a switch, and a pull request is merged from its Merge stage in
  place (issue #311). A run of it is stopped in place too (issue #340): the item's Plan or
  Implement stage while its pipeline runs, a pull request's Fix stage, the dock that has
  "Open Run" on its Triage or Review and CI stage, and the sheet that answers what waits
  there, have Stop, which asks once more as Discard and Merge do (`confirmOf.runStop`) and
  sends `POST /api/run/cancel?repo=<path>`; "Stopping R9 in api" says it was asked. A
  pipeline another Postil process runs has no Stop here. What still opens the repository,
  and says so ("Switched to api to show R9", issue #364):
  following a run's stream and its thread's page (the diff, Open PR, Push, a `needsDecision`
  escalation's answer), which read the open project's runs and threads; and anything of a pipeline another Postil
  process runs, whose runner no route of this one can reach. A project
  the engineer switches away from during a run, choosing to keep it running, goes there too
  (`keepBackground` on `/api/open`), and opening it again takes it back, run and all. The
  background holds 8; past that, an idle one is closed to make room, and a busy one never is, as
  closing it would stop its runs: the background then holds more. A repository has one runner,
  whichever way it was opened (`Site::runner_for_repo` and an open are serialized).
- **What Autopilot did** is kept in `<config dir>/autopilot-history.json` (version 3; a file
  of an older version reads as no history and is replaced), newest first,
  at most 200 entries: each launch, skip, deferral, dropped plan or failure, with why. A
  deferral that repeats the one before it is not written again, so a queued plan retried every
  30 seconds does not push the rest out of the history. Two Postil processes write the one
  file: each write, under `autopilot-history.lock`, reads back what the other wrote, so neither
  drops the other's entries, and a launch either made counts for both. A write that cannot
  take the lock writes nothing: its entry is kept in memory, and written with the next that
  takes it. Notifications (off,
  high-signal only, or all) batch a sync's events into one macOS notification.
- **A run that waits for the engineer** (decided by the owner on 2026-12-20, issue #271). A
  permission request Postil does not answer itself, or a question, is told at once: an unread
  entry of the Activity feed (`agentWaits`, "An agent asks you: …", drawn red; an entry's
  words and its dot are red for what it says, never for its item: a P0 item does not colour
  them, decided by the owner on 2026-12-21, issue #364) for the issue or pull request of a pipeline whose thread the run is in, when the Hub
  shows it, and a macOS
  notification, which counts as urgent: sent at high signal too, only Off silences it. A run
  of no such item (one the engineer started from notes, a pipeline of a repository the Hub
  does not watch) is told by the notification alone. A pipeline's stage whose request is still
  open after `ANSWER_WAIT` (30 minutes, `src/run/pipeline.rs`) is stopped: the pipeline fails,
  the stage saying "needs you: nobody answered its agent's question “…” within 30 min, so
  the stage was stopped and the request cancelled. Retry runs it again", and its run is
  stopped as a Stop does, its open requests answered "cancelled". The Hub's summary of a
  pipeline carries each stage's `error`, so another repository's item, where Next leads first,
  shows its first line under "Failed in api" (issue #380). The run reads Stopped, not Done: a
  turn asked to stop is logged as cancelled even when its agent ends it as done. An agent
  still there `FORCE_AFTER` (3 s) later is killed, as a second Stop does. So it holds neither an
  Autopilot slot nor a place among its repository's agents, and Retry runs the stage again.
  The Activity feed and a notification say so (`agentStopped`). Only a pipeline's running
  stage is stopped, whoever started the pipeline, as nobody may be watching one: a run of the
  engineer's own, and their own turn in a pipeline's thread, wait for their answer for as long
  as it takes, as they started it and watch it. A request answered or withdrawn, or closed as
  its turn ends, its run is stopped or its project closes (the app quitting included), waits
  for nobody any more (issue #286): its `agentWaits` entry is marked read and stays in the
  feed, and its stage's timer, a thread that waits on a channel the request's closing drops,
  ends then rather than once the 30 minutes are over. Which entry is a request's is kept in
  memory only (`HubManager::raise_for_engineer`), as a run's requests close with the process
  that runs it. Another window keeps its own events in memory and does not show this one's
  until it starts again, when a read mark saved here holds (a save merges read marks). The events feed is version 2 from then on, and
  version 3 once Postil raises an entry for a call an agent ran without asking (`agentUnasked`,
  issue #316), and version 4 with a review asked of the engineer (`prReviewAsked`), and version 5 with comments (`prCommented`): an older
  Postil cannot read an event kind it does not know, and would set the
  whole file aside. A file of version 1 to 4 reads as it is, and an older Postil leaves a file
  of a newer version alone, showing an empty Activity feed and saving none over it.
- **A stage's time, and what the engineer is told.** A pipeline's stage is stopped once nothing
  was heard from its agent for 30 minutes, or once it ran for 3 hours (`StageLimits`,
  `src/run/stage_limits.rs`), whoever started the pipeline: it fails saying which, its run is
  stopped as for an unanswered request, and Retry runs it again. The time its agent waits for
  the engineer's answer counts for neither, as that wait has its own limit, nor does the time
  the computer sleeps. A run of the engineer's own has no limit. The limits are the same in every
  repository, and no setting. The Activity feed and a notification tell the engineer when a
  stage fails (`agentStopped`, "A pipeline failed at …"), and when a plan waits at its gate or a
  pipeline needs a decision (`agentWaits`), under the rules of a request above; the entry of the
  last two is marked read once the pipeline waits no more, also when Postil started again since
  (`HubManager::close_pipeline_waits`). A Stop, which is the engineer's own,
  tells nothing. They use the kinds of event there were, so an older Postil reads the feed.
- **The Plan Judge's verdict.** It reads `approve` or `revise`, and anything else fails the
  stage. Its `must` and `should` proposals are ticked by default and go to Implement; a
  pipeline with no gate goes on to Implement whatever the verdict, carrying them. The plan and
  the proposals are quoted in later prompts in a fence they cannot close, as the issue's body
  is, and the item's title, labels and branches are put on one line each; a list or text the
  agent writes as `null` reads as empty.
- **A plan sent back.** Revise starts a fresh planner, so the pipeline keeps the plan and the
  judge's critique it takes off the gate (`revisedPlan`) until a plan is approved: the planner
  reads both, quoted as the plan is elsewhere, before the engineer's feedback, on the revise
  and on a retry of its stage. A pipeline stopped or discarded at its gate lets them go.
- **A plan changed by hand** (owner decision, 2026-12-31). "Edit the plan" opens the form of
  Planning Mode (`ui/plan-editor.js`) on a lane's plan while it waits at its gate, there or in
  the sheet over the Hub, and once the lane failed or was stopped before its build began
  (`Runner::edit_pipeline_plan`). Saving starts nothing. Once an implementer started on the plan
  it is no longer changed: the work was made from it. The page sends the plan the edit began
  from, and one that changed since is refused rather than written over. `planEdited` says that
  the judge's verdict is of the plan as it was before, which a planner asked to plan again is
  told too, and `planByEngineer` that the plan is the engineer's word where no gate asked for it.
  A line nobody touched keeps the planner's words, and a newer plan is not written over, in
  Planning Mode too (`was` of `PUT /api/plans/update`). What was typed and not saved outlives the
  sheet's close, and holds a quit.
- **A judge that failed can be skipped** (the same decision). A lane that ended at its Plan
  Judge offers "Skip the judge" beside Retry (`Runner::skip_plan_judge`): the plan then waits at
  the Plan Gate, also in a lane that was to pass none, so that no plan is built that neither a
  judge nor the engineer read. The judge's run stays among the earlier tries, and the stages left
  go to agents that are turned on, as a retry's do.
- **An issue that changed under its work says so** (`issueNoticeOf`, ui/hub-stages.js). A row over
  each stage of its page but Triage says that its title or description was edited, or the issue
  closed, on GitHub after the work began, and leads to its words as they are now. The pipeline
  keeps what the issue said then (`issueWords`), which a plan's words, given to its agents in
  their place, are not; a task ticked off is no edit. Of the open project only,
  as another repository's summary has no words.
- **A pipeline's gate and its stops.** Approve, Revise and Retry start the next stage only
  while the pipeline is still running at that stage: one stopped or discarded meanwhile stays
  so, and a launch that fails puts the pipeline back only if nothing else changed it. Retry is
  refused while another pipeline for the same issue or pull request is active, as a start is,
  in this window or in the pipelines file (one another window started); two windows starting
  one in the same instant can still both pass. A Retry starts only agents that are turned on
  (`PipelineRun::restaff`): a stage still to run whose agent was turned off since goes to the
  one a new start of the lane takes for it, chosen beside those that stay so that no agent
  checks its own work while another is on, and one whose agent is on starts with the command
  the settings have now. A review posted before its Retry counts as not posted, as what it finds
  then is new; what it had found is `settled`, left out of the next post unless ticked again. A
  review that is being posted is not retried. Approve, Revise, Retry and Discard first read
  the pipeline's copy in the file when this window does not own it and another changed it
  since: a gate another window approved and finished is not approved again here, nor written
  back over the file. A stage that fails says why in the run's own words when it has them:
  what Postil put back after a read-only stage edited files, or the agent's error.
  Discard stops the pipeline and discards its thread; a stage run under way is asked to stop
  first, ended if it has not after 3 seconds, and the thread discarded once it has. A gate in
  a repository this window holds no project for is only stopped in its file; its thread is
  discarded from that project. A pipeline whose thread ended so, or was discarded or applied
  since, has no worktree for a stage to run in: its Retry is refused, saying to start a new
  lane, and not offered: its card says Discarded, and its dock's Start a new lane shows the
  item's Triage, where the lane picker is. An issue whose lane was discarded without a pull
  request of its own (at its Plan Gate, or after a Stop while it built, or once it finished)
  reads on the Hub as one not started: its Triage stage and the lane picker lead, its row
  waits at Triage, the stage it was discarded at says so ("Build discarded (Middle lane,
  R7)"), and its last-run row says the lane was discarded. Its pipeline's card says Discarded
  with Start a new lane in its dock, finished or not. A lane whose thread opened a pull
  request keeps its stages, even once a merge from the page discarded its thread (#256,
  #269). The pipeline stays Stopped; the thread's state tells it apart
  (`threadState` on the Hub), so one discarded before this reads the same. Stopping a run of the
  pipeline's thread stops the pipeline, but not one waiting at its gate: the run stopped then is
  a follow-up the engineer asked. A pull request's review is of its head as fetched
  (`pull/<n>/head`) next to its diff, so the code reviewed and the lines commented on are of one
  commit; the Hub's last-synced head serves only when the fetch fails. When `gh` gives the pull
  request's head, the review is of that
  head, once the fetch brought it in or the repository had it already, and is refused when
  the repository does not have it: the default remote may be another repository (a fork)
  with a pull request of the same number, so what it gave is not taken in its place. A CI
  failure read at an older head than a run starts from is not told to its agent. A pull
  request review is submitted only for the pipeline that reviewed that pull request, against
  the commit it reviewed. The page's diff, where the engineer adds comments of their own, is
  that review's too, though the pull request was pushed to since (it says so then), so their
  comments and the review's are on the lines of one commit; a review recorded without its diff
  shows the pull request's diff as it is now. A prompt gives 48 KB of a diff at most
  (`src/lane/diff.rs`). Past that it names the files cut or left out, a hundred in 8 KB at most and
  the others counted, to be read in the worktree, and a reviewer is asked to say which it did not
  read (no judge is, whose reply is read line by line); the pipeline
  keeps them (`diffLeftOut`), and the review says on the page that it is partial, and of which
  files. Each review's diff is kept apart in the page, as two
  reviews of one pull request may have read different diffs. A comment of theirs is saved
  (`pr-reviews/PR<n>.json`, version 2; a file of an older version reads as no drafts, and a
  newer Postil's file is neither read nor written over) with the commit of the diff it was written
  on, and one written on another commit than the review's, such as for an earlier review of
  the same pull request, goes in the review's body, as that line may hold other code now. Its inline
  comments go where the diff holds their lines, the rest into its body, under "Line comments",
  each naming its file and line (and the commit, when not the review's); a comment its body
  has no room for is counted there, and a saved one stays a draft; one GitHub refuses
  (422) is posted as a body alone, on the head as it is then, each comment naming its commit.
  The body stays under GitHub's limit (60,000 characters of
  its 65,536): a summary too long is cut, and the findings that do not fit are left out whole
  and counted. A review with no words of its own is sent with a line saying what it did
  ("Reviewed via Postil."), inline comments or not, as GitHub requires a body of a comment or
  a request for changes. In the review's page each finding, and each comment written there, stands
  under its line in the diff (owner, 2026-12-26; `placeCards`, ui/pr-review-diff.js), and the
  findings are listed before the diff, a line each that goes there. One whose line the diff does
  not hold, or does not show yet (files are drawn whole for them up to 2,000 lines together), or
  that was written on another commit, shows whole before the diff, as all do while the diff is closed: nothing is posted
  that is not seen. A comment GitHub has on code changed since keeps the line it was
  made on, marked outdated in the page and in what an agent is asked to address; one on a
  line the change removes is marked as on the file before it. A post that times out (45 s)
  may have landed: the pull request's reviews are read before each post, and 3 seconds after one that timed out; a new
  review by the signed-in user, with the same verdict and body, counts as posted, so a retry
  does not post it twice. Reviews that cannot be read leave the timeout to the engineer. One
  window posts one review of a pull request at a time: a second, from another dialog, is
  refused (409) until the first ends. A review posted whose pipeline could not be saved as
  having sent it says so in its outcome (`notRecorded`, "do not send it again"), as it would
  be offered again after a restart; the page keeps Post off for it, and still keeps as drafts
  the comments the body had no room for. A pull request named by URL, to merge, mark ready, or read the state or checks of,
  must be one of the repository's own: `gh` follows a URL to whatever repository it names. One
  that names the repository by an old name counts, when GitHub follows that name here (a
  rename or a transfer). A merge that cleans up the thread is refused while the thread has commits its
  pull request does not, which the cleanup would delete: Push Updates first. A thread's merge
  is of the head Postil last pushed (`gh pr merge --match-head-commit`): commits someone else
  pushed since are not merged unseen, and `gh` says the head moved.
- **Where pipelines are kept** is `<git dir>/postil/pipelines.json`, a pull request's diff
  beside it in `pipelines/<id>.diff`. Every active pipeline is kept, each pull request's newest
  review not yet posted (its findings would go unread), and the newest 200 others that
  finished; older ones are dropped, from memory too, with their diffs as the file is saved
  (their run logs, which name no notes, go at the next sweep of logs without notes, as a note
  is deleted, and with the first its thread, as any run's: its worktree is freed and its branch
  deleted unless it holds work Postil did not commit, as `thread::forget` keeps, or work not
  applied or pushed, which keeps the thread: section "Runs"). While the file is there and
  cannot be read, or a newer Postil wrote it, which runs are a pipeline's is not known, so
  every log that names no note is kept, as an analysis's is while the diagrams cannot be read.
  A save that fails (the disk is full, or the file is a newer Postil's, which is never
  replaced) is said with why, once in any view and in the Hub's banner until one succeeds
  (`Runner::pipelines_not_saved`): until then the changes are only in memory. Two Postil processes on one repository share the file: a
  save, under its lock, keeps the pipelines the other process started, and its copy of those it
  runs. Of a pipeline both hold, this process's copy wins if it owns the pipeline, or if the
  file's copy is as this process last read or wrote it and the file's owner has quit (a
  pipeline stopped here stays stopped); otherwise the file's copy wins, so a stale copy yields
  to one another window moved on since (finished, retried, its review sent). A pipeline a
  save drops (one whose start failed) is not put back; one it does not hold is kept, whether
  another process or another runner of this one started it. Every runner of one process shares
  one owner lock (`owners/<pid>.lock`), held while any of them lives and taken only once its
  path still names the file locked (a window that finds a lock file free removes it). A start
  whose claim finds the lock held all the while it asks is refused (409) rather than run with a
  pid other windows would read as gone, and the claim is tried again on the next start;
  Autopilot queues such a launch as it does one past its limits. A lock that cannot be opened
  (too many files open, a full disk) refuses the start too. Where the file system locks no
  files, the start goes on without it, as no window there can tell another's pipelines apart
  anyway. A gate, retry, discard or review submission on a pipeline the other live process runs
  is refused (409) and named as that window's to act on: done here, that process's next save
  would undo it.
- **Shutting down** stops the scheduler and every project's runner, and waits for no launch
  under way (it may be fetching a pull request over a slow network): once the window is
  closing no project is opened for one, and a closed runner starts nothing, so no pipeline
  starts. Pipelines another Postil process runs
  are left to it.

### Settings

`~/.config/postil/settings.json` (`src/settings.rs`), edited in the settings dialog: the Settings
button in the top bar, `Cmd-,`, or Postil > Settings. The dialog has five pages, each an icon in its header
(Look, Agents, Models, Autopilot, Team memory), and shows one at a time. Every change saves at
once. The
settings are the theme (system, light, dark), the code font size (11 to 20 px; the line
height keeps the 22:13 proportion), the tab width (2, 4, 8), whether a start without a folder
reopens the last project, the agents above, and whether agents get team memory
(`agentMemory`, docs/review-assist.md, "Milestone 9: team memory").

The file is format version 9: `agent` is a slot, `{"name": "Claude", "model": "opus"}` (`model`
`null` for the agent's default), `analyzer` a slot or `null` (analyses then go to `agent`, on
its model), `planner` a slot or `null` (plans then go to the agent a Hard lane plans with),
`planJudge` the same for who judges them (then another agent than the planner, if there is one),
`reviewers` a list of slots, `agentMemory` a boolean, off by default, the capability
tiers, the word of each job (`effort`, section "Effort per job"), the lane and Hub settings, and the proactive Hub and Autopilot settings,
`autopilot`. Each slot names an enabled agent, so an agent in use cannot be turned
off or removed. A file of version 6, from before `effort`, 7, from before `planner`, or 8, from
before `planJudge`, is read with their defaults and written as version 9 by the next save
(decided by the owner on 2026-12-23, for `effort`). A file of any other version, older or newer,
is not read and not written over:
the defaults are in effect and saving is off until Reset. A model id is 1 to 200 characters with no space at either end and no control
character; whether the agent offers it is checked when a run starts (section "Runs").

The theme is set on the window, and WebKit answers the page's `prefers-color-scheme` from the
window, so `app.css` keeps its two palettes and nothing else. The file is the engineer's own:
one that cannot be read, does not parse, breaks a rule, or comes from a newer Postil leaves the
defaults in effect and is never written over until the engineer chooses Reset in the dialog.
Every reply carries the file's revision (a hash of its text), and a save names the revision
it started from; a file changed since (another window, a hand edit) refuses the save, and the
dialog shows the file as it now is. Without that, saving the whole settings would drop the
other change. The check and the write are not one step: saves in one Postil take turns, but
two Postil processes saving in the same instant can both pass the check, and the later wins.
Reset names no revision: it writes the defaults over whatever the file holds, which is what
it is for.

When `~/.config/postil/settings.json` does not exist yet (first launch, outside `--bench`),
a modal startup wizard (`ui/wizard.js`, `ui/wizard-dialog.js`) opens over the window and walks
through installed agents, the default agent and optional reviewers with their models,
appearance (with a live code preview) and startup behavior, and a readiness summary (`git`,
`npx`, `gh`). Its four steps are dots in the sheet's foot (section "Look and feel"). Completing or
skipping the wizard writes `settings.json` in one save (Skip writes the defaults with the
installed built-in agents turned on, and team memory when hippius-mem is ready; it waits,
disabled, until the scan has found the agents, as before that it would turn none on);
closing it mid-way reverts any preview without writing the file. The wizard's save names a revision like the dialog's, and when the file changes under it
(another window, the settings dialog) its draft starts over from the file as it now is. The wizard can be run again any time from Postil > Setup Wizard… or
from Settings.

### Usage

The Usage view — the quota rings in the top bar (`ui/usage-bar.js`),
the mini quota bars inside the agent picker, and the full Usage dialog (a click on the rings,
View > Usage, `Shift-Cmd-U`) — shows, per agent, the provider account's live quota and
combined Postil + local CLI session activity. The strip shows a ring per
agent with what is left of its tightest window, the picker a bar; a click on the rings
opens the dialog, which has a ring per agent, and every window of the one clicked.
`GET /api/usage?scope=project|all&range=24h|7d|30d|all` answers it, and
`POST /api/usage/refresh` probes quotas and rescans changed transcripts (a refresh while a
scan runs has that scan go again when it ends). The ranges roll back from now: the process has
no time zone, so a calendar day is not offered. A range holds the runs and sessions that
started in it, each whole: a CLI session begun 25 hours ago is not in the 24h view, however
much of it ran since.

Postil's own usage lives in `~/.config/postil/usage.jsonl` (`src/usage/ledger.rs`): one JSON
line per finished run, appended under `usage.lock`, with the agent, the model, the outcome,
the token counts, the context fill and the cost the agent reported. Alongside it,
`src/usage/scanner.rs` scans local CLI session transcripts read-only (`~/.claude/projects`,
`~/.codex/sessions`, `~/.grok/sessions`, `~/.gemini/antigravity-cli/brain`) on a background
thread with an in-memory `(modified, len)` stamp cache (a Grok session's on its `summary.json`
and `signals.json` too, which change apart from its usage; a transcript whose read failed
partway, or a session file that is there but could not be read, is counted but not cached),
skipping sessions started inside
`~/.postil` so Postil runs are never counted twice. A Claude, Codex or Antigravity transcript of
1 MiB or more keeps
the state of its read at the end of its last whole line, with its device and inode, and a
later scan reads on from there when it has grown (a session's transcript is only appended
to); one replaced or cut shorter is read again whole. A line of 2 MiB or more (a tool call
writing a large file) is not held: it is read as it streams for its kind, time, folder,
request, model, usage and the kinds of its content's blocks. A Claude session's subagents
(`<session>/subagents/*.jsonl`) count as more of that session, unless the session was read
from its `cost-state` line, whose totals already hold them (with or without a cost): their
tokens and tool calls add to its agent's and its model's totals, and a model row counts the
session once however many of its subagents ran on that model. A
parser that panics ends the scan, and the next query starts another. It is separate from the
run logs, so deleting notes keeps the history, and it spans projects. Each line carries
`version` 1; a reader skips lines of another version and lines that do not parse, and an
append after a torn last line starts on a new line, so a crash loses at most that line. The
file is not synced and never compacted. When an agent reports a per-turn cost on its prompt
reply (Grok's `_meta.usage.costUsdTicks`), that cost is recorded as-is; ACP's `usage_update`
cost is cumulative for the session, so a follow-up on a kept agent records its cost less what
the session had cost before it, and a meter that went down records no cost. Runs before this
format, and runs whose log is reopened from disk, are not in the ledger.

The account quotas (`src/usage/quota.rs`) are cached for 5 min after a reading and 60 s after an
error (longer after HTTP 429, backing off to 15 min), so window focus events and menu opens do
not spam provider endpoints. Codex is asked through `codex app-server`, Antigravity through
`agy -p /usage --output-format json --print-timeout 12s`, and Grok through `grok agent stdio`
(`_x.ai/billing`, sent only after `initialize` has answered: Grok loads its sign-in while it
answers, and fails an earlier billing request with "no auth context"). Claude is asked over
HTTPS with the agent's own sign-in: its token from the macOS Keychain item Claude Code writes,
or `~/.claude/.credentials.json`. The token goes to `/usr/bin/curl` on stdin (`--config -`, with
`--disable` so no `~/.curlrc` applies), never in its arguments; it is never logged or sent to
the page. Postil treats Claude Code's credentials strictly read-only: it never refreshes OAuth
tokens or writes back to macOS Keychain or `~/.claude/.credentials.json`, so it cannot race
with Claude Code's own token rotation or sign Claude Code out. When a stored access token is
already past expiry, or the usage call returns HTTP 401 on one that is not (after the stored
credentials were read once more, in case the token changed meanwhile), Postil asks Claude Code
itself (`src/usage/quota/claude_code.rs`): `claude -p /usage --safe-mode`, which renews its sign-in
as it needs to, starts no turn and costs nothing. Offline, that command prints the numbers it
saved without saying so, so its debug log is read as well: only an answer it says came from the
endpoint, or from a snapshot whose age it gives, counts, as of that time. A Claude Code older than
the first one this was checked with (2.1.358) is not asked, as a command it does not know is a
prompt the engineer pays for; nor is one again that took it for a prompt. It has a minute, not the
other probes' 15 s, as one killed while it renews its sign-in could be left signed out. When Claude Code gives no reading either, the card says why, and
Autopilot's quota gate stays fail-closed. HTTP
429 responses back off per token fingerprint so multiple windows or retries do not hammer the
endpoint. The endpoint (Anthropic's
`api/oauth/usage`) is the one Claude Code calls and is not documented, so Anthropic may change
it; a probe that fails shows why and leaves the rest of the dialog working. A probe that fails
(a Keychain that is locked or was denied, a call that went unanswered or answered an error) keeps
the last reading and is tried again after the error's 60 s, or the provider's cooldown when longer.
The report says when (`retryAt`), and the page asks again then, so the next check is made on
time and shown, with no other ask needed (issue #346). Until then an agent whose quota is not
known keeps its ring in the top bar, dashed and muted, instead of leaving the bar.
A check only the engineer can mend (`needsAction`: signed out, a sign-in the provider refuses, a
Grok CLI too old to tell) marks an enabled agent there: its ring whole and amber with a "!", its
title saying what to do, and a click on it opens Usage at that agent. It is checked again as a
failed one is, each 60 s, so the mark goes by itself after a sign-in. Claude Code itself
says whether it is signed out (`claude auth status --json`), asked when it gives no reading or no
sign-in is stored: offline is not a sign-out, and neither is an API key's helper or Bedrock.
The last reading of each agent is also kept in `~/.config/postil/quota.json`, so a check that
fails after a restart still has one to show, less the windows that have reset; its card says when it
was read ("as of 18:20"). Autopilot never acts on such a reading, as it may be of another account. Only an answer that says there is no
quota to read (signed out, API-key mode, a CLI too old to tell) drops it. An error tells which
by what it says: Grok's billing error drops the reading only when it speaks of credentials or
signing in, and Codex is signed out when its account read names no account. Other agents show no
quota.

## Dependencies

Measured on 2026-11-22 with `cargo tree --target aarch64-apple-darwin -e normal,build`, counting
unique crates. Versions are the current stable releases on crates.io that day.

### Window, drawing, text

| Stack | Crates | Notes |
|---|---|---|
| winit 0.30.13 + softbuffer + tiny-skia + cosmic-text (CPU) | 84 | Fewest crates. Repaints a Retina window on one core: smooth scrolling is unproven. |
| eframe/egui 0.37.0, default features off, `glow` | 108 | OpenGL, which macOS deprecated. Not chosen. |
| winit 0.30.13 + wgpu 30.0.2 + glyphon 0.12.0 (own thin layer) | 112 | 114 with a clipboard crate. We write and maintain every widget. |
| eframe/egui 0.37.0, default features off, `wgpu` | 129 | The all-Rust fallback. Text field, IME, layout, and scrolling are upstream's to maintain. |
| **wry 0.57.3 + tao 0.37.3 (system webview, no Tauri)** | **77** | **Chosen.** UI in HTML, CSS, and JavaScript, so not all Rust. Looks and text input come from the webview. |
| iced 0.14.0 | 151 | Last release 2025-12-07. |
| Tauri 2.12.7 | 207 to 211 | The same webview plus bundling, plugins, and a permission system. |
| eframe/egui 0.37.0, default features | 177 | The defaults add accessibility, clipboard, system fonts, X11, and Wayland. |
| gpui-ce 0.3.0 (community fork) | 294 | What Herdr's look is built on, in fork form. |
| gpui 0.2.2 (official crate) | 449 | Stale on crates.io since 2025-10; Herdr vendors and patches seven copies of its fork. |

The choice is wry, decided 2026-11-22. It is the smallest tree measured, and it removes the two
largest risks of the native options: the look (the mockups are already HTML and CSS) and the
text field (cursor, selection, IME, and accessibility come from WebKit). Tauri was rejected
because it adds about 130 crates for bundling, plugins, an updater, and a permission system this
app does not use.

The downside accepted: the UI layer is JavaScript, and a webview uses more memory and starts
slower than a native window. Milestone 0 measures both. If they fail the targets, the fallback
is trimmed egui; restyled egui apps such as `maziluiosif/oxi` and the Rerun Viewer show it can
reach a comparable look, with motion unverified.

### ACP

| Approach | Crates | Notes |
|---|---|---|
| **serde + serde_json, hand-written types** | **11** | **Recommended.** About twelve message types; unknown fields ignored. |
| agent-client-protocol-schema 1.21.2 | 41 | Upstream wire types. Twenty-one minor releases so far: frequent churn. |
| agent-client-protocol 5.5.1 (SDK) | 79 | Full client and agent SDK, futures-based. |

The app uses a small, stable part of version 1. Hand-written types cost roughly 250 lines and
keep the reader thread synchronous. The upstream schema is the reference, and the end-to-end
tests run against real agents' message shapes through a fake agent.

### Syntax colors

| Approach | Crates | Notes |
|---|---|---|
| **tree-sitter 0.27.2 + tree-sitter-highlight** | **26** | **Recommended.** Plus one grammar crate per language (C code, built with `cc`). |
| syntect 5.3.0 | 45 | Regex grammars; slower to load. |

Languages built in: Rust, JavaScript, TypeScript and TSX, Python, Go, JSON, TOML (and the lock
files in it), Bash, and YAML, which `src/highlight/yaml.rs` reads a line at a time: the scanner of
`tree-sitter-yaml` 0.7.2 aborts the process on 254 nested blocks, which a pull request may hold.
Other
files show as plain text. Markdown is not included yet: its grammar is two grammars joined by
injections, which the highlighter does not run. Each grammar is compiled on first use, so launch
pays for none of them. The first eight grammars took the release binary from 3.6 MB to 9.1 MB.

Jump to definition adds `tree-sitter-tags` 0.27.2, the highlighter's release line, which runs
the `tags.scm` that the Rust, JavaScript, TypeScript, Python and Go grammar crates already
ship. It adds one crate, 115 to 116 (its other dependencies, `tree-sitter`, `regex`, `memchr`,
`streaming-iterator` and `thiserror`, are in the tree already), MIT-licensed, and `cargo deny
check` passes with no new exception. The stripped release binary grew from 11,089,152 to
11,207,920 bytes (0.12 MB). Measured 2026-11-26. Writing the definition patterns by hand over
`tree-sitter` was the alternative: the same queries, maintained here instead of upstream.

### The map's layout

`@dagrejs/dagre` 3.1.3 (MIT, published 2026-10-24: the newest release at least two weeks old;
3.1.4 is from 2026-11-24), `dist/dagre.min.js` from
https://registry.npmjs.org/@dagrejs/dagre/-/dagre-3.1.3.tgz, vendored byte for byte as
`ui/vendor/dagre.min.js`: 49,326 bytes, sha256
`54a503e346f93ca0bb10abe7999587e037262935687aca45eb4e4b0f64bbb578`, recorded with its license in
`ui/vendor/dagre.LICENSE` and checked by `every_vendor_file_is_served`. No crate is added; the
binary grows by the file's bytes, which `include_bytes!` keeps as they are. It is an IIFE that
defines `window.dagre` with graphlib bundled, loaded when the map first opens or a Markdown
flowchart is first drawn (`ui/dagre.js`, `loadDagre`), whichever comes first. Spike S4
(2026-11-26) laid out 200 nodes (160 by 48 px) and 260 edges, left to right and compound, in
Playwright's WebKit under a load average of 13 in 35 to 52 ms (median 41), the first layout in
a page in 63 to 77 ms. `--bench` lays out 200 nodes in boundaries of ten with 260 edges,
reports the time, and exits with an error when it is over its budget of 150 ms.

dagre 3.1.3 throws ("Not possible to find intersection inside of the rectangle") on some
compound graphs with an edge between cards in two boundaries, after about 290 ms of work on the
bench's diagram. So `layoutDiagram` (`ui/diagram-layout.js`) never gives dagre a compound graph: it
lays out bottom-up, one plain graph per boundary and one, top to bottom, at the top level. A
diagram of up to 80 nodes with boundaries is laid out twice, their cards one under another and
side by side, and the one that its pane shows larger is kept, chosen for a window from 640 px
and for the pane beside the code below that (2026-12-28: Postil's own map of 18
nodes, 61% of its size before, is shown at 97%); more nodes would not fit the budget twice. A
flow that is one chain of steps winds in rows from 800 px. An
edge across boundaries is a curve between the facing sides of its two boxes, and is given to the graph of
the boundaries' common parent as a stand-in edge between the boundaries (or outside nodes)
holding its ends, so dagre still ranks them by it. Each boundary keeps room above its cards
for its label. On the bench's diagram, in Node 22 on the development Mac, a layout takes 37 ms
the first time and 23 to 28 ms after (2026-11-26).

### Expected total

An estimate, not a measurement: about 150 crates for the whole app (the three recommended rows
share some crates, and eight grammar crates are added). A GPUI app starts at 294 to 449 before
any application code.

## Performance targets

These are targets, not measurements. The spike measures them on the development machine; a target
that fails changes the plan, not the number.

| Measure | Target |
|---|---|
| Launch to first painted frame | under 100 ms |
| Open a 10,000-line file to first paint (colors may arrive later) | under 16 ms |
| CPU time per frame while scrolling | under 4 ms |
| CPU when idle | 0%: no frames drawn |
| Memory with one repository open | under 80 MB |
| Stripped release binary | under 10 MB |

### Milestone 0 measurements

Measured 2026-11-22 on the development Mac with `postil <repo> --bench src/big.rs`, a release
build, warm runs (the first run after a build is slower). The file is 10,007 lines of Rust. The
egui column is a probe, not the app: an empty trimmed-egui window (eframe 0.37.0, `wgpu`) that
draws 60 lines of text, with no repository, no highlighting, and no file. It is a floor for egui.

| Measure | wry app | egui probe | Target |
|---|---|---|---|
| Launch to painted file, warm | about 500 ms (445 ms with a one-line file) | about 200 ms | missed by both |
| Launch, first run after a build | 710 ms | 543 ms | |
| Scroll, 300 frames of 120 px | 17 ms median, 21 ms worst, 0 slow frames (60 fps) | not measured | |
| Open the 10,007-line file | about 120 ms, two frames of waiting included | not measured | missed |
| Memory, 10,007-line file open | about 255 MB: 115 MB app, 140 MB WebKit helpers | not measured | missed |
| Memory, one-line file open | about 173 MB: 97 MB app, 76 MB WebKit helpers | 108 MB | missed by both |
| Stripped release binary | 3.6 MB with one grammar, 9.1 MB with eight | 7.5 MB | met |

Where the 500 ms goes: 35 ms opening the repository and compiling the highlight queries, 95 ms
creating the application and window, 90 ms creating the webview, 85 ms for WebKit to start its
page process, 85 ms from the page arriving to its script running, and the rest listing files,
highlighting, and drawing. About 270 ms is the webview's own start, outside our code. Serving
the page as one response with its data embedded was tried and changed nothing.

The 100 ms launch and 80 MB memory targets were set before any measurement and neither stack
meets them. Milestone 0's gate (launch over about 300 ms) is failed by wry on the numbers: it
costs about 300 ms of launch and 65 MB or more of memory over the egui floor, and buys the look,
the text field, and the smaller dependency tree. The owner ran the app on 2026-11-22 with these
numbers in hand and chose to continue on wry ("looks good for starters"). The 300 ms gate is
retired; the measured numbers above are the baseline to not regress.

## Milestones

0. **Spike (the gate).** Mockup 1 as a real window on wry: the file list, a 10,000-line file with
   colors in a virtual list, and the note composer. A bench mode measures launch time, memory,
   and scroll frame time. If launch is over about 300 ms or scrolling drops frames, switch the UI
   to trimmed egui and keep everything below unchanged: `app.rs`, `notes.rs`, `repo.rs`, and
   `acp/` do not depend on the UI layer.
1. **Read.** Open a repository, file tree, fuzzy finder, highlighting, both themes. Built: the
   finder is the sidebar's filter box (`Cmd-P` focuses it, arrows move, Enter opens). The
   tree (`ui/tree.js`) lists folders before files, names case-insensitively with digits by
   value; folders start closed, opening a file opens the folders around it, and a closed
   folder shows the count of notes inside it. Keys follow the ARIA tree pattern: up and down
   move, right opens or enters a folder, left closes it or goes to the parent, Enter opens.
   Every row of the file list (tree, matches, Changed) has its path as hover text, so a name
   the rail cuts short with an ellipsis can still be read whole.
   Which folders are open is kept per working tree in `<git dir>/postil/folders.json`
   (`GET`/`PUT /api/folders`, a `PUT` naming its project's root), so the tree opens as it was
   left; like `layout.json`, a file that cannot be read counts as none open. Rows carry
   file-type and folder icons from Material Icon Theme (MIT, `ui/icons.LICENSE`), the set VS
   Code users know, chosen 2026-11-22 over monochrome glyphs. They are one SVG sprite,
   `ui/icons.svg`, taken at a pinned upstream commit (the sprite's header comment says how),
   with colours toned down by a CSS filter; `ui/icons.js` maps names and extensions to symbols.
2. **Note.** Line selection, the composer, the tray, `review.json`, anchoring across file changes.
   Built: the page saves through `POST api/notes` and reads the file and the notes again when
   the window regains focus; lost notes stay in the tray, dashed and marked outdated, and are
   not drawn on code.
   Notes are deleted from the tray (× then Delete) or from the code's right-click menu, through
   `DELETE /api/notes?id=N1`; a deleted note's id is never given again (`nextId`, version
   7; `notes::delete`). A + on a hovered line number
   adds a note on that line, as in GitHub's and GitLab's diff views. A note's text is edited in its dialog
   (Edit, then Save or Cmd-Enter; `PATCH /api/notes?id=N1 {body}`); its state stays, its
   lines are saved where it is found then, and a run it was sent in keeps the text it got.
3. **Send.** The ACP connection, the prompt preview, the run panel, permissions, cancel.
   Built (section "Runs" has the core). `Cmd-Shift-Enter`, or Send in the dock, opens
   the send step: the open notes whose lines are still there are ticked, the eye in the dock
   shows the prompt in the code pane exactly as the agent receives it, and the agent can be
   changed for this send.
   `Cmd-Shift-Enter` again sends. The tray's Run tab then lists the runs, each opening a
   dialog with its plan, notes, steps and reply (section "The Run tab"); permission requests
   are answered with `a`, `Shift-a` or `r`, and the agent's messages are drawn from a small
   Markdown subset (built as elements, never parsed as HTML). `Esc` presses Stop, and a second
   `Esc` stops the run, when the Run tab shows it and no dialog is open (a dialog's Escape closes it; the thread's dialog has Stop). A run
   sent from the send step takes the front, and so does one that needs the engineer; a light on the Run tab and its
   hover text say the agent's state. The open file and the notes are read again when the run moves on and when
   an edit finishes. The follow-up box came in milestone 4.
4. **Verify.** Snapshots, the changes view, resolving notes, follow-up prompts in the same session.
   Built: resolving notes, from the note's dialog (Resolve, Reopen); follow-ups (section
   "Follow-ups"); snapshots and the changes view (section "The changes view").
5. **Polish.** Motion, focus mode, settings, an app bundle for macOS. Started early, at
   the owner's request (2026-11-22): the settings dialog and file, with agent detection,
   custom agents, the agent and the reviewers (sections "Agents" and "Settings"; it replaces
   the hand-edited `agents.json` planned before); a menu bar (Postil, File, Edit, View,
   Window) through `muda`, 13 more crates, because AppKit menus by hand need `unsafe` for
   their actions; and `scripts/bundle.sh`, which wraps the release binary in `Postil.app` with the icon (a white
   P on black, drawn by `assets/make-icon.swift`). The Dock, Finder and Cmd-Tab show the icon
   only for the bundle, since macOS reads it from `Info.plist`; `cargo run` shows the generic
   one. `scripts/install.sh` builds the bundle and installs it in `/Applications` (or
   `~/Applications` when that is not writable), moving an older copy to the Trash. Focus mode
   and motion (section "Look and feel") are built. `scripts/sign.sh` signs the bundle with the
   hardened runtime (one exception: Apple Events, which agents Postil starts send as Postil) and
   notarizes and staples it, from a Developer ID certificate and a notarytool keychain profile
   holding an App Store Connect API key, both named in environment variables, so no credential
   is in the repository; `scripts/install.sh` runs it when they are set.
   `.github/workflows/release.yml` does the same in CI from a `v*` tag, with the secrets of
   this repository's `release` environment, and publishes a zip of
   the app (Apple Silicon only, the runner's architecture).
6. **Threads side by side.** Built. A worktree and a branch per thread (section
   "Worktrees"), one pull request per step, so the main branch works after each. The owner
   chose this order on 2026-11-24, so agents never write to worktrees with no way to bring
   their changes back: the worktree with its branch, commits and clones, with Apply and
   Discard (built); then a runner per thread, its locks and the agent cap (built); then the
   startup sweep, eviction and the free-space floor (built); then Open pull request (built).

Milestones 7 to 10 (reviewer aids, the map, team memory, voice) are in
`docs/review-assist.md`.

## Testing

- **End to end first.** A fake ACP agent (`tests/fake-agent.mjs`, run by Node, which the page
  tests need anyway) speaks real JSON-RPC over real pipes, one scenario per argument. Tests
  drive `acp::Agent` against it (a full turn, a permission round trip, cancel, unreadable
  messages, the agent exiting at start and mid-turn, a silent agent, the process group killed
  on drop) and the run API through `Site::respond` (send, the log, keeping and replacing the
  agent, cancel, failures, restart). One test runs a real agent when `POSTIL_REAL_AGENT` is
  set.
- **Repository code** runs against real `git` in a temporary directory: snapshot, edit, diff.
  A test's folders there are named `postil-<pid>-<name>` (`TempRepo`, `testing::TempDir`) and
  removed when it is done; the fake agent's session store is `postil-<pid>-fake-sessions-…`,
  for the test process that started it. A drop cannot remove everything: a run's thread still
  at work after its test returned writes the repository's `.git/postil` again, and a test
  process that is killed drops nothing. So the first test of each process to make one
  (`testing::sweep_leftovers`) also removes, on a thread of its own, every entry named as a
  test names one (`postil-<pid>-<name>`, or an older name of a kind tests used) whose pid is
  no running process's and that was not changed in the last hour, so the temporary directory
  does not grow with every run (issue #371). Another `postil-` entry, a date or a version in
  its name, is left alone.
- **App logic** is tested through the site's routes (`Site::respond`) with no window: write a
  note, send, receive updates, resolve.
- **Note anchoring** is tested with lines inserted and deleted above, inside, and below a note
  (`src/anchor.rs`).
- **The page's logic** that does not touch the document (fuzzy ranking, the settings' rules,
  folding a run's log, diffs, the Markdown subset) lives in its own modules
  with tests beside it, run by Node's built-in runner: `node --test 'ui/*.test.js'`. `cargo test` runs them
  too, through `tests/page_logic.rs`, so Node must be installed to run the suite.
- **The page's clicks during a run** are tested end to end in Playwright's WebKit
  (`tests/e2e/`): the page talks to real sites over HTTP on localhost
  (`src/site/tests/page_e2e.rs`), and the fake agent streams a reply part every 20 ms, so a
  click lost to a node redrawn under the pointer fails a test. Playwright is a dev dependency
  of those tests only, in `tests/e2e/package.json`; the page itself still has none. Run with
  `cargo test page_end_to_end -- --ignored` once Playwright's WebKit is installed (README,
  Development).
- **The page's look and the rest of its input handling** are checked by eye. Pixel tests are
  not planned for version 1.

### The prompt set

The other tests prove that a prompt is sent and its answer read, not that the prompt is any good.
The prompt set measures that, for one agent, model and effort at a time: 15 small tasks with known
answers, each a folder of `tests/prompt-set/`.

- **Eight reviews** of a change whose own tests pass: seven hold planted bugs (eleven in all), one
  has none. In `review-holds`, `review-renewals` and `review-search` a bug shows only in a file the
  change left alone, or over several calls. Counted: bugs found, and findings that name none of
  them. Of those, a finding on the tests of a change with bugs has a count of its own: its tests do
  miss something. It finds no bug, however well it explains one, since the bug is in the code, and
  a wrong one is not told apart: read those by hand.
- **Four builds**, tested afterwards with checks the agent never saw and with the tests it was
  given, put back as they were.
- **Three plans** for issues with a trap in the code that the issue does not mention: files
  already saved in the old shape, rows that depend on earlier ones, writes that go around a cache.
  Counted: traps the plan names.

`scripts/prompt-set.sh` runs it by hand; it is no part of CI, and without `--go` it only says how
many runs it would start. One run is one turn of the agent in a throwaway repository. The app's
`Runner` starts it, with the prompt the lane would send (`src/run/pipeline/prompt_set.rs`): a
review and a plan as a run that only reads, a build as an issue's Easy lane, with the app's
permission gates, skills, effort and reply reading. Team memory is off, and Postil's own settings are not
read; the agent's own (its global instructions, say) apply as they do in the app. The driver is
compiled for tests only, so nothing of it is in the app. Answers and scores go to
`target/prompt-set/`.

A bug or trap counts as named when the answer has the words `task.json` lists for it, so the
score needs no second model, and is rough: a finding in unforeseen words reads as false, a stray
remark may read as the bug, and a real remark on something else nobody planted reads as false.
Each `task.json` holds right and wrong phrasings the words are tested with: add one there when an
answer was misread. Compare settings by more than one run each (`--runs`), and read the answers. The
set's own tests prove each known answer: every planted bug fails a proof that the fixed code passes,
and every build's checks fail before the solution and pass after it.

### Dictation

On-device dictation (`src/dictation.rs`, step 10.1) adds `objc2-speech` 0.3.2 and
`objc2-avf-audio` 0.3.2 (default features off, only the classes used) plus `block2` 0.6.2 (already
in `Cargo.lock` through `objc2-foundation`), all MIT/Apache-2.0. It adds 2 unique crates to the
macOS dependency tree (116 to 118, measured 2026-11-27 with `cargo tree --target
aarch64-apple-darwin -e normal,build`), and `cargo deny check` passes with no new exception.
Typed bindings were chosen over raw `msg_send!` by the owner on 2026-11-25 so the compiler checks
the selectors and argument types.

Two limits, known and left as they are. The first hold of Right Option asks macOS for the
microphone and speech permissions; the prompt takes the window's focus, which ends the hold
(a key released in another window is never seen), so that hold records nothing and the next
one does. And a recognition request is replaced every 55 s and after a 600 ms pause, the old
one cancelled rather than finished: words spoken just before the swap and not yet reported
can be lost, and the seam's de-duplication can take a word said twice ("that that") for the
overlap.

## Decisions

Decided:

1. **UI layer.** A system webview through wry, with a hand-written frontend and the core in
   Rust. Decided 2026-11-22 and kept after the milestone 0 measurements. Rejected: Tauri (crate
   count), GPUI (crate count, no maintained release), our own drawing layer (we would maintain
   the text field).

Assumed until someone objects:

2. **ACP client.** Hand-written on serde_json, not the upstream schema crate or the full SDK.
3. **Platforms.** macOS only at first, with Linux later. On Linux wry uses WebKitGTK, a different
   engine build, so the look needs its own check there.
4. **The look.** Dusk as the dark default with its matching light theme, three panes with focus
   mode, as in the mockups, or changes to them.
5. **Where notes live.** Inside the git directory, private to the clone (recommended), or a
   tracked file in the repository that teammates can see.
6. **Name.** Postil, chosen 2026-11-22: a postil is a note written in the margin of a text. The
   name was free on crates.io and Homebrew that day; trademarks and domains were not checked.
7. **Projects.** One window, switchable: opening another project replaces the current one,
   rather than a window per project, chosen 2026-11-22. One repository per process keeps the
   notes lock and the git calls simple. Opening another during a run asks first (409): keep the
   run going, its project kept in the background until it is opened again ("Where its pipelines
   run"), or stop it. One open goes at a time: another asked for while one is under way is
   refused with a word why, and the Hub keeps where the first should land. The open folders are
   saved before it is sent (waited for at most 2 s, so a slow server cannot hold every open
   behind it), and a draft note begun meanwhile holds it back as one begun before; a folder
   opened or closed meanwhile is saved once the open is refused. A save names its project and is
   refused (409) once another is open, so a late one is lost rather than written into the next
   project. The Hub's own requests are refused while one is under way, even for the project
   still open. The run question stays until it is answered, even when the screen hides for a
   draft, or while an answer is on its way; leaving the screen otherwise, or opening a project
   any other way, drops it, and with it what the Hub was to do once that project opened. Only
   git repositories open; a plain folder is offered `git init`, because snapshots and diffs
   (milestone 4) need git. Decided 2026-11-22. The recent list is the app's own convenience, so
   an unreadable `recent.json` counts as empty and is replaced, unlike `review.json`. The same
   holds for every such file (the layout, the open folders, the Hub's files, Autopilot's
   history, the pipelines): one that is read but cannot be parsed is first copied to
   `<file>.unreadable` beside it, so the save that replaces it loses nothing for good.
8. **Threads in worktrees.** Each thread runs in a worktree on a branch of its own, with an
   agent of its own. Apply, Discard, or a merged or closed pull request ends it, and its
   worktree is freed at once; its branch goes with its last note (section "Worktrees").
   Decided 2026-11-24. Rejected: one worktree per note (most notes are sent together), a
   shared `CARGO_TARGET_DIR` (lock waits, overwritten binaries), worktrees inside the
   repository (a `.gitignore` entry, and they would show in the file list), `git apply
   --3way` on the engineer's index (it stages into it; 3-Way Apply uses an index of Postil's
   own), and queueing sends beyond the agent cap
   (it would hold the request thread). Pull requests need `gh`, installed and signed in.
9. **Account quotas with the agents' own sign-in.** The Usage dialog reads the token Claude Code
   already stored strictly read-only (never refreshing or mutating external Keychain items or
   credential files; see "Usage"), and calls the provider's quota endpoint with it when the Usage
   dialog or the top bar's quota rings asks (section "Usage"). Decided by the owner
   2026-11-25, in the review of #57, over dropping live quotas (the ledger only) and probing
   Codex only. Accepted: the endpoints are undocumented and may change, and this is the one
   place Postil reaches the network or another tool's credentials.

## Sources

- ACP schema, version 1: https://agentclientprotocol.com/protocol/v1/schema
- ACP Rust SDK: https://github.com/agentclientprotocol/rust-sdk and
  https://docs.rs/agent-client-protocol/5.5.1/agent_client_protocol/
- ACP agent registry: https://github.com/agentclientprotocol/registry
- ACP version 1 against the version 2 draft:
  https://safeguard.sh/resources/blog/agent-client-protocol-explained-how-editors-talk-to-coding-agents-and-how-to-secure-it
- Herdr app source (stack, layouts, palettes): https://github.com/herdrdev/herdr-app
- Herdr site: https://herdr.dev/
