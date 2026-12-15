# Erratum to RFC-0004: shared lowering for `fn` bodies and parameter slots

- **Status:** Active erratum (amends, does not replace, RFC-0004)
- **Author(s):** Briany4717
- **Created:** 2026-12-15
- **Applies to:** RFC-0004 §1–§6 (`let` / `fn` lowering and read-tracking in `interp/eval/expr.rs`), RFC-0049 §3 (pure `fn` lowering).
- **Authority:** the implementation in `crates/byard-compiler/src/interp/eval/fn_cache.rs` and `crates/byard-compiler/src/interp/eval/expr.rs`, and `crates/byard-compiler/tests/it/shared_functions.rs`.

---

## Why this erratum exists

RFC-0004 and RFC-0049 describe parameterized `fn` declarations, view-level `let` functions, and callbacks as inlined at each call site: `inline_top_fn` and `inline_fn_call` lowered the function's body expression again at every call site, with the arguments bound in the lowering environment (`self.env` with `open_memo` for non-per-call top-level calls, or `LAMBDA_ARGS` via `self.lambda_params` for per-call sites and view functions).

When a function calls other functions (`mark(...)` calling `summary(...)`, or row handlers calling shared actions), inlining built a private copy of every callee's closure tree at every call site. Lowering time and closure memory grew as (call sites x body size), and every re-lowering of a handler or branch paid the full cost again.

## 1. What is shared now

Each shareable `fn_table` entry (`AstId`, append-only for the life of the interpreter) is lowered **once** into a reference-counted `SharedFn` cached in `FnCache` (`crates/byard-compiler/src/interp/eval/fn_cache.rs`):

- **Runtime parameter slots.** Instead of pushing parameter bindings or per-argument memos into `self.env` during lowering, parameters are numbered `0..params.len()` (`Interpreter::fn_params`) and lowered to slot reads against a thread-local runtime argument stack (`FN_ARGS` / `FN_BASE`). Default parameter expressions are lowered once alongside the body, each seeing the parameters before it.
- **Lightweight call sites.** Each call site lowers only its caller argument expressions (in the caller's environment, with parameter type coercions), holds a `Rc<RefCell<SharedFn>>` pointer plus those argument closures, pushes a parameter frame onto `FN_ARGS` at run time, fills any omitted defaults, and calls the shared body.
- **Reactivity preserved.** Argument expressions still execute inside the caller's active reactive scope (`CURRENT_SCOPE`), so signal and memo reads in arguments subscribe the caller as before. Signal or memo reads inside a shared view-level function body also execute under `CURRENT_SCOPE` and subscribe the caller identically.
- **Counters and invalidation.** `Interpreter::functions_lowered` counts body lowerings. `FnCache` clears on `load_views`, `set_theme`, and `set_theme_dark`.

## 2. Which cases still inline and why

Not every call site can share one lowering without changing semantics or diagnostics. The interpreter decides per function and call site at lowering time, keeping the existing inlining path when:

- **Controller calls (`ControllerCall`), controller handles (`Value::Controller`), or native/platform command targets (`@name`)** appear in the body. Their lowering depends on `cur_inst`, `anim_slot.row`, `inlined_params`, and `lambda_params`, and `capture_arm_values` captures parameters from `LAMBDA_ARGS` so async `ok`/`err`/`each` arms see call-time values after the call returns.
- **Built-in `window` or `screens` reads** appear free in the body. They lazily allocate reactive signals on `self.ctx` and depend on `enclosing_window()` at the call site.
- **Non-pure clock reads (`now()`, `nowUtc()`)** appear in a non-pure `let` action or callback, or a non-pure `let` is called inside `pure_depth > 0`. Their behaviour and `ClockOutsideAction` diagnostic depend on `pure_depth` and `action_depth`.
- **Probing contexts (`self.probing > 0`, inside `??` or `== none`)** are active at the call site. Probing sets `fault_sink()` to `None` so out-of-bounds or read-of-nothing faults are suppressed; sharing a body lowered under `probing == 0` would emit spurious faults, and vice versa.
- **View-level `fn`/`let` free names differ at the call site.** A `FnOrigin::Action` records the `self.env` resolution of every free identifier in its body (`free_env`). If a call site shadows a free name via `payload_name`, `lambda_params`, `fn_params`, or a different `self.env` binding (such as a `for` loop variable), that call site falls back to inlining.
- **Action-position mismatch.** A body containing `Assign`, `Postfix`, or `Return` records whether `action_depth > 0` when lowered; a call site with the opposite `action_depth` status falls back to inlining so `EffectInPureContext` fires where expected.
- **Errors, diagnostics, reactive edits, or recursion.** If lowering a body produces any `CompileError`, closure diagnostic, or `ReactiveCtx` edit (including `RecursiveFunction` via `inlining` / `inlining_ids`), the lowering is not cached in `FnCache`, so subsequent calls or reloads still report every error at its body span and never bypass recursion detection.
- **Arity mismatches.** Malformed calls (`ArityMismatch`, `CallbackArityMismatch`) keep the historical inlining fallback.
- **Function-typed parameters (`Fn(...)`) and function arguments (`FnOrigin::Argument`).** A callee with a `Fn(...)` parameter binds a callable (`Value::Fn` or `Value::Memo`) in `self.env` while its body is lowered, and a lambda or view `fn` passed as an argument (`FnOrigin::Argument`) captures its caller's lexical `env` and stack-bound parameters (`LAMBDA_ARGS`, `CURRENT_PAYLOAD`, and `FN_ARGS` slots) per call site. Both the call to the function-taking callee and calls to `FnOrigin::Argument` keep inlining, while callers of those functions (for example a shared `fn` calling `apply(x => x + k, v)`) still share their own bodies.

## 3. Summary

| Aspect | Before (RFC-0004 / RFC-0049) | Now |
|---|---|---|
| Top-level `fn` (`FnOrigin::Function`) | Inlined at every call site (`open_memo` per arg when not `per_call`, else `LAMBDA_ARGS`) | Lowered once per `fn_table` id into `SharedFn` with `FN_ARGS` slots when shareable |
| View `fn`, named `let` action, callback | Inlined at every call site via `LAMBDA_ARGS` | Lowered once per `fn_table` id into `SharedFn` when free names and call-site conditions match |
| Call-site-dependent / recursive / probing / erroneous calls | Inlined | Still inlined, preserving diagnostics, spans, and reactive semantics |
