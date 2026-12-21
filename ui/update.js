// What the page says about the app's own updates (src/update.rs), without the DOM, so
// `ui/update.test.js` can test it under `node --test`.

// What the update sheet shows for `state`: `phase` is "checking", "installing" or "idle",
// `view` the last reply of `api/update` (null before the first), `error` what the last check
// or install said when it failed, and `during` which of the two that was ("checking" or
// "installing"). `lines` are said in order, the last of them as a failure when `failed`;
// `notes` are the release's own, in Markdown; `link` is the release's page; `action` is the
// one thing to do next: "retry", "install" or "relaunch", or null.
export function updateScreen({ phase, view = null, error = "", during = "" }) {
  const offer = view?.update ?? null;
  const screen = { lines: [], failed: false, notes: "", link: "", action: null, busy: false };
  if (phase === "checking") {
    return { ...screen, lines: ["Asking GitHub for the latest release…"], busy: true };
  }

  // The app's own word counts too: an install another load of the page began.
  if (phase === "installing" || view?.installing) {
    const which = offer ? ` ${offer.version}` : "";

    return {
      ...screen,
      lines: [`Downloading Postil${which} and checking its signature…`],
      busy: true,
    };
  }

  if (view?.installed) {
    return {
      ...screen,
      lines: [`Postil ${view.installed} is installed. Relaunch to use it.`],
      action: "relaunch",
    };
  }

  // A check that failed is a failed check, whatever an earlier one found: its release may
  // be offered again once GitHub answers.
  if (error && (!offer || during === "checking")) {
    return {
      ...screen,
      lines: ["Postil could not check for updates.", error],
      failed: true,
      link: offer?.url ?? "",
      action: "retry",
    };
  }

  if (!offer) {
    const lines = view ? [`Postil ${view.current} is the latest version.`] : [];

    return { ...screen, lines };
  }

  const lines = [`Postil ${offer.version} is available. You have ${view.current}.`];
  if (error) {
    // Refused or failed: the installed app is as it was, and the page is another way.
    lines.push(`The update was not installed: ${error}`);
  } else if (!offer.canInstall) {
    lines.push(`${offer.why ?? "This copy of Postil cannot install it."} Download it instead.`);
  }

  return {
    ...screen,
    lines,
    failed: Boolean(error),
    notes: offer.notes ?? "",
    link: offer.url ?? "",
    action: offer.canInstall ? "install" : null,
  };
}

// The few words a background check shows when it found `view`'s update, or "" for nothing to
// say: no update, or the one `toldVersion` was already said of in this window.
export function updateNotice(view, toldVersion = null) {
  const version = view?.update?.version;
  if (!version || version === toldVersion || view.installed) return "";
  return `Postil ${version} is available: see Postil › Check for Updates…`;
}
