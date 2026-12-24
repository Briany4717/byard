// Runs Byard programs on the canvases of a page.
//
//   <canvas data-byard="app.byweb"></canvas>
//   <script type="module" src="byard.js"></script>
//
// or, from a script: `const app = await run(canvas, "app.byweb")`, and
// `app.stop()` when the canvas goes away. The first form leaves the app in
// `canvas.byard`.

const here = import.meta.url;
/** The build this file is of, asked for with each file it loads. */
const build = new URL(here).search;

/**
 * Whether the browser draws with WebGPU on a graphics card. One that has the
 * name may still have nothing behind it, on a system or a card it does not
 * trust, or a stand-in that draws on the processor, where WebGL2 may well have
 * the card.
 */
async function webgpu() {
  try {
    const adapter = await navigator.gpu?.requestAdapter();
    return Boolean(adapter) && !(adapter.info?.isFallbackAdapter ?? adapter.isFallbackAdapter);
  } catch {
    return false;
  }
}

/**
 * Loads the module once, however many programs the page runs: the one for
 * WebGPU, or the larger one that brings what WebGL2 lacks.
 */
let engine;
export function load() {
  engine ??= (async () => {
    const name = (await webgpu()) ? "byard_web" : "byard_web_gl";
    // Asked for before the script that reads it, so they arrive together.
    const wasm = fetch(new URL(`${name}_bg.wasm${build}`, here));
    wasm.catch(() => {});
    const module = await import(new URL(`${name}.js${build}`, here));
    await module.default({ module_or_path: wasm });
    return module;
  })();
  return engine;
}

/** The bytes at `url`, or an error that says what was there instead. */
async function bytes(url) {
  const answer = await fetch(url);
  if (!answer.ok) throw new Error(`${url} answered ${answer.status}`);
  return new Uint8Array(await answer.arrayBuffer());
}

/** How long a graphics device has to last for its loss to be bad luck. */
const LASTS = 10_000;

/**
 * Runs the program at `bundle`, an address or the bytes there, on `canvas`, and
 * answers with the running app: `stop()` ends it. Its pictures are asked for
 * beside the bundle, or beside the page.
 *
 * `scheme(dark)` draws it light or dark, for a page with a switch of its own,
 * and `scheme()` as the system is again. `dark` says how it starts.
 *
 * In a playground, `replace(bytes)` goes on with another version of it.
 *
 * A browser may take the graphics device back, after a driver crashed, say.
 * The program is then started again, from its beginning and what it stored.
 */
export async function run(canvas, bundle, { dark } = {}) {
  let held = bundle instanceof Uint8Array ? bundle : undefined;
  const url = new URL(held ? "." : bundle, document.baseURI);
  const assets = new URL(".", url).href;
  let app;
  let stopped = false;
  const start = async () => {
    const [module, program] = await Promise.all([load(), held ?? bytes(url)]);
    if (stopped) return;
    const began = performance.now();
    app = await module.start(canvas, program, assets, () => {
      app = undefined;
      const again =
        performance.now() - began > LASTS
          ? start()
          : Promise.reject(new Error("The browser keeps losing the graphics device."));
      again.catch((error) => tell(canvas, error));
    });
    if (dark !== undefined) app?.scheme(dark);
    if (stopped) app?.stop();
    // Another version may have come while this one was starting.
    else if (held && held !== program) app?.replace(held);
  };
  await start();
  return {
    replace(bytes) {
      held = bytes;
      app?.replace(bytes);
    },
    scheme(asked) {
      dark = asked;
      app?.scheme(asked);
    },
    stop() {
      stopped = true;
      app?.stop();
      app = undefined;
    },
  };
}

/** Says on the page, where the program would be, why it is not there. */
function tell(canvas, error) {
  console.error(error);
  const why = document.createElement("p");
  why.setAttribute("role", "alert");
  why.textContent = error?.message ?? String(error);
  canvas.replaceWith(why);
}

for (const canvas of document.querySelectorAll("canvas[data-byard]")) {
  run(canvas, canvas.dataset.byard).then(
    (app) => (canvas.byard = app),
    (error) => tell(canvas, error),
  );
}
