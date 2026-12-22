// Runs Byard programs on the canvases of a page.
//
//   <canvas data-byard="app.byweb"></canvas>
//   <script type="module" src="byard.js"></script>
//
// or, from a script: `const app = await run(canvas, "app.byweb")`, and
// `app.stop()` when the canvas goes away.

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

/**
 * Runs the program at `bundle` on `canvas`, and answers with the running app.
 * Its pictures are asked for beside the bundle.
 */
export async function run(canvas, bundle) {
  const url = new URL(bundle, document.baseURI);
  const [module, program] = await Promise.all([load(), bytes(url)]);
  return module.start(canvas, program, new URL(".", url).href);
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
  run(canvas, canvas.dataset.byard).catch((error) => tell(canvas, error));
}
