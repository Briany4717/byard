// A program in a real browser: `byard build --web` on `app/`, served on
// localhost and driven as a person would.
//
//   cargo build -p byard-cli && node --test crates/byard-web/tests/browser/*.test.mjs
//
// `BYARD` names another CLI, `SITE` a site that is built already, `CHROME`
// another browser and `CHROME_FLAGS` what it is started with: on Linux with no
// graphics card, "--enable-features=Vulkan --use-vulkan=swiftshader
// --use-webgpu-adapter=swiftshader --use-angle=swiftshader
// --enable-unsafe-swiftshader". What the
// program holds is read where a screen reader reads it, in the elements that
// stand for it.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, test } from "node:test";
import { fileURLToPath } from "node:url";

import { launch, serve, sleep } from "./chrome.mjs";

const here = fileURLToPath(new URL(".", import.meta.url));
const root = join(here, "../../../..");
const size = { width: 480, height: 640, scale: 1 };
const SHIFT = 8;

let made;
let site;
let chrome;

before(async () => {
  made = process.env.SITE ?? (await mkdtemp(join(tmpdir(), "byard-web-test-")));
  if (!process.env.SITE) {
    const target = process.env.CARGO_TARGET_DIR ?? join(root, "target");
    const byard = process.env.BYARD ?? join(target, "debug/byard-cli");
    execFileSync(byard, ["build", "--web", "-o", made, join(here, "app")], { stdio: "inherit" });
  }
  // The same program, as another version would have written it.
  const other = await readFile(join(made, "app.byweb"));
  other.write("9.9", other.indexOf(" (format ") - 3);
  const answers = { "/answer": '{ "hello": "from the server" }', "/other.byweb": other };
  site = await serve({ app: made }, (_, response, { pathname }) => {
    if (!(pathname in answers)) return false;
    response.writeHead(200, { "content-type": "application/json" }).end(answers[pathname]);
    return true;
  });
  chrome = await launch((process.env.CHROME_FLAGS ?? "").split(" ").filter(Boolean));
});

after(async () => {
  await chrome?.close();
  site?.close();
  if (!process.env.SITE) await rm(made, { recursive: true, force: true });
});

/** Opens the program and gives it to `body`, which it must run without a word. */
async function opened(body, options = {}) {
  const page = await chrome.open(site.url("app"), { ...size, ...options });
  try {
    await page.until("document.querySelector('canvas')?.byard");
    await body(page);
    assert.deepEqual(page.console, []);
  } finally {
    await page.close();
  }
}

/** The middle of the element a screen reader knows by `name`. */
async function middle(page, name) {
  const [x, y] = await page.evaluate(`(() => {
    const named = document.querySelector('[aria-label=${JSON.stringify(name)}]');
    const { x, y, width, height } = named.getBoundingClientRect();
    return [x + width / 2, y + height / 2];
  })()`);
  return [x, y];
}

const tap = async (page, name) => page.tap(...(await middle(page, name)));
/** Waits for the program to say `text`. */
const says = (page, text) =>
  page.until(`document.body.textContent.includes(${JSON.stringify(text)})`, 5_000);
/** The colour of the pixel at `x`, `y` of the page. */
async function pixel(page, x, y) {
  const shot = `data:image/png;base64,${(await page.shot()).toString("base64")}`;
  return page.evaluate(`(async () => {
    const picture = await createImageBitmap(await (await fetch("${shot}")).blob());
    const paper = new OffscreenCanvas(picture.width, picture.height).getContext("2d");
    paper.drawImage(picture, 0, 0);
    return [...paper.getImageData(${x}, ${y}, 1, 1).data.slice(0, 3)];
  })()`);
}

/** What a program does, drawn `webgpu` or, where a browser has none, WebGL2. */
function behaves(webgpu) {
  const open = (body, options = {}) => opened(body, { webgpu, ...options });

  test("nothing runs while nothing happens", () =>
    open(async (page) => {
      await sleep(500);
      assert.deepEqual(await page.idle(1_500), { frames: 0, timers: 0 });
    }));

  test("a tap, a drag, a wheel and a new row are drawn, and then nothing runs", () =>
    open(async (page) => {
      await tap(page, "Tap");
      await tap(page, "Tap");
      await says(page, "taps 2");

      const [x, y] = await middle(page, "Level");
      await page.drag([x, y], [x + 75, y]);
      await says(page, "level 0.7");

      await tap(page, "Add");
      await says(page, "rows 4");
      await page.wheel(100, 380, 0, 60);
      await page.until(`!document.body.textContent.includes("off 0")`);

      await page.move(470, 630);
      await sleep(500);
      assert.deepEqual(await page.idle(1_000), { frames: 0, timers: 0 });
    }));

  test("a timer costs one frame each time it fires, an animation one for each picture", () =>
    open(async (page) => {
      await tap(page, "Tick");
      await says(page, "ticks 2");
      const { frames, timers } = await page.idle(1_050);
      assert.ok(timers >= 3 && timers <= 7, `${timers} timers`);
      assert.ok(Math.abs(frames - timers) <= 1, `${frames} frames for ${timers} timers`);
      await tap(page, "Tick");

      await sleep(300);
      const before = await pixel(page, 18, 330);
      await tap(page, "Turn");
      const moving = await page.idle(250);
      assert.ok(moving.frames >= 5, `${moving.frames} frames`);
      await sleep(500);
      assert.deepEqual(await page.idle(500), { frames: 0, timers: 0 });
      assert.deepEqual(await pixel(page, 18, 330), before);
    }));

  test("text is typed, composed, copied and pasted", () =>
    open(async (page) => {
      await tap(page, "Name");
      await page.type("Zoë");
      await says(page, "name [Zoë]");

      await page.send("Input.imeSetComposition", { text: "ni", selectionStart: 2, selectionEnd: 2 });
      await sleep(50);
      await says(page, "name [Zoë]");
      await page.send("Input.insertText", { text: "你" });
      await says(page, "name [Zoë你]");

      await page.key("ArrowLeft", { modifiers: SHIFT });
      await page.key("Backspace");
      await says(page, "name [Zoë]");

      const paste = (text) =>
        page.evaluate(`(() => {
          const data = new DataTransfer();
          data.setData("text/plain", ${JSON.stringify(text)});
          const event = new ClipboardEvent("paste", { clipboardData: data, bubbles: true, cancelable: true });
          document.activeElement.dispatchEvent(event);
        })()`);
      await paste(" & co");
      await says(page, "name [Zoë & co]");

      // The browser's own menu asks for a copy with no key.
      await page.key("Home", { modifiers: SHIFT });
      const copied = await page.evaluate(`(() => {
        const data = new DataTransfer();
        const event = new ClipboardEvent("copy", { clipboardData: data, bubbles: true, cancelable: true });
        document.activeElement.dispatchEvent(event);
        return data.getData("text/plain");
      })()`);
      assert.equal(copied, "Zoë & co");

      await page.key("Enter");
      await says(page, "sent [Zoë & co]");
      assert.equal(await page.evaluate("document.activeElement.value"), "");
    }));

  test("the keyboard reaches everything and leaves the rest to the browser", () =>
    open(async (page) => {
      const kept = (key, modifiers = {}) =>
        page.evaluate(`!document.activeElement.dispatchEvent(new KeyboardEvent("keydown", ${JSON.stringify(
          { key, bubbles: true, cancelable: true, ...modifiers },
        )}))`);
      const mac = await page.evaluate("navigator.platform.startsWith('Mac')");
      const mod = mac ? { metaKey: true } : { ctrlKey: true };

      assert.equal(await kept("s", mod), true, "a shortcut of the program");
      await says(page, "saves 1");
      assert.equal(await kept("r", mod), false, "reload is the browser's");
      assert.equal(await kept("F5"), false);

      const focused = () =>
        page.evaluate(
          "document.activeElement.getAttribute('aria-label') ?? document.activeElement.textContent",
        );
      await page.evaluate(`(() => {
        const canvas = document.querySelector("canvas");
        canvas.insertAdjacentHTML("beforebegin", "<button>before</button>");
        document.body.insertAdjacentHTML("beforeend", "<button>after</button>");
      })()`);
      await page.key("Tab");
      assert.equal(await focused(), "Tap");
      await page.key("Enter");
      await says(page, "taps 1");
      await page.key("Tab", { modifiers: SHIFT });
      assert.equal(await focused(), "before");
      await page.key("Tab");
      assert.equal(await focused(), "Tap", "back in, at the first thing");
      for (let i = 0; i < 8; i += 1) await page.key("Tab");
      assert.equal(await focused(), "Open", "the last");
      await page.key("Tab");
      assert.equal(await focused(), "after");
    }));

  test("the focus the page gives the canvas late is not taken for a Tab", () =>
    open(
      async (page) => {
        assert.equal(await page.evaluate("document.activeElement === document.body"), true);
        await page.evaluate(`(() => {
          const canvas = document.querySelector("canvas");
          canvas.inert = false;
          canvas.focus({ focusVisible: true });
        })()`);
        await page.key("Tab");
        assert.equal(
          await page.evaluate("document.activeElement.getAttribute('aria-label')"),
          "Tap",
        );
      },
      {
        first: `new MutationObserver(() => {
          const canvas = document.querySelector("canvas[autofocus]");
          if (canvas && !canvas.byard) canvas.inert = true;
        }).observe(document, { childList: true, subtree: true })`,
      },
    ));

  test("a screen reader finds the program and can use it", () =>
    open(async (page) => {
      const tree = await page.send("Accessibility.getFullAXTree");
      const known = tree.nodes
        .filter((node) => !node.ignored)
        .map((node) => `${node.role?.value} ${node.name?.value}`);
      for (const node of ["button Tap", "textbox Name", "slider Level", "button Open"]) {
        assert.ok(known.includes(node), `${node} is not in\n${known.join("\n")}`);
      }

      await page.evaluate(`document.querySelector('[aria-label="Tap"]').click()`);
      await says(page, "taps 1");
      await page.evaluate(`(() => {
        const range = document.querySelector('[aria-label="Level"]');
        range.value = 0.25;
        range.dispatchEvent(new InputEvent("input", { bubbles: true }));
      })()`);
      await says(page, "level 0.25");
    }));

  test("a request is answered, and what is stored is there after a reload", () =>
    open(async (page) => {
      await tap(page, "Ask");
      await says(page, "answer from the server");
      await tap(page, "Tap");
      await tap(page, "Keep");
      await says(page, "store kept 1");
      await page.until("localStorage.length === 1");
      await page.evaluate("location.reload()");
      await sleep(200);
      await page.until("document.querySelector('canvas')?.byard");
      await says(page, "store kept 1");
    }));

  test("the system's scheme is followed", () =>
    open(
      async (page) => {
        await says(page, "dark true");
        await page.send("Emulation.setEmulatedMedia", {
          features: [{ name: "prefers-color-scheme", value: "light" }],
        });
        await says(page, "dark false");
      },
      { dark: true },
    ));

  test("the canvas follows its box to the pixel", () =>
    open(async (page) => {
      const pixels = "(({ width, height }) => [width, height])(document.querySelector('canvas'))";
      assert.deepEqual(await page.evaluate(pixels), [480, 640]);
      await page.resize(501, 333, 2);
      await page.until(`(${pixels})[0] === 1002`);
      assert.deepEqual(await page.evaluate(pixels), [1002, 666]);
      await tap(page, "Tap");
      await says(page, "taps 1");
    }));

  test("a page nobody sees draws nothing and keeps its time", () =>
    open(async (page) => {
      await tap(page, "Tick");
      await says(page, "ticks 1");
      const hide = (hidden) =>
        page.evaluate(`(() => {
          Object.defineProperty(document, "hidden", { value: ${hidden}, configurable: true });
          document.dispatchEvent(new Event("visibilitychange"));
        })()`);
      await hide(true);
      await sleep(300);
      const { frames } = await page.idle(1_000);
      assert.equal(frames, 0);
      await hide(false);
      await page.until(`Number(/ticks (\\d+)/.exec(document.body.textContent)[1]) >= 6`);
    }));

  test("a program that is stopped leaves nothing behind", () =>
    open(async (page) => {
      await tap(page, "Tick");
      await page.evaluate("document.querySelector('canvas').byard.stop()");
      assert.equal(await page.evaluate("document.querySelectorAll('textarea, [role]').length"), 0);
      await page.move(100, 100);
      assert.deepEqual(await page.idle(700), { frames: 0, timers: 0 });
    }));
}

describe("with WebGPU", () => {
  behaves(true);

  test("a lost graphics device is replaced", () =>
    opened(async (page) => {
      await page.send("Page.addScriptToEvaluateOnNewDocument", {
        source: `
          const request = GPUAdapter.prototype.requestDevice;
          GPUAdapter.prototype.requestDevice = async function (...wanted) {
            return (globalThis.device = await request.apply(this, wanted));
          };
          const now = performance.now.bind(performance);
          performance.now = () => now() + (globalThis.later ?? 0);`,
      });
      await page.evaluate("location.reload()");
      await sleep(200);
      await page.until("document.querySelector('canvas')?.byard && globalThis.device");
      await tap(page, "Tap");
      await says(page, "taps 1");
      await page.evaluate("(globalThis.later = 60_000, globalThis.first = device, device.destroy())");
      await page.until("device !== first");
      await says(page, "taps 0");
      await tap(page, "Tap");
      await says(page, "taps 1");
      // The browser says that it lost it.
      page.console.length = 0;
    }));
});

describe("with WebGL2", () => {
  behaves(false);

  test("a lost graphics device is replaced", () =>
    opened(async (page) => {
      await page.send("Page.addScriptToEvaluateOnNewDocument", {
        source: `
          const now = performance.now.bind(performance);
          performance.now = () => now() + (globalThis.later ?? 0);`,
      });
      await page.evaluate("location.reload()");
      await sleep(200);
      await page.until("document.querySelector('canvas')?.byard");
      await tap(page, "Tap");
      await says(page, "taps 1");
      await page.evaluate(`(() => {
        globalThis.later = 60_000;
        const gl = document.querySelector("canvas").getContext("webgl2");
        globalThis.lose = gl.getExtension("WEBGL_lose_context");
        lose.loseContext();
      })()`);
      await sleep(300);
      // Not given back yet: the program waits, and draws nothing.
      assert.deepEqual(await page.idle(300), { frames: 0, timers: 0 });
      await page.evaluate("lose.restoreContext()");
      await says(page, "taps 0");
      await tap(page, "Tap");
      await says(page, "taps 1");
      // The browser says that it lost it.
      page.console.length = 0;
    }, { webgpu: false }));
});

test("WebGL2 is used where WebGPU has no graphics card", () =>
  opened(async (page) => {
    const loaded = `performance.getEntriesByType("resource").map(({ name }) => name).join()`;
    assert.match(await page.evaluate(loaded), /byard_web_bg\.wasm/);
    assert.doesNotMatch(await page.evaluate(loaded), /byard_web_gl/);
    await page.send("Page.addScriptToEvaluateOnNewDocument", {
      source: `
        const request = GPU.prototype.requestAdapter;
        GPU.prototype.requestAdapter = async function (...wanted) {
          const adapter = await request.apply(this, wanted);
          return adapter && { info: { isFallbackAdapter: true } };
        };`,
    });
    await page.evaluate("location.reload()");
    await sleep(200);
    await page.until("document.querySelector('canvas')?.byard");
    assert.match(await page.evaluate(loaded), /byard_web_gl_bg\.wasm/);
    assert.doesNotMatch(await page.evaluate(loaded), /byard_web_bg/);
  }));

test("a browser that can draw with neither says so", async () => {
  const page = await chrome.open("about:blank", { ...size, webgpu: false });
  await page.send("Page.addScriptToEvaluateOnNewDocument", {
    source: "HTMLCanvasElement.prototype.getContext = () => null;",
  });
  await page.send("Page.navigate", { url: site.url("app") });
  await sleep(200);
  const said = "document.querySelector('p[role=alert]')?.textContent";
  for (let i = 0; i < 100 && !(await page.evaluate(said)); i += 1) await sleep(50);
  assert.match(await page.evaluate(said), /neither WebGPU nor WebGL2/);
  await page.close();
});

test("both draw the same", async () => {
  const shots = [];
  for (const webgpu of [true, false]) {
    await opened(
      async (page) => {
        await sleep(500);
        shots.push(`data:image/png;base64,${(await page.shot()).toString("base64")}`);
        if (webgpu) return;
        const [off, most] = await page.evaluate(`(async () => {
          const read = async (url) => {
            const picture = await createImageBitmap(await (await fetch(url)).blob());
            const paper = new OffscreenCanvas(picture.width, picture.height).getContext("2d");
            paper.drawImage(picture, 0, 0);
            return paper.getImageData(0, 0, picture.width, picture.height).data;
          };
          const [a, b] = await Promise.all(${JSON.stringify(shots)}.map(read));
          let off = 0;
          let most = 0;
          for (let i = 0; i < a.length; i += 1) {
            const by = Math.abs(a[i] - b[i]);
            most = Math.max(most, by);
            if (by > 8) off += 1;
          }
          return [off / a.length, most];
        })()`);
        assert.ok(off < 0.001, `${off * 100}% of the values differ, by up to ${most}`);
      },
      { webgpu },
    );
  }
});

test("a bundle of another version is refused by name", async () => {
  const page = await chrome.open(site.url("app"), size);
  await page.until("document.querySelector('canvas')?.byard");
  const said = await page.evaluate(`(async () => {
    const { run } = await import(new URL("byard.js", location));
    return run(document.createElement("canvas"), "/other.byweb").catch((e) => e.message);
  })()`);
  assert.match(said, /9\.9 \(format/);
  await page.close();
});
