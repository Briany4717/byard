// Runs the byld of a page in the page, in the guide and on the home page. Every
// whole program gets a Run button. It opens the code to edit, draws the program
// beside it and says what `byard check` says of a mistake, while the last good
// version goes on running.
//
// The engine and the compiler are what `ci/playground.py` writes, in the folder
// `play` beside this file or the one its <script> names in `data-play`. Nothing of
// them is asked for until someone presses Run, and where they are not, as in a
// guide served by mdBook alone, there are no buttons. A program wears the theme of
// docs/guide/playground and follows the page between light and dark.
(function () {
  "use strict";

  const script = document.currentScript;
  const play = new URL(script.dataset.play || "play/", script.src);
  /** How many programs run at once. The one left longest makes room. */
  const MOST = 4;
  const running = [];

  let engine;
  function load() {
    engine ??= (async () => {
      const [module, dress] = await Promise.all([
        import(new URL("playground.js", play).href),
        fetch(new URL("guide.byweb", play)),
      ]);
      if (!dress.ok) throw new Error("The theme of this page did not load.");
      return { ...module, like: new Uint8Array(await dress.arrayBuffer()) };
    })();
    engine.catch(() => (engine = undefined));
    return engine;
  }

  /** The page's scheme, or undefined when it is the system's. */
  function dark() {
    const scheme = getComputedStyle(document.documentElement).colorScheme;
    if (scheme.includes("light") && scheme.includes("dark")) return undefined;
    return scheme.includes("dark");
  }

  function make(tag, name, text) {
    const made = document.createElement(tag);
    if (name) made.className = name;
    if (text) made.textContent = text;
    return made;
  }

  function button(name, text) {
    const made = make("button", name, text);
    made.type = "button";
    return made;
  }

  function open(code, start) {
    const pre = code.closest("pre");
    const written = code.textContent.replace(/\n$/, "");
    const place = document.getElementById(code.dataset.view);

    const box = make("div", "live");
    const paper = make("div", "live-paper");
    const shown = make("pre");
    shown.setAttribute("aria-hidden", "true");
    const text = make("textarea");
    text.value = written;
    text.spellcheck = false;
    text.setAttribute("autocapitalize", "off");
    text.setAttribute("autocomplete", "off");
    text.setAttribute("aria-label", "The program, to edit");
    const sheet = make("div", "live-sheet");
    sheet.append(shown, text);
    paper.append(sheet);

    const view = make("div", "live-view");
    const said = make("pre", "live-said");
    said.setAttribute("role", "status");
    const bar = make("div", "live-bar");
    const state = make("span", "live-state");
    const again = button("live-button", "Start again");
    const reset = button("live-button", "Undo my changes");
    const close = button("live-button", "Close");
    bar.append(state, again, reset, close);
    box.append(paper, said, bar);
    if (place) place.append(view);
    else said.after(view);
    place?.classList.add("is-live");

    let app;
    let turn = 0;
    let soon;

    function paint() {
      const fresh = make("code", "language-byld");
      // The last line needs something on it to be as tall as the others.
      fresh.textContent = text.value + "\n";
      shown.replaceChildren(fresh);
      window.byld?.highlight(fresh);
      reset.hidden = text.value === written;
    }

    function stop() {
      app?.stop();
      app = undefined;
      const at = running.indexOf(stop);
      if (at >= 0) running.splice(at, 1);
      if (view.isConnected) state.textContent = "Stopped";
    }

    async function update(anew) {
      const mine = ++turn;
      try {
        if (!app) state.textContent = "Loading the engine";
        const { check, run, like } = await load();
        const found = await check(text.value, { like });
        if (mine !== turn) return;
        said.textContent = found.said.trim();
        box.classList.toggle("is-wrong", !found.program);
        if (!found.program) {
          state.textContent = app ? "The last good version is running" : "Not running yet";
          return;
        }
        if (app && !anew) {
          app.replace(found.program);
        } else {
          if (app) stop();
          while (running.length >= MOST) running[0]();
          running.push(stop);
          const canvas = make("canvas");
          view.replaceChildren(canvas);
          const started = await run(canvas, found.program, { dark: dark() });
          // Closed, or started again, while the engine was starting.
          if (mine !== turn && !view.isConnected) return started.stop();
          app = started;
        }
        state.textContent = "Running";
      } catch (error) {
        if (mine !== turn) return;
        const at = running.indexOf(stop);
        if (at >= 0 && !app) running.splice(at, 1);
        state.textContent = "Not running";
        said.textContent = error?.message ?? String(error);
        box.classList.add("is-wrong");
      }
    }

    const follow = new MutationObserver(() => app?.scheme(dark()));
    follow.observe(document.documentElement, { attributeFilter: ["class", "data-theme"] });

    text.addEventListener("input", () => {
      paint();
      clearTimeout(soon);
      soon = setTimeout(update, 220);
    });
    // Enter keeps the indent. Tab is left alone: it is how a keyboard gets out.
    text.addEventListener("keydown", (event) => {
      event.stopPropagation();
      if (event.key !== "Enter" || event.isComposing || event.ctrlKey || event.metaKey) return;
      event.preventDefault();
      const before = text.value.slice(0, text.selectionStart);
      const indent = before.slice(before.lastIndexOf("\n") + 1).match(/^ */)[0];
      const deeper = /[{([]\s*$/.test(before) ? "    " : "";
      document.execCommand("insertText", false, "\n" + indent + deeper);
    });
    again.addEventListener("click", () => update(true));
    reset.addEventListener("click", () => {
      text.value = written;
      paint();
      update(true);
      text.focus();
    });
    close.addEventListener("click", () => {
      turn += 1;
      clearTimeout(soon);
      stop();
      follow.disconnect();
      view.remove();
      place?.classList.remove("is-live");
      box.replaceWith(pre);
      start.focus();
    });

    paint();
    pre.replaceWith(box);
    update();
    text.focus({ preventScroll: true });
  }

  function offer(code) {
    // A fragment is not a program, and the fence says what no page can run.
    const kinds = ["fragment", "ignore", "faults", "edition2026"];
    if (kinds.some((kind) => code.classList.contains(kind))) return;
    const source = code.textContent;
    // What runs is `Main`, or the first view, which has to need nothing.
    const first = /^\s*View \w+\(([^)]*)/m.exec(source);
    if (!first || (first[1].trim() && !/^\s*View Main\(\s*\)/m.test(source))) return;
    if (/^\s*use \w/m.test(source)) return;
    // Windows, panels, the app's own Rust and its files are for the desktop.
    if (/\b(Window|Panel|MenuBar|WebView|BrowserView|PdfView)\b|"assets\//.test(source)) return;
    const asked = [...source.matchAll(/\binject (\w+)/g)].map((found) => found[1]);
    if (asked.some((name) => !/^(Theme|Http|Json|Store|Timer|System)$/.test(name))) return;

    const start = button("run edge press");
    start.append(make("i", "play"), "Run");
    start.setAttribute("aria-label", "Run this program here");
    start.addEventListener("click", () => open(code, start));
    // Fetched while the pointer is on its way, so the press waits for less.
    start.addEventListener("pointerenter", () => load().catch(() => {}), { once: true });
    const bar = code.closest(".code")?.querySelector(".file");
    if (bar) bar.insertBefore(start, bar.querySelector(".copy"));
    else code.closest("pre").append(start);
  }

  async function begin() {
    const programs = document.querySelectorAll("pre > code.language-byld");
    if (!programs.length) return;
    try {
      const there = await fetch(new URL("playground.js", play), { method: "HEAD" });
      if (!there.ok) return;
    } catch {
      return;
    }
    programs.forEach(offer);
  }

  if (document.readyState === "loading") document.addEventListener("DOMContentLoaded", begin);
  else begin();
})();
