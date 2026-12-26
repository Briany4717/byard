// Drives a headless Chrome over its debugging protocol, and serves the files it
// opens. Nothing but Node (22 or later) and a Chrome: no packages.

import { spawn } from "node:child_process";
import { createServer } from "node:http";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { existsSync } from "node:fs";
import { tmpdir } from "node:os";
import { extname, join, normalize } from "node:path";

const TYPES = {
  ".html": "text/html; charset=utf-8",
  ".js": "text/javascript",
  ".wasm": "application/wasm",
  ".png": "image/png",
  ".jpg": "image/jpeg",
};

/** Serves the directories in `sites`, `{ name: directory }`, on localhost. */
export async function serve(sites, answer = () => undefined) {
  const server = createServer(async (request, response) => {
    const url = new URL(request.url, "http://localhost");
    if (await answer(request, response, url)) return;
    const [, site, ...rest] = url.pathname.split("/");
    const root = sites[site];
    const path = normalize(rest.join("/") || "index.html");
    if (!root || path.startsWith("..")) return void response.writeHead(404).end();
    try {
      const bytes = await readFile(join(root, path));
      const type = TYPES[extname(path)] ?? "application/octet-stream";
      response.writeHead(200, { "content-type": type }).end(bytes);
    } catch {
      response.writeHead(404).end();
    }
  });
  await new Promise((done) => server.listen(0, "127.0.0.1", done));
  return {
    url: (site) => `http://localhost:${server.address().port}/${site}/`,
    close: () => {
      server.closeAllConnections();
      server.close();
    },
  };
}

function binary() {
  const known = [
    process.env.CHROME,
    "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
    "/usr/bin/google-chrome",
    "/usr/bin/chromium",
  ];
  const found = known.find((path) => path && existsSync(path));
  if (!found) throw new Error("no Chrome here: name one with CHROME");
  return found;
}

/** Starts a Chrome with a profile of its own, which goes when it is closed. */
export async function launch(flags = []) {
  const profile = await mkdtemp(join(tmpdir(), "byard-web-chrome-"));
  const chrome = spawn(
    binary(),
    [
      "--headless=new",
      `--user-data-dir=${profile}`,
      "--remote-debugging-port=0",
      "--no-first-run",
      "--no-default-browser-check",
      "--disable-extensions",
      "--disable-background-networking",
      "--disable-component-update",
      // Colours as they are written, whatever screen this machine has.
      "--force-color-profile=srgb",
      "--hide-scrollbars",
      "--mute-audio",
      "--enable-unsafe-webgpu",
      ...flags,
      "about:blank",
    ],
    { stdio: ["ignore", "ignore", "pipe"] },
  );
  const said = [];
  const address = await new Promise((found, failed) => {
    let text = "";
    chrome.stderr.on("data", (data) => {
      said.push(String(data));
      text += data;
      const line = /DevTools listening on (ws:\S+)/.exec(text);
      if (line) found(line[1]);
    });
    chrome.on("exit", (code) => failed(new Error(`Chrome ended (${code}): ${text}`)));
  });

  const socket = new WebSocket(address);
  await new Promise((done, failed) => {
    socket.onopen = done;
    socket.onerror = failed;
  });
  let last = 0;
  const waiting = new Map();
  const heard = new Map();
  socket.onmessage = ({ data }) => {
    const message = JSON.parse(data);
    if (message.id) {
      const { done, failed, method } = waiting.get(message.id);
      waiting.delete(message.id);
      if (message.error) failed(new Error(`${method}: ${message.error.message}`));
      else done(message.result);
    } else {
      heard.get(message.sessionId)?.(message.method, message.params);
    }
  };
  // A Chrome that is gone answers nothing more.
  socket.onclose = () => {
    for (const { failed, method } of waiting.values()) failed(new Error(`${method}: Chrome ended`));
    waiting.clear();
  };
  const send = (method, params = {}, sessionId) =>
    new Promise((done, failed) => {
      // One that is gone takes nothing either, and says nothing about it.
      if (socket.readyState !== WebSocket.OPEN) {
        return void failed(new Error(`${method}: Chrome ended`));
      }
      waiting.set(++last, { done, failed, method });
      socket.send(JSON.stringify({ id: last, method, params, sessionId }));
    });

  return {
    said,
    /** Opens `url` in a tab of its own. */
    async open(url, options = {}) {
      const { width = 480, height = 640, scale = 1 } = options;
      const { dark = false, touch = false, webgpu = true } = options;
      const { targetId } = await send("Target.createTarget", { url: "about:blank" });
      const { sessionId } = await send("Target.attachToTarget", { targetId, flatten: true });
      const page = new Page(
        (method, params) => send(method, params, sessionId),
        () => send("Target.closeTarget", { targetId }).catch(() => {}),
      );
      heard.set(sessionId, (method, params) => page.heard(method, params));
      await page.send("Page.enable");
      await page.send("Runtime.enable");
      await page.send("Log.enable");
      await page.resize(width, height, scale);
      await page.send("Emulation.setEmulatedMedia", {
        features: [{ name: "prefers-color-scheme", value: dark ? "dark" : "light" }],
      });
      if (touch) await page.send("Emulation.setTouchEmulationEnabled", { enabled: true });
      await page.send("Page.addScriptToEvaluateOnNewDocument", { source: COUNTERS });
      const gpu = webgpu ? ANY_WEBGPU : NO_WEBGPU;
      await page.send("Page.addScriptToEvaluateOnNewDocument", { source: gpu });
      if (options.first) {
        await page.send("Page.addScriptToEvaluateOnNewDocument", { source: options.first });
      }
      await page.send("Page.navigate", { url });
      return page;
    },
    async close() {
      if (chrome.exitCode === null && chrome.signalCode === null) {
        const gone = new Promise((done) => chrome.once("exit", done));
        chrome.kill();
        const late = setTimeout(() => chrome.kill("SIGKILL"), 5_000);
        await gone;
        clearTimeout(late);
      }
      await rm(profile, { recursive: true, force: true, maxRetries: 5 });
    },
  };
}

// Counts what a page does while nobody looks: the animation frames and timers
// it runs, and how long each frame's work takes.
const COUNTERS = `
(() => {
  const wakes = (globalThis.wakes = { frames: 0, timers: 0, busy: [] });
  const frame = globalThis.requestAnimationFrame.bind(globalThis);
  globalThis.requestAnimationFrame = (call) => frame((now) => {
    wakes.frames += 1;
    const start = performance.now();
    call(now);
    wakes.busy.push(performance.now() - start);
  });
  const timer = globalThis.setTimeout.bind(globalThis);
  globalThis.setTimeout = (call, ...rest) => timer((...args) => {
    wakes.timers += 1;
    call(...args);
  }, ...rest);
})();
`;

// A browser that has WebGL2 and nothing newer.
const NO_WEBGPU = `delete Navigator.prototype.gpu;`;

// One whose WebGPU is taken for a graphics card's, which it is not where there
// is no card.
const ANY_WEBGPU = `
Object.defineProperty(GPUAdapterInfo.prototype, "isFallbackAdapter", { value: false });
`;

/** The number Windows has for a key, by which Chrome knows what it does. */
const KEYS = {
  Backspace: 8,
  Tab: 9,
  Enter: 13,
  Escape: 27,
  " ": 32,
  PageUp: 33,
  PageDown: 34,
  End: 35,
  Home: 36,
  ArrowLeft: 37,
  ArrowUp: 38,
  ArrowRight: 39,
  ArrowDown: 40,
  Delete: 46,
};

const BUTTONS = { left: 1, right: 2, middle: 4 };

export class Page {
  constructor(send, close) {
    this.send = send;
    this.close = close;
    /** What the page wrote in its console, and what it threw. */
    this.console = [];
  }

  heard(method, params) {
    if (method === "Runtime.consoleAPICalled") {
      const text = params.args.map((arg) => arg.value ?? arg.description ?? "").join(" ");
      this.console.push(`${params.type}: ${text}`);
    } else if (method === "Runtime.exceptionThrown") {
      const { text, exception } = params.exceptionDetails;
      this.console.push(`thrown: ${exception?.description ?? text}`);
    } else if (method === "Log.entryAdded") {
      this.console.push(`${params.entry.level}: ${params.entry.text}`);
    }
  }

  async resize(width, height, scale = 1) {
    await this.send("Emulation.setDeviceMetricsOverride", {
      width,
      height,
      deviceScaleFactor: scale,
      mobile: false,
    });
  }

  async evaluate(expression) {
    const { result, exceptionDetails } = await this.send("Runtime.evaluate", {
      expression,
      awaitPromise: true,
      returnByValue: true,
    });
    if (exceptionDetails) {
      throw new Error(exceptionDetails.exception?.description ?? exceptionDetails.text);
    }
    return result.value;
  }

  /** Waits until `expression` is true, or the page says why it never will be. */
  async until(expression, within = 20_000) {
    const end = Date.now() + within;
    while (!(await this.evaluate(`Boolean(${expression})`))) {
      const over = await this.evaluate("Boolean(document.querySelector('p[role=alert]'))");
      if (over || Date.now() > end) {
        throw new Error(`never came true: ${expression}\n${this.console.join("\n")}`);
      }
      await sleep(25);
    }
  }

  /** The page as a PNG. */
  async shot() {
    const { data } = await this.send("Page.captureScreenshot", { format: "png" });
    return Buffer.from(data, "base64");
  }

  async mouse(type, x, y, { button = "none", buttons = 0, clicks = 0, ...rest } = {}) {
    await this.send("Input.dispatchMouseEvent", {
      type,
      x,
      y,
      button,
      buttons,
      clickCount: clicks,
      ...rest,
    });
  }

  async move(x, y, held) {
    await this.mouse("mouseMoved", x, y, held ? { button: held, buttons: BUTTONS[held] } : {});
  }

  async press(x, y, button = "left", clicks = 1) {
    await this.mouse("mousePressed", x, y, { button, buttons: BUTTONS[button], clicks });
  }

  async release(x, y, button = "left", clicks = 1) {
    await this.mouse("mouseReleased", x, y, { button, clicks });
  }

  async tap(x, y, button, clicks) {
    await this.move(x, y);
    await this.press(x, y, button, clicks);
    await this.release(x, y, button, clicks);
  }

  async drag(from, to, steps = 8) {
    await this.move(...from);
    await this.press(...from);
    for (let i = 1; i <= steps; i += 1) {
      const at = (n) => from[n] + ((to[n] - from[n]) * i) / steps;
      await this.move(at(0), at(1), "left");
      await sleep(16);
    }
    await this.release(...to);
  }

  async wheel(x, y, dx, dy) {
    await this.mouse("mouseWheel", x, y, { deltaX: dx, deltaY: dy });
  }

  /** Presses and lets go of `key`, a DOM `key` name, with `text` if it types. */
  async key(key, { code = "", text, modifiers = 0, commands } = {}) {
    const typed = text ?? ([...key].length === 1 && !(modifiers & 6) ? key : undefined);
    const common = { key, code, modifiers, windowsVirtualKeyCode: KEYS[key] ?? 0 };
    await this.send("Input.dispatchKeyEvent", {
      type: typed ? "keyDown" : "rawKeyDown",
      text: typed,
      commands,
      ...common,
    });
    await this.send("Input.dispatchKeyEvent", { type: "keyUp", ...common });
  }

  async type(text) {
    for (const c of text) await this.key(c);
  }

  /** What the page ran by itself over `ms`, with nothing done to it. */
  async idle(ms = 1_000) {
    await this.evaluate("wakes.frames = wakes.timers = 0; wakes.busy = []");
    await sleep(ms);
    return this.evaluate("({ frames: wakes.frames, timers: wakes.timers })");
  }
}

export const sleep = (ms) => new Promise((done) => setTimeout(done, ms));
