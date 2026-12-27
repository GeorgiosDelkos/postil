// Buttons that ask once more before they act: on a second click, or once held down.

// How long a button that acts on its second click stays armed: a Merge clicked once and left
// must not merge at a stray click minutes later. WebKit does not focus a clicked button, so
// it may never see the blur that would disarm it.
export const ARMED_FOR_MS = 5000;

// How long after the first click a second one does not yet confirm: a double click is one
// gesture, made before the question could be read.
export const CONFIRM_AFTER_MS = 400;

// When the button drawn with each `armKey` was armed and until when it stays so
// (`actOnSecondClick`), `{ at, until }` by key.
const armedUntil = new Map();

// Forgets every button armed (`actOnSecondClick`'s `armKey`): the engineer went to another
// thread, item or plan, and coming back draws its buttons as they are at rest.
export function forgetArmed() {
  armedUntil.clear();
}

// How long a button that cannot be taken back is held down to act at once.
export const HOLD_MS = 700;

// Makes `button` act once it is held down for [`HOLD_MS`], or on its second click, as deleting
// what the engineer wrote does: a hold is one gesture, two clicks do for the keyboard and
// VoiceOver. While it is held it has the class `is-holding`, which fills it. The first click
// calls `arm()`, which shows that the next click acts; the second calls `act()`
// and starts over. The button losing the focus, the pointer leaving `area` when one is given,
// or [`ARMED_FOR_MS`] passing calls `disarm()` and starts over. A button given an `armKey`
// drawn in place of one armed with the same key, as a view drawn again draws it, is armed as
// it is drawn, until the first one would have disarmed: a redraw between the two clicks, such
// as a thread read again, must not make the second click arm once more. The key names what
// the button acts on (`take-back:R1`), never only the kind of action: a key two things share
// would let the second act on one click. Leaving the view forgets it (`forgetArmed`).
// `confirmAfter` ms after the first click, a second one does nothing yet: a double click must
// not answer the question it asks ([`CONFIRM_AFTER_MS`] for a merge). Enter held down clicks
// once: the clicks its repeats send would answer too. `hold: false` takes the hold away, for a
// question that is to be read before it is answered. `asks()` is a question of its own that the
// first click asks now, or null: a hold then asks it too, and a second click that would answer
// another than was asked asks again. `clock` tells the time, `Date.now`.
export function actOnSecondClick(
  button,
  {
    area = null,
    armKey = null,
    confirmAfter = 0,
    hold = true,
    asks = () => null,
    clock = Date.now,
    arm,
    disarm,
    act,
  },
) {
  let armed = false;

  // When it was armed, by `clock()`.
  let armedAt = 0;

  // What it asked then (`asks`).
  let asked = null;
  let timer = null;
  let holding = null;

  // Set by a hold that acted: the click its release sends is not one of the two.
  let held = false;
  const stop = () => {
    armed = false;
    clearTimeout(timer);
    timer = null;
    if (armKey !== null && button.isConnected !== false) armedUntil.delete(armKey);
  };
  const letGo = () => {
    clearTimeout(holding);
    holding = null;
    globalThis.window?.removeEventListener("blur", letGo);
    button.classList?.remove("is-holding");
  };
  const reset = () => {
    if (!armed) return;

    stop();
    if (button.isConnected === false) return;

    disarm();
  };
  const askNow = () => {
    clearTimeout(timer);
    armed = true;
    armedAt = clock();
    asked = asks();
    timer = setTimeout(reset, ARMED_FOR_MS);
    if (armKey !== null) {
      armedUntil.set(armKey, { at: armedAt, until: armedAt + ARMED_FOR_MS, asked });
    }

    arm();
  };
  const isAnswered = () => armed && asks() === asked;
  button.addEventListener("pointerdown", (event) => {
    held = false;

    // Ctrl-click is a right click: its menu takes the release, and nothing would let go.
    if (!hold || event.button !== 0 || event.ctrlKey || button.disabled) return;

    globalThis.window?.addEventListener("blur", letGo);
    button.classList?.add("is-holding");
    holding = setTimeout(() => {
      letGo();
      if (button.isConnected === false || button.disabled) return;

      held = true;
      if (asks() !== null && !isAnswered()) {
        askNow();

        return;
      }

      stop();
      act();
    }, HOLD_MS);
  });
  for (const end of ["pointerup", "pointerleave", "pointercancel", "contextmenu"]) {
    button.addEventListener(end, letGo);
  }

  button.addEventListener("keydown", (event) => {
    if (event.repeat && (event.key === "Enter" || event.key === " ")) event.preventDefault();
  });
  button.addEventListener("click", () => {
    if (held) {
      held = false;

      return;
    }

    if (isAnswered()) {
      if (clock() - armedAt < confirmAfter) return;

      stop();
      act();

      return;
    }

    askNow();
  });
  button.addEventListener("blur", reset);
  area?.addEventListener("mouseleave", reset);
  const before = armKey === null ? null : armedUntil.get(armKey);
  const left = before ? before.until - clock() : 0;
  if (left > 0 && before.asked === asks()) {
    armed = true;
    armedAt = before.at;
    timer = setTimeout(reset, left);
    arm();
  } else if (armKey !== null) {
    armedUntil.delete(armKey);
  }
}
