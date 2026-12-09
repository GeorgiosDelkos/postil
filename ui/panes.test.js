import assert from "node:assert/strict";
import test from "node:test";

import { CODE_MIN, GAP, GAPS, MAP_MIN, RAIL_WIDTH, drag, fit, gaps, reset, step } from "./panes.js";

const limits = { sidebar: [200, 480], tray: [280, 720], map: [320, 960] };
const layout = (sidebar, tray, map = 400) => ({ sidebar, tray, map });
const open = { mapOpen: true };
const collapsed = { filesOpen: false };
const mapNoFiles = { mapOpen: true, filesOpen: false };
const widths = ({ sidebar, tray, map }) => ({ sidebar, tray, map });

test("a wide window draws the widths as kept", () => {
  assert.deepEqual(fit(layout(300, 460), limits, 1600), {
    sidebar: 300,
    tray: 460,
    map: 400,
    narrow: false,
  });
});

test("a narrow window takes room from the tray first, then the file list, for the code", () => {
  // 300 + 460 + 420 + 40 = 1220: 120 px too wide for 1100. The closed map takes none.
  assert.deepEqual(widths(fit(layout(300, 460), limits, 1100)), layout(300, 340));
  // The tray stops at 280; the remaining 40 px come from the file list.
  assert.deepEqual(widths(fit(layout(300, 460), limits, 1000)), layout(260, 280));
  const tiny = fit(layout(300, 460), limits, 600);
  assert.deepEqual(widths(tiny), layout(200, 280), "never below the minimums");
  assert.ok(
    RAIL_WIDTH + tiny.sidebar + tiny.tray + CODE_MIN + GAPS > 600,
    "the code pane is what shrinks",
  );
});

test("kept widths outside the limits are drawn at the nearest limit", () => {
  assert.deepEqual(widths(fit(layout(10, 9000, 5), limits, 3000)), layout(200, 720, 320));
});

test("the open map takes its room from the tray, then itself, then the file list", () => {
  // 1600: 300 + 460 + 400 + 420 + 40 = 1620, 20 px too wide: from the tray.
  assert.deepEqual(widths(fit(layout(300, 460), limits, 1600, open)), layout(300, 440));
  // 1440: 180 px too wide; the tray gives 180 down to 280.
  assert.deepEqual(widths(fit(layout(300, 460), limits, 1440, open)), layout(300, 280, 400));
  // 1300: 320 too wide; the tray gives 180, the map 80 down to 320, the file list 60.
  assert.deepEqual(widths(fit(layout(300, 460, 400), limits, 1300, open)), layout(240, 280, 320));
  // 1260, the least for all four: every pane at its minimum.
  const least = fit(layout(300, 460, 600), limits, 1260, open);
  assert.deepEqual(least, { sidebar: 200, tray: 280, map: 320, narrow: false });
  assert.equal(least.map, MAP_MIN);
  assert.equal(
    1260 - RAIL_WIDTH - least.sidebar - least.tray - least.map - GAPS,
    CODE_MIN,
    "code keeps 420",
  );
});

test("a window too narrow for the map and the code side by side shows one, whole", () => {
  const narrow = fit(layout(300, 600), limits, 1259, open);
  assert.equal(narrow.narrow, true);
  // The side panes leave room for the code alone: 1259 - 420 - 40 = 799 for both.
  assert.deepEqual(widths(narrow), layout(300, 499));
  assert.equal(fit(layout(300, 460), limits, 1259).narrow, false, "a closed map is never narrow");
  assert.equal(fit(layout(300, 460), limits, 800, open).narrow, true);
});

test("a collapsed file list frees its room for the map, code, and tray", () => {
  // With files collapsed, the minimum side-by-side width drops by the file list's least
  // (200 px) and its gap (10 px), from 1260 to 1050: the body drops its left padding.
  const sideBySide = fit(layout(300, 460, 400), limits, 1050, mapNoFiles);
  assert.equal(sideBySide.narrow, false);
  assert.equal(sideBySide.tray, 280);
  assert.equal(1050 - sideBySide.tray - sideBySide.map - gaps(false), CODE_MIN);
  assert.equal(sideBySide.map, 320);
  // Sidebar keeps its clamped saved width even while collapsed.
  assert.equal(sideBySide.sidebar, 300);
  assert.equal(fit(layout(300, 460, 400), limits, 1049, mapNoFiles).narrow, true);
  // Map starts after the 10 px left gap when files are collapsed.
  assert.equal(drag(layout(248, 320), limits, "map", 510, 3000, mapNoFiles).map, 500);
  // Tray can grow into the room freed by the collapsed file list.
  assert.equal(fit(layout(300, 500), limits, 1100, collapsed).tray, 500);
  // The tray may take all but the code's least and the 30 px of gaps.
  assert.equal(fit(layout(300, 640), limits, 1090, collapsed).tray, 640);
  assert.equal(fit(layout(300, 640), limits, 1089, collapsed).tray, 639);
});

test("the fixed space is the body's padding and gaps, one gap fewer with the file list collapsed", () => {
  // app.css: 10 px padding each side and a 10 px gap between each of the three columns; a
  // collapsed file list's column is 0 px and the body drops its left padding.
  assert.equal(GAP, 10);
  assert.equal(gaps(true), GAPS);
  assert.equal(gaps(), GAPS);
  assert.equal(gaps(false), GAPS - GAP);
});

test("dragging the file list's divider follows the pointer within the list's limits", () => {
  // The pointer holds the divider's centre, 15 px right of the list's width: the 10 px
  // padding and half the 10 px gap.
  assert.deepEqual(drag(layout(300, 320), limits, "files", 275.4, 3000), layout(260, 320));
  assert.deepEqual(drag(layout(300, 320), limits, "files", 40, 3000), layout(200, 320));
  assert.deepEqual(drag(layout(300, 320), limits, "files", 900, 3000), layout(480, 320));
});

test("dragging the tray's divider sets the tray to what lies right of it", () => {
  // In a 1440 px window, a pointer at 1000 leaves 440 px, less 15 for right padding and half a gap.
  assert.equal(drag(layout(248, 320), limits, "tray", 1000, 1440).tray, 425);
  assert.equal(drag(layout(248, 320), limits, "tray", 1400, 1440).tray, 280);
  assert.equal(drag(layout(248, 320), limits, "tray", 100, 3000).tray, 720);
});

test("dragging the map's divider sets the map to what lies between the list and it", () => {
  // The map starts after left padding (10) + sidebar (248) + gap (10) = 268.
  assert.equal(drag(layout(248, 320), limits, "map", 768, 3000, open).map, 500);
  assert.equal(drag(layout(248, 320), limits, "map", 300, 3000, open).map, 320);
  assert.equal(drag(layout(248, 320), limits, "map", 2900, 3000, open).map, 960);
  // 1440 leaves 980 beside code and gaps: the map at most 980 - 248 - 280 = 452.
  assert.equal(drag(layout(248, 320), limits, "map", 1400, 1440, open).map, 452);
});

test("arrow keys move a divider within its limits", () => {
  assert.equal(step(layout(248, 320), limits, "files", 16, 3000).sidebar, 264);
  assert.equal(step(layout(470, 320), limits, "files", 64, 3000).sidebar, 480);
  assert.equal(step(layout(210, 320), limits, "files", -64, 3000).sidebar, 200);
  assert.equal(
    step(layout(248, 320), limits, "tray", 16, 3000).tray,
    304,
    "right narrows the tray",
  );
  assert.equal(step(layout(248, 290), limits, "tray", 64, 3000).tray, 280);
  assert.equal(step(layout(248, 320), limits, "map", 16, 3000, open).map, 416, "right widens");
  assert.equal(step(layout(248, 320, 330), limits, "map", -64, 3000, open).map, 320);
});

test("in a narrow window a moved pane is kept at the width it is drawn at", () => {
  // 1000 px leaves 540 px for both panes beside code and gaps: the list at most 540 - 280 = 260.
  const kept = drag(layout(248, 320), limits, "files", 484, 1000);
  assert.deepEqual(kept, layout(260, 320));
  assert.equal(fit(kept, limits, 1000).sidebar, 260, "drawn as kept");

  // The tray gets what the drawn list leaves: at 1048 px, 588 - 248 = 340.
  assert.equal(drag(layout(248, 320), limits, "tray", 300, 1048).tray, 340);
  assert.equal(step(layout(248, 300), limits, "tray", -64, 1048).tray, 340);

  // A list kept wider than the window allows moves from where it is drawn (260).
  assert.equal(step(layout(480, 320), limits, "files", -16, 1000).sidebar, 244);

  // With no room to spare the minimum wins.
  assert.equal(drag(layout(248, 320), limits, "files", 484, 600).sidebar, 200);
  assert.equal(drag(layout(248, 320), limits, "tray", 100, 600).tray, 280);
});

test("with the map open, every divider's pane is drawn at the width it was moved to", () => {
  // Each divider, dragged and stepped both ways, in windows from the least that shows the
  // map and the code side by side up: `fit` and `widest` take room in one order, or a pane
  // kept wider than drawn would move under the pointer.
  const starts = [layout(248, 320), layout(480, 720, 960), layout(200, 280, 320)];
  for (const width of [1260, 1340, 1440, 1700, 2400]) {
    for (const start of starts) {
      for (const [divider, key] of [
        ["files", "sidebar"],
        ["map", "map"],
        ["tray", "tray"],
      ]) {
        for (let x = 0; x <= width; x += 37) {
          const next = drag(start, limits, divider, x, width, open);
          const drawn = fit(next, limits, width, open);
          assert.equal(drawn[key], next[key], `${divider} to ${x} in ${width}`);
          assert.ok(width - RAIL_WIDTH - drawn.sidebar - drawn.tray - drawn.map - GAPS >= CODE_MIN);
        }
        for (const delta of [-64, -16, 16, 64]) {
          const next = step(start, limits, divider, delta, width, open);
          assert.equal(fit(next, limits, width, open)[key], next[key], `${divider} ${delta}`);
        }
      }
    }
  }
});

test("a double-click resets one pane and leaves the others", () => {
  const defaults = layout(248, 320, 400);
  assert.deepEqual(reset(layout(400, 600, 700), defaults, "files"), layout(248, 600, 700));
  assert.deepEqual(reset(layout(400, 600, 700), defaults, "tray"), layout(400, 320, 700));
  assert.deepEqual(reset(layout(400, 600, 700), defaults, "map"), layout(400, 600, 400));
});
