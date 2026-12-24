// Reads Mermaid sequence diagrams: the participants, and what happens between them in order.

import { cleanLabel } from "./mermaid-text.js";

export function parseSequence(lines) {
  const participants = new Map();
  const events = [];

  // Notes the participant `id`, with the label and the kind a declaration gives it.
  const ensureParticipant = (id, label = "", actor = false) => {
    const known = participants.get(id);
    participants.set(id, {
      id,
      label: label || known?.label || id,
      actor: actor || (known?.actor ?? false),
    });
  };

  for (const line of lines) {
    if (/^(?:autonumber|activate|deactivate|title|box|end\s+box)\b(?!-)/i.test(line)) continue;

    const decl = line.match(/^(participant|actor)\s+([A-Za-z0-9_.-]+)(?:\s+as\s+(.+))?$/i);
    if (decl) {
      ensureParticipant(
        decl[2],
        decl[3] ? cleanLabel(decl[3]) : decl[2],
        decl[1].toLowerCase() === "actor",
      );
      continue;
    }

    // The names' class holds the blanks before the colon: a `\s*` after it had a long run of
    // blanks with no colon read once from each of its blanks, which grows as its square.
    const note = line.match(
      /^Note\s+(left of|right of|over)\s+([A-Za-z0-9_.,-][A-Za-z0-9_.,\s-]*):\s*(.*)$/i,
    );
    if (note) {
      const targets = note[2]
        .split(",")
        .map((s) => s.trim())
        .filter(Boolean);
      if (targets.length === 0) continue;

      for (const t of targets) ensureParticipant(t);
      events.push({
        type: "note",
        place: note[1].toLowerCase(),
        targets,
        text: cleanLabel(note[3]),
      });
      continue;
    }

    // A frame's keyword is a word of its own: `Parser->>DB: query` is a message from Parser,
    // and `Android->>Server: hi` one from Android.
    const frameStart = line.match(/^(loop|alt|opt|par|critical|break)(?:\s+(.*))?$/i);
    if (frameStart) {
      events.push({
        type: "frameStart",
        kind: frameStart[1].toLowerCase(),
        label: cleanLabel(frameStart[2] ?? ""),
      });
      continue;
    }

    const frameElse = line.match(/^(else|and)(?:\s+(.*))?$/i);
    if (frameElse) {
      events.push({ type: "frameElse", label: cleanLabel(frameElse[2] ?? "") });
      continue;
    }

    if (/^end$/i.test(line)) {
      events.push({ type: "frameEnd" });
      continue;
    }

    const msg = line.match(
      /^([A-Za-z0-9_.]+(?:-[A-Za-z0-9_.]+)*)\s*(-->>|->>|-->|->|--x|-x|--\)|-\))([+-])?\s*([A-Za-z0-9_.]+(?:-[A-Za-z0-9_.]+)*)\s*:\s*(.*)$/,
    );
    if (msg) {
      ensureParticipant(msg[1]);
      ensureParticipant(msg[4]);
      events.push({
        type: "message",
        from: msg[1],
        to: msg[4],
        dashed: msg[2].startsWith("--"),
        cross: msg[2].endsWith("x"),
        text: cleanLabel(msg[5]),
      });
    }
  }

  if (participants.size === 0 || events.length === 0) return null;

  return { kind: "sequence", participants: [...participants.values()], events };
}
