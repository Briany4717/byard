# Expressions and data

```byld
View Main() {
    var scores = [
        { name: "Ada", points: 31 },
        { name: "Grace", points: 44 },
        { name: "Linus", points: 12 }
    ]

    let ranked = scores.sortBy(s => 0 - s.points)
    let total = scores.reduce(0, (sum, s) => sum + s.points)
    let leader = ranked[0]

    Column #[p: 24, gap: 8] {
        Text("{leader.name} leads with {leader.points} of {total}") #[size: 18]
        for i, s in ranked {
            Text("{i + 1}. {s.name}  {s.points}")
        }
        Button("Give Linus 10") => {
            scores = scores.map(s => s.name == "Linus" ? { ..s, points: s.points + 10 } : s)
        }
    }
}
```

This chapter is about the values a view works with, and how to compute with
them. Everything here is an *expression*: it produces a value, and it can sit
anywhere a value is wanted, in a text, an attribute or a `let`.

## Literals

| Kind | Examples |
|------|----------|
| `Int` | `42`, `-3`, `0x3B82F6` |
| `Float` | `0.5`, `-12.0` |
| `Str` | `"hello"`, `"{count} taps"` |
| `Bool` | `true`, `false` |
| Angle | `90deg`, `-0.5deg`, `1.5rad` |
| Duration | `200ms`, `1.4s`, `5min` |
| List | `[1, 2, 3]`, `[]` |
| Record | `{ name: "Ada", score: 3 }` |
| Pair, quad | `(8, 16)`, `(top: 4, horizontal: 8)` |

A colour is written `0xRRGGBB`, which is opaque, or `0xAARRGGBB`, which carries an
alpha, so `0x80FF0000` is half-transparent red. In edition 2026 a colour is an `Int`.
From 2027 it is a [`Color`](language-reference.md#colours-durations-and-angles), and a
number written where one is wanted is one. Angles and durations are written with their
unit and mean something only where an angle or a duration is wanted, as in
`rotate: 90deg` and `anim.linear(200ms)`.

## Operators

From the loosest to the tightest:

| Operators | Meaning |
|-----------|---------|
| `=` `+=` `-=` | Assignment, in actions only |
| `with` | Animation, see [motion](motion.md) |
| `\|\|` | Or |
| `? :` | Choose one of two values |
| `&&` | And |
| `==` `!=` `<` `<=` `>` `>=` | Comparison |
| `??` | The left value, or the right one if the left has none |
| `+` `-` | Add, subtract |
| `*` `/` `%` | Multiply, divide, remainder |
| `!` `-` | Not, negate |
| `++` `--` | Add or subtract one, in actions only |
| `.` `[ ]` `( )` | Field, index, call |

In edition 2026, `? :` binds tighter than `||`, unlike C and JavaScript, so
`a || b ? x : y` is `a || (b ? x : y)`. That is almost never what was meant, so the
checker warns about it. Write the parentheses you mean, `(a || b) ? x : y`:

```byld,fails,edition2026
View Main() {
    var a = false
    var b = true
    Text(a || b ? "on" : "off")
}
```

```diagnostic
warning[MixedTernaryPrecedence]: `?:` binds tighter than `||`
```

In edition 2027 the two swap, as in C: `a || b ? x : y` is `(a || b) ? x : y`, and
there is no warning. `byard fix` writes the parentheses that keep an older program's
meaning.

`&&` and `||` stop as soon as the answer is known, so the right side may safely
depend on the left: `xs.len > 0 && xs[0] > 5`.

Arithmetic on two `Int`s gives an `Int`, so `7 / 2` is `3`. Make one side a
`Float` for a fraction: `7 / 2.0` is `3.5`. Dividing by zero gives `0` and does
not stop the app, and `byard dev` reports it as a
[fault](language-reference.md#faults).

`%` is the remainder, and is good for wrapping a counter or striping a list:
`7 % 3` is `1`, `7.5 % 2` is `1.5`, and `n % 2 == 0` is true for even `n`. The
result takes the sign of the left side, so `-7 % 3` is `-1`; for a result that is
never negative write `(n % 7 + 7) % 7`. A remainder by zero is `0`, as a division
by zero is. Spaces are optional: `10%3` is `1`. (A number followed by `%` and a
`:` is a keyframe step instead, see [motion](motion.md).)

`+` also joins text and appends lists. A number next to text becomes its digits:

```byld,fragment
Text("n = " + 5)
Text("{[1, 2] + [3]}")
```

## Text and interpolation

Anything between braces in a string is an expression, and the text follows it:

```byld,fragment
var count = 3
var price = 4.5
Text("{count} items at {price:.2} each, {count * price:.1} in all")
Text("{count == 1 ? "item" : "items"}")
Text("a literal \{brace\} and a \"quote\"")
```

- `{x:.2}` shows a number with exactly two decimals. Up to nine are allowed.
- `{x:,}` puts a comma between every three digits of the whole part, and
  `{x:,.2}` does that and fixes the decimals: `193440.7` is `193,440.70` and
  `-1234` is `-1,234`. There is no locale, so the comma is always `,` and the
  point always `.`.
- A string inside the braces needs no escaping: `{n == 1 ? "item" : "items"}`.
- `\{` and `\}` are literal braces, `\"` a quote, `\n` a new line, `\t` a tab.

## Lists

```byld
View Main() {
    var xs = [3, 1, 2]

    Column #[p: 24, gap: 6] {
        Text("{xs.len} items, first is {xs[0]}")
        Text("sorted {xs.sort()[0]}, largest {xs.max()}, smallest {xs.min()}")
        Text("total {xs.reduce(0, (acc, x) => acc + x)}")
        Text("position of 2: {xs.indexOf(2)}, has 9: {xs.contains(9)}")
        Button("add a 9") => xs = xs.push(9)
        Button("drop the first") => xs = xs.removeAt(0)
    }
}
```

`xs.len` is how many there are, and `xs[i]` the one at position `i`, from zero.

Every list method returns a *new* value and changes nothing in place. To change
a list you write the result back: `xs = xs.push(9)`. This is what lets the screen
follow, because the write is what the engine sees.

| Method | Result |
|--------|--------|
| `push(x)` | The list with `x` added at the end |
| `removeAt(i)` | The list without the item at `i` |
| `reverse()` | The list backwards |
| `join(sep)` | One text: each item as `"{x}"` shows it, with `sep` between |
| `contains(x)` | `true` if `x` is in it |
| `indexOf(x)` | Its position, or `-1` |
| `slice(from, to)` | The items from `from` up to, not including, `to` |
| `map(f)` | The list of `f(item)` |
| `filter(f)` | The items for which `f(item)` is `true` |
| `find(f)` | The first item for which `f` is `true` |
| `sort()` | Smallest first |
| `sortBy(f)` | Ordered by `f(item)`, smallest first, ties kept in place |
| `reduce(start, f)` | Folds the list: `f(acc, item)` over each, from `start` |
| `min()`, `max()` | The smallest or largest |

`min()` and `max()` of an empty list, and `find` with no match, read as nothing.
Give them a default with `??`, below. `slice` never fails: a range past the end is
cut short. It works on text too, and a mistyped method name is an error with the
closest real one suggested:

```byld,fails
View Main() {
    var xs = [1, 2]
    Text("{xs.pusj(3).len}")
}
```

```diagnostic
error[UnknownMethod]: `List<Int>` has no method `pusj` (did you mean `push`?)
```

To show a list on screen, use `for`, as [layout](layout.md) does.

## Maps and sets

```byld
View Main() {
    var stock: Map<Str, Int> = ["A-100": 3, "B-200": 0]
    var tags: Set<Str> = Set(["new", "sale"])

    Column #[p: 24, gap: 6] {
        Text("A-100: {stock["A-100"] ?? 0}, {stock.len} items")
        Text("on sale: {tags.contains("sale")}")
        for sku, qty in stock {
            Text("{sku}: {qty}")
        }
        Button("Restock C-300") => stock["C-300"] = 12
        Button("Tag clearance") => tags = tags.add("clearance")
    }
}
```

A `Map<K, V>` holds each key once, with its value. It is written `["key": value, …]`, and
`[:]` with its type written for an empty one. `stock["A-100"]` is the value, or nothing when
the key is not there, so give it a default with `??`. `stock["C-300"] = 12` adds a key or
changes it.

A `Set<T>` holds each item once. It is made with `Set([…])`, and `Set()` has nothing in it.
`contains(x)` asks if an item is there.

| Method | Result |
|--------|--------|
| `m.set(k, v)` | The map with `k` set to `v` |
| `m.remove(k)` | The map without `k` |
| `m.keys()`, `m.values()` | Its keys or its values, as a list |
| `s.add(x)`, `s.remove(x)` | The set with or without `x` |
| `s.union(t)`, `s.intersection(t)`, `s.difference(t)` | What both hold, what each holds, what `s` holds and `t` does not |

Both keep the order things were added in, so a `for` over one goes the same way every time.
Like a list's, their methods return a new value. A lookup takes the same time however many
keys there are. The [reference](language-reference.md#maps-and-sets) has the rest.

## Records

A record is a set of named values. It is what JSON becomes, and what you use for
anything with more than one field:

```byld
View Main() {
    var user = { name: "Ada", score: 0 }

    Column #[p: 24, gap: 8] {
        Text("{user.name}: {user.score}")
        Button("score +10") => user = { ..user, score: user.score + 10 }
    }
}
```

Read a field with a dot. To change one, build a new record: `{ ..user, score: 10 }`
copies every field of `user`, then sets `score`. As with lists, nothing changes in
place, and you write the new record back.

### `??`: a value or a default

A field the record does not have reads as nothing, and so does a missing item in
a reply from a server. `a ?? b` is `a`, or `b` when `a` is nothing:

```byld,fragment
var user = { name: "Ada" }
Text(user.email ?? "no email yet")
```

The right side is only worked out when it is needed. A default of the wrong kind
is a type error.

### Record types

A record is only as safe as its field names. Declare its shape, and a misspelt
field becomes an error instead of an empty gap on screen:

```byld
type Place = { name: Str, country: Str?, latitude: Float }

View Main() {
    var places: List<Place> = [
        { name: "Oslo", country: "NO", latitude: 59.9 },
        { name: "Mid-ocean", latitude: 0.0 }
    ]

    Column #[p: 24, gap: 6] {
        for place in places {
            Text("{place.name}, {place.country ?? "at sea"}, {place.latitude:.1}°")
        }
    }
}
```

`type Name = { field: Type, … }` goes outside any view. A `?` after a type, as in
`Str?`, says the field may be left out. Once a `var`, a loop variable, a
parameter or an indexed item has a declared type, its fields are checked:

```byld,fails
type Place = { name: Str, country: Str? }

View Main() {
    var places: List<Place> = []
    for hit in places {
        Text(hit.nmae)
    }
}
```

```diagnostic
error[UnknownField]: a `Place` has no field `nmae` (did you mean `name`?)
```

Types belong to the whole program, whichever file declares them, and two with
one name are an error. A reply from a server is compared with the declared type
when it is written into a `var`, and the first difference is reported, such as
"item 3 has no `country`". See [data and I/O](data-and-io.md).

## Values that may be missing

```byld
type User = { name: Str }

View Main() {
    var user: User? = none

    Column #[p: 24, gap: 8] {
        Text(user?.name ?? "Signed out")
        when let u = user {
            Button("Sign out {u.name}") => user = none
        } else {
            Button("Sign in") => user = { name: "Ada" }
        }
    }
}
```

A `?` after a type says the value may be nothing: `var user: User? = none`. Before it is used,
something has to answer for the nothing, and the checker says so when nothing does:

- `a ?? b` gives a default.
- `a?.b` reads a field, and is nothing when `a` is.
- `when let u = user { … } else { … }` draws the first block with `u` holding the value, and the
  `else` block when there is none. In an action, `if let` does the same.
- `when user != none { … }` tests it.

Writing `none` is not a read, so `user = none` needs no answer. `xs.get(i)` is the item at
`i`, or nothing past the end, where `xs[i]` is the item itself. The
[reference](language-reference.md#optional-values) says what each edition checks.

## Constants

A `let` at the top of a file, outside any view, is a *constant*: a value with a name,
shared by every view of the project. It is worked out once, when the program loads, and
reading it costs nothing more than reading the value.

```byld
let gap = 8
let pad = gap * 2
let title: Str = "Settings"

View Main() {
    Column #[gap: gap, p: pad] {
        Text(title)
        Text("{gap} between, {pad} around")
    }
}
```

A constant's type is inferred like a `let`'s, or written after the name. Its value may use
other constants and call the project's functions, in any order and from any file, and nothing
else: no `var`, no parameter, no clock. Two constants that need each other are an error that
shows the circle:

```byld,fails
let gap = pad
let pad = gap

View Main() {
    Text("x")
}
```

```diagnostic
error[ConstantCycle]: constants and `let`s cannot read each other in a circle: gap → pad → gap
```

A function may read a constant too, `private` or not (`fn bump(x: Int) -> Int => x + gap`), as it may call
another function.

A `var`, a parameter or a `let` inside a view that has the same name hides the constant in that
view. A [package](packages.md) shares its constants with the apps that use it as `k.gap`.

## Enums

An enum is a closed set of named cases:

```byld
enum Size { small, medium, large }

View Main() {
    var size = Size.medium

    Column #[gap: 8, p: 24] {
        Text("size: {size}")
        Text(size == Size.large ? "big" : "not big")
        Button("Grow") => size = Size.large
    }
}
```

A case is written `Size.large`. It can be compared with `==` and `!=`, chosen with `? :`, kept in a
`var` and passed to a view. In a string it is its name, and that is also what a controller or JSON
sees: an enum is text at run time.

What an enum buys over a string is that a mistake is an error where it is written, with the
closest case, instead of a value that is never equal to anything:

```byld,fails
enum Variant { filled, tonal, outlined }

View Main() {
    Text("{Variant.tonl}")
}
```

```diagnostic
error[UnknownEnumCase]: enum `Variant` has no case `tonl` (did you mean `tonal`?)
```

A case is a different type from text. Comparing one with a string, or passing a string where
the parameter is an enum, is a type error, and so is comparing two different enums. Cases are
separated by commas or by line breaks. [Views and parameters](views-and-parameters.md#enum-parameters)
shows an enum as a parameter, with the short form `variant: .tonal`.

### `match`

```byld
enum Load { idle, loading, failed }

View Main() {
    var state = Load.idle

    Column #[p: 24, gap: 8] {
        match state {
            .idle    => { Button("Load") => state = Load.loading }
            .loading => Text("Loading")
            .failed  => Text("Could not load")
        }
        Text(match state { .failed => "try again", else => "" })
    }
}
```

`match` does one thing for each case. Among the elements of a view it draws the arm that
holds, in an action it runs it, and anywhere a value goes it gives one. A pattern is a case
(`.idle`), a literal (`true`, `3`, `"a"`) or `else`.

Every case has to be covered, or there has to be an `else`. A `match` that leaves a case out
is an error that names it, so adding a case to an enum shows every place that has to handle
it:

```byld,fails
enum Load { idle, loading, failed }

View Main() {
    var state = Load.idle
    Text(match state { .idle => "idle", .loading => "loading" })
}
```

```diagnostic
error[NonExhaustive]
```

### Cases that carry values

A case may carry values, named and typed as a record's fields are:

```byld
enum Load { idle, failed(message: Str), ready(count: Int) }

View Main() {
    var state = Load.failed(message: "offline")

    Text(match state {
        .idle => "Nothing yet"
        .failed(message) => "Failed: {message}"
        .ready(count) => "{count} items"
    })
}
```

The case is built with its fields by name, `Load.failed(message: "offline")`, and its values
are read only through `match`, which binds them in the order they were declared.

## Lambdas

A lambda is a small function you pass to a list method:

```byld,fragment
var xs = [1, 2, 3]
let doubled = xs.map(x => x * 2)
let sum = xs.reduce(0, (acc, x) => acc + x)
let big = xs.filter(|x| x > 1)
Text("{doubled} {sum} {big}")
```

`x => …` is one parameter, `(a, b) => …` several, and `|x| …` is another way to
write the same thing. A lambda given to `map`, `filter` and the other list methods
must be *pure*. It can compute and return, and it cannot assign or run an action,
because it may be run again whenever its inputs change:

```byld,fails
View Main() {
    var xs = [1, 2]
    let bad = xs.map(x => { xs = [] })
    Text("x")
}
```

```diagnostic
error[EffectInPureLambda]: a `map`/`filter` lambda must be a pure expression
```

A lambda can sit inside another and read the outer one's item, and it can call a
`fn` with its own item; the call runs for every item:

```byld,fragment
var products = [{ category: "a", qty: 3 }, { category: "b", qty: 40 }]
fn isLow(qty: Int) -> Bool => qty < 10
let perCategory = ["a", "b"].map(c => products.filter(p => p.category == c).len)
let low = products.filter(p => isLow(p.qty))
Text("{perCategory} {low.len}")
```

A lambda with a block body is an *action*, and may assign. See [state](state.md)
and [events and actions](events-and-actions.md).

## Text methods

Text has `len`, `slice`, the methods below, and two helpers for the two jobs that
come up most.

| Method | Result |
|--------|--------|
| `trim()` | The text without white space at either end |
| `toLower()`, `toUpper()` | The text in lower or upper case |
| `contains(t)` | `true` if `t` is somewhere in it |
| `startsWith(t)`, `endsWith(t)` | `true` if it begins or ends with `t` |
| `replace(a, b)` | Every `a` replaced by `b` |
| `split(sep)` | The pieces between each `sep`, as a list |
| `indexOf(t)` | Where `t` first appears, counted in characters, or `-1` |
| `toInt()` | The whole number it spells, or nothing |
| `toFloat()` | The decimal number it spells, or nothing |

```byld,fragment
var query = "  Ada "
let wanted = query.trim().toLower()
Text("{["Ada Lovelace", "Alan Turing"].filter(|n| n.toLower().contains(wanted)).join(", ")}")
Text("{"a,,b".split(",").len} {"héllo".indexOf("l")} {"Straße".toUpper()}")
```

The first shows `Ada Lovelace`; the second `3 2 STRASSE`. Case follows Unicode, in
no locale, so the result can be longer than the text it came from. They compare
characters exactly: there is no case folding, which is why the search above
lowers both sides. `contains("")`, `startsWith("")` and `endsWith("")` are
`true`. `split` keeps empty pieces (`"a,,b"` is three), and `split("")` gives one
piece per character; `replace("", x)` changes nothing. `indexOf` counts characters,
as `len` and `slice` do, so `s.slice(s.indexOf(t))` begins at `t`.

## Numbers

A `TextField` holds text. `toInt()` and `toFloat()` read it as a number, and give
*nothing* when it is not one, so `??` is how a default is written:

```byld,fragment
var qty = " 12 "
var price = "4.5"
let n = qty.toInt() ?? 0
let unit = price.toFloat() ?? 0.0
Text("{n} x {unit:,.2} = {n.max(0).toFloat() * unit:,.2}")
```

That shows `12 x 4.50 = 54.00`. `toInt` takes white space around the number, one
`+` or `-`, and ASCII digits: `"12"`, `" -3 "` and `"+4"` are numbers, and
`"1_000"`, `"0x10"`, `"1.5"`, `"1,000"` and `""` are nothing. A whole number
too big for an `Int` is nothing as well, never a wrapped one. `toFloat` also
takes a fraction (`".5"`, `"5."`) and an exponent (`"1e3"`), and a whole number
reads as a `Float` (`"3"` is `3.0`); `"inf"`, `"nan"` and `"1,5"` are nothing,
since the decimal mark is a point. Nothing is not an error: it draws as empty
text, and arithmetic with it is nothing again, so give it a default before you
use it.

| Method | On | Result |
|--------|----|--------|
| `round()`, `floor()`, `ceil()` | `Float` | An `Int`; nothing for `NaN` or a value too large |
| `toFloat()` | `Int` | The `Float` |
| `abs()` | `Int`, `Float` | The same kind |
| `min(other)`, `max(other)` | `Int`, `Float` | The smaller or larger; `Float` if either is |
| `sin()`, `cos()`, `sqrt()` | `Int`, `Float` | A `Float`; the angle is in radians, so `(90deg).sin()` is 1 |
| `atan2(x)` | `Int`, `Float` | The angle of the point (x, y) in radians, `y.atan2(x)` |

`round` takes a half away from zero: `(2.5).round()` is `3` and `(-2.5).round()` is
`-3`. `floor` goes down (`(-2.5).floor()` is `-3`) and `ceil` up. `n.max(0)` keeps a
quantity from going below zero without a `fn`, and `n.max(0).min(10)` clamps it.
`min` and `max` with no argument are still the ones of a list. To keep money
exact, count it in whole cents as an `Int`; to show two decimals, use `{x:.2}`.

`Int` arithmetic that goes past the largest or smallest `Int` is a
[fault](language-reference.md#faults). In edition 2027 the result stops at the
largest or smallest `Int`. In 2026 it wraps around, so a sum of big numbers can
come out negative.

```byld,fragment
let moment = "2026-10-16T14:00"
Text("{moment.formatDate("dddd D MMMM YYYY, HH:mm")}")
Text("/search?q={"Tom & Jerry".urlEncoded()}")
```

The first shows `Friday 16 October 2026, 14:00`. `formatDate` takes an ISO date or
date-time and these tokens: `YYYY`, `MMMM`, `MMM`, `MM`, `M`, `DD`, `D`, `dddd`,
`ddd`, `HH`, `H`, `mm`, `ss`. Anything else is kept as written. Names are in English.
The seconds are read when the text has them, and a trailing `Z` or offset is accepted
and not applied: the hours shown are the hours written, so `now()` and `nowUtc()`
both format as they stand. Text that is not a date reads as nothing, so
`?? "unknown"` gives it a default.

`urlEncoded()` makes text safe inside a URL. Letters, digits and `- . _ ~` stay,
and everything else, a space included, becomes `%XX`. The second line above is
`/search?q=Tom%20%26%20Jerry`, where a bare `&` would have ended the query early.
