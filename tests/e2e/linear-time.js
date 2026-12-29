// For the tests that a text is read in time that grows as the text does, not with its square.

import assert from "node:assert/strict";
import process from "node:process";

// How many times longer the longer text is, and how many times the work for it may be that for the
// shorter one: linear work is some 4 times as much, work that grows with the square 16.
const LONGER = 4;
const MOST = 8;
const TRIES = 5;

// Asserts that the work of `read(make(n))` grows as `n` does, up to `most`. The two are compared
// with each other, by the processor's time and not the clock's, so a slow machine or a busy one
// passes too; and the best of a few tries counts, as a pause of the machine's only adds time.
//
// The time is that of this thread alone (`process.threadCpuUsage`, Node 23.9). The process's
// counts the threads that collect garbage beside it too, which spend more while other test files
// take the cores, and more for the longer text: 4 times the text then took 10 times the work in
// every try, in 5 runs of the page's tests in 12 beside ten busy processes, and with this
// thread's time in none (2026-12-29).
export function assertLinear(read, make, most) {
  const long = make(most);
  const short = make(Math.floor(most / LONGER));
  const ratios = [];
  // Once unmeasured, so that the code is compiled for both.
  read(short);

  while (ratios.length < TRIES) {
    // The short one often enough to take a time that can be measured.
    const ratio = timeOf(read, long, 1) / (timeOf(read, short, LONGER) / LONGER);
    if (ratio < MOST) return;

    ratios.push(ratio.toFixed(1));
  }

  assert.fail(`${LONGER} times the text took ${ratios.join(", ")} times the work`);
}

// This thread's processor time, in ms and never 0, that `read(text)` takes `times` times.
function timeOf(read, text, times) {
  const before = process.threadCpuUsage();
  for (let time = 0; time < times; time += 1) read(text);
  const { user, system } = process.threadCpuUsage(before);

  return Math.max(user + system, 1) / 1000;
}
