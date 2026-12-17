// Middle-column Smart-Density Interactive Timeline view for the Unified Hub.
// Renders a compact item header + vertical factory milestones: completed and upcoming stages
// stay razor-thin (1 row) while the active, needs-you, failed, or selected stage opens into a
// luminous card with semantic icons, telemetry chips, previews, and action hints.

import { el, uiIcon, webUrl } from "./dom.js";
import {
  TIMELINE_DEFAULT_WIDTH,
  clampTimelineWidth,
  resolveInspectedStage,
} from "./timeline-model.js";

const STAGE_ICON = {
  triage: "compass",
  plan: "plan",
  draft: "plan",
  implement: "bolt",
  fix: "bolt",
  run: "terminal",
  open_pr: "pr",
  publish: "rocket",
  review_ci: "shieldCheck",
  judge: "sparkles",
  peer_review: "shieldCheck",
  merge: "gitMerge",
  notes: "note",
  deliver: "rocket",
};

const ACTIVE_STATE_LABEL = {
  active: "Live",
  attention: "Needs you",
  failed: "Failed",
};

function stageIconName(stage) {
  if (stage.state === "done") return "check";
  if (stage.state === "failed") return "close";
  if (stage.state === "attention") return "alertCircle";
  return STAGE_ICON[stage.id] ?? "issue";
}

function railIconName(stage) {
  return STAGE_ICON[stage.id] ?? stageIconName(stage);
}

function heroKindMeta(item) {
  if (item.kind === "pr") {
    return item.hubItem?.isDraft
      ? { icon: "prDraft", cls: "kind-pr kind-pr-draft", label: `Draft #${item.number}` }
      : { icon: "pr", cls: "kind-pr", label: `#${item.number}` };
  }
  if (item.kind === "issue") {
    return { icon: "issue", cls: "kind-issue", label: `#${item.number}` };
  }
  if (item.kind === "plan") {
    return { icon: "plan", cls: "kind-plan", label: item.plan?.id ?? "Plan" };
  }
  if (item.kind === "open-notes") {
    return { icon: "note", cls: "kind-local", label: "Notes" };
  }
  return { icon: "terminal", cls: "kind-local", label: item.threadId ?? "Run" };
}

function compactMetaText(stage) {
  if (stage.chips?.length) return stage.chips[0].label;
  if (stage.state === "done" && stage.subline) {
    const short = stage.subline.split("·")[0]?.trim();
    if (short && short.length <= 20) return short;
  }
  return "";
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
        "Pick an issue, PR, plan, or local task on the left to inspect its factory timeline.",
      ),
    );
    return null;
  }

  const { stage: selectedStage, isManual } = resolveInspectedStage(timeline, manualStageId);
  const selectedId = selectedStage?.id ?? null;

  const frag = document.createDocumentFragment();

  // Slim 48px Milestone Rail mode: compact expand toggle at top + clickable icon medallions.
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
      btn.append(uiIcon(railIconName(stage), "hub-timeline-icon"));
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
        else if (stage.state === "active") connector.classList.add("is-active");
        li.append(connector);
      }
      railList.append(li);
    });

    frag.append(expandBtn, railList);
    containerEl.replaceChildren(frag);
    return selectedStage;
  }

  // Compact Timeline Header: kind badge, external link icon, title, and live status line.
  const hero = el("header", "hub-timeline-hero");
  const heroTop = el("div", "hub-timeline-hero-top");
  const meta = heroKindMeta(item);
  const kindBadge = el("span", `hub-kind-pill ${meta.cls}`);
  kindBadge.append(uiIcon(meta.icon, "hub-meta-icon"), el("span", "", meta.label));
  heroTop.append(kindBadge);

  const heroActions = el("div", "hub-timeline-hero-actions");
  const ghUrl = webUrl(item.hubItem?.url || item.linkedPrItem?.url || "");
  if (ghUrl) {
    const ext = el("a", "icon-button hub-timeline-ext-btn");
    ext.href = ghUrl;
    ext.rel = "noopener noreferrer";
    ext.title = "Open on GitHub";
    ext.setAttribute("aria-label", "Open on GitHub");
    ext.append(uiIcon("externalLink"));
    heroActions.append(ext);
  }
  if (heroActions.childElementCount > 0) heroTop.append(heroActions);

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
    const jumpBtn = el("button", "button hub-timeline-jump-btn");
    jumpBtn.type = "button";
    jumpBtn.dataset.focusKey = "timeline-jump";
    jumpBtn.append(
      uiIcon("arrowRight", "hub-meta-icon"),
      el("span", "", activeObj?.title ?? "Current stage"),
    );
    jumpBtn.title = `Jump back to active stage: ${activeObj?.title ?? "Current stage"}`;
    jumpBtn.addEventListener("click", () => onJumpActive?.());
    jumpBar.append(jumpBtn);
    hero.append(jumpBar);
  }

  // Smart-density vertical factory milestones.
  const list = el("ol", "hub-timeline-list");
  list.setAttribute("role", "listbox");
  list.setAttribute("aria-label", "Item lifecycle timeline");

  const stageButtons = [];
  timeline.stages.forEach((stage, idx) => {
    const isSelected = stage.id === selectedId;
    const isExpanded =
      isSelected ||
      stage.state === "active" ||
      stage.state === "attention" ||
      stage.state === "failed";

    const li = el(
      "li",
      `hub-timeline-step state-${stage.state}${isExpanded ? " is-expanded" : " is-compact"}`,
    );
    li.setAttribute("role", "presentation");
    if (isSelected) li.classList.add("is-selected");
    if (stage.id === timeline.activeStageId) li.setAttribute("aria-current", "step");

    // Left vertical rail track: semantic icon medallion + connector line to next milestone.
    const rail = el("div", "hub-timeline-rail");
    rail.setAttribute("aria-hidden", "true");
    const dot = el("span", `hub-timeline-dot state-${stage.state}`);
    dot.append(uiIcon(stageIconName(stage), "hub-timeline-dot-icon"));
    rail.append(dot);
    if (idx < timeline.stages.length - 1) {
      const line = el("span", "hub-timeline-line");
      if (stage.state === "done") line.classList.add("is-done");
      else if (stage.state === "active") line.classList.add("is-active");
      rail.append(line);
    }

    // Clickable milestone card (1-line row when compact, luminous card when expanded).
    const card = el(
      "button",
      `hub-timeline-card state-${stage.state}${isExpanded ? " is-expanded" : " is-compact"}`,
    );
    card.type = "button";
    card.setAttribute("role", "option");
    card.dataset.stageId = stage.id;
    card.dataset.focusKey = `timeline-stage:${stage.id}`;
    card.setAttribute("aria-selected", String(isSelected));
    if (isSelected) card.classList.add("is-selected");
    if (!isExpanded && stage.headline) {
      card.title = `${stage.title}: ${stage.headline}`;
    }

    const cardHead = el("div", "hub-timeline-card-head");
    const titleEl = el("span", "hub-timeline-card-title", stage.title);
    cardHead.append(titleEl);

    if (isExpanded) {
      const stateLabel = ACTIVE_STATE_LABEL[stage.state];
      if (stateLabel) {
        cardHead.append(el("span", `hub-timeline-state-pill state-${stage.state}`, stateLabel));
      }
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
          chipRow.append(
            el("span", `hub-timeline-chip tone-${chip.tone || "neutral"}`, chip.label),
          );
        }
        card.append(chipRow);
      }
      if (stage.preview) {
        card.append(el("p", "hub-timeline-card-preview", stage.preview));
      }
      if (stage.actionHint) {
        card.append(el("div", "hub-timeline-card-cta", stage.actionHint));
      }
    } else {
      const hint = compactMetaText(stage);
      if (hint) {
        cardHead.append(el("span", "hub-timeline-compact-meta", hint));
      }
      card.append(cardHead);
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
