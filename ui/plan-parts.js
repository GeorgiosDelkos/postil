// What a plan's page (plan-view.js) opens behind an icon each: the plan, its editor, what the
// judge says, its issues, and the talk with the planner.

import { iconButton, pill } from "./cockpit-parts.js";
import { el, plainButton, postilCheckbox, webUrl } from "./dom.js";
import { agentLogoIcon, uiIcon } from "./ui-icons.js";
import { formatAge } from "./hub.js";
import { whoRuns } from "./effort.js";
import { fillMarkdown, markdownView } from "./markdown-view.js";
import { PLAN_QUICK_ACTIONS, planDocumentToMarkdown } from "./plan-helpers.js";

export function planParts({
  ui,
  mdOptsFor,
  showPart,
  editDraftFor,
  queuePlanPatch,
  sendTurn,
  onOpenHubIssue,
  render,
}) {
  function proposalSetFor(plan) {
    let set = ui.selectedProposals.get(plan.id);
    if (!set) {
      set = new Set(plan.acceptedProposals ?? []);
      ui.selectedProposals.set(plan.id, set);
    }
    return set;
  }

  function buildIssues(plan) {
    const box = el("div", "plan-issues");
    const busy = Boolean(plan.activeRunId) || ui.startingTurn.has(plan.id);
    for (const issue of plan.publishedIssues ?? []) {
      const row = el("div", "row-line tone-done");
      const end = el("span", "row-end");
      if (issue.role) end.append(el("span", "", issue.role));
      if (onOpenHubIssue) {
        const open = () => onOpenHubIssue(plan.repoPath, issue.number);
        end.append(iconButton("arrowRight", `Open #${issue.number} here`, open));
      }

      if (webUrl(issue.url)) end.append(linkButton(issue.url, `Open #${issue.number} on GitHub`));
      const name = el("span", "row-name", `#${issue.number} ${issue.title}`);
      row.append(uiIcon("issue"), name, end);
      box.append(row);
    }

    for (const sub of plan.subIssues ?? []) box.append(buildSubIssue(plan, sub));

    const tools = el("div", "plan-tools");
    const add = pill("Add one", () => void addSubIssue(plan), {
      icon: "plus",
      disabled: Boolean(plan.activeRunId),
      key: "sub-add",
    });
    const split = pill(
      "Let the planner split it",
      () => void sendTurn(plan, PLAN_QUICK_ACTIONS[2].prompt, { split: true }),
      { icon: "sparkles", disabled: busy, key: "sub-split" },
    );
    split.title = "One issue per pull request, instead of one for all of it";
    tools.append(add, split);
    box.append(tools);

    return box;
  }

  function linkButton(url, label) {
    const link = el("a", "icon-button");
    link.href = webUrl(url);
    link.rel = "noopener noreferrer";
    link.title = label;
    link.setAttribute("aria-label", label);
    link.append(uiIcon("externalLink"));

    return link;
  }

  function addSubIssue(plan) {
    return queuePlanPatch(plan.id, (latest) => {
      const latestSubs = latest.subIssues ?? [];
      const maxNum = latestSubs.reduce((max, s) => {
        const m = /^S(\d+)$/.exec(s.id ?? "");
        return m ? Math.max(max, Number(m[1])) : max;
      }, 0);
      const added = {
        id: `S${maxNum + 1}`,
        title: `Sub-task ${maxNum + 1}`,
        summary: "",
        steps: [],
        labels: [...(latest.labels ?? [])],
        dependsOn: [],
        included: true,
      };

      return { subIssues: [...latestSubs, added] };
    });
  }

  function buildSubIssue(plan, sub) {
    const row = el("div", `row-line plan-subissue-row${sub.included === false ? " is-off" : ""}`);
    const check = postilCheckbox({
      checked: sub.included !== false,
      disabled: Boolean(sub.issueNumber) || Boolean(plan.activeRunId),
      ariaLabel: `Include sub-issue ${sub.title}`,
      onChange: (checked) => {
        void queuePlanPatch(plan.id, (latest) => ({
          subIssues: (latest.subIssues ?? []).map((s) =>
            s.id === sub.id ? { ...s, included: checked } : s,
          ),
        }));
      },
    });
    const draftKey = `${plan.id}:${sub.id}`;
    const title = el("input", "field plan-subissue-title-input");
    title.type = "text";
    title.value = ui.subTitleDrafts.get(draftKey) ?? sub.title;
    title.disabled = Boolean(sub.issueNumber);
    title.setAttribute("aria-label", `Title of sub-issue ${sub.id}`);
    title.dataset.focusKey = `plan-sub-title:${plan.id}:${sub.id}`;
    title.addEventListener("input", () => {
      ui.subTitleDrafts.set(draftKey, title.value);
    });
    title.addEventListener("change", () => {
      const trimmed = title.value.trim();
      ui.subTitleDrafts.delete(draftKey);
      if (!trimmed || trimmed === sub.title) return;

      void queuePlanPatch(plan.id, (latest) => ({
        subIssues: (latest.subIssues ?? []).map((s) =>
          s.id === sub.id ? { ...s, title: trimmed } : s,
        ),
      }));
    });
    const after = sub.dependsOn?.length ? `After ${sub.dependsOn.join(", ")}` : "";
    const text = el("div", "row-text");
    text.append(title);
    const said = [after, sub.summary].filter(Boolean).join(" · ");
    if (said) text.append(el("span", "plan-subissue-summary", said));
    const end = el("span", "row-end");
    end.append(el("span", "num", sub.id));
    if (sub.issueNumber && webUrl(sub.issueUrl)) {
      end.append(linkButton(sub.issueUrl, `Open #${sub.issueNumber} on GitHub`));
    } else {
      const remove = () => {
        ui.subTitleDrafts.delete(draftKey);
        void queuePlanPatch(plan.id, (latest) => ({
          subIssues: (latest.subIssues ?? []).filter((s) => s.id !== sub.id),
        }));
      };
      end.append(iconButton("close", `Remove ${sub.title}`, remove));
    }

    row.append(check, text, end);

    return row;
  }

  function pickProposal(plan, proposal, selected, checked) {
    if (checked) selected.add(proposal.id);
    else selected.delete(proposal.id);

    const seq = (ui.proposalSeq.get(plan.id) ?? 0) + 1;
    ui.proposalSeq.set(plan.id, seq);
    void queuePlanPatch(plan.id, (latest) => {
      const next = new Set(latest.acceptedProposals ?? []);
      if (checked) next.add(proposal.id);
      else next.delete(proposal.id);
      return { acceptedProposals: [...next] };
    }).then((updated) => {
      // Only the latest answer says what is picked now.
      if (ui.proposalSeq.get(plan.id) !== seq) return;
      if (updated) {
        ui.selectedProposals.set(plan.id, new Set(updated.acceptedProposals ?? []));
      } else {
        ui.selectedProposals.delete(plan.id);
        ui.mainDigest = null;
        render();
      }
    });
  }

  function buildJudge(plan) {
    const { judge } = plan;
    const box = el("div", "plan-judge");
    const mdOpts = mdOptsFor(plan);
    if (judge.critique) box.append(markdownView(judge.critique, "hub-prose", mdOpts));
    if (!judge.proposals?.length) return box;

    const selected = proposalSetFor(plan);
    const busy = Boolean(plan.activeRunId) || ui.startingTurn.has(plan.id);
    const apply = pill(
      "Put the picked ones in the plan",
      () => {
        const chosen = judge.proposals.filter((p) => selected.has(p.id));
        if (!chosen.length) return;

        const lines = chosen.map((p) => `- ${p.id} (${p.priority}): ${p.title} — ${p.detail}`);
        const intro = "Incorporate these selected Plan Judge proposals into the Plan Document:";
        void sendTurn(plan, `${intro}\n\n${lines.join("\n")}`);
      },
      { icon: "plan", disabled: busy || selected.size === 0, key: "judge-apply" },
    );
    for (const proposal of judge.proposals) {
      const row = el("label", "row-line");
      const check = postilCheckbox({
        checked: selected.has(proposal.id),
        disabled: Boolean(plan.activeRunId),
        ariaLabel: `Select proposal ${proposal.id}: ${proposal.title}`,
        onChange: (checked) => {
          pickProposal(plan, proposal, selected, checked);
          apply.disabled = busy || selected.size === 0;
        },
      });
      const text = el("div", "row-text");
      text.append(
        el("strong", "row-name", proposal.title),
        markdownView(proposal.detail, "md-soft", mdOpts),
      );
      row.append(check, text, el("span", "num", proposal.priority));
      box.append(row);
    }

    const tools = el("div", "plan-tools");
    tools.append(apply);
    box.append(tools);

    return box;
  }

  function buildEditor(plan) {
    const draft = editDraftFor(plan);
    const form = el("div", "plan-edit-card");
    const field = (label, key, rows, hint) => {
      const wrap = el("label", "plan-edit-field");
      wrap.append(el("span", "hub-subhead", label));
      const input = el(rows ? "textarea" : "input", "field");
      if (rows) input.rows = rows;
      else input.type = "text";
      input.value = draft[key];
      input.placeholder = hint;
      input.dataset.focusKey = `plan-edit:${plan.id}:${key}`;
      input.addEventListener("input", () => {
        draft[key] = input.value;
      });
      wrap.append(input);

      return wrap;
    };
    form.append(
      field("Title", "title", 0, "Short and clear"),
      field("Labels", "labels", 0, "enhancement, ui"),
      field("Goal", "goal", 2, "The problem, or what to reach"),
      field("Summary", "summary", 2, "The plan in a sentence or two"),
      field("Approach", "approach", 4, "How, and the choices that matter"),
      field("Steps, one per line", "steps", 5, "src/plans.rs — Add PlanManager persistence"),
      field("Must stay true, one per line", "invariants", 3, "Stays read-only"),
      field("Risks, one per line", "risks", 3, "What could go wrong"),
      field("Tests, one per line", "tests", 3, "cargo test --locked"),
    );

    return form;
  }

  // What there is of a plan before its first draft: the three ways to one.
  function buildStart(plan) {
    const cards = el("div", "lane-cards is-three");
    const busy = Boolean(plan.activeRunId) || ui.startingTurn.has(plan.id);
    const card = (icon, name, says, run, disabled) => {
      const button = plainButton("lane-card");
      button.disabled = disabled;
      const path = el("span", "lane-path");
      const step = el("span", "lane-step");
      step.append(uiIcon(icon));
      path.append(step);
      button.append(path, el("strong", "lane-name", name), el("span", "lane-says", says));
      button.addEventListener("click", run);

      return button;
    };
    const ask = (index) => () => void sendTurn(plan, PLAN_QUICK_ACTIONS[index].prompt);
    cards.append(
      card("sparkles", "Draft it", "The planner reads the code", ask(0), busy),
      card("ask", "Ask me first", "Questions before a plan", ask(1), busy),
      card("note", "Write it", "By hand", () => showPart(plan, "edit"), false),
    );

    return cards;
  }

  function buildTalk(plan) {
    const box = el("div", "plan-talk");
    for (const turn of plan.turns ?? []) {
      const bubble = el("article", `plan-turn role-${turn.role}`);
      const who = { user: "You", judge: "Judge" }[turn.role] ?? "Planner";
      const head = el("div", "plan-turn-head");
      const logo = turn.role === "user" ? null : agentLogoIcon(turn.agent);
      if (logo) head.append(logo);
      head.append(el("strong", "", who));
      if (turn.role !== "user" && turn.agent) {
        head.append(el("span", "plan-turn-ran", whoRuns(turn.agent, turn.model, turn.effort)));
      }

      head.append(el("span", "row-end", formatAge(turn.createdAt)));
      bubble.append(head);
      if (turn.effort?.notice) bubble.append(el("div", "plan-turn-notice", turn.effort.notice));
      const said = turn.role === "user" ? turn.prompt : turn.reply;
      if (said) bubble.append(markdownView(said, "hub-prose", mdOptsFor(plan)));
      if (turn.error) bubble.append(el("div", "plan-turn-error", turn.error));
      box.append(bubble);
    }

    if (plan.activeRunId) {
      const replyEl = el("div", "run-message hub-prose plan-turn");
      replyEl.hidden = !plan.live?.reply;
      if (plan.live?.reply) fillMarkdown(replyEl, plan.live.reply, mdOptsFor(plan));
      box.append(replyEl);
      ui.liveRefs.replyEl = replyEl;
    }

    if (plan.document && !plan.activeRunId && !ui.startingTurn.has(plan.id)) {
      const asks = el("div", "plan-tools");
      for (const [index, label, icon] of [
        [1, "Ask me first", "ask"],
        [3, "Tighten the tests", "check"],
        [0, "Draft it again", "sparkles"],
      ]) {
        const { prompt } = PLAN_QUICK_ACTIONS[index];
        const key = `plan-ask:${index}`;
        const button = pill(label, () => void sendTurn(plan, prompt), { icon, key });
        button.title = prompt;
        asks.append(button);
      }
      box.append(asks);
    }

    if (!box.firstChild) box.append(el("p", "hub-doc-empty", "Nothing said yet."));

    return box;
  }

  function peeksOf(plan) {
    const subs = (plan.subIssues ?? []).length + (plan.publishedIssues ?? []).length;
    const draw = () =>
      plan.document
        ? markdownView(planDocumentToMarkdown(plan), "hub-prose plan-preview", mdOptsFor(plan))
        : buildStart(plan);
    return [
      { key: "plan", icon: "plan", label: "The plan", bare: !plan.document, draw },
      { key: "edit", icon: "note", label: "Edit the plan", draw: () => buildEditor(plan) },
      plan.judge && {
        key: "judge",
        icon: "scale",
        label: "What the judge says",
        draw: () => buildJudge(plan),
      },
      { key: "issues", icon: "issue", label: "Issues", count: subs, draw: () => buildIssues(plan) },
      {
        key: "talk",
        icon: "ask",
        label: "Talk with the planner",
        count: (plan.turns ?? []).length,
        draw: () => buildTalk(plan),
      },
    ].filter(Boolean);
  }

  return { peeksOf };
}
