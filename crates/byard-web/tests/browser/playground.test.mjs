// Sources written in a page, checked and run there: every example of the
// guide's *Learn* chapter, and what an editor does with one.
//
//   node --test crates/byard-web/tests/browser/playground.test.mjs
//
// `PLAYGROUND` names a directory `ci/playground.py` has written already. The
// rest is as in `web.test.mjs`.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtemp, readFile, readdir, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, before, describe, test } from "node:test";
import { fileURLToPath } from "node:url";

import { launch, serve } from "./chrome.mjs";

const root = fileURLToPath(new URL("../../../..", import.meta.url));
const lessons = join(root, "docs/guide/src/learn");

const PAGE = `<!doctype html>
<link rel="icon" href="data:,">
<style>body { margin: 0 } canvas { display: block; width: 480px; height: 320px }</style>
<canvas></canvas>
<script type="module">
  import * as playground from "./playground.js";
  globalThis.playground = playground;
</script>`;

/** The byld examples of the lessons, as `{ at, tags, source }`. */
async function examples() {
  const found = [];
  for (const file of (await readdir(lessons)).sort()) {
    const text = await readFile(join(lessons, file), "utf8");
    for (const { index, 1: tags, 2: source } of text.matchAll(/^```byld(\S*)\n(.*?)^```$/gms)) {
      const line = text.slice(0, index).split("\n").length;
      found.push({ at: `${file}:${line}`, tags: tags.split(",").filter(Boolean), source });
    }
  }
  return found;
}

const written = await examples();
let made;
let site;
let chrome;

before(async () => {
  made = process.env.PLAYGROUND ?? (await mkdtemp(join(tmpdir(), "byard-playground-test-")));
  if (!process.env.PLAYGROUND) {
    execFileSync("python3", [join(root, "ci/playground.py"), made], { stdio: "inherit" });
  }
  site = await serve({ play: made }, (_, response, { pathname }) => {
    if (pathname !== "/play/") return false;
    response.writeHead(200, { "content-type": "text/html; charset=utf-8" }).end(PAGE);
    return true;
  });
  chrome = await launch((process.env.CHROME_FLAGS ?? "").split(" ").filter(Boolean));
});

after(async () => {
  await chrome?.close();
  site?.close();
  if (!process.env.PLAYGROUND) await rm(made, { recursive: true, force: true });
});

/** Opens the page and gives it to `body`, which it must run without a word. */
async function opened(webgpu, body) {
  const page = await chrome.open(site.url("play"), { width: 480, height: 320, webgpu });
  try {
    await page.until("globalThis.playground");
    await body(page);
    assert.deepEqual(page.console, []);
  } finally {
    await page.close();
  }
}

/** Checks `source` and, if it can, runs it: in place of what runs, or anew. */
const play = (page, source) =>
  page.evaluate(`(async () => {
    const { program, said } = await playground.check(${JSON.stringify(source)});
    if (program && globalThis.app) app.replace(program);
    else if (program) globalThis.app = await playground.run(document.querySelector("canvas"), program);
    return { runs: Boolean(program), said };
  })()`);

/** How many colours the page shows, a blank one being one. */
async function colours(page) {
  const shot = `data:image/png;base64,${(await page.shot()).toString("base64")}`;
  return page.evaluate(`(async () => {
    const picture = await createImageBitmap(await (await fetch("${shot}")).blob());
    const paper = new OffscreenCanvas(picture.width, picture.height).getContext("2d");
    paper.drawImage(picture, 0, 0);
    const { data } = paper.getImageData(0, 0, picture.width, picture.height);
    return new Set(new Uint32Array(data.buffer)).size;
  })()`);
}

const says = (page, text) =>
  page.until(`document.body.textContent.includes(${JSON.stringify(text)})`, 5_000);

async function tap(page, name) {
  const [x, y] = await page.evaluate(`(() => {
    const named = document.querySelector('[aria-label=${JSON.stringify(name)}]');
    const { x, y, width, height } = named.getBoundingClientRect();
    return [x + width / 2, y + height / 2];
  })()`);
  await page.tap(x, y);
}

const counter = (label) => `View Main() {
    var n = 0
    Column #[p: 24, gap: 8] {
        Text("${label} {n}")
        Button("Add") => n += 1
    }
}
`;

function plays(webgpu) {
  for (const { at, tags, source } of written) {
    if (tags.includes("ignore") || tags.includes("fragment")) continue;
    test(`the example at ${at}`, () =>
      opened(webgpu, async (page) => {
        const { runs, said } = await play(page, source);
        if (tags.includes("fails")) {
          assert.equal(runs, false);
          assert.match(said, /^main\.byd:\d+:\d+: \w+\[\w+\]: /);
          return;
        }
        assert.equal(said, "");
        assert.ok(runs);
        const end = Date.now() + 5_000;
        while ((await colours(page)) < 3) assert.ok(Date.now() < end, "nothing was drawn");
      }));
  }

  test("an edit goes on with what the program held, and a mistake leaves it running", () =>
    opened(webgpu, async (page) => {
      await play(page, counter("taps"));
      await tap(page, "Add");
      await says(page, "taps 1");

      const wrong = await play(page, counter("taps").replace("gap", "gpa"));
      assert.equal(wrong.runs, false);
      assert.match(wrong.said, /^main\.byd:3:21: error\[UnknownAttribute\]/);
      await tap(page, "Add");
      await says(page, "taps 2");

      await play(page, counter("presses"));
      await says(page, "presses 2");
      await tap(page, "Add");
      await says(page, "presses 3");
    }));
}

test("the lessons have examples to run", () => assert.ok(written.length > 20));
describe("with WebGPU", () => plays(true));
describe("with WebGL2", () => plays(false));
