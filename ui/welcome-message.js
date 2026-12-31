// The message of the projects screen: why a project did not open, or the question whose answer
// opens it, a button for each answer.

import { $, nothingFocused, plainButton } from "./dom.js";

// `onDropped(path)` runs when the question about opening `path` is left unanswered.
export function welcomeMessage({ onDropped }) {
  // Counts the messages drawn, so an answer knows whether its question is still the one shown;
  // `asking` is the project the message drawn last asks about, still to answer, or null.
  let drawn = 0;
  let asking = null;

  // Shows `text`, with a button for each of `actions` (`{ label, run }`), the first the one most
  // asked for. `path` is the project the message is about: a question about another replaces the
  // one standing, which is dropped; one about the same project (a 422 after a 409) goes on from
  // it.
  function show(path, text, actions = []) {
    drawn += 1;
    if (actions.length === 0 || asking !== path) drop();
    asking = actions.length > 0 ? path : null;
    $("welcome-error").hidden = false;
    $("welcome-error-text").textContent = text;
    const buttons = answerButtons(actions);
    $("welcome-error-actions").replaceChildren(...buttons);

    // The answer most asked for is one Return away.
    buttons[0]?.focus();
  }

  // Pressing one of the buttons disables them all: they are answers to one question, and the
  // next message draws its own. An answer refused before it was sent (a draft to save first)
  // draws none, so the buttons come back, as they do when it fails.
  function answerButtons(actions) {
    const shown = drawn;
    const buttons = actions.map(({ label, run }, index) => {
      const button = plainButton(index === 0 ? "button primary tone-you" : "button", label);
      button.onclick = async () => {
        for (const each of buttons) each.disabled = true;
        let outcome = false;
        try {
          outcome = await run();
        } finally {
          if (outcome === false && shown === drawn) {
            for (const each of buttons) each.disabled = false;
            // Disabled, it lost the focus it answered with.
            if (nothingFocused()) button.focus();
          }
        }

        return outcome;
      };
      // Return held down from what asked (a project's line) must not answer as well.
      button.addEventListener("keydown", (event) => {
        if (event.repeat && (event.key === "Enter" || event.key === " ")) event.preventDefault();
      });

      return button;
    });

    return buttons;
  }

  // Leaves the question standing, if one is, unanswered: it is not asked again, and what
  // waited on it is dropped.
  // Its buttons go with it: one clicked after would answer a question no longer asked, the
  // Hub's waiting launch already let go (`onDropped`).
  function drop() {
    if (asking === null) return;

    const path = asking;
    asking = null;
    $("welcome-error").hidden = true;
    $("welcome-error-actions").replaceChildren();
    onDropped(path);
  }

  return {
    show,
    drop,
    // Hides the message with the screen; a question still stands, and `showStanding` shows it.
    hide() {
      $("welcome-error").hidden = true;
    },
    showStanding() {
      if (asking !== null) $("welcome-error").hidden = false;
    },
  };
}
