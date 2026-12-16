// Middle-column Rich Interactive Timeline view for the Unified Hub.
// Renders the selected item's Hero strip + vertical milestone cards (each showing live status,
// subline telemetry, Review/CI/Tests/Judge chips, previews, and action hints), supports
// ArrowUp/ArrowDown stage selection, "Jump to active stage" recovery, and a slim 56px clickable
// milestone rail mode when the engineer expands the Right Action Workbench.

import { el, uiIcon, webUrl } from "./dom.js";
import {
  TIMELINE_DEFAULT_WIDTH,
  clampTimelineWidth,
  resolveInspectedStage,
} from "./timeline-model.js";

const STATE_GLYPH = {
  done: "✓",
  active: "●",
  attention: "!",
  failed: "✕",
  upcoming: "○",
  skipped: "–",
};

const STATE_LABEL = {
  done: "Done",
  active: "Live",
  attention: "Needs you",
  failed: "Failed",
  upcoming: "Upcoming",
  skipped: "Skipped",
};

function heroKindMeta(item) {
  if (item.kind === "pr") {
    return item.hubItem?.isDraft
      ? { icon: "prDraft", cls: "kind-pr kind-pr-draft", label: `Draft PR #${item.number}` }
      : { icon: "pr", cls: "kind-pr", label: `PR #${item.number}` };
  }
  if (item.kind === "issue") {
    return { icon: "issue", cls: "kind-issue", label: `Issue #${item.number}` };
  }
  if (item.kind === "plan") {
    return { icon: "plan", cls: "kind-plan", label: `Plan ${item.plan?.id ?? ""}`.trim() };
  }
  if (item.kind === "open-notes") {
    return { icon: "note", cls: "kind-local", label: "Margin Notes" };
  }
  return { icon: "terminal", cls: "kind-local", label: item.threadId ?? "Local Run" };
}

// Renders the Middle Column content (`hero` + vertical `<ol class="hub-timeline-list">`) into
// `containerEl` for `item` and its computed `timeline`.
export function renderTimelineColumn(
  containerEl,
  {
    item,
    timeline,
    manualStageId = null,
    collapsed = false,
    onSelectStage,
    onJumpActive,
    onToggleCollapse,
  },
) {
  containerEl.classList.toggle("timeline-collapsed", collapsed);

  if (!item || !timeline) {
    containerEl.replaceChildren(
      el(
        "div",
        "hub-timeline-empty",
        "Pick an issue, PR, plan, or local task on the left to see its lifecycle timeline.",
      ),
    );
    return null;
  }

  const { stage: selectedStage, isManual } = resolveInspectedStage(timeline, manualStageId);
  const selectedId = selectedStage?.id ?? null;

  const frag = document.createDocumentFragment();

  // Slim 56px Milestone Rail mode: compact expand toggle at top + clickable numbered medallions.
  if (collapsed) {
    const expandBtn = el("button", "icon-button hub-timeline-rail-toggle");
    expandBtn.type = "button";
    expandBtn.dataset.focusKey = "timeline-collapse";
    expandBtn.title = "Expand timeline (⌥⌘B)";
    expandBtn.setAttribute("aria-label", "Expand timeline");
    expandBtn.append(uiIcon("chevronRight"));
    expandBtn.addEventListener("click", () => onToggleCollapse?.(false));

    const railList = el("ol", "hub-timeline-rail-list");
    railList.setAttribute("role", "listbox");
    railList.setAttribute("aria-label", `${item.title} lifecycle milestones`);

    const railButtons = [];
    timeline.stages.forEach((stage, idx) => {
      const li = el("li", `hub-timeline-rail-item state-${stage.state}`);
      li.setAttribute("role", "presentation");
      if (stage.id === selectedId) li.classList.add("is-selected");
      if (stage.id === timeline.activeStageId) li.setAttribute("aria-current", "step");

      const btn = el("button", `hub-timeline-medallion state-${stage.state}`);
      btn.type = "button";
      btn.setAttribute("role", "option");
      btn.dataset.stageId = stage.id;
      btn.dataset.focusKey = `timeline-stage:${stage.id}`;
      btn.setAttribute("aria-selected", String(stage.id === selectedId));
      btn.title = `${stage.index}. ${stage.title} — ${stage.headline}`;
      btn.setAttribute("aria-label", `${stage.index}. ${stage.title}: ${stage.headline}`);
      btn.append(el("span", "hub-timeline-glyph", STATE_GLYPH[stage.state] ?? "○"));
      btn.addEventListener("click", () => onSelectStage?.(stage.id));
      btn.addEventListener("keydown", (event) => {
        if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
        event.preventDefault();
        const delta = event.key === "ArrowDown" ? 1 : -1;
        const next = railButtons[(idx + delta + railButtons.length) % railButtons.length];
        if (next) {
          next.focus();
          onSelectStage?.(next.dataset.stageId);
        }
      });
      railButtons.push(btn);
      li.append(btn);

      if (idx < timeline.stages.length - 1) {
        const connector = el("span", "hub-timeline-rail-connector");
        connector.setAttribute("aria-hidden", "true");
        if (stage.state === "done") connector.classList.add("is-done");
        li.append(connector);
      }
      railList.append(li);
    });

    frag.append(expandBtn, railList);
    containerEl.replaceChildren(frag);
    return selectedStage;
  }

  // Full Middle Timeline Header (Hero Strip): item kind, repo, title, overall status, collapse btn.
  const hero = el("header", "hub-timeline-hero");
  const heroTop = el("div", "hub-timeline-hero-top");
  const meta = heroKindMeta(item);
  const kindBadge = el("span", `hub-kind-pill ${meta.cls}`);
  kindBadge.append(uiIcon(meta.icon, "hub-meta-icon"), el("span", "", meta.label));
  heroTop.append(kindBadge);

  if (item.repoName) {
    heroTop.append(el("span", "hub-timeline-repo", item.repoName));
  }

  const heroActions = el("div", "hub-timeline-hero-actions");
  const ghUrl = webUrl(item.hubItem?.url || item.linkedPrItem?.url || "");
  if (ghUrl) {
    const ext = el("a", "hub-timeline-ext-link", "GitHub ↗");
    ext.href = ghUrl;
    ext.rel = "noopener noreferrer";
    heroActions.append(ext);
  }
  const collapseBtn = el("button", "icon-button hub-timeline-collapse-btn");
  collapseBtn.type = "button";
  collapseBtn.dataset.focusKey = "timeline-collapse";
  collapseBtn.title = "Collapse timeline to milestone rail (⌥⌘B)";
  collapseBtn.setAttribute("aria-label", "Collapse timeline to milestone rail");
  collapseBtn.append(uiIcon("chevronLeft"));
  collapseBtn.addEventListener("click", () => onToggleCollapse?.(true));
  heroActions.append(collapseBtn);
  heroTop.append(heroActions);

  const heroTitle = el("h2", "hub-timeline-title", item.title || meta.label);
  const heroStatus = el("div", `hub-timeline-status tone-${timeline.tone}`);
  heroStatus.append(
    el("span", "hub-timeline-status-dot"),
    el("span", "hub-timeline-status-text", timeline.headline),
  );

  hero.append(heroTop, heroTitle, heroStatus);

  if (isManual) {
    const activeObj = timeline.stages.find((s) => s.id === timeline.defaultStageId);
    const jumpBar = el("div", "hub-timeline-jump-bar");
    const jumpBtn = el(
      "button",
      "button hub-timeline-jump-btn",
      `Jump to active: ${activeObj?.title ?? "Current stage"} →`,
    );
    jumpBtn.type = "button";
    jumpBtn.dataset.focusKey = "timeline-jump";
    jumpBtn.addEventListener("click", () => onJumpActive?.());
    jumpBar.append(jumpBtn);
    hero.append(jumpBar);
  }

  // Spacious vertical timeline cards.
  const list = el("ol", "hub-timeline-list");
  list.setAttribute("role", "listbox");
  list.setAttribute("aria-label", "Item lifecycle timeline");

  const stageButtons = [];
  timeline.stages.forEach((stage, idx) => {
    const li = el("li", `hub-timeline-step state-${stage.state}`);
    li.setAttribute("role", "presentation");
    if (stage.id === selectedId) li.classList.add("is-selected");
    if (stage.id === timeline.activeStageId) li.setAttribute("aria-current", "step");

    // Left vertical rail track: medallion + vertical connector line to next milestone.
    const rail = el("div", "hub-timeline-rail");
    rail.setAttribute("aria-hidden", "true");
    const dot = el("span", `hub-timeline-dot state-${stage.state}`);
    dot.textContent = STATE_GLYPH[stage.state] ?? "○";
    rail.append(dot);
    if (idx < timeline.stages.length - 1) {
      const line = el("span", "hub-timeline-line");
      if (stage.state === "done") line.classList.add("is-done");
      rail.append(line);
    }

    // Clickable rich milestone card.
    const card = el("button", `hub-timeline-card state-${stage.state}`);
    card.type = "button";
    card.setAttribute("role", "option");
    card.dataset.stageId = stage.id;
    card.dataset.focusKey = `timeline-stage:${stage.id}`;
    card.setAttribute("aria-selected", String(stage.id === selectedId));
    if (stage.id === selectedId) card.classList.add("is-selected");

    const cardHead = el("div", "hub-timeline-card-head");
    const stepNum = el("span", "hub-timeline-step-num", `${stage.index}.`);
    const titleEl = el("span", "hub-timeline-card-title", stage.title);
    const pill = el(
      "span",
      `hub-timeline-state-pill state-${stage.state}`,
      STATE_LABEL[stage.state] ?? "",
    );
    cardHead.append(stepNum, titleEl, pill);
    card.append(cardHead);

    if (stage.headline) {
      card.append(el("div", "hub-timeline-card-headline", stage.headline));
    }
    if (stage.subline) {
      card.append(el("div", "hub-timeline-card-subline", stage.subline));
    }
    if (stage.chips?.length > 0) {
      const chipRow = el("div", "hub-timeline-chips");
      for (const chip of stage.chips) {
        chipRow.append(el("span", `hub-timeline-chip tone-${chip.tone || "neutral"}`, chip.label));
      }
      card.append(chipRow);
    }
    if (stage.preview) {
      card.append(el("p", "hub-timeline-card-preview", stage.preview));
    }
    if (stage.actionHint) {
      card.append(el("div", "hub-timeline-card-cta", stage.actionHint));
    }

    card.addEventListener("click", () => onSelectStage?.(stage.id));
    card.addEventListener("keydown", (event) => {
      if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
      event.preventDefault();
      const delta = event.key === "ArrowDown" ? 1 : -1;
      const next = stageButtons[(idx + delta + stageButtons.length) % stageButtons.length];
      if (next) {
        next.focus();
        onSelectStage?.(next.dataset.stageId);
      }
    });
    stageButtons.push(card);

    li.append(rail, card);
    list.append(li);
  });

  const body = el("div", "hub-timeline-scroll");
  body.append(list);

  frag.append(hero, body);
  containerEl.replaceChildren(frag);
  return selectedStage;
}

// Wires pointer + keyboard drag resizing on the vertical divider between the Middle Timeline and
// Right Action Workbench.
export function bindTimelineDivider(dividerEl, { getShellWidth, getWidth, onChange, onReset }) {
  if (!dividerEl) return;

  dividerEl.addEventListener("dblclick", () => {
    onReset?.(TIMELINE_DEFAULT_WIDTH);
  });

  dividerEl.addEventListener("keydown", (event) => {
    if (event.key !== "ArrowLeft" && event.key !== "ArrowRight") return;
    event.preventDefault();
    const step = event.shiftKey ? 48 : 16;
    const delta = event.key === "ArrowRight" ? step : -step;
    onChange?.(clampTimelineWidth(getWidth() + delta, getShellWidth()));
  });

  dividerEl.addEventListener("pointerdown", (startEvent) => {
    if (startEvent.button !== 0) return;
    startEvent.preventDefault();
    const startX = startEvent.clientX;
    const startWidth = getWidth();
    dividerEl.setPointerCapture?.(startEvent.pointerId);
    document.body.classList.add("resizing");

    const onMove = (moveEvent) => {
      const next = clampTimelineWidth(startWidth + (moveEvent.clientX - startX), getShellWidth());
      onChange?.(next);
    };
    const onEnd = () => {
      document.body.classList.remove("resizing");
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", onEnd);
      window.removeEventListener("pointercancel", onEnd);
    };
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", onEnd);
    window.addEventListener("pointercancel", onEnd);
  });
}
