// The tray's Run tab, its header, and the light on its button. The tab
// lists the runs, one small card each, newest first; a card opens the run's dialog
// (run-dialog.js). What needs an answer now shows above the runs.

import { permissionCard } from "./dialog-parts.js";
import { confirmOf } from "./confirm-keys.js";
import { el, plainButton, statusIcon } from "./dom.js";
import { rolled } from "./motion.js";
import { openingCard } from "./run-dialog-parts.js";
import { actOnSecondClick } from "./second-click.js";
import { agentLogoIcon } from "./ui-icons.js";
import { foldRun } from "./run-fold.js";
import { CHECK_MARKS, CHECK_TITLES } from "./run-checks.js";
import { elapsed, iconKind, isLive, openQuestion, stopKey } from "./run.js";
import { checksOf, collectRunThreads, runCardLine, runWork } from "./runs-overview.js";

// The Run tab's light for a run's tone; a run that ended well or was stopped has none.
const DOT_CLASSES = { attention: "", busy: "live", failed: "is-critical" };

// `store` holds the runs (run-store.js) and `dialog` is the run dialog (run-dialog.js).
// `panelEl` is the Run tab's body, `headerEl` the tray header's run part, `tabEl` and
// `dotEl` the tab and its light. `pipelines()` gives the lanes (plan-gate.js), and `repo()` the
// open project's folder, or null.
export function runTab({ store, dialog, panelEl, headerEl, tabEl, dotEl, pipelines, repo }) {
  let clock = null;

  // The tray header's nodes, `{ key, title, stop }`, built by `renderHeader`.
  let header = null;

  // When Stop starts to end the agent, by this page's clock; null unless it is stopping.
  let forceAt = null;

  // The drawn cards by key, each with the signature it was drawn from: a card whose
  // signature is unchanged keeps its node.
  let views = new Map();
  let drawnRun = null;

  // The header's Stop: stops the latest run, the one the header shows, never one it does not
  // (another thread's stops from its dialog). It asks the agent to stop. Once the Rust process
  // would force it (forceAt), Stop ends it (src/run.rs, "Stopping"); sooner, the Rust process
  // takes it as the same request.
  function stopLatest() {
    const run = store.run();
    if (!isLive(run)) return Promise.resolve();
    if (run.status === "cancelling" && !forceable()) return Promise.resolve();

    return store.stop(run.id);
  }

  // Escape, or a spoken "stop": presses the header's Stop, so it asks once more as a click
  // does, and a second press within the wait confirms it (issue #364). Returns the id of the
  // run it now asks about, for a caller whose engineer may not see the header, else null.
  function stop() {
    const pressed = header?.stop;
    if (pressed && !pressed.button.disabled) pressed.button.click();

    return pressed?.asks() ? store.run().id : null;
  }

  function stopClock() {
    clearInterval(clock);
    clock = null;
  }

  function forceable() {
    return forceAt !== null && Date.now() >= forceAt;
  }

  function render() {
    const run = store.run();
    if (drawnRun !== (run?.id ?? null)) {
      drawnRun = run?.id ?? null;
      forceAt = null;
    }

    renderStatus();
    renderHeader();
    const ids = store.ids();
    const list = ids.length ? ids : run ? [run.id] : [];
    const wanted = [];
    // What needs an answer now shows above the runs, for each live run: a question, as a card
    // that opens the run's dialog where it is answered, and a permission request Postil could
    // not answer.
    for (const live of store.liveRuns()) {
      const items = foldRun(live.entries).items;
      const question = openQuestion(items);
      if (question) {
        const key = `question:${live.id}:${question.request}`;
        wanted.push([key, question.message, () => needsYouCard(live, question)]);
      }

      for (const item of items) {
        if (item.type !== "permission" || item.answer !== undefined) continue;
        const key = `permission:${live.id}:${item.request}`;
        wanted.push([
          key,
          item.title,
          () => permissionCard(live, item, store.answer, `Permission needed · ${live.id}`),
        ]);
      }
    }

    // Reviewers' runs show inside the run they review, and follow-ups inside the run they follow,
    // not here. An analysis run is not a run of notes: the map shows it (8.3); nor is a memory
    // draft, whose dialog is the Remember dialog (remember-dialog.js). A run not read yet is left
    // out until it is, since it may be one; a run that could not be read shows its card, which says
    // why. The newest runs are listed, and any older thread roots that have a live run or a recent
    // follow-up, so active threads never disappear behind newer analysis or review runs: the same
    // threads the Runs view lists (runs-overview.js, `collectRunThreads`).
    const shown = collectRunThreads({
      ids,
      run,
      byId: store.byId,
      knownViews: store.knownViews(),
      liveRuns: store.liveRuns(),
      liveThread: store.liveThread,
      failure: store.failure,
    });
    // No run of notes, and nothing waits for an answer.
    if (shown.length === 0 && wanted.length === 0) {
      views = new Map();
      const empty = "No run yet. Send notes to an agent to start one.";
      panelEl.replaceChildren(el("div", "empty", empty));
      dialog.closeIfGone(list);
      // An open dialog draws again, as after any other update: it may show a run this tab does
      // not list, such as an analysis.
      dialog.draw();

      return;
    }

    // A question alone, of an analysis run, has no runs to name.
    if (shown.length > 0) {
      const label = shown.length === 1 ? "Run" : `Runs · ${shown.length}`;
      wanted.push(["label", label, () => rolled(el("div", "run-label", label), "runs", repo())]);
    }

    for (const { id, root: view, latest } of shown) {
      const checks = view ? checksOf(latest) : null;
      const work = view ? runWork(view, pipelines()) : "";
      const line = view ? runCardLine(latest, pipelines()) : null;
      const sig = view
        ? JSON.stringify([latest.id, latest.status, view.agent, work, line, checks])
        : (store.failure(id) ?? "loading");
      wanted.push([`run:${id}`, sig, () => runCard(id, view, latest, checks, work, line)]);
    }

    const next = new Map();
    const nodes = wanted.map(([key, sig, build]) => {
      const drawn = views.get(key);
      const node = drawn?.sig === sig ? drawn.node : build();
      next.set(key, { sig, node });

      return node;
    });
    views = next;

    // Only nodes out of place move.
    nodes.forEach((node, index) => {
      if (panelEl.childNodes[index] !== node) {
        panelEl.insertBefore(node, panelEl.childNodes[index] ?? null);
      }
    });
    while (panelEl.childNodes.length > nodes.length) panelEl.lastChild.remove();
    dialog.closeIfGone(list);
    dialog.draw();
  }

  // The card of a question waiting for the engineer: it opens the run's dialog.
  function needsYouCard(view, question) {
    const logo = agentLogoIcon(view.agent);
    const parts = [
      statusIcon("needs"),
      ...(logo ? [logo] : []),
      el("span", "run-card-text", `${view.agent} has a question: ${question.message}`),
      el("span", "run-id", view.id),
    ];

    return openingCard("run-card needs", parts, () => dialog.open({ kind: "run", id: view.id }));
  }

  // A run's card: its status, id, agent and notes, in one line. The status is its thread's
  // latest run's, `latest`: the run itself, or its last follow-up, as its lane tells it
  // (`line`, `runCardLine`). `checks` is `latest`'s worst claimed check (`checksOf`), or null,
  // and `work` what it is of (`runWork`).
  function runCard(id, view, latest, checks, work, line) {
    if (!view) {
      const button = plainButton("run-card run-entry");
      button.disabled = true;
      const problem = store.failure(id);
      button.append(statusIcon(problem ? "failed" : "stopped"), el("span", "run-id", id));
      const text = problem ? `Cannot be shown: ${problem}` : "Loading…";
      button.append(el("span", "run-card-text", text));
      if (problem) button.title = problem;

      return button;
    }

    const more = latest.id === view.id ? "" : `+${latest.id}`;
    const icon = line.tone === "failed" ? "failed" : iconKind(latest);
    const logo = agentLogoIcon(view.agent);
    const parts = [
      statusIcon(icon),
      el("span", "run-id", view.id),
      ...(logo ? [logo] : []),
      el("span", "run-card-text", [view.agent, work, more].filter(Boolean).join(" · ")),
    ];
    if (checks) {
      const mark = el("span", `run-evidence tool-state ${checks}`, CHECK_MARKS[checks]);
      mark.title = CHECK_TITLES[checks];
      parts.push(mark);
    }

    parts.push(el("span", `run-entry-status tone-${line.tone}`, line.word));
    const button = openingCard("run-card run-entry", parts, () => dialog.open({ kind: "run", id }));
    button.title = `${latest.id} · ${view.agent} · ${line.text}`;

    return button;
  }

  // The Run tab's light and hover text: which agent ran last and how it stands.
  function renderStatus() {
    const run = store.run();
    const { text, tone } = run ? runCardLine(run, pipelines()) : { text: "", tone: "idle" };
    tabEl.title = run ? `Run (${run.agent}: ${text})` : "Run";
    dotEl.hidden = !(tone in DOT_CLASSES);
    dotEl.className = `top-dot ${DOT_CLASSES[tone] ?? ""}`.trimEnd();
  }

  // The tray header: the latest run's status and, while it runs, its time and Stop. Its
  // nodes are kept while `stopKey` stays the same and changed in place, so Stop takes a
  // click while the run streams.
  function renderHeader() {
    const run = store.run();
    if (!run) {
      stopClock();
      header = null;
      headerEl.replaceChildren();

      return;
    }

    const key = stopKey(run);

    // As its card says it: Failed for a run that ended its turn while its stage failed.
    const { text, tone, word: wordText } = runCardLine(run, pipelines());
    const icon = tone === "failed" ? "failed" : iconKind(run);
    const titleSig = `${run.id}|${wordText}|${tone}|${icon}`;
    if (!header || header.key !== key) {
      stopClock();
      header = {
        key,
        titleSig: null,
        title: el("span", "run-title"),
        time: el("span", "run-time"),
        stop: key === null ? null : stopButton(run),
      };
      headerEl.replaceChildren(header.title, ...(header.stop ? [header.stop.button] : []));
    }

    header.title.title = `${run.id} · ${run.agent} · ${text}`;
    const tick = () => {
      if (document.hidden) return;
      const now = store.run();
      if (isLive(now) && header) {
        header.time.textContent = ` · ${elapsed(Date.now() / 1000 - now.startedAt)}`;
      }
    };
    if (header.titleSig !== titleSig) {
      header.titleSig = titleSig;
      const word = el("strong", `run-word tone-${tone}`, wordText);
      header.title.replaceChildren(statusIcon(icon), word, header.time);
    }

    tick();
    const stopping = isLive(run) && run.status === "cancelling";
    if (!stopping) forceAt = null;
    // The Rust process says how long until it would force the agent, so a reloaded page
    // offers Force stop as soon as the process would act on it.
    else forceAt ??= Date.now() + (run.forceIn ?? 0);

    const { stop: button } = header;
    if (!button) {
      stopClock();

      return;
    }

    button.label();
    if (!clock) {
      clock = setInterval(() => {
        if (document.hidden) return;
        tick();
        header?.stop?.label();
      }, 1000);
    }
  }

  // The header's Stop, for the live `run`: `label()` sets its word and whether it can be
  // pressed, in place and only when they differ, so the node under the pointer stays. With other
  // runs live too the word names the run, the only one of them it stops. Stop
  // asks once more (issue #364); the one drawn once the run is stopping offers Force stop at
  // one click.
  function stopButton(run) {
    const button = plainButton("button stop");
    const word = document.createTextNode("Stop");
    button.append(word, el("kbd", "", "esc"));
    if (run.status !== "cancelling") {
      // Not read from its word, which stays as it is once confirmed, until it is drawn again.
      let asking = false;
      const label = () => {
        const text = store.liveRuns().length > 1 ? `Stop ${run.id}` : "Stop";
        if (!asking && word.data !== text) word.data = text;
      };
      button.title = `Stop ${run.id} (hold, or click twice)`;
      actOnSecondClick(button, {
        ...confirmOf.runTabStop(run.id),
        arm: () => {
          asking = true;
          word.data = "Confirm stop";
        },
        disarm: () => {
          asking = false;
          label();
        },
        act: () => {
          asking = false;
          void stopLatest();
        },
      });

      return { button, label, asks: () => asking };
    }

    button.addEventListener("click", stopLatest);
    const label = () => {
      const stopping = store.run()?.status === "cancelling";
      const force = stopping && forceable();
      button.disabled = stopping && !force;
      const text = force ? "Force stop" : "Stop";
      if (word.data !== text) word.data = text;
    };

    return { button, label, asks: () => false };
  }

  return { render, stop };
}
