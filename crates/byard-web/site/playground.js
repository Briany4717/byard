// Checks byld sources written in a page and runs them.
//
//   import { check, run } from "./playground.js";
//
//   const { program, said } = await check(source);
//   if (program) app = await run(canvas, program);
//
// and, when the source changes, `app.replace(program)` with the new one, which
// keeps what the views hold as `byard dev` does, or `app.stop()`.
//
// `ci/playground.py` puts this file beside the module it needs, which is larger
// than the one `byard build --web` writes: it has the front of the compiler.

import { load, run } from "./byard.js";

export { run };

/**
 * Checks `source`, the whole of a `main.byd` in the newest edition. `said` is
 * what `byard check` says of it, warnings included, and `program` the bytes to
 * run, or undefined when it has an error.
 */
export async function check(source) {
  const { compile } = await load();
  const checked = compile(source);
  try {
    return { program: checked.bundle(), said: checked.said() };
  } finally {
    checked.free();
  }
}
