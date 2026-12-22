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

/** Loads the module once, however many programs the page runs. */
let engine;
function load() {
  engine ??= (async () => {
    const module = await import(new URL(`byard_web.js${build}`, here));
    await module.default({
      module_or_path: new URL(`byard_web_bg.wasm${build}`, here),
    });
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
 * Runs the program at `bundle` on `canvas`, and answers with the running app:
 * `stop()` ends it. Its pictures are asked for beside the bundle.
 *
 * A browser may take the graphics device back, after a driver crashed, say.
 * The program is then started again, from its beginning and what it stored.
 */
export async function run(canvas, bundle) {
  const url = new URL(bundle, document.baseURI);
  const assets = new URL(".", url).href;
  let app;
  let stopped = false;
  const start = async () => {
    const [module, program] = await Promise.all([load(), bytes(url)]);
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
    if (stopped) app?.stop();
  };
  await start();
  return {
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
