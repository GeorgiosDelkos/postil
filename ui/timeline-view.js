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
  implement: "bolt",
  fix: "bolt",
  run: "terminal",
  open_pr: "pr",
  publish: "rocket",
  launch: "play",
  apply_or_pr: "gitMerge",
  review_ci: "shieldCheck",
  peer_review: "shieldCheck",
  merge: "gitMerge",
  notes: "note",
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

const timelineMounts = new WeakMap();

function fillCardContent(card, stage, isExpanded) {
  const cardHead = el("div", "hub-timeline-card-head");
  cardHead.append(el("span", "hub-timeline-card-title", stage.title));
  if (isExpanded) {
    const stateLabel = ACTIVE_STATE_LABEL[stage.state];
    if (stateLabel) {
      cardHead.append(el("span", `hub-timeline-state-pill state-${stage.state}`, stateLabel));
    }
    const children = [cardHead];
    if (stage.headline) {
      children.push(el("div", "hub-timeline-card-headline", stage.headline));
    }
    if (stage.subline) {
      children.push(el("div", "hub-timeline-card-subline", stage.subline));
    }
    if (stage.chips?.length > 0) {
      const chipRow = el("div", "hub-timeline-chips");
      for (const chip of stage.chips) {
        chipRow.append(el("span", `hub-timeline-chip tone-${chip.tone || "neutral"}`, chip.label));
      }
      children.push(chipRow);
    }
    if (stage.preview) {
      children.push(el("p", "hub-timeline-card-preview", stage.preview));
    }
    if (stage.actionHint) {
      children.push(el("div", "hub-timeline-card-cta", stage.actionHint));
    }
    card.replaceChildren(...children);
  } else {
    const hint = compactMetaText(stage);
    if (hint) {
      cardHead.append(el("span", "hub-timeline-compact-meta", hint));
    }
    card.replaceChildren(cardHead);
  }
}

function cardContentDigest(stage, isExpanded) {
  return JSON.stringify([
    isExpanded,
    stage.title,
    stage.state,
    stage.headline ?? "",
    stage.subline ?? "",
    stage.chips ?? [],
    stage.preview ?? "",
    stage.actionHint ?? "",
  ]);
}

function patchCollapsedRail(mount, { item, timeline, selectedId }) {
  mount.rootEl.setAttribute("aria-label", `${item.title} lifecycle milestones`);
  timeline.stages.forEach((stage, idx) => {
    const row = mount.rows[idx];
    const isSelected = stage.id === selectedId;
    row.li.className = `hub-timeline-rail-item state-${stage.state}${isSelected ? " is-selected" : ""}`;
    if (stage.id === timeline.activeStageId) row.li.setAttribute("aria-current", "step");
    else row.li.removeAttribute("aria-current");

    row.btn.className = `hub-timeline-medallion state-${stage.state}`;
    row.btn.setAttribute("aria-selected", String(isSelected));
    row.btn.title = `${stage.index}. ${stage.title} — ${stage.headline}`;
    row.btn.setAttribute("aria-label", `${stage.index}. ${stage.title}: ${stage.headline}`);
    const nextIcon = railIconName(stage);
    if (nextIcon !== row.iconName) {
      row.iconName = nextIcon;
      row.btn.replaceChildren(uiIcon(nextIcon, "hub-timeline-icon"));
    }
    if (row.connector) {
      row.connector.className =
        "hub-timeline-rail-connector" +
        (stage.state === "done" ? " is-done" : stage.state === "active" ? " is-active" : "");
    }
  });
}

function syncJumpHost(mount, { timeline, isManual }) {
  const activeObj = isManual ? timeline.stages.find((s) => s.id === timeline.defaultStageId) : null;
  const jumpKey = isManual ? (activeObj?.title ?? "Current stage") : "";
  if (jumpKey === mount.jumpKey) return;
  mount.jumpKey = jumpKey;
  if (isManual) {
    const jumpBtn = el("button", "button hub-timeline-jump-btn");
    jumpBtn.type = "button";
    jumpBtn.dataset.focusKey = "timeline-jump";
    jumpBtn.append(uiIcon("arrowRight", "hub-jump-icon"), el("span", "", jumpKey));
    jumpBtn.title = `Jump back to active stage: ${jumpKey}`;
    jumpBtn.addEventListener("click", () => mount.handlers.onJumpActive?.());
    mount.jumpHost.replaceChildren(jumpBtn);
    mount.jumpHost.hidden = false;
  } else {
    mount.jumpHost.replaceChildren();
    mount.jumpHost.hidden = true;
  }
}

function patchExpandedTimeline(mount, { item, timeline, selectedId, isManual }) {
  const meta = heroKindMeta(item);
  const kindMetaKey = `${meta.cls}|${meta.icon}|${meta.label}`;
  if (kindMetaKey !== mount.kindMetaKey) {
    mount.kindMetaKey = kindMetaKey;
    mount.kindBadge.className = `hub-kind-pill ${meta.cls}`;
    mount.kindBadge.replaceChildren(uiIcon(meta.icon, "hub-meta-icon"), el("span", "", meta.label));
  }
  const titleText = item.title || meta.label;
  if (mount.heroTitle.textContent !== titleText) mount.heroTitle.textContent = titleText;
  const ghUrl = webUrl(item.hubItem?.url || item.linkedPrItem?.url || "");
  if (ghUrl !== mount.ghUrl) {
    mount.ghUrl = ghUrl;
    if (ghUrl) {
      const ext = el("a", "icon-button hub-timeline-ext-btn");
      ext.href = ghUrl;
      ext.rel = "noopener noreferrer";
      ext.title = "Open on GitHub";
      ext.setAttribute("aria-label", "Open on GitHub");
      ext.append(uiIcon("externalLink"));
      mount.heroActions.replaceChildren(ext);
      mount.heroActions.hidden = false;
    } else {
      mount.heroActions.replaceChildren();
      mount.heroActions.hidden = true;
    }
  }
  mount.heroStatus.className = `hub-timeline-status tone-${timeline.tone}`;
  if (mount.heroStatusText.textContent !== timeline.headline) {
    mount.heroStatusText.textContent = timeline.headline;
  }

  syncJumpHost(mount, { timeline, isManual });

  timeline.stages.forEach((stage, idx) => {
    const row = mount.rows[idx];
    const isSelected = stage.id === selectedId;
    const isExpanded =
      isSelected ||
      stage.state === "active" ||
      stage.state === "attention" ||
      stage.state === "failed";

    row.li.className = `hub-timeline-step state-${stage.state}${isExpanded ? " is-expanded" : " is-compact"}${isSelected ? " is-selected" : ""}`;
    if (stage.id === timeline.activeStageId) row.li.setAttribute("aria-current", "step");
    else row.li.removeAttribute("aria-current");

    row.dot.className = `hub-timeline-dot state-${stage.state}`;
    const nextIcon = stageIconName(stage);
    if (nextIcon !== row.iconName) {
      row.iconName = nextIcon;
      row.dot.replaceChildren(uiIcon(nextIcon, "hub-timeline-dot-icon"));
    }
    if (row.line) {
      row.line.className =
        "hub-timeline-line" +
        (stage.state === "done" ? " is-done" : stage.state === "active" ? " is-active" : "");
    }

    row.card.className = `hub-timeline-card state-${stage.state}${isExpanded ? " is-expanded" : " is-compact"}${isSelected ? " is-selected" : ""}`;
    row.card.setAttribute("aria-selected", String(isSelected));
    row.card.title = !isExpanded && stage.headline ? `${stage.title}: ${stage.headline}` : "";
    const digest = cardContentDigest(stage, isExpanded);
    if (digest !== row.cardDigest) {
      row.cardDigest = digest;
      fillCardContent(row.card, stage, isExpanded);
    }
  });
}

// Renders the Middle Column content (`hero` + vertical `<ol class="hub-timeline-list">`) into
// `containerEl` for `item` and its computed `timeline`. Patches in place when the same item and
// stage layout remain mounted so CSS animations on the active icon and connector never reset.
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
    timelineMounts.delete(containerEl);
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
  const stageKey = timeline.stages.map((s) => s.id).join(",");
  const existing = timelineMounts.get(containerEl);

  if (
    existing &&
    existing.collapsed === collapsed &&
    existing.itemId === item.id &&
    existing.stageKey === stageKey &&
    existing.rootEl.isConnected &&
    containerEl.contains(existing.rootEl)
  ) {
    existing.handlers = { onSelectStage, onJumpActive, onToggleCollapse };
    if (collapsed) {
      patchCollapsedRail(existing, { item, timeline, selectedId });
    } else {
      patchExpandedTimeline(existing, { item, timeline, selectedId, isManual });
    }
    return selectedStage;
  }

  const handlers = { onSelectStage, onJumpActive, onToggleCollapse };
  const frag = document.createDocumentFragment();

  // Slim 48px Milestone Rail mode: compact expand toggle at top + clickable icon medallions.
  if (collapsed) {
    const expandBtn = el("button", "icon-button hub-timeline-rail-toggle");
    expandBtn.type = "button";
    expandBtn.dataset.focusKey = "timeline-collapse";
    expandBtn.title = "Expand timeline (⌥⌘B)";
    expandBtn.setAttribute("aria-label", "Expand timeline");
    expandBtn.append(uiIcon("chevronRight"));
    expandBtn.addEventListener("click", () => mount.handlers.onToggleCollapse?.(false));

    const railList = el("ol", "hub-timeline-rail-list");
    railList.setAttribute("role", "listbox");
    railList.setAttribute("aria-label", `${item.title} lifecycle milestones`);

    const railButtons = [];
    const rows = [];
    const mount = {
      collapsed: true,
      itemId: item.id,
      stageKey,
      rootEl: railList,
      handlers,
      rows,
    };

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
      const iconName = railIconName(stage);
      btn.append(uiIcon(iconName, "hub-timeline-icon"));
      btn.addEventListener("click", () => mount.handlers.onSelectStage?.(stage.id));
      btn.addEventListener("keydown", (event) => {
        if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
        event.preventDefault();
        const delta = event.key === "ArrowDown" ? 1 : -1;
        const next = railButtons[(idx + delta + railButtons.length) % railButtons.length];
        if (next) {
          next.focus();
          mount.handlers.onSelectStage?.(next.dataset.stageId);
        }
      });
      railButtons.push(btn);
      li.append(btn);

      let connector = null;
      if (idx < timeline.stages.length - 1) {
        connector = el("span", "hub-timeline-rail-connector");
        connector.setAttribute("aria-hidden", "true");
        if (stage.state === "done") connector.classList.add("is-done");
        else if (stage.state === "active") connector.classList.add("is-active");
        li.append(connector);
      }
      rows.push({ li, btn, iconName, connector });
      railList.append(li);
    });

    frag.append(expandBtn, railList);
    containerEl.replaceChildren(frag);
    timelineMounts.set(containerEl, mount);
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
  } else {
    heroActions.hidden = true;
  }
  heroTop.append(heroActions);

  const heroTitle = el("h2", "hub-timeline-title", item.title || meta.label);
  const heroStatus = el("div", `hub-timeline-status tone-${timeline.tone}`);
  const heroStatusText = el("span", "hub-timeline-status-text", timeline.headline);
  heroStatus.append(el("span", "hub-timeline-status-dot"), heroStatusText);

  const jumpHost = el("div", "hub-timeline-jump-bar");
  jumpHost.hidden = true;
  hero.append(heroTop, heroTitle, heroStatus, jumpHost);

  // Smart-density vertical factory milestones.
  const list = el("ol", "hub-timeline-list");
  list.setAttribute("role", "listbox");
  list.setAttribute("aria-label", "Item lifecycle timeline");

  const stageButtons = [];
  const rows = [];
  const mount = {
    collapsed: false,
    itemId: item.id,
    stageKey,
    rootEl: list,
    handlers,
    kindBadge,
    kindMetaKey: `${meta.cls}|${meta.icon}|${meta.label}`,
    heroActions,
    ghUrl,
    heroTitle,
    heroStatus,
    heroStatusText,
    jumpHost,
    jumpKey: "",
    rows,
  };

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
    const iconName = stageIconName(stage);
    dot.append(uiIcon(iconName, "hub-timeline-dot-icon"));
    rail.append(dot);
    let line = null;
    if (idx < timeline.stages.length - 1) {
      line = el("span", "hub-timeline-line");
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

    const cardDigest = cardContentDigest(stage, isExpanded);
    fillCardContent(card, stage, isExpanded);

    card.addEventListener("click", () => mount.handlers.onSelectStage?.(stage.id));
    card.addEventListener("keydown", (event) => {
      if (event.key !== "ArrowDown" && event.key !== "ArrowUp") return;
      event.preventDefault();
      const delta = event.key === "ArrowDown" ? 1 : -1;
      const next = stageButtons[(idx + delta + stageButtons.length) % stageButtons.length];
      if (next) {
        next.focus();
        mount.handlers.onSelectStage?.(next.dataset.stageId);
      }
    });
    stageButtons.push(card);
    rows.push({ li, dot, iconName, line, card, cardDigest });

    li.append(rail, card);
    list.append(li);
  });

  if (isManual) {
    syncJumpHost(mount, { timeline, isManual });
  }

  const body = el("div", "hub-timeline-scroll");
  body.append(list);

  frag.append(hero, body);
  containerEl.replaceChildren(frag);
  timelineMounts.set(containerEl, mount);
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
