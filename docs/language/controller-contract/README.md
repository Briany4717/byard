# Checking controller calls

Run `byard check docs/language/controller-contract`. The project and its preview
check cleanly. Each row changes one expression in `main.byd` independently.
The project tests exercise these cases in both editions.

| Replace | With | Diagnostic |
| --- | --- | --- |
| `stock.list` | `stock.lsit` | `UnknownControllerMethod`, suggesting `list` |
| `stock.list("nut")` | `stock.list()` | `ArityMismatch` |
| `stock.take("nut", 2)` | `stock.take("nut", -1)` | `ArgumentTypeMismatch` |
| `ok rows` | `each rows` | `NotAStream` |
| `each count` | `ok count` | `StreamNeedsEach` |
| `rows[0].sku` | `rows[0].skuu` | `UnknownField` |
| `rows[0].sku` | `rows[0].qty` or `rows[0].qty as Str` | `TypeMismatch` |
| `"short"` | `"shrt"` | `UnknownErrorKind` |
| `Stock.take(_, 2)` | `Stock.take(_, true)` | `ArgumentTypeMismatch` |
| `ok(3)` | `ok(true)` | `TypeMismatch` |
| `ok(3)` | `items([3])` | `NotAStream` |

These are warnings through edition 2026. From edition 2027 they are errors
except for `UnknownErrorKind`, which stays a warning. Remove the descriptor
and the injection gives `UncheckableInject` in both editions. A dependency
uses the interface and edition of its own package.

When the checker cannot see a value until the action runs, a described call
in edition 2027 checks it then. For example, a computed negative quantity
for an unsigned parameter reaches `err` as `bad_argument` with the parameter
name in `path`. An invalid reply gives `bad_reply`. A string failure becomes
a record with `kind` equal to `failed` and the text in `message`. Through 2026
that failure is the text itself. See [Rust controllers](../../guide/src/rust-controllers.md#which-conversions-apply)
for the limits and error kinds.

Native controller calls require edition 2027 and a descriptor. A call can
pass the checker and still use a type or scope the native backend cannot
represent. In that case the native build reports `error[aot]` at the call.
See [native controller calls](../../guide/src/cli-reference.md#call-a-controller-from-native-byld)
for the host interface and supported shapes.
