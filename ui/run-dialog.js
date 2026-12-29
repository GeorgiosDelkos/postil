// The run dialog: a run whole, with its plan, its notes, every step, the agent's reply, its
// follow-ups and its review (docs/design.md, "The Run tab"); or one of its steps, or one of
// its review's findings. ui/run.js has the rules. A run's follow-ups are part of its dialog,
// which ends with the box that sends the next one.

import { dialogHeader, pickKey, summaryBox, tabBar } from "./dialog-parts.js";
import { fillInlineMarkdown, fillMarkdown, markdownStream, markdownView } from "./markdown-view.js";
import { composingGate, el, keepFocus, plainButton, statusIcon } from "./dom.js";
import { actOnSecondClick, forgetArmed } from "./second-click.js";
import { confirmOf } from "./confirm-keys.js";
import { shortPlace } from "./note-place.js";
import { findingMemories, runMemory } from "./memory-tab.js";
import { keptQuestion } from "./question-form.js";
import { MAX_LIVE } from "./run-store.js";
import { foldRun } from "./run-fold.js";
import { elapsed, iconKind, isLive, statusWord } from "./run.js";
import { threadOf } from "./run-threads.js";
import { replyShown, reportNotice, reportOf, runFailure } from "./run-reply.js";
import { reviewKey, reviewOf } from "./run-review.js";
import {
  freshAgent,
  noteStatus,
  planProgress,
  runSummary,
  threadKey,
  turnLabel,
} from "./status.js";
import { threadActions } from "./run-dialog-actions.js";
import { followUpForm } from "./run-dialog-follow.js";
import {
  detailNav,
  ended,
  listedOf,
  notice,
  runSpan,
  section,
  stepCount,
} from "./run-dialog-parts.js";
import { reviewViews } from "./run-dialog-review.js";
import { stepViews } from "./run-dialog-steps.js";
import { runIdsOf, turnBehindStage } from "./work-tree-pipeline.js";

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
// Architecture diagram, else "ready"; `showChangeMap(from, to)` shows it; `pipelines()` gives the
// lanes (plan-gate.js).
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
  pipelines,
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
  // `{ root, form, update(latest, behind), written(), hasDraft(), hold(action) }`.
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

  const { checksSection, stepsSection, stepDetail } = stepViews({
    store,
    openDetail,
    moveStep,
    detailHeader,
    leaveFor,
    openFile,
    stream: (write) => streamed.push(write),
  });
  const { reviewPanel, findingDetail } = reviewViews({
    cited,
    openMemory,
    openDetail,
    detailHeader,
  });
  const { actionBar } = threadActions({
    store,
    pick,
    reviewerChoices,
    busyThread,
    isLaneUnfinished,
    onlyHereOf,
    leaveFor,
    drawDetail,
    showChanges,
    changeMapState,
    showChangeMap,
  });

  // Whether run `id` is of a lane, any stage or try of it, that is not done: stopped, failed, or
  // waiting for the engineer.
  function isLaneUnfinished(id) {
    const lane = (pipelines() ?? []).find((pipeline) => runIdsOf(pipeline).includes(id));

    return Boolean(lane) && lane.status !== "completed";
  }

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
    if (what.kind === "run") {
      wantRelatedRuns(what.id);
      const behind = turnBehindStage(what.id, pipelines(), store.knownViews());
      if (behind) wantRelatedRuns(behind.turn.id);
    }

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

  // The run under way of the thread that starts at run `root`: a reviewer's run is one of its own.
  function liveIn(root) {
    if (root.review) return isLive(root) ? root : undefined;

    return liveOf(root.id);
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

    const { missing, stamp, draw } = drawings[detail.kind](view);
    if (missing) return drawPlaceholder(missing);

    if (drawnFrom(stamp)) {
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

  // Whether the dialog was last drawn from `stamp`, which holds all that shows.
  const drawnFrom = (stamp) =>
    detailDrawn !== null && stamp.every((part, i) => part === detailDrawn[i]);

  // What the dialog draws of `view`, the run of `detail`, by its kind: `{ stamp, draw() }`, or
  // `{ missing }`, why there is nothing to draw.
  const drawings = { run: runDrawing, finding: findingDrawing, step: stepDrawing };

  function runDrawing(view) {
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
      pickKey(pick, root.id),
    ];
    const behind = turnBehindStage(root.id, pipelines(), store.knownViews());
    const live = liveIn(root);
    const waitingForce = syncForceState(live);
    const liveKey = `${live?.id}:${live?.status}:${waitingForce}`;
    const memoryKey = memory.key((thread.at(-1) ?? root).id);
    const citedKey = cited.key(citedIds(review));
    const stamp = [
      `run:${root.id}`,
      threadKey(thread),
      JSON.stringify(shown),
      liveKey,
      busyThread(root.id),
      isLaneUnfinished(root.id),
      behind ? `${behind.turn.id}:${behind.turn.agent}:${busyThread(behind.thread)}` : "",
      memoryKey,
      citedKey,
      // An analysis read since, or deleted, changes the Change map button.
      changeMapState(),
    ];

    return {
      stamp,
      draw: () => runDetail(root, notes, review, thread, record, rereading),
    };
  }

  function findingDrawing(view) {
    const review = reviewOf(view.id, store.knownViews());
    const finding = review?.findings.find((item) => item.id === detail.finding);
    if (!finding) return { missing: `${detail.finding} is not in ${view.id}'s review.` };

    const stamp = [
      `finding:${view.id}:${finding.id}`,
      JSON.stringify(finding),
      cited.key(finding.memory ? [finding.memory] : []),
    ];

    return { stamp, draw: () => findingDetail(view, finding) };
  }

  function stepDrawing(view) {
    const listed = listedOf(view);
    const at = listed.findIndex(({ key }) => key === detail.key);
    if (at < 0) return { missing: `This step is not in ${view.id}.` };

    const { item, index, number } = listed[at];
    const place = {
      number,
      count: stepCount(listed),
      isFirst: at === 0,
      isLast: at === listed.length - 1,
    };
    // An answer as JSON, compared by its content: a question's is an object, and a fold
    // made from the whole run again (run-fold.js, `foldRun`) builds a new one.
    const answer = JSON.stringify(item.answer);
    const stamp = [
      `${view.id}:${detail.key}`,
      // The nav's "Step N of M" and its buttons: a live run adds steps after this one.
      `${at}/${listed.length}`,
      item.status,
      // A non-zero exit fails a call its status calls completed (run.js, `toolRow`).
      item.exit,
      item.output,
      // A thought streams in place (`streamed`) rather than rebuilding the dialog.
      item.type === "thought" ? "" : item.text,
      answer,
      isLive(view),
    ];

    return { stamp, draw: () => stepDetail(view, item, place, index) };
  }

  // The dialog for `detail` with only `text` in it: why its run, finding or step is not shown.
  function drawPlaceholder(text) {
    const stamp = ["placeholder", detail.id, detail.kind, text];
    if (drawnFrom(stamp)) return;

    detailDrawn = stamp;
    streamed = [];
    const body = el("div", "note-dialog-body");
    body.append(el("p", "run-detail-placeholder", text));
    detailEl.replaceChildren(detailHeader(null, detail.id, ""), body);
  }

  function moveStep(by) {
    const view = store.byId(detail.id);
    if (!view) return;

    const listed = listedOf(view);
    const next = listed[listed.findIndex(({ key }) => key === detail.key) + by];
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
  function runDetail(view, notes, review, thread, record, rereading = false) {
    const latest = thread.at(-1) ?? view;
    const body = el("div", "note-dialog-body run-detail-body");
    // A reviewer's run says which run it reviews, and leads back to it.
    if (view.review) {
      const { of, reviewer, reviewers: count } = view.review;
      const role =
        count > 1 && reviewer === count
          ? "judges the findings and makes the changes"
          : "proposes findings, read-only";
      const back = () => openDetail({ kind: "run", id: of });
      body.append(detailNav(of, back, `Reviewer ${reviewer} of ${count} of ${of}: ${role}`));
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
      summary.append(notice(stands.failure));
    }

    if (latest.problem) summary.append(notice(latest.problem));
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
    const title = `${runSpan(view, latest)} · ${view.agent}`;
    const live = liveIn(view);
    const actions = live ? [stopButton(live)] : [];
    const head = detailHeader(statusIcon(iconKind(latest)), title, status(), actions);
    const where = head.querySelector(".note-dialog-where");
    streamed.push(() => {
      where.textContent = status();
    });

    return [head, body];
  }

  // Stops `live`, the thread's run under way. A second Stop from 3 s after the first ends an
  // agent that did not stop (src/run.rs, "Stopping"); sooner, it is the same request.
  function stopButton(live) {
    const button = plainButton("button stop", "Stop");
    const stop = () => store.stop(live.id);

    // Stop asks once more, as every Stop does (issue #364); Force stop, offered only after
    // a confirmed Stop, acts at once.
    if (live.status !== "cancelling") {
      button.title = `Stop ${live.id} (hold, or click twice)`;
      actOnSecondClick(button, {
        ...confirmOf.runDialogStop(live.id),
        arm: () => {
          button.textContent = "Confirm stop";
        },
        disarm: () => {
          button.textContent = "Stop";
        },
        act: stop,
      });

      return button;
    }

    button.addEventListener("click", stop);
    button.disabled = syncForceState(live);
    if (button.disabled) {
      const seconds = Math.max(1, Math.ceil((forceState.at - Date.now()) / 1000));
      button.textContent = "Stopping…";
      button.title = `Waiting ${seconds}s before Force stop is available`;
    } else {
      button.textContent = "Force stop";
      button.title = `Force stop ${live.id}`;
    }

    return button;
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

    const listed = thread.map((turn) => ({ turn, items: listedOf(turn) }));
    if (listed.some(({ items }) => items.length > 0)) {
      tabs.push({
        key: "steps",
        label: "Steps",
        count: listed.reduce((sum, { items }) => sum + stepCount(items), 0),
        draw: () =>
          listed
            .filter(({ items }) => items.length > 0)
            .map(({ turn, items }) => stepsSection(turn, items, thread.length > 1)),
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
        part.append(section(`${turn.agent} · ${turn.id}`, notice(why)));
      } else if (isLive(turn)) {
        part.append(
          section(
            `${turn.agent} · ${turn.id}`,
            el("div", "muted", "Working: Steps shows what it does."),
          ),
        );
      }

      const report = reportNotice(turn);
      if (report) part.append(notice(report));
      if (turn.effort?.notice) part.append(notice(turn.effort.notice));
      if (turn.memoryNotice) part.append(notice(turn.memoryNotice));
      // The latest turn's problem is in the summary above already.
      if (turn.problem && turn !== latest) part.append(notice(turn.problem));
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
        const button = plainButton(`run-card ${card.kind}`);
        button.append(
          statusIcon(card.kind),
          el("span", `run-card-text run-note-status tone-${card.tone}`, card.label),
          el("span", "run-note-where", card.where),
          el("span", "note-id", card.id),
        );
        button.disabled = card.label === "Deleted";
        button.addEventListener("click", () => leaveFor(() => openNote(card.id)));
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

  // The box that sends a follow-up to the thread's latest run, `latest`: one per thread. From a
  // pipeline's stage it goes to the pipeline's latest turn, whose dialog then opens, as the
  // stage's never shows what is sent.
  function followUpBox(root, latest) {
    if (following?.root !== root.id) {
      const onSentBehind = ({ id }) => {
        const isShown = detail?.kind === "run" && detail.id === root.id;
        if (isShown && !following?.hasDraft()) openDetail({ kind: "run", id });
      };
      following = followUpForm({ store, root, latest, busyThread, onSentBehind, onError });
    }
    following.update(latest, turnBehindStage(root.id, pipelines(), store.knownViews()));

    return following.form;
  }

  // Closes the dialog and runs `act`, unless a follow-up being written holds it.
  function leaveFor(act) {
    if (holdDraft("leaving it")) return;

    detailEl.close();
    act();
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

  return { open: openDetail, draw: drawDetail, closeIfGone, holdDraft, busyThread };
}
