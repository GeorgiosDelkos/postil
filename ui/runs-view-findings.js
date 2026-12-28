// Review findings list & fix-selection helper shared by Work view (ui/runs-view.js).

import { el, errorText, plainButton, postilCheckbox } from "./dom.js";
import { fillInlineMarkdown, labeledMarkdown, markdownView } from "./markdown-view.js";
import { findingPlace } from "./runs-overview.js";

export function findingVerdictTone(word) {
  const lower = String(word ?? "").toLowerCase();
  if (lower.includes("fix") || lower.includes("resolv") || lower.includes("accept")) {
    return "done";
  }

  if (
    lower.includes("dismiss") ||
    lower.includes("reject") ||
    lower.includes("skip") ||
    lower.includes("false")
  ) {
    return "muted";
  }

  return "attention";
}

// Whether a finding still waits for a fix: the judge neither fixed it nor turned it down.
export function isOpenFinding(finding) {
  return !finding.verdict?.word || findingVerdictTone(finding.verdict.word) === "attention";
}

// `findings` with those that still wait for a fix first. While their review runs (`live`) they
// keep their order, so that no card moves away from who is reading it.
export function openFirst(findings, live = false) {
  if (live) return findings;
  return [
    ...findings.filter(isOpenFinding),
    ...findings.filter((finding) => !isOpenFinding(finding)),
  ];
}

// The ids of `findings` chosen to fix: the open ones, until the engineer chooses others.
export function findingSelectionFor(selectionMap, scopeKey, findings) {
  const ids = findings.map((f) => f.id);
  let st = selectionMap.get(scopeKey);
  if (!st) {
    const open = findings.filter(isOpenFinding).map((f) => f.id);
    st = { known: new Set(ids), selected: new Set(open), overridden: new Set() };
    selectionMap.set(scopeKey, st);

    return st.selected;
  }

  if (!st.overridden) st.overridden = new Set();
  const idSet = new Set(ids);
  for (const id of st.selected) {
    if (!idSet.has(id)) st.selected.delete(id);
  }

  for (const f of findings) {
    if (!st.known.has(f.id)) {
      st.known.add(f.id);
      if (isOpenFinding(f)) st.selected.add(f.id);
    } else if (!st.overridden.has(f.id) && !isOpenFinding(f)) {
      // Auto-deselect findings the judge accepted/rejected unless the engineer toggled them.
      st.selected.delete(f.id);
    }
  }

  return st.selected;
}

export function formatFindingsFixPrompt(findings) {
  const header =
    findings.length === 1
      ? "Please fix the following review finding:"
      : `Please fix the following ${findings.length} review findings:`;
  const blocks = findings.map((f) => {
    const where = findingPlace(f);
    const lines = [`### ${f.id} · \`${where}\``, f.text.trim()];
    if (f.fix?.trim()) {
      lines.push(`> [!TIP]\n> **Suggested fix:** ${f.fix.trim()}`);
    }

    return lines.join("\n\n");
  });
  return `${header}\n\n${blocks.join("\n\n---\n\n")}`;
}

// Writes what the judge says of each of `findings` where `root` shows it, as the judge goes on.
export function writeRulings(root, findings) {
  const said = new Map(findings.map(({ id, verdict }) => [id, verdict?.text]));
  for (const node of root.querySelectorAll(".work-finding-judge-text")) {
    const text = said.get(node.dataset.finding);
    if (!text || text === node.dataset.said) continue;

    node.dataset.said = text;
    fillInlineMarkdown(node, text);
  }
}

export function buildFindingsSectionView(
  findings,
  {
    scopeKey = "findings",
    allowCreateNote = true,
    fixTarget = null,
    live = false,
    selectionMap,
    fixingFindings,
    redrawDetail,
    sendFindingsForFix,
    openFile,
    openMemory,
    createNoteFromFinding,
    onError,
  },
) {
  const findSec = el("section", "runs-detail-section work-findings-section");
  findSec.dataset.read = "findings";
  const secHead = el("div", "work-section-head");
  const titleWrap = el("div", "work-section-title-group");
  titleWrap.append(
    el("div", "hub-subhead", "Findings"),
    el("span", "work-count-pill", String(findings.length)),
  );
  secHead.append(titleWrap);

  const selected =
    fixTarget && findings.length > 0 ? findingSelectionFor(selectionMap, scopeKey, findings) : null;
  const fixing = fixingFindings.has(scopeKey);
  const fixDisabled = Boolean(fixing || fixTarget?.busy);
  let toggleAllBtn = null;
  let fixAllBtn = null;

  const chosenFindings = () => (selected ? findings.filter((f) => selected.has(f.id)) : findings);

  const syncFixControls = () => {
    if (!selected) return;

    const n = chosenFindings().length;
    if (toggleAllBtn) {
      toggleAllBtn.textContent = n === findings.length ? "Deselect all" : "Select all";
    }

    if (fixAllBtn) {
      if (fixing) {
        fixAllBtn.textContent = "Sending…";
      } else if (n === findings.length) {
        fixAllBtn.textContent =
          findings.length === 1 ? "Fix Finding" : `Fix All Findings (${findings.length})`;
      } else {
        fixAllBtn.textContent = `Fix Selected (${n})`;
      }
      fixAllBtn.disabled = fixDisabled || n === 0;
    }
  };

  if (findings.length > 0) {
    const stats = el("div", "work-findings-stats");
    const counts = new Map();
    for (const f of findings) {
      const w = f.verdict?.word;
      if (w) counts.set(w, (counts.get(w) ?? 0) + 1);
    }

    for (const [word, count] of counts) {
      stats.append(
        el(
          "span",
          `work-verdict-pill tone-${findingVerdictTone(word)}`,
          `${count} ${word.toLowerCase()}`,
        ),
      );
    }

    if (fixTarget && selected) {
      if (findings.length > 1) {
        toggleAllBtn = plainButton("button work-finding-btn");
        toggleAllBtn.disabled = fixDisabled;
        toggleAllBtn.addEventListener("click", () => {
          const selectAll = chosenFindings().length < findings.length;
          const st = selectionMap.get(scopeKey);
          for (const f of findings) {
            if (selectAll) selected.add(f.id);
            else selected.delete(f.id);
            st?.overridden?.add(f.id);
          }

          redrawDetail();
        });
        stats.append(toggleAllBtn);
      }

      fixAllBtn = plainButton("button primary tone-run work-finding-btn");
      fixAllBtn.title = fixTarget.canFollowUp
        ? "Send selected findings to the agent on this branch to fix"
        : "Create notes for selected findings and start a fix run";
      fixAllBtn.addEventListener("click", () => {
        const chosen = chosenFindings();
        if (chosen.length > 0) void sendFindingsForFix(scopeKey, chosen, fixTarget);
      });
      stats.append(fixAllBtn);
      syncFixControls();
    }

    if (stats.childNodes.length > 0) secHead.append(stats);
  }

  findSec.append(secHead);

  if (findings.length === 0) {
    findSec.append(el("p", "empty work-empty-inline", "No issues raised."));

    return findSec;
  }

  const list = el("div", "runs-findings-list work-findings-list");
  for (const f of openFirst(findings, live)) {
    const verdictTone = f.verdict?.word ? findingVerdictTone(f.verdict.word) : "attention";
    const isSelected = !selected || selected.has(f.id);
    const card = el(
      "article",
      `runs-finding-card tone-${verdictTone}${isSelected ? "" : " is-excluded"}`,
    );

    const head = el("div", "runs-finding-head");
    const meta = el("div", "runs-finding-meta");
    if (selected) {
      const cb = postilCheckbox({
        checked: isSelected,
        disabled: fixDisabled,
        ariaLabel: `Select finding ${f.id} to fix`,
        onChange: (checked) => {
          if (checked) selected.add(f.id);
          else selected.delete(f.id);

          selectionMap.get(scopeKey)?.overridden?.add(f.id);
          card.classList.toggle("is-excluded", !checked);
          syncFixControls();
        },
      });
      meta.append(cb);
    }

    meta.append(el("span", "run-id work-finding-id", f.id));

    const placeText = findingPlace(f);
    if (f.path) {
      const placeBtn = plainButton("runs-finding-where is-link", placeText);
      placeBtn.title = `Open ${placeText} in Code`;
      placeBtn.addEventListener("click", () => openFile(f.path, f.line ?? null));
      meta.append(placeBtn);
    } else {
      meta.append(el("span", "runs-finding-where", placeText));
    }

    if (f.verdict?.word) {
      meta.append(el("span", `work-verdict-pill tone-${verdictTone}`, f.verdict.word));
    }

    const actions = el("div", "runs-finding-actions");
    if (f.memory) {
      const memBtn = plainButton("button work-finding-btn", `Memory ${f.memory}`);
      memBtn.addEventListener("click", () => openMemory(f.memory));
      actions.append(memBtn);
    }

    if (f.path && allowCreateNote) {
      const noteBtn = plainButton("button work-finding-btn", "Create Note");
      noteBtn.addEventListener("click", async () => {
        noteBtn.disabled = true;
        noteBtn.textContent = "Creating…";
        const err = await createNoteFromFinding(f).catch(errorText);
        if (err) {
          onError(err);
          noteBtn.disabled = false;
          noteBtn.textContent = "Create Note";
        } else {
          noteBtn.textContent = "Note Created";
        }
      });
      actions.append(noteBtn);
    }

    head.append(meta);
    if (actions.childNodes.length > 0) head.append(actions);

    const body = el("div", "runs-finding-body");
    body.append(markdownView(f.text, "hub-prose"));

    card.append(head, body);
    if (f.fix) {
      const fixWrap = el("div", "work-finding-fix");
      fixWrap.append(labeledMarkdown("Suggested fix", f.fix, "hub-prose"));
      card.append(fixWrap);
    }

    if (f.verdict?.text) {
      const judgeFoot = el("div", "work-finding-judge");
      const said = fillInlineMarkdown(el("span", "work-finding-judge-text"), f.verdict.text);
      said.dataset.finding = f.id;
      said.dataset.said = f.verdict.text;
      judgeFoot.append(el("span", "work-finding-judge-label", "Judge"), said);
      card.append(judgeFoot);
    }

    list.append(card);
  }

  findSec.append(list);

  return findSec;
}
