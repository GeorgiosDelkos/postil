// The run dialog: a run whole, with its plan, its notes, every step, the agent's reply, its
// follow-ups and its review (docs/design.md, "The Run tab"); or one of its steps, or one of
// its review's findings. ui/run.js has the rules. A run's follow-ups are part of its dialog,
// which ends with the box that sends the next one.

import {
  dialogHeader,
  diffView,
  keepPick,
  reviewButton,
  reviewPicker,
  summaryBox,
  tabBar,
} from "./dialog-parts.js";
import { fillInlineMarkdown, fillMarkdown, markdownStream, markdownView } from "./markdown-view.js";
import { attachDictation } from "./dictation.js";
import { composingGate, el, isComposing, keepFocus, statusIcon, webUrl } from "./dom.js";
import { actOnSecondClick, forgetArmed } from "./second-click.js";
import { agentLogoIcon } from "./ui-icons.js";
import { confirmOf } from "./confirm-keys.js";
import { shortPlace } from "./note-place.js";
import { findingMemories, findingMemoryLink, runMemory } from "./memory-tab.js";
import { keptQuestion } from "./question-form.js";
import { MAX_LIVE } from "./run-store.js";
import { reviewCandidates } from "./settings.js";
import { onlyHereText, prNumberOf, pullWorkText } from "./runs-overview.js";
import {
  CHECK_WORDS,
  elapsed,
  evidence,
  foldRun,
  iconKind,
  isLive,
  onFile,
  statusLine,
  statusWord,
  stepKey,
  toolRow,
} from "./run.js";
import {
  freshAgent,
  isStep,
  notStartedWarning,
  noteStatus,
  planProgress,
  replyShown,
  reportNotice,
  reportOf,
  reviewKey,
  reviewOf,
  reviewOutcome,
  runFailure,
  runSummary,
  stageReason,
  threadKey,
  threadOf,
  turnLabel,
} from "./status.js";

// Whether thread `record` (`store.thread`) was applied or discarded: it takes no more runs,
// so no follow-up and no review (src/run.rs, `Runner::follow_up`). Not while it is unknown.
const ended = (record) => Boolean(record) && record.state !== "open" && record.state !== "evicted";

const capital = (word) => word.charAt(0).toUpperCase() + word.slice(1);

// The memories a review's findings name, each once; none without a review.
const citedIds = (review) => [
  ...new Set((review?.findings ?? []).map((finding) => finding.memory).filter(Boolean)),
];

// `store` holds the runs (run-store.js); `detailEl` is the `<dialog>`. `noteOf(id)` gives a
// note by id, or null once it is deleted; `openNote(id)` opens its detail; `openFile(path)`
// shows a file in the code pane; `reviewers()` names the settings' reviewers, in order;
// `reviewerChoices()` gives `{ reviewers, enabled }`, the settings' reviewer slots and the
// enabled agents' names, for the picker of a review's reviewers;
// `showChanges(from, to)` shows what runs `from` to `to` changed in the code pane;
// `openMemory(id)` opens a team memory's dialog; `changeMapState()` says whether the map can
// show what they touched: "none" with no analysis, "no-architecture" when it has no
// Architecture diagram, else "ready"; `showChangeMap(from, to)` shows it.
export function runDialog({
  store,
  detailEl,
  noteOf,
  openNote,
  openFile,
  reviewers,
  reviewerChoices,
  showChanges,
  openMemory,
  changeMapState,
  showChangeMap,
  onError,
}) {
  // What the dialog shows while open: `{ kind: "run", id }` or `{ kind: "step", id, key }`;
  // and what it was drawn from, to draw it again only when that changes.
  let detail = null;
  let detailDrawn = null;

  // The open question's form, kept while it stays open: a redraw must not drop what the
  // engineer has chosen or typed.
  let asking = null;

  // The follow-up box of the thread shown, kept across redraws for the same reason:
  // `{ root, form, update(latest), written(), hasDraft(), hold(action) }`.
  let following = null;

  // What the dialog writes in place while the stamp it was drawn from holds: the text the
  // agent streams, and the time. Each writes what is now known of its run.
  let streamed = [];

  // The tab a run's dialog shows, kept while it shows the same thread, and the reviewers
  // picked for its next review: `{ root, open, picked }`, `picked` a Set of candidate keys.
  const tab = { root: null, key: "conversation" };
  const pick = { root: null, open: false, picked: new Set() };

  // Tracks the Force-stop grace deadline for a cancelling run so the Stop button flips to
  // "Force stop" on time without redrawing on every remaining millisecond.
  let forceState = null;

  // The thread record last read for the thread shown, `{ root, record }`: drawn while the
  // store reads it again (`drawDetail`).
  let lastRecord = null;
  function clearForceTimer() {
    if (forceState?.timer != null) clearTimeout(forceState.timer);
    forceState = null;
  }
  function syncForceState(live) {
    if (!live || live.status !== "cancelling") {
      clearForceTimer();
      return false;
    }
    if (!forceState || forceState.id !== live.id) {
      clearForceTimer();
      const delayMs = Math.max(0, live.forceIn ?? 0);
      const at = Date.now() + delayMs;
      const entry = { id: live.id, at, timer: null };
      if (delayMs > 0) {
        entry.timer = setTimeout(() => {
          entry.timer = null;
          drawDetail();
        }, delayMs);
      }

      forceState = entry;
    }
    return Date.now() < forceState.at;
  }

  // The thread's Memory section: drawn again when its recall comes in. So are the memories the
  // review's findings name, once each summary is read.
  const memory = runMemory({ openMemory, onSettled: () => drawDetail() });
  const cited = findingMemories({ onSettled: () => drawDetail() });
  detailEl.addEventListener("close", () => {
    clearForceTimer();
    memory.stop();
    cited.stop();
    detail = null;
    detailDrawn = null;
    asking = null;
    following = null;
    streamed = [];
    tab.root = null;
    pick.root = null;
    lastRecord = null;

    // Opened again, a thread's buttons are drawn at rest.
    forgetArmed();
  });
  // Escape and the close button keep a follow-up being written, as quitting does: the box
  // says why, and Clear or Send lets the dialog go.
  detailEl.addEventListener("cancel", (event) => {
    if (holdDraft("closing")) event.preventDefault();
  });
  detailEl.addEventListener("keydown", (event) => {
    if (detail?.kind !== "step" || event.metaKey || event.altKey || event.ctrlKey) return;
    if (event.key === "ArrowLeft" || event.key === "ArrowRight") {
      event.preventDefault();
      moveStep(event.key === "ArrowLeft" ? -1 : 1);
    }
  });

  function wantRelatedRuns(id) {
    const index = store.index?.() ?? [];
    if (!index.length) return;

    const byId = new Map(index.map((entry) => [entry.id, entry]));
    const parentOf = (entry) => entry?.followUpOf ?? entry?.followUp?.of ?? null;

    // Walk up follow-up chain to find thread root.
    let rootId = id;
    const seen = new Set();
    while (parentOf(byId.get(rootId)) && !seen.has(rootId)) {
      seen.add(rootId);
      rootId = parentOf(byId.get(rootId));
    }

    const related = new Set([id, rootId]);

    // Walk forward through follow-ups and any review stages of the root.
    let grew = true;
    while (grew) {
      grew = false;
      for (const entry of index) {
        if (related.has(entry.id)) continue;
        const parent = parentOf(entry);
        if ((parent && related.has(parent)) || entry.review?.of === rootId) {
          related.add(entry.id);
          grew = true;
        }
      }
    }

    for (const rid of related) {
      store.want(rid);
      store.byId(rid);
    }
  }

  function openDetail(what) {
    // Opened by the engineer: a run the cache let go is read again, along with its thread's
    // follow-ups and review stages when older than MAX_OVERVIEW_RUNS.
    store.want(what.id);
    if (what.kind === "run") wantRelatedRuns(what.id);
    detail = what;
    detailDrawn = null;
    drawDetail();
    if (!detailEl.open) {
      detailEl.showModal();
      detailEl.focus();
    }
  }

  // The run of the thread that starts at run `root` under way in this window, a stage of its
  // review included; undefined when none is. One at a time per thread (src/run.rs), which
  // `GET api/runs` names for each.
  function liveOf(root) {
    return store.liveRuns().find((run) => store.liveThread(run.id) === root);
  }

  // What only the worktree of thread `record` holds, asked for while no run changes it.
  function onlyHereOf(record) {
    return record && !liveOf(record.id) ? store.onlyHere(record.id) : undefined;
  }

  // Why a follow-up or a review of the thread that starts at run `root` cannot start now, or
  // "" when it can: one of its runs is under way, or as many runs as a repository may have.
  function busyThread(root) {
    if (liveOf(root)) return "Wait for the run under way, or stop it.";
    if (store.liveRuns().length >= MAX_LIVE) {
      return "Three agents are already working: wait for one to end, or stop one.";
    }
    return "";
  }

  // A run deleted while its dialog is open closes the dialog.
  function closeIfGone(list) {
    if (detail && !list.includes(detail.id)) detailEl.close();
  }

  // Draws the dialog again when what it shows changed, keeping its scroll; otherwise writes
  // only the streamed text in place, while the run streams.
  const composition = composingGate(detailEl, () => drawDetail());

  function drawDetail() {
    if (!detail) return;
    // Drawn again, a box an input method composes in would drop the candidate being picked:
    // the redraw waits for the composition's end.
    if (composition.held()) return;

    const view = store.byId(detail.id);
    // Not read yet, or not readable: said so, never the run drawn here before, whose buttons
    // would act on it.
    if (!view) return drawPlaceholder(store.failure(detail.id) ?? "Loading…");

    let stamp;
    let draw;
    if (detail.kind === "run") {
      // A follow-up opens as its thread, from the run it started from.
      const thread = view.review ? [view] : threadOf(view.id, store.knownViews());
      const root = thread[0] ?? view;
      const notes = root.notes.map((id) => noteLine(id, root));
      const review = root.review ? null : reviewOf(root.id, store.knownViews());
      // A reviewer's run belongs to the thread of the run it reviews, shown there. The store
      // reads the record again when a run starts or ends (run-store.js, `forgetThreads`):
      // meanwhile the one last read stays drawn, its buttons off (`rereading`), rather than
      // its line and buttons going and coming back and moving what is under the pointer.
      let record = root.review ? null : store.thread(root.id);
      const rereading = record === undefined && lastRecord?.root === root.id;
      if (rereading) record = lastRecord.record;
      else if (record !== undefined) lastRecord = { root: root.id, record };

      // Another thread opens on its Conversation.
      if (tab.root !== root.id) {
        tab.root = root.id;
        tab.key = "conversation";
      }

      const shown = [
        notes,
        reviewKey(review),
        reviewers(),
        reviewerChoices(),
        record ?? null,
        onlyHereOf(record),
        rereading,
        tab.key,
        pick.root === root.id
          ? [pick.open, Boolean(pick.starting && pick.startingRoot === root.id), [...pick.picked]]
          : null,
      ];
      const live = root.review ? (isLive(root) ? root : undefined) : liveOf(root.id);
      const waitingForce = syncForceState(live);
      const liveKey = `${live?.id}:${live?.status}:${waitingForce}`;
      const memoryKey = memory.key((thread.at(-1) ?? root).id);
      const citedKey = cited.key(citedIds(review));
      stamp = [
        `run:${root.id}`,
        threadKey(thread),
        JSON.stringify(shown),
        liveKey,
        busyThread(root.id),
        memoryKey,
        citedKey,
        // An analysis read since, or deleted, changes the Change map button.
        changeMapState(),
      ];
      draw = () => runDetail(root, stepsOf(root), notes, review, thread, record, rereading);
    } else if (detail.kind === "finding") {
      const review = reviewOf(view.id, store.knownViews());
      const finding = review?.findings.find((item) => item.id === detail.finding);
      if (!finding) return drawPlaceholder(`${detail.finding} is not in ${view.id}'s review.`);

      stamp = [
        `finding:${view.id}:${finding.id}`,
        JSON.stringify(finding),
        cited.key(finding.memory ? [finding.memory] : []),
      ];
      draw = () => findingDetail(view, finding);
    } else {
      // Only a step's dialog needs the steps: the run's draws them from its root, when drawn.
      const steps = stepsOf(view);
      const index = steps.findIndex((step) => step.key === detail.key);
      if (index < 0) return drawPlaceholder(`This step is not in ${view.id}.`);

      const { item, index: itemIndex } = steps[index];
      // An answer as JSON, compared by its content: a question's is an object, and a fold
      // made from the whole run again (run.js, `foldRun`) builds a new one.
      const answer = JSON.stringify(item.answer);
      stamp = [
        `${view.id}:${detail.key}`,
        // The nav's "Step N of M" and its buttons: a live run adds steps after this one.
        `${index}/${steps.length}`,
        item.status,
        // A non-zero exit fails a call its status calls completed (run.js, `toolRow`).
        item.exit,
        item.output,
        // A thought streams in place via `streamed` below rather than rebuilding the dialog.
        item.type === "thought" ? "" : item.text,
        answer,
        isLive(view),
      ];
      draw = () => stepDetail(view, item, index, steps.length, itemIndex);
    }

    if (detailDrawn && stamp.every((part, i) => part === detailDrawn[i])) {
      for (const write of streamed) write();

      return;
    }

    detailDrawn = stamp;
    streamed = [];
    const scroll = detailEl.querySelector(".note-dialog-body")?.scrollTop ?? 0;
    const same = detailEl.dataset.shown === stamp[0];
    detailEl.dataset.shown = stamp[0];
    // The question's and the follow-up's forms are the same nodes across redraws, and so is
    // the box that had the focus in them, which gets it back with its caret (`keepFocus`). A
    // control drawn anew, a card or a button, is found again by its class and its text, else
    // the dialog keeps the focus, never `<body>`, where the keyboard would lose its place.
    keepFocus(detailEl, () => detailEl.replaceChildren(...draw()), {
      byLook: true,
      otherwise: detailEl,
    });
    const body = detailEl.querySelector(".note-dialog-body");
    if (body && same) body.scrollTop = scroll;
  }

  // The dialog for `detail` with only `text` in it: why its run, finding or step is not shown.
  function drawPlaceholder(text) {
    const stamp = ["placeholder", detail.id, detail.kind, text];
    if (detailDrawn && stamp.every((part, i) => part === detailDrawn[i])) return;

    detailDrawn = stamp;
    streamed = [];
    const body = el("div", "note-dialog-body");
    body.append(el("p", "run-detail-placeholder", text));
    detailEl.replaceChildren(detailHeader(null, detail.id, ""), body);
  }

  function moveStep(by) {
    const view = store.byId(detail.id);
    if (!view) return;

    const steps = stepsOf(view);
    const next = steps[steps.findIndex((step) => step.key === detail.key) + by];
    if (next) openDetail({ kind: "step", id: detail.id, key: next.key });
  }

  function detailHeader(icon, title, extra, actions = []) {
    return dialogHeader({
      title,
      titleId: "run-detail-title",
      where: extra,
      lead: icon ? [icon] : [],
      actions,
      onClose: () => {
        if (!holdDraft("closing")) detailEl.close();
      },
    });
  }

  // A note sent in the run: its status in this run, its place and id.
  function noteLine(id, view) {
    const note = noteOf(id);
    if (!note) return { id, where: "deleted", kind: "stopped", label: "Deleted", tone: "idle" };
    return { id, where: shortPlace(note), ...noteStatus(note, view) };
  }

  // The run whole, laid out as a pull request's page on GitHub: its question if it asks one,
  // then what an engineer reads and does first, in that order (owner, 2026-12-09): how the
  // thread stands (the summary), the box to ask for more, and one bar of what can be done
  // with its work; then tabs for what came of each turn, its review, its steps, its checks,
  // and what it was given. `record` is the thread's branch and state (`store.thread`).
  function runDetail(view, steps, notes, review, thread, record, rereading = false) {
    const latest = thread.at(-1) ?? view;
    const body = el("div", "note-dialog-body run-detail-body");
    // A reviewer's run says which run it reviews, and leads back to it.
    if (view.review) {
      const { of, reviewer, reviewers: count } = view.review;
      const role =
        count > 1 && reviewer === count
          ? "judges the findings and makes the changes"
          : "proposes findings, read-only";
      const back = el("button", "button", `‹ ${of}`);
      back.type = "button";
      back.addEventListener("click", () => openDetail({ kind: "run", id: of }));
      const nav = el("div", "run-detail-nav");
      nav.append(back, el("span", "", `Reviewer ${reviewer} of ${count} of ${of}: ${role}`));
      body.append(nav);
    }

    // The thread's question, from whichever of its runs is under way: the latest.
    asking = keptQuestion(asking, latest, store.answerQuestion);
    if (asking) body.append(asking.form);

    // Its steps are the whole thread's, as the Steps tab counts them.
    const stands = runSummary(
      latest,
      view.review ? null : review,
      thread.length ? thread : [latest],
    );
    const summary = summaryBox(stands);
    // Why a failed run failed, from its log's `failed` entry: `problem` does not carry it.
    if (stands.failure && stands.failure !== latest.problem) {
      summary.append(el("div", "run-notice", stands.failure));
    }

    if (latest.problem) summary.append(el("div", "run-notice", latest.problem));
    body.append(summary);
    // Analyses and memory drafts take no follow-up (`POST api/run/follow` refuses them), nor
    // does a thread applied or discarded: its draft, which could never be sent, goes with it.
    // A draft typed before the thread ended (here, in the Runs view, or by a merge there) stays
    // to be copied, read-only and holding nothing, until the dialog closes.
    if (ended(record)) {
      if (following?.root === view.id && following.written()) {
        body.append(followUpBox(view, latest));
      } else if (following?.root === view.id) {
        following = null;
      }
    } else if (!view.review && !view.analysis && !view.remember) {
      body.append(followUpBox(view, latest));
    }

    body.append(...actionBar(view, latest, record, review, rereading));

    const tabs = detailTabs(view, thread, notes, review, latest);
    if (!tabs.some((each) => each.key === tab.key)) tab.key = "conversation";
    const panel = el("div", "detail-tab-panel");
    panel.setAttribute("role", "tabpanel");
    panel.append(...tabs.find((each) => each.key === tab.key).draw());
    body.append(
      tabBar(tabs, tab.key, (key) => {
        tab.key = key;
        drawDetail();
      }),
      panel,
    );

    const started = new Date(view.startedAt * 1000).toLocaleTimeString([], {
      hour: "2-digit",
      minute: "2-digit",
    });
    const status = () => {
      const now = store.byId(latest.id) ?? latest;
      const when = isLive(now) ? elapsed(Date.now() / 1000 - now.startedAt) : `started ${started}`;
      return `${statusWord(now)} · ${when}`;
    };
    const title =
      latest.id === view.id
        ? `${view.id} · ${view.agent}`
        : `${view.id} to ${latest.id} · ${view.agent}`;
    const actions = [];

    // Stops the thread's run under way. A second Stop from 3 s after the first ends an agent
    // that did not stop (src/run.rs, "Stopping"); sooner, it is the same request.
    const live = view.review ? (isLive(view) ? view : undefined) : liveOf(view.id);
    if (live) {
      const stopping = live.status === "cancelling";
      const waitingForce = syncForceState(live);
      const waitSecs =
        waitingForce && forceState
          ? Math.max(1, Math.ceil((forceState.at - Date.now()) / 1000))
          : 0;
      const button = el(
        "button",
        "button stop",
        waitingForce ? "Stopping…" : stopping ? "Force stop" : "Stop",
      );
      button.type = "button";
      button.disabled = waitingForce;
      button.title = waitingForce
        ? `Waiting ${waitSecs}s before Force stop is available`
        : stopping
          ? `Force stop ${live.id}`
          : `Stop ${live.id} (hold, or click twice)`;
      // Stop asks once more, as every Stop does (issue #364); Force stop, offered only after
      // a confirmed Stop, acts at once.
      if (stopping) {
        button.addEventListener("click", () => store.stop(live.id));
      } else {
        actOnSecondClick(button, {
          ...confirmOf.runDialogStop(live.id),
          arm: () => {
            button.textContent = "Confirm stop";
          },
          disarm: () => {
            button.textContent = "Stop";
          },
          act: () => store.stop(live.id),
        });
      }

      actions.push(button);
    }

    const head = detailHeader(statusIcon(iconKind(latest)), title, status(), actions);
    const where = head.querySelector(".note-dialog-where");
    streamed.push(() => {
      where.textContent = status();
    });

    return [head, body];
  }

  // The dialog's tabs, each `{ key, label, count, draw() }`; a tab with nothing in it is left
  // out, but Conversation, which always says how the thread went.
  function detailTabs(view, thread, notes, review, latest) {
    const tabs = [
      {
        key: "conversation",
        label: "Conversation",
        draw: () => conversation(thread, latest),
      },
    ];
    // A thread that only reads changed nothing to review (src/run.rs, `Runner::review`).
    if (review && !view.review) {
      tabs.push({
        key: "review",
        label: "Review",
        count: review.findings.length,
        draw: () => reviewPanel(view, review),
      });
    }

    const stepCount = thread.reduce((sum, turn) => sum + stepsOf(turn).length, 0);
    if (stepCount) {
      tabs.push({
        key: "steps",
        label: "Steps",
        count: stepCount,
        draw: () =>
          thread.flatMap((turn) => {
            const steps = stepsOf(turn);
            if (!steps.length) return [];
            return [stepsSection(turn, steps, thread.length > 1)];
          }),
      });
    }

    const hasChecks = thread.some((turn) => Boolean(reportOf(turn)?.report?.checks?.length));
    if (hasChecks) {
      tabs.push({
        key: "checks",
        label: "Checks",
        draw: () =>
          thread
            .map((turn) => checksSection(turn, thread.length > 1))
            .filter((part) => part !== null),
      });
    }

    const hasPlan = Boolean(foldRun(latest.entries).plan?.length);
    const hasNotes = Boolean(notes.length && !view.analysis);
    const hasMemory = Boolean(memory.view(latest.id));
    const hasPrompt = Boolean(view.prompt);
    if (hasPlan || hasNotes || hasMemory || hasPrompt) {
      tabs.push({
        key: "context",
        label: "Context",
        count: notes.length,
        draw: () => contextParts(view, notes, latest),
      });
    }

    return tabs;
  }

  // Each turn of the thread, the latest first, beneath the box that asks for the next: what
  // the engineer asked, what the agent replied, and why anything is missing. In a thread of
  // several turns each says which it is: its first part names who asked it (`turnLabel`), and
  // its reply its run (issue #263).
  function conversation(thread, latest) {
    const parts = [];
    const labelled = thread.length > 1;
    for (const turn of [...thread].reverse()) {
      const part = el("article", "run-turn");
      if (turn.followUp) {
        const asked = section(
          `You · ${turn.id}`,
          markdownView(turn.followUp.text, "work-prose-card hub-prose follow-up-text"),
        );
        // The prompt holds more than the words when a fresh agent was told the thread first.
        // A follow-up whose earlier conversation could not be reopened went to a fresh agent
        // too, though its log holds the words alone: the run says why (src/run/resume.rs).
        if (turn.sessionNotice) {
          asked.append(el("div", "note-dialog-said muted", turn.sessionNotice));
        } else if (freshAgent(turn)) {
          asked.append(
            el(
              "div",
              "note-dialog-said muted",
              `Sent to a new ${turn.agent} with the thread so far: the earlier conversation had ended.`,
            ),
          );
        }
        part.append(asked);
      } else if (labelled) {
        const opening = openingPart(turn);
        if (opening) part.append(opening);
      }

      const reply = replyPart(turn, labelled);
      const failure = turn.status === "failed" ? runFailure(turn) : null;
      if (reply) part.append(reply);
      else if (turn.status === "failed") {
        // The latest turn's failure is in the summary above already. A failure logged with no
        // `failed` entry (its problem says why) is a failure all the same.
        const why =
          turn === latest || !failure ? "No reply: the run failed." : `No reply: ${failure}`;
        part.append(section(`${turn.agent} · ${turn.id}`, el("div", "run-notice", why)));
      } else if (isLive(turn)) {
        part.append(
          section(
            `${turn.agent} · ${turn.id}`,
            el("div", "muted", "Working: Steps shows what it does."),
          ),
        );
      }

      const report = reportNotice(turn);
      if (report) part.append(el("div", "run-notice", report));
      if (turn.effort?.notice) part.append(el("div", "run-notice", turn.effort.notice));
      if (turn.memoryNotice) part.append(el("div", "run-notice", turn.memoryNotice));
      // The latest turn's problem is in the summary above already.
      if (turn.problem && turn !== latest) part.append(el("div", "run-notice", turn.problem));
      if (part.childElementCount) parts.push(part);
    }

    if (!parts.length) parts.push(el("p", "muted", "No reply yet."));

    return parts;
  }

  // What the thread was given and recalled: its plan, the notes sent, and what the team
  // remembered about it. Empty ones are left out.
  function contextParts(view, notes, latest) {
    const parts = [];
    const { plan } = foldRun(latest.entries);
    if (plan?.length) {
      const progress = planProgress(latest);
      const rows = el("div", "run-plan-rows");
      for (const step of plan) {
        const row = el("div", `plan-step ${step.status}`);
        const mark = el(
          "span",
          "plan-mark",
          { completed: "✓", in_progress: "●" }[step.status] ?? "○",
        );
        mark.setAttribute("aria-hidden", "true");
        row.append(mark, fillInlineMarkdown(el("span"), step.content));
        rows.append(row);
      }

      parts.push(section(`Plan · ${progress.done} of ${progress.total}`, rows));
    }

    // An analysis carries no notes: its diagrams name it (src/run.rs, `Runner::analyze`).
    if (notes.length && !view.analysis) {
      const noteCards = el("div", "run-cards");
      for (const card of notes) {
        const button = el("button", `run-card ${card.kind}`);
        button.type = "button";
        button.append(
          statusIcon(card.kind),
          el("span", `run-card-text run-note-status tone-${card.tone}`, card.label),
          el("span", "run-note-where", card.where),
          el("span", "note-id", card.id),
        );
        button.disabled = card.label === "Deleted";
        button.addEventListener("click", () => {
          if (holdDraft("leaving it")) return;
          detailEl.close();
          openNote(card.id);
        });
        noteCards.append(button);
      }
      parts.push(section(notes.length === 1 ? "Note" : `Notes · ${notes.length}`, noteCards));
    }

    // What the team recorded about the thread's prompt and changed paths; left out when
    // hippius-mem cannot run here.
    const remembered = memory.view(latest.id);
    if (remembered) {
      const cards = el("div", "run-cards");
      cards.append(...remembered);
      parts.push(section("Memory", cards));
    }

    if (view.prompt) {
      const pCard = el("div", "hub-insp-desc hub-prose");
      fillMarkdown(pCard, view.prompt);
      parts.push(section("Prompt", pCard));
    }

    return parts;
  }

  // One bar of what can be done with the thread's work, read-only actions at the start and
  // the ones that decide at the end, the main one last (docs/design.md, "Ending a thread"); under
  // it, the picker of reviewers when it is open, and a line that says where the work is and
  // what Apply and the pull request do with it.
  function actionBar(view, latest, record, review, rereading = false) {
    const bar = el("div", "run-actions");
    const start = el("span", "run-actions-group");
    const end = el("span", "run-actions-group run-actions-end");
    const parts = [bar];

    // A run with no snapshot (it only reads, or taking one failed) has no changes view.
    if (view.entries.some((entry) => entry.kind === "snapshot")) {
      const button = el("button", "button run-detail-changes", "Changes");
      button.type = "button";
      button.title =
        latest.id === view.id
          ? `What ${view.id} changed`
          : `What ${view.id} to ${latest.id} changed`;
      button.addEventListener("click", () => {
        if (holdDraft("leaving it")) return;
        detailEl.close();
        showChanges(view.id, latest.id);
      });
      start.append(button);
      const map = changeMapButton(view, latest);
      if (map) start.append(map);
    }

    const reads = readsOnly(view, record);
    // A thread that only reads changed nothing to review (src/run.rs, `Runner::review`), and
    // one applied or discarded takes no more runs.
    if (!view.review && !reads && !view.analysis && !ended(record)) {
      const choices = reviewerChoices();
      const candidates = reviewCandidates(choices.reviewers, choices.enabled);
      keepPick(pick, view.id, candidates, choices);
      const options = { candidates, pick, redraw: () => drawDetail() };
      end.append(
        reviewButton({
          ...options,
          reviewed: Boolean(review),
          busy: busyThread(view.id) !== "" || isLive(view),
          // Drawn again once it is asked, failed or not: the button disabled itself on click.
          start: (slots) => store.startReview(view.id, slots).finally(() => drawDetail()),
        }),
      );
      if (pick.open) parts.push(reviewPicker(options));
    }

    const line = record ? threadLine(view, record, latest, end, rereading) : null;
    if (line) parts.push(line);
    bar.append(start, end);

    return bar.textContent || line ? parts : [];
  }

  // What the thread's work is and where (docs/design.md, "Ending a thread"), and the buttons
  // that end it, added to `end`: Open pull request, Discard and Apply, or once there is a pull
  // request Apply, Discard and its link. Apply writes the changes into the working tree,
  // uncommitted; Discard, on a second click, drops them. Either frees the thread's worktree. An
  // evicted thread, whose worktree was freed for disk space, ends the same way from its branch.
  function threadLine(root, record, latest, end, rereading = false) {
    const line = el("div", "run-thread-line");
    const branch = () => el("code", "run-thread-branch", record.branch);
    if (readsOnly(root, record)) {
      if (record.state !== "open" && record.state !== "evicted") {
        line.append("Ended.");

        return line;
      }

      const discard = discardButton(
        root,
        record,
        rereading || isLive(store.byId(latest.id) ?? latest),
      );
      end.append(discard);
      line.append("It only read: no file changed.");
      if (rereading) saysRereading(line, [discard]);

      return line;
    }

    // Where it started: no commit to apply, nor for a pull request, which the server refuses.
    const noCommit = Boolean(record.tip) && record.tip === record.fork;
    if (record.state === "applied") {
      // Ended as applied before Apply refused a thread with nothing to write.
      if (noCommit) line.append("Ended: it left no commit, so nothing was applied.");
      else line.append("Applied to your working tree, from", branch());

      return line;
    }

    if (record.state === "discarded") {
      line.append("Discarded.");

      return line;
    }

    // Any in-progress pull request work holds the thread, as a run does.
    const work = record.pullRequestWork;
    const busy =
      rereading ||
      isLive(store.byId(latest.id) ?? latest) ||
      Boolean(work && work.kind !== "failed");
    const pull = record.pullRequest;

    // With nothing to write, Apply is not what to do next: Discard ends the thread. It stays
    // at hand, as in the Runs view, for a commit the engineer made in the worktree, which the
    // record does not know of and the server applies; with none, the server refuses it.
    // Once there is a pull request, the work goes on there, as in the Hub: Apply stays at hand.
    const apply = el("button", noCommit || pull ? "button" : "button primary", "Apply");
    apply.type = "button";
    apply.title = noCommit
      ? "The thread left no commit: Apply writes only a commit you made in its worktree"
      : "Write the thread's changes into your working tree, uncommitted";
    apply.disabled = busy;
    // Both wait for the answer, so neither asks again, nor the other, while one is asked.
    const discard = discardButton(root, record, busy, [apply]);
    apply.addEventListener("click", () => endWith(root, "apply", [apply, discard]));
    const pullRequest = pullRequestButton(root, record, busy);
    end.append(...(pull ? [apply, discard, pullRequest] : [pullRequest, discard, apply]));
    if (rereading) saysRereading(line, [pullRequest, discard, apply]);

    // The branch alone; what the buttons do is their hover text, and where it is, its own.
    const on = branch();
    on.title = "The thread's branch, in a worktree of its own";
    line.append(on);
    if (pull && pull.state !== "open") {
      line.append(
        el("div", "muted", pull.state === "merged" ? "Merged on GitHub" : "Closed on GitHub"),
      );
    }

    const notes = [];
    if (record.state === "evicted") {
      notes.push("Its worktree was freed to keep disk space; a follow-up makes it again.");
    } else if (record.skipped?.length) {
      notes.push(`Not given to the worktree: ${record.skipped.join("; ")}`);
    }

    const onlyHere = onlyHereText(onlyHereOf(record));
    if (onlyHere) {
      notes.push(onlyHere);
      store.saidOnlyHere(record.id);
    }

    if (work && work.kind !== "failed") {
      const label = pullWorkText(work);
      if (label) notes.push(label);
    }

    if (work?.kind === "failed") notes.push(work.error);
    for (const note of notes) line.append(el("div", "muted", note));

    return line;
  }

  // While the thread's record is read again, its `line` is the one read last, and its `buttons`
  // are off: they say why on hover, in words that keep the line's height. A read that fails
  // is told by a toast and asked again (run-store.js, `thread`), so they stay off until one
  // comes back.
  function saysRereading(line, buttons) {
    line.setAttribute("aria-busy", "true");
    for (const button of buttons) {
      if (button.tagName === "BUTTON") button.title = "Reading the thread again…";
    }
  }

  // Open pull request, which pushes the thread's branch and opens a draft with `gh`; that goes
  // on after the click (`pullRequestWork`), and the store reads the thread again until it is
  // done. Once there is one, a link to it with its number and state.
  function pullRequestButton(root, record, busy) {
    const pull = record.pullRequest;
    if (pull) {
      const number = prNumberOf(pull.url);
      const href = webUrl(pull.url);
      const tag = href ? "a" : "span";
      const leads = href && pull.state === "open" ? " primary" : "";
      const link = el(
        tag,
        `button${leads} run-thread-link`,
        number ? `PR #${number}` : "Pull request",
      );
      if (href) {
        link.href = href;
        link.rel = "noopener noreferrer";
      } else {
        link.setAttribute("aria-disabled", "true");
      }

      link.title = `${pull.url} (${pull.state})`;
      link.append(el("span", `run-thread-state pr-${pull.state}`, pull.state));

      return link;
    }

    const open = el("button", "button", "Open pull request");
    open.type = "button";
    const noCommit = Boolean(record.tip) && record.tip === record.fork;
    open.title = !record.base
      ? "The thread started from a detached HEAD: it has no branch to merge into"
      : noCommit
        ? "The thread left no commit: there is nothing for a pull request"
        : `Push ${record.branch} and open a draft pull request into ${record.base}`;
    open.disabled = busy || !record.base || noCommit;
    open.addEventListener("click", () => {
      open.disabled = true;
      store.openPullRequest(root.id).then((started) => {
        if (!started) open.disabled = false;
      });
    });

    return open;
  }

  // Ends thread `root` with `ending`, `buttons` off until the server answers; back on if the
  // thread did not end.
  function endWith(root, ending, buttons) {
    for (const button of buttons) button.disabled = true;
    store.endThread(root.id, ending).then((ended) => {
      for (const button of buttons) button.disabled = ended;
    });
  }

  // Discard, on a second click: ends the thread and frees its worktree. `others` are off with
  // it while the ending is asked. Armed by the thread and what it drops (`confirmOf`): the
  // thread read again between the clicks draws it armed, and a double click only asks.
  function discardButton(root, record, busy, others = []) {
    const discard = el("button", "button", "Discard");
    discard.type = "button";
    discard.title = "Drop the thread's changes and free its worktree";
    discard.disabled = busy;
    actOnSecondClick(discard, {
      ...confirmOf.runDiscard(root.id, { tip: record.tip, readOnly: readsOnly(root, record) }),
      arm: () => {
        discard.textContent = "Click again to discard";
      },
      disarm: () => {
        discard.textContent = "Discard";
      },
      act: () => endWith(root, "discard", [discard, ...others]),
    });

    return discard;
  }

  // Change map, beside Changes: what runs `view` to `latest` touched on the map's Architecture
  // (docs/review-assist.md, "The four kinds"). None without an analysis; disabled, with why,
  // when it has no Architecture diagram.
  function changeMapButton(view, latest) {
    const state = changeMapState();
    if (state === "none") return null;

    const button = el("button", "button run-detail-change-map", "Change map");
    button.type = "button";
    if (state === "no-architecture") {
      button.disabled = true;
      button.title = "The map has no Architecture diagram";

      return button;
    }

    button.title =
      latest.id === view.id
        ? `What ${view.id} touched on the map`
        : `What ${view.id} to ${latest.id} touched on the map`;
    button.addEventListener("click", () => {
      if (holdDraft("leaving it")) return;
      detailEl.close();
      showChangeMap(view.id, latest.id);
    });

    return button;
  }

  // A run's reply, or null before it writes one: its text is written in place as it streams
  // (`streamed`), and only the reply's own nodes change.
  // `labelled`: the reply names its run, as one of several turns.
  function replyPart(turn, labelled = false) {
    let text = replyShown(turn);
    if (!text) return null;

    const view = markdownView(text);
    streamed.push(markdownStream(view, text, () => replyShown(store.byId(turn.id) ?? turn)));
    const who = isLive(turn) ? `${turn.agent} is writing` : `${turn.agent}'s reply`;

    return section(labelled ? `${who} · ${turn.id}` : who, view);
  }

  // What the turn a thread started from was asked (`turnLabel`): each note sent, with its place
  // and the first line of its words, or that Context holds the prompt. Null for a turn started
  // from neither.
  function openingPart(turn) {
    const label = turnLabel(turn);
    if (!label) return null;

    const notes = turn.notes ?? [];
    if (!notes.length) return section(label, el("div", "muted", "Context shows the prompt."));

    const lines = el("div", "run-turn-notes");
    for (const id of notes) {
      const note = noteOf(id);
      const first = note?.body?.trim().split("\n")[0] ?? "";
      const said = note ? [shortPlace(note), first].filter(Boolean).join(" · ") : "deleted";
      const line = el("div", "muted", `${id} · ${said}`);
      // A long line is cut to one at the dialog's width; all of it shows on hover.
      line.title = line.textContent;
      lines.append(line);
    }

    return section(label, lines);
  }

  // A turn's Checks (docs/review-assist.md, "Evidence on the run"): each check its report
  // claims, with what the log shows, then every other command it ran, each row opening the
  // step that ran it. Each turn has its own (owner, 2026-11-25). Null for a turn that logged
  // neither a report nor a command.
  // `labelled`: the section names its turn, as one of several.
  function checksSection(turn, labelled = false) {
    const report = reportOf(turn);
    const rows = evidence(report?.report ?? null, foldRun(turn.entries).items);
    const of = labelled ? ` · ${turn.id}` : "";
    if (!report && rows.length === 0) return null;
    if (rows.length === 0) return section(`Checks${of}`, el("div", "muted", "No command was run."));

    const cards = el("div", "run-cards");
    for (const row of rows) cards.append(checkCard(turn, row));
    const claimed = rows.filter((row) => row.claim !== null).length;

    return section(claimed ? `Checks${of} · ${claimed}` : `Commands${of}`, cards);
  }

  // One row of a turn's Checks: the command, and its state as the log has it.
  function checkCard(turn, { command, claim, state, item }) {
    // Stale is a pass the author also calls passed: only a claim of another result disagrees.
    const agrees = claim === null || claim === state || (claim === "passed" && state === "stale");
    const said = agrees ? "" : ` · the author says ${claim}`;
    const word = state === "unfinished" && isLive(turn) ? "running" : CHECK_WORDS[state];
    const text = el("code", "run-card-text tool-target", command);
    // The row cuts a long command short.
    text.title = command;
    const parts = [
      el("span", "tool-verb", claim === null ? "ran" : "check"),
      text,
      el("span", `tool-state ${state}`, `${word}${said}`),
    ];
    if (!item) {
      const row = el("div", "run-card step run-check");
      row.append(...parts);

      return row;
    }

    const button = el("button", "run-card step run-check");
    button.type = "button";
    button.append(...parts, el("span", "run-chevron", "›"));
    button.addEventListener("click", () =>
      openDetail({ kind: "step", id: turn.id, key: stepKey(item) }),
    );

    return button;
  }

  // The cards of `steps`, some of `stepsOf(view)`, each opening its step. `labelled`: the
  // section names its turn, as one of several.
  function stepsSection(view, steps, labelled = false) {
    const cards = el("div", "run-cards");
    for (const step of steps) {
      const open = () => openDetail({ kind: "step", id: view.id, key: step.key });
      cards.append(stepCard(view, step, open));
    }
    return section(`Steps${labelled ? ` · ${view.id}` : ""} · ${steps.length}`, cards);
  }

  // The box that sends a follow-up to the thread's latest run, `latest`. One node per thread,
  // kept across redraws so a draft and the focus survive the run streaming.
  function followUpBox(root, latest) {
    if (following?.root !== root.id) {
      const form = el("form", "follow-up");
      const input = el("textarea", "field follow-up-input");
      input.rows = 3;
      input.setAttribute("aria-label", "Follow-up");
      const why = el("span", "note-dialog-why");
      const button = el("button", "button primary");
      button.type = "submit";
      const dictation = attachDictation(input);
      const actions = el("div", "follow-up-actions");
      actions.append(why, dictation.button, button);
      form.append(input, actions);
      let target = latest;
      let sending = false;

      // Why the draft kept the page from ending (`hold`), until the engineer types again.
      let held = "";
      const update = (next) => {
        target = next;
        const over = ended(store.thread(root.id));
        input.readOnly = over;
        if (over) {
          button.replaceChildren(`Send to ${next.agent}`, el("kbd", "", "⌘↵"));
          button.disabled = true;
          why.textContent =
            "This thread ended: it takes no follow-up. Copy what you wrote before closing.";
          why.classList.remove("failed");

          return;
        }

        const busy = busyThread(root.id);
        input.placeholder = readsOnly(root, store.thread(root.id))
          ? `Ask ${next.agent} a follow-up`
          : `Ask ${next.agent} for more, or to change what it did in ${next.id}`;
        button.replaceChildren(`Send to ${next.agent}`, el("kbd", "", "⌘↵"));
        button.disabled = busy !== "" || sending;

        // The held message wins: it says why the page did not end, which the engineer asked for.
        // An agent not started here only warns: the engineer may fix why (issue #381).
        why.textContent = held || busy || (notStartedWarning(next) ?? "");
        why.classList.toggle("failed", held !== "");
      };
      const written = () => input.value.trim() !== "";
      // A draft of a thread that ended can never be sent: it holds nothing.
      const hasDraft = () => written() && !ended(store.thread(root.id));
      const hold = (action) => {
        held = `Send or clear this follow-up before ${action}.`;
        update(target);
        input.focus();
      };
      input.addEventListener("input", () => {
        if (!held) return;
        held = "";
        update(target);
      });
      form.addEventListener("submit", (event) => {
        event.preventDefault();
        const sent = input.value;
        const text = sent.trim();
        if (!text || button.disabled) return;

        sending = true;
        update(target);
        store
          .post("api/run/follow", { of: target.id, text })
          .then(
            () => {
              // What was typed while it was sent is the next follow-up: only the sent text goes.
              if (input.value.startsWith(sent))
                input.value = input.value.slice(sent.length).trimStart();
              // Sent, the follow-up no longer holds the page: nothing says to send it.
              if (!hasDraft()) held = "";
            },
            (error) => onError(error.message),
          )
          .finally(() => {
            sending = false;
            update(target);
          });
      });
      input.addEventListener("keydown", (event) => {
        // An input method's ⌘↵ picks its candidate: the text is not yet what was typed.
        if (isComposing(event)) return;
        if (event.key === "Enter" && event.metaKey) {
          event.preventDefault();
          event.stopPropagation();
          form.requestSubmit();
        }
      });
      following = { root: root.id, form, update, written, hasDraft, hold };
    }
    following.update(latest);
    return following.form;
  }

  // When the run dialog holds a follow-up being written, says so beside it, focuses it, and
  // returns true: what would end the page (`action`, "quitting") waits for the engineer.
  function holdDraft(action) {
    // A thread that ended since (in the Runs view, say) takes no follow-up: nothing holds.
    if (!following?.hasDraft()) return false;
    // A step, a finding or a reviewer's run leaves the box out of the dialog, though it is
    // kept: the thread it belongs to is shown again, with the box.
    if (!following.form.isConnected) openDetail({ kind: "run", id: following.root });
    following.hold(action);

    return true;
  }

  // The thread's latest review, under its tab: a card per reviewer and a card per finding with
  // its verdict (docs/design.md, "Reviews"). The Review button is in the action bar.
  function reviewPanel(view, review) {
    const part = section(`Reviewers · ${review.stages.length}`);
    const cards = el("div", "run-cards");
    const findingCards = el("div", "run-cards");
    for (const stage of review.stages) {
      const judges = review.reviewers > 1 && stage.review.reviewer === review.reviewers;
      const button = el("button", "run-card");
      button.type = "button";
      button.append(statusIcon(iconKind(stage)), el("span", "run-id", stage.id));
      const logo = agentLogoIcon(stage.agent);
      if (logo) button.append(logo);
      button.append(
        el("span", "run-card-text", `${stage.agent} · ${judges ? "judges and fixes" : "proposes"}`),
        el("span", `run-entry-status tone-${statusLine(stage).tone}`, statusWord(stage)),
        el("span", "run-chevron", "›"),
      );
      button.addEventListener("click", () => openDetail({ kind: "run", id: stage.id }));
      cards.append(button);
      const reason = stageReason(stage);
      if (reason) cards.append(el("div", "run-notice", `${stage.id}: ${reason}`));
    }

    part.append(cards);
    for (const finding of review.findings) {
      const icon =
        { accepted: "addressed", rejected: "stopped", judging: "working" }[finding.verdict.word] ??
        "open";
      const button = el("button", `run-card finding ${finding.verdict.word.replace(" ", "-")}`);
      button.type = "button";
      button.title = finding.text;
      button.append(
        statusIcon(icon),
        el("span", "note-id", finding.id),
        el("span", "run-card-text", finding.text),
        el("span", "run-entry-status", finding.verdict.word),
        el("span", "run-chevron", "›"),
      );
      button.addEventListener("click", () =>
        openDetail({ kind: "finding", id: view.id, finding: finding.id }),
      );
      if (!finding.memory) {
        findingCards.append(button);
        continue;
      }

      // The memory's button goes beside the card, not in it: a button in a button gets both
      // clicks.
      const group = el("div", "run-card-group");
      const memoryLink = findingMemoryLink(
        finding.memory,
        cited.summary(finding.memory),
        openMemory,
      );
      group.append(button, memoryLink);
      findingCards.append(group);
    }

    // What they found first, then who found it.
    const found = review.findings.length;
    const parts = [];
    if (found) parts.push(section(`Findings · ${found}`, findingCards));
    else if (!review.stages.some((stage) => isLive(stage))) {
      const outcome = reviewOutcome(review);
      parts.push(
        el(
          "p",
          "muted",
          outcome.label === "Clean" ? "The reviewers found nothing." : outcome.emptyMessage,
        ),
      );
    }

    parts.push(part);
    for (const notice of review.notices) parts.push(el("div", "run-notice", notice));
    for (const problem of review.problems)
      parts.push(el("div", "run-notice", `A reviewer's findings could not be read: ${problem}`));

    return parts;
  }

  // A finding whole: what the reviewer found and proposed, where, and the judge's verdict.
  function findingDetail(view, finding) {
    const body = el("div", "note-dialog-body");
    const back = el("button", "button", `‹ ${view.id}`);
    back.type = "button";
    back.addEventListener("click", () => openDetail({ kind: "run", id: view.id }));
    const nav = el("div", "run-detail-nav");
    const where = [
      finding.note,
      finding.path && (finding.line ? `${finding.path}:${finding.line}` : finding.path),
    ];
    nav.append(
      back,
      el("span", "", [`found by ${finding.from}`, ...where].filter(Boolean).join(" · ")),
    );
    body.append(nav, section("Finding", markdownView(finding.text)));
    if (finding.fix) body.append(section("Proposed fix", markdownView(finding.fix)));
    if (finding.memory) {
      const link = findingMemoryLink(finding.memory, cited.summary(finding.memory), openMemory);
      body.append(section("Team memory", link));
    }

    const verdict =
      finding.verdict.text ||
      {
        "not judged": "A single reviewer only proposes: no one judged it.",
        waiting: "The judging reviewer has not started yet.",
        judging: "The judging reviewer is at work.",
        "no word": "The judging reviewer ended without a line about it.",
      }[finding.verdict.word] ||
      finding.verdict.word;
    body.append(section("Verdict", fillInlineMarkdown(el("div", "run-detail-text"), verdict)));

    return [
      detailHeader(null, `${finding.id} · ${finding.verdict.word}`, `review of ${view.id}`),
      body,
    ];
  }

  // A step's card: what it did and how it went, in one line. `step` is one of `stepsOf(view)`.
  function stepCard(view, { item, index }, open) {
    const card = (parts) => {
      const button = el("button", "run-card step");
      button.type = "button";
      button.append(...parts, el("span", "run-chevron", "›"));
      button.addEventListener("click", open);

      return button;
    };
    switch (item.type) {
      case "tool": {
        const row = toolRow(item, isLive(view));
        const tone = row.state === "failed" || row.state === "unfinished" ? ` ${row.state}` : "";
        const state = row.running
          ? statusIcon("working")
          : el("span", `tool-state${tone}`, row.state);
        const node = card([
          el("span", "tool-verb", row.verb),
          el("span", "run-card-text tool-target", row.target),
          state,
        ]);
        node.title = item.title;

        return node;
      }
      case "thought": {
        // Slice before collapsing whitespace: the card is single-line ellipsized, so scanning a
        // multi-kilobyte thought on every streamed chunk is wasted work.
        const words = (thought) => thought.text.slice(0, 256).trim().replace(/\s+/g, " ");
        const preview = el("span", "run-card-text run-thought-preview", words(item));
        // The thought streams: its words change in place, and the card stays the same node.
        streamed.push(() => {
          const now = foldRun((store.byId(view.id) ?? view).entries).items[index];
          if (now?.type === "thought") {
            const next = words(now);
            if (preview.textContent !== next) preview.textContent = next;
          }
        });

        return card([el("span", "tool-verb", "think"), preview]);
      }
      case "permission": {
        const chosen = item.options.find((option) => option.id === item.answer);
        // "allow" when it was allowed, by Postil or by hand; "ask" when rejected or closed.
        const verb = chosen?.kind?.startsWith("allow") ? "allow" : "ask";
        return card([
          el("span", "tool-verb", verb),
          el("span", "run-card-text", item.title),
          el("span", "tool-state", chosen ? chosen.name : "cancelled"),
        ]);
      }
      case "question":
        return card([
          el("span", "tool-verb", "ask"),
          el("span", "run-card-text", item.message),
          el("span", "tool-state", questionState(item)),
        ]);
      case "error":
        return el("div", "run-error", item.text);
      default:
        return el("div", "run-notice", item.text);
    }
  }

  function stepDetail(view, item, index, count, itemIndex) {
    const body = el("div", "note-dialog-body");
    const nav = el("div", "run-detail-nav");
    const back = el("button", "button", `‹ ${view.id}`);
    back.type = "button";
    back.setAttribute("aria-label", `Back to ${view.id}`);
    back.addEventListener("click", () => openDetail({ kind: "run", id: view.id }));
    const previous = el("button", "button", "‹");
    previous.type = "button";
    previous.setAttribute("aria-label", "The step before");
    previous.disabled = index === 0;
    previous.addEventListener("click", () => moveStep(-1));
    const following = el("button", "button", "›");
    following.type = "button";
    following.setAttribute("aria-label", "The step after");
    following.disabled = index === count - 1;
    following.addEventListener("click", () => moveStep(1));
    nav.append(
      back,
      el("span", "", `Step ${index + 1} of ${count} · ← → to move`),
      previous,
      following,
    );
    body.append(nav);

    if (item.type === "thought") {
      const text = markdownView(item.text, "md-soft");
      streamed.push(
        markdownStream(text, item.text, () => {
          const now = foldRun((store.byId(view.id) ?? view).entries).items[itemIndex];
          return now?.type === "thought" ? now.text : null;
        }),
      );
      body.append(text);

      return [detailHeader(null, "Thinking", view.id), body];
    }

    if (item.type === "permission") {
      const chosen = item.options.find((option) => option.id === item.answer);
      body.append(el("div", "run-detail-text", `Answered: ${chosen ? chosen.name : "cancelled"}`));

      return [detailHeader(null, item.title, view.id), body];
    }

    if (item.type === "question") {
      body.append(markdownView(item.message));
      const content = item.answer?.content;
      const answered = content ? Object.entries(content) : [];
      if (answered.length) {
        const list = el("dl", "question-answers");
        for (const [key, value] of answered) {
          list.append(
            el("dt", "", key),
            el("dd", "", Array.isArray(value) ? value.join(", ") : String(value)),
          );
        }
        body.append(section("Your answer", list));
      } else body.append(el("div", "run-detail-text muted", questionState(item)));

      return [detailHeader(null, "Question", `${view.id} · ${questionState(item)}`), body];
    }

    // A failure or a notice is a step too (`stepsOf`), which ← and → reach from the step
    // beside it though its card opens nothing: it is no tool call, and has only its text.
    if (item.type !== "tool") {
      const failed = item.type === "error";
      body.append(el("div", failed ? "run-error" : "run-notice", item.text));

      return [detailHeader(null, failed ? "Failed" : "Notice", view.id), body];
    }

    const row = toolRow(item, isLive(view));
    const kind = row.state === "failed" ? "failed" : row.running ? "working" : "addressed";
    const actions = [];
    const path = item.places[0]?.path ?? item.output.find((part) => part.type === "diff")?.path;
    if (path) {
      const show = el("button", "button", "Open file");
      show.type = "button";
      show.addEventListener("click", () => {
        if (holdDraft("leaving it")) return;
        detailEl.close();
        openFile(path);
      });
      actions.push(show);
    }

    // A command's title is the command; a file tool's only repeats the header.
    if (!onFile(item)) body.append(el("pre", "run-detail-command", item.title));
    for (const part of item.output) {
      if (part.type === "diff") body.append(section(part.path, diffView(part)));
      else body.append(el("pre", "tool-output", part.text));
    }

    if (item.output.length === 0) {
      body.append(el("div", "run-detail-text muted", row.running ? "Under way…" : "No output."));
    }

    return [
      detailHeader(statusIcon(kind), `${capital(row.verb)} ${row.target}`, row.state, actions),
      body,
    ];
  }

  return { open: openDetail, draw: drawDetail, closeIfGone, holdDraft, busyThread };
}

// Whether the thread that starts at run `root` only reads: its header says so before its
// record (`store.thread`) is read.
function readsOnly(root, record) {
  return Boolean(root.readOnly) || record?.mode === "read";
}

// The run's steps in order, each with its index among the run's items and its key: every
// item but the agent's messages and, while the run is live, an open request, which shows
// above the runs. Once the run is over a request left open is a step too, shown as closed.
function stepsOf(view) {
  const live = isLive(view);
  return foldRun(view.entries)
    .items.map((item, index) => ({ item, index, key: stepKey(item, index) }))
    .filter(({ item }) => isStep(item, live));
}

function section(label, ...content) {
  const part = el("section", "note-dialog-section");
  part.append(el("div", "note-dialog-label", label), ...content);
  return part;
}

// How a closed question ended: answered, skipped, or closed with no answer.
function questionState(item) {
  if (item.answer === null) return "closed";
  return item.answer?.content ? "answered" : "skipped";
}
