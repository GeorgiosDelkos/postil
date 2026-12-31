// The map's analysis run: starting one, the strip that follows it, and the check of HEAD that
// starts the forced update.

import { confirmOf } from "./confirm-keys.js";
import { runProblem } from "./diagram.js";
import { el, errorText, plainButton } from "./dom.js";
import { fetchFromCommit } from "./first-commit.js";
import { isLive } from "./run.js";
import { actOnSecondClick } from "./second-click.js";

// `view` is the map's state (diagram-view.js), of which this keeps `retry`, `check` and `forced`,
// and sets `runId` to a run it starts; `strip` is the element under the tools, and `runs` the run
// panel (run-panel.js). `diagrams()` gives the diagrams shown, `load()` reads the analysis again,
// and `render()` draws the map.
export function diagramRun({ view, strip, runs, diagrams, load, render, onError }) {
  // Every check of HEAD is numbered too, and a reply older than one applied is dropped.
  let checkAsked = 0;
  let checkShown = 0;

  // The analysis run under way in this window: the one this page started, or one found among
  // the live runs after a reload.
  function liveRun() {
    const tracked = view.runId && runs.byId(view.runId);
    if (tracked && isLive(tracked)) return tracked;
    return runs.liveRuns().find((run) => run.analysis) ?? null;
  }

  // Whether the strip offers the Update of a checkout on another history: the last check found
  // `checked` gone or no ancestor of HEAD, no change map is shown, no analysis runs, and there
  // is an Architecture.
  function divergedShown() {
    return (
      !view.change &&
      !liveRun() &&
      view.check?.state === "diverged" &&
      diagrams().some((diagram) => diagram.kind === "architecture")
    );
  }

  // Starts an analysis run as `request` asks at `route`, and resolves to whether it started.
  // An Update with nothing to send on another history starts none: it moved `checked` (src/
  // run.rs, `Runner::analyze`), and the analysis is read again.
  // One start at a time: a double click, or Enter twice in the Trace box, sends one, not a
  // second the process would refuse with a confusing error. A failure is said, never left
  // as an unhandled rejection.
  let starting = false;
  async function startRun(route, request) {
    if (starting) return false;
    starting = true;
    try {
      return await sendStart(route, request);
    } catch (error) {
      onError(errorText(error));
      return false;
    } finally {
      starting = false;
    }
  }

  async function sendStart(route, request) {
    const response = await fetchFromCommit(route, {
      method: "POST",
      body: JSON.stringify(request),
    });
    if (!response.ok) {
      onError(await response.text());

      return false;
    }

    const { run } = await response.json();

    // A check sent before the start answers for the commit before: its reply is dropped.
    checkShown = ++checkAsked;
    view.check = null;
    view.forced = null;
    if (run === null) {
      await load();
      render();

      return true;
    }

    view.runId = run;
    view.retry = { route, request };
    await runs.started();
    render();

    return true;
  }

  // Analyze deeper on `of`, a node id or a path.
  function analyzeDeeper(of) {
    return startRun("api/analysis", { kind: "deeper", of });
  }

  let stripKey = null;

  // The strip under the tools (`stripNow`), built again only when what it says changes.
  function renderStrip() {
    const { key, build } = stripNow();
    if (key === stripKey) return;

    stripKey = key;
    const parts = build();
    strip.hidden = parts.length === 0;
    strip.replaceChildren(...parts);
  }

  // What the strip says now: the run under way, with Open run and Stop; the checkout on another
  // history, with Update; why the forced update could not start; or why the last run stored
  // nothing, with Open run and Retry. `{ key, build }`: `key` changes when it does, and
  // `build()` gives its elements.
  function stripNow() {
    const live = liveRun();
    if (live) {
      const commit = view.forced?.run === live.id ? view.forced.commit : "";
      const status = commit ? `Updating after ${commit}…` : `Analyzing with ${live.agent}…`;

      return {
        key: `live:${live.id}:${live.agent}:${commit}`,
        build: () => [
          el("span", "map-run-dot"),
          el("span", "map-run-status", status),
          stripButton("Open run", () => runs.openRun(live.id)),
          stopButton(live.id),
        ],
      };
    }

    if (divergedShown()) {
      return {
        key: "diverged",
        build: () => {
          const update = stripButton("Update", () => startRun("api/analysis/update", {}));
          update.classList.add("map-update");
          update.title =
            "Asks the Analyzer again for what is outdated here, and compares from here on";

          return [el("span", "map-run-status", "The checkout moved to another history."), update];
        },
      };
    }

    const problemText = (text, failed = "") =>
      el("span", `map-run-status map-run-problem${failed}`, text);
    if (view.check?.state === "blocked") {
      const { reason } = view.check;

      return { key: `blocked:${reason}`, build: () => [problemText(reason)] };
    }

    const ended = view.runId ? runs.byId(view.runId) : null;
    const problem = ended && runProblem(ended);
    if (!problem) return { key: "empty", build: () => [] };

    return {
      key: `ended:${ended.id}:${problem}:${Boolean(view.retry)}`,
      build: () => {
        const parts = [
          problemText(problem, " is-failed"),
          stripButton("Open run", () => runs.openRun(ended.id)),
        ];
        if (view.retry) {
          const { route, request } = view.retry;
          parts.push(stripButton("Retry", () => startRun(route, request)));
        }

        return parts;
      },
    };
  }

  function stripButton(text, act) {
    const button = plainButton("button", text);
    button.addEventListener("click", act);

    return button;
  }

  // The strip's Stop of the analysis run `id`: it asks once more, as every Stop does, and
  // stays armed across a redraw of the strip (issue #364).
  function stopButton(id) {
    const button = plainButton("button", "Stop");
    button.title = "Stop the analysis (hold, or click twice)";
    actOnSecondClick(button, {
      ...confirmOf.mapRunStop(id),
      arm: () => {
        button.textContent = "Confirm stop";
      },
      disarm: () => {
        button.textContent = "Stop";
      },
      act: () => runs.stopRun(id),
    });

    return button;
  }

  // Compares the analysis with HEAD (`POST api/analysis/check`, src/analysis/check.rs), which
  // starts the forced update when commits broke the Architecture or added a file no node
  // covers. Skips while the Map pane is closed so background focus refreshes never trigger
  // surprise Analyzer LLM spend.
  async function check() {
    if (!view.shown) return;

    if (view.analysis.status !== "ready") {
      view.check = null;

      return;
    }

    const number = ++checkAsked;
    const response = await fetch("api/analysis/check", { method: "POST" });
    if (!response.ok) {
      const problem = await response.text();
      // An analysis that cannot be read says so in the pane already.
      if (view.analysis.status !== "error") onError(problem);

      return;
    }

    const reply = await response.json();
    // A run that started is followed whatever the order of the replies: no later reply names it.
    if (reply.state === "updated") {
      checkShown = Math.max(checkShown, number);
      view.forced = { run: reply.run, commit: reply.commit };
      view.runId = reply.run;
      view.retry = { route: "api/analysis/update", request: {} };
      view.check = null;
      await runs.started();
      render();

      return;
    }

    if (number < checkShown) return;

    checkShown = number;
    view.check = reply.state === "diverged" || reply.state === "blocked" ? reply : null;
    render();
  }

  return { liveRun, divergedShown, startRun, analyzeDeeper, renderStrip, check };
}
