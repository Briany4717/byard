---
title: The byld language
description: The complete syntax of byld, the language Byard views are written in.
---

byld is a small, statically checked language for interfaces. A file holds
views; a view holds state, styles and elements. Everything outside the
interface (I/O, business rules, algorithms) belongs in Rust.

## Files and views

```byld
// A comment runs to the end of the line.
View Card(title: Str, subtitle: Str = "", on_tap: Fn() = {}) {
    // members: state, derived values, styles, lifecycle
    // then the element tree
    Column #[p: 16] {
        Text(title)
    }
}
```

A view's parameters are typed, may have defaults, and are passed by name:
`Card(title: "Hello")`. Every `.byd` file in a project sees every view in the
project. A package's views are imported under a name, `use brand as b`, and
called as `b.Badge()`.

### The content slot

A parameter named `content` receives the block written after the call:

```byld
View Panel(title: Str, content) {
    Column #[p: 16, gap: 8] {
        Text(title) #[weight: bold]
        content
    }
}

View Main() {
    Panel(title: "Settings") {
        Text("Everything below the title is the content.")
    }
}
```

## Types and literals

| Type | Literals |
|---|---|
| `Int` | `42`, `-7` |
| `Float` | `3.5`, `-0.25` |
| `Str` | `"text"`, with `{expression}` interpolation and `\n`, `\"`, `\{` escapes |
| `Bool` | `true`, `false` |
| `List<T>` | `[1, 2, 3]`, `["a", "b"]` |
| record | `{ name: "Ada", score: 3 }` |
| tuple | `(12, 24)`, `(vertical: 8, horizontal: 16)` |
| `Fn(...)` | a callback parameter: `{ count++ }`, or `{\|v\| total = v}` for one that passes a value |

Numbers can carry units where an attribute expects them: `300ms`, `1.5s`,
`5min` for durations, `90deg` or `1.5rad` for angles. Colours are hex:
`0xRRGGBB`, or `0xAARRGGBB` with alpha.

### Interpolation

```byld
View Main() {
    let temp = 21.46
    let name = "Ada"
    Text("{name} sees {temp:.1}°")   // Ada sees 21.5°
}
```

`{x:.N}` shows a number with exactly `N` decimals; a value that rounds to
zero is written without a sign, so a temperature never reads `-0`.

### Record types

Data that arrives as records (a JSON reply) can be given a type, at file
level, beside the views:

```byld
type Place = { name: Str, country: Str, latitude: Float, longitude: Float }

View Results() {
    var found: List<Place> = []
    for hit in found {
        Text("{hit.name}, {hit.country}")
    }
}
```

`byard check` then knows the fields: `hit.nmae` is an error (`did you mean
name?`), and a field's own type is checked further. A type is the program's,
usable in any file; two of one name are an error. `type` is an ordinary name
everywhere else.

A field the data may leave out is written with `?`: `country: Str?`.
A [`let` in an action](#naming-a-value) can carry a record type too. Read it
with a default, `hit.country ?? ""`.

A value written into a `var` of a record type at run time (a JSON reply) is
compared with the type, and the first difference is reported once, where the
assignment is written: `the value written into found is not a List<Place>:
item 3 has no country`.

## State

```byld
View Main() {
    var count = 0                  // mutable, reactive state
    var items: List<Str> = []      // with an explicit type
    let doubled = count * 2        // derived: recomputed when count changes
    fn label(n: Int) -> Str => n == 1 ? "item" : "items"
    let reset = () => { count = 0 } // a named action

    Text("{count} {label(count)}, doubled {doubled}")
}
```

- `var` is state. Writing it updates everything that reads it, and nothing
  else.
- `let` is a derived value, recomputed only when what it reads changes. A
  `let` bound to a lambda (`() => { ... }`) is a function that can be called
  from actions.
- `fn` is a function of its parameters; with no parameters it behaves like a
  `let`.

`inject Theme as t` gives a view the theme; `inject Http as http` (and
`Json`, `Store`, or any controller the app provides) gives it a capability.

### Functions shared across views

A `fn` written at file level, beside the views, is visible to every view of
the project:

```byld
// weather_words.byd
fn describe(code: Int) -> Str => code == 0 ? "Clear" : code <= 3 ? "Cloudy" : "Rain"

View Main() {
    var code = 2
    Text(describe(code))
}
```

- It is **pure**: it reads only its parameters. It cannot write state, call a
  controller, or read a name from the view that calls it, so it means the
  same thing in every view. Breaking that is a `byard check` error.
- Its parameters and return type are written out.
- A view's own `var`, `let` or `fn` of the same name wins inside that view.
- Another project reaches it through the package's name: with `use weather
  as w`, `w.describe(3)`.
- Recursion and two functions of one name in a project are errors. There is
  still no state at file level.

## Expressions

| Kind | Syntax |
|---|---|
| Arithmetic | `+ - * /` (integer division between two `Int`s) |
| Comparison | `== != < <= > >=` |
| Logic | `&& \|\| !` (short-circuiting) |
| Conditional | `cond ? a : b` |
| Or else | `a ?? b`: `a`, or `b` when `a` is nothing (a missing field, an empty `find`) |
| String concatenation | `"n = " + n` |
| Member and index | `user.name`, `xs[0]`, `res.json.current.temp` |
| Record update | `{ ..user, score: user.score + 1 }` |
| Lambda | `x => x * 2`, `(a, b) => a + b`, `(asked: Str) => …` with typed parameters |

### Collection operations

All return a new value; nothing is modified in place.

| Operation | Result |
|---|---|
| `xs.len` | the length of a list or a string |
| `xs.push(v)` | the list with `v` appended |
| `xs.removeAt(i)` | the list without index `i` (out of range: unchanged) |
| `xs.contains(v)` | whether `v` is in the list (structural equality) |
| `xs.map(x => ...)` | a list of the results |
| `xs.filter(x => ...)` | the elements the predicate keeps |
| `xs.slice(start, end)` | a part of a list or string (`end` optional, bounds clamp) |
| `xs.sort()` | the list in ascending order (numbers by value, text alphabetically) |
| `xs.sortBy(x => key)` | the list ordered by a key; equal keys keep their order |
| `xs.reduce(start, (acc, x) => ...)` | one value folded from the list, beginning at `start` |
| `xs.find(x => ...)` | the first element the predicate keeps, or nothing |
| `xs.indexOf(v)` | the index of the first element equal to `v`, or `-1` |
| `xs.min()`, `xs.max()` | the smallest or largest element, or nothing for an empty list |
| `text.urlEncoded()` | the text made safe as one value of a URL (`a&b c` → `a%26b%20c`) |
| `text.formatDate(pattern)` | an ISO date or date-time written out: `"2026-10-16".formatDate("ddd D MMM")` → `Fri 16 Oct`; nothing when the text is not a date |
| `color.alpha(a)` | the colour at opacity `a` (0–1): `t.primary.alpha(0.16)` |

`formatDate` reads `YYYY`, `MMMM` (October), `MMM` (Oct), `MM`, `M`, `DD`,
`D`, `dddd` (Friday), `ddd` (Fri), `HH`, `H` and `mm`, and keeps anything else
as written. Names are English.

Lambdas passed to these operations must be pure: they cannot write state. A
misspelt operation is a `byard check` error that suggests the right name, and
so is a misspelt name read as a value (`Text("{cuont}")`: `did you mean
count?`).

```byld
View Main() {
    let highs = [22.4, 19.0, 26.8, 17.2]
    let days = [{ name: "Mon", high: 22 }, { name: "Tue", high: 27 }]

    Column {
        Text("range {highs.min()} to {highs.max()}")
        Text("total {highs.reduce(0.0, (acc, h) => acc + h):.1}")
        Text("warmest {days.sortBy(d => d.high)[1].name}")
    }
}
```

## Actions

An action is what runs in response to something: a tap, a reply, a timer.

```byld
View Main() {
    var count = 0
    var log: List<Str> = []

    Column {
        Button("Add") => {
            count += 1
            log = log.push("added {count}")
        }
        Button("Undo") => count--
    }
}
```

Statements: assignment (`=`, `+=`, `-=`), `++` and `--`, calls (a named
action, a callback parameter, a controller method), and `if`:

```byld
View Main() {
    var count = 0
    let max = 5

    Button("+1 (up to {max})") => {
        if count < max {
            count += 1
        } else if count == max {
            count = 0
        } else {
            count = max
        }
    }
}
```

`if` works in any action: a button's, `on mount`, a named action, the `ok`
and `err` arms of a call. Its condition must be a `Bool`.

### Naming a value

`let` inside an action names a value for the statements after it in the same
block. It is computed once, when the statement runs:

```byld
Button("+") => {
    let next = count + 1
    count = next
    history = history.push(next)
}
```

A call's arm reads the `let`s written before the call, as they were when the
call was placed.

### Where actions go

| Form | Runs |
|---|---|
| `Button("Save") => save()` | when the button is pressed |
| `#[tap => open()]`, `#[hover => ...]` | on that element's event |
| `on mount => load()` | when the view appears |
| `on unmount => ...` | when it disappears |
| `on measure => { w = it.w }` | when its laid-out size changes, with `it.w`, `it.h` |
| `on change(lat, lon) => load()` | when one of the values changes (not on mount) |
| `every 30s => refresh()` | repeatedly, while the view is mounted |
| `after 400ms => hint = ""` | once, after a delay |

### Running again when something changes

A screen that loads in `on mount` loads once. `on change` runs again when what
it was asked for changes:

```byld
View Forecast(lat: Float, lon: Float) {
    var loads = 0
    let load = () => { loads++ }

    on mount => load()
    on change(lat, lon) => load()

    Text("loaded {loads} times")
}
```

It runs once per change, even when both values change in one action, not when
a value is written to what it already was, and not while the view is off
screen. Coming back on screen is a mount, not a change. The values go in
parentheses.

### Asynchronous calls

A call to a controller can have two arms, and exactly one of them runs when
the answer arrives:

```byld
View Main() {
    inject Http as http
    var body = ""

    on mount => {
        http.get("https://example.com/data.json")
            ok res => { body = "{res.status}" }
            err e => { body = e.message }
    }
    Text(body)
}
```

The call itself returns immediately; the window never waits.

A reply's JSON can be given a [record type](#record-types) where it lands.
`byard check` then knows its fields, and what the server sent is compared
with the type when it arrives:

```byld
type Reply = { results: List<Place>? }

http.get(url) ok res => {
    let reply: Reply = res.json
    found = reply.results ?? []
}
```

## The element tree

```byld
View Main() {
    var loading = true
    let items = ["one", "two", "three"]

    Column #[gap: 8] {
        when loading {
            Text("Loading…")
        } else {
            for i, item in items {
                Text("{i + 1}. {item}")
            }
        }
    }
}
```

- `Element(content) #[attributes] { children }`: every part but the name is
  optional. The [element reference](/reference/elements/) lists what each one
  accepts.
- `when cond { } else { }` shows one branch or the other.
- `for x in xs { }` repeats its body per element; `for i, x in xs` also names
  the index.

## Styles

A `style` is a reusable set of attributes, spread into an element with `..`:

```byld
View Main() {
    let card = style {
        bg: 0x1E1E2A, radius: 12, p: 16
        on hover { bg: 0x2A2A3A }
        on width >= 640 { p: 24 }
    }

    Box #[..card, width: 200] {
        Text("A card")
    }
}
```

`on hover`, `on pressed`, `on focused`, `on disabled`, `on selected`,
`on checked` and `on invalid` apply while the element is in that state, and
can be combined: `on selected+hover`. `on width >= 640` applies when the
window is at least 640 logical pixels wide; with breakpoints declared in
`byard.toml`, write `on width >= md`. See [Styling and states](/guides/styling/).

## Animation

`with` animates any paint attribute to its new value:

```byld
View Main() {
    var open = false
    Box #[bg: open ? 0x3B82F6 : 0x1E1E2A with anim.spring(),
          radius: 16, width: 120, height: 120,
          tap => open = !open] {}
}
```

See [Animation](/guides/animation/) for springs, curves, loops and keyframes.
