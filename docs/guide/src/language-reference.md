# Language reference

The chapters before this one teach byld. This one states it: every form the language has,
what it means, and what happens at its edges. Read it when the guide leaves a question open,
such as what `-7 % 3` is, or which of two operators binds tighter.

This page is the specification of byld. Where it and the language disagree, one of them has
a bug, and the conformance suite says which: a rule here is the rule, and a program that does
otherwise is told in a case. A rule not written here is not a rule, and a case with nothing on
this page to be the case of is to be given a rule or deleted.

Three things keep this page true.

- Every `byld` sample here is checked by `cargo test`, as every sample in the guide is.
- The rules are also written as small programs in the *conformance suite*,
  `crates/byard-cli/tests/conformance/`, each with the text it must draw or the error it must
  report. A rule on this page that the suite has a case for names the file.
- Where the language does not yet do what it should, this page says so in a **Not yet**
  note. Each note is a case in the suite marked `gap`, which fails the day the gap is
  closed, so the notes cannot go stale. The order they will be closed in is in
  [`docs/language/roadmap.md`](https://github.com/Briany4717/byard/blob/main/docs/language/roadmap.md).

## Source text

A byld file is UTF-8 text with the extension `.byd`. Lines end in a line feed, or a carriage
return and a line feed.

White space separates tokens and means nothing else. There is no statement separator: a
declaration, an element or a statement ends where the next one begins, so several may share a
line, and a line break is never required.

```byld,fragment
var n = 1 let m = n + 2 Text("{m}")
```

A comment starts at `//` and runs to the end of the line.

`/* … */` is a comment too, and nests, so a block of code can be commented out whatever
comments it holds. One that is never closed is `UnterminatedComment`. A byte order mark at the
start of a file is skipped.

A *doc comment* is the run of `///` lines right above a declaration, a view, a function, a
`type`, an `enum`, a `context`, a `store` or a constant, with no blank line between it and the
declaration. Each line loses its `///` and one space, and what is left is Markdown. The
language server shows it when the declaration's name is hovered, under its signature, and
[`byard doc`](cli-reference.md#byard-doc) writes it into the page of the package. A `///`
anywhere else is an ordinary comment, and so is a line of `////…`. To the program, a doc
comment is a comment: it changes nothing about what the program does.

```byld
/// A card with a title.
///
/// `label` is drawn in the card's own colour.
View Card(label: Str) {
    Text(label)
}

View Main() {
    Card("Oslo")
}
```

## Words

A name is a letter of the English alphabet or `_`, followed by any number of those and
digits: `count`, `_a1`, `on_tap`. Names are case sensitive. A letter outside the English
alphabet is an `UnexpectedChar` error.

Fifteen words are *keywords* and cannot be names:

```text
View  var  let  fn  inject  as  for  in  when  else  style  untrack  with  merge  use
```

A keyword where a name is wanted is `KeywordAsName`.

Other words mean something only in one place, and are ordinary names everywhere else:
`type`, `enum`, `context`, `private`, `provide`, `bind`, `key`, `on`, `mount`, `unmount`,
`change`, `measure`, `every`, `after`, `route`, `tab`, `if`, `ok`, `err`, `each`, `done`
and `none`.

```byld,fragment
let on = 1
let key = 2
let type = 3
Text("{on} {key} {type}")
```

## Literals

| Kind | Written | Value |
|------|---------|-------|
| Whole number | `42`, `007`, `1_000`, `0xFF`, `0b101` | An `Int`. Decimal, hexadecimal or binary; `_` may separate digits. |
| Fraction | `0.5`, `12.25`, `1e3`, `1.5e-3` | A `Float`. Digits on both sides of the point: `.5` and `5.` are errors. With an exponent it is a `Float` even when it is whole. |
| Colour | `#3B82F6`, `#F00`, `#3B82F680` | The same `Int` as `0x3B82F6`: `#RGB` is `#RRGGBB` with each digit twice, and `#RRGGBBAA` has its alpha last, as CSS writes it. Any other run after a `#` is an error. From edition 2027 a `Color` where one is wanted. |
| Truth | `true`, `false` | A `Bool`. |
| Text | `"hello"` | A `Str`. |
| Angle | `90deg`, `1.5rad` | A `Float`, in radians. From edition 2027 an `Angle`. |
| Duration | `200ms`, `1.4s`, `5min` | An `Int`, in milliseconds: `1.4s` is `1400`. From edition 2027 a `Duration`. |
| Percentage | `50%` | Only as a step of `anim.keyframes`. |
| Nothing | `none` | A value of every `T?`. See [optional values](#optional-values). |

An `Int` is a 64-bit signed whole number, from -9223372036854775808 to
9223372036854775807. A literal larger than that is an error. A `Float` is a 64-bit IEEE 754
number.

A `-` before a number is part of the literal: `-3`, `-0.5`, `-90deg`.

```byld,fragment
Text("{0xFF} {1.4s} {5min} {180deg:.2}")
```

That draws `255 1400 300000 3.14`.

A number that runs into letters and makes no literal, `12abc` or `1_000x`, is one
`UnexpectedChar`, and not a number and a name.

### Text

Text is written between double quotes and may span lines; a line break inside the quotes is
part of the text.

| Escape | Is |
|--------|----|
| `\"` | A double quote |
| `\\` | A backslash |
| `\n` | A line break |
| `\t` | A tab |
| `\{`, `\}` | A brace |

Any other character after a backslash is kept with its backslash: `"a\qb"` is `a\qb`.

A text over lines is written between `"""` and `"""`. It drops the line break after the
opening quotes and the one before the closing ones, and the indentation of the closing quotes
from the front of every line, so it reads as it is laid out:

```byld,fragment
let notes = """
    Run it with
      byard dev
    """
Text(notes)
```

That text is `Run it with` and, on the next line, `  byard dev`. It escapes and interpolates as
a text between single quotes does. One that never closes is `UnterminatedString`.

An expression between braces is *interpolated*: it is evaluated and its text form takes its
place. A text inside the braces is written with plain quotes, and may interpolate in turn.
Text can nest three deep; a fourth level is `StringNestingTooDeep`.

```byld,fragment
var count = 2
Text("{count} {count == 1 ? "item" : "items"}")
Text("a-{"b-{"c"}"}")
```

Empty braces, `"{}"`, are an error. Write `\{\}` for the two characters.

A *format* after a `:` shapes a number:

| Format | Does | `1234567.891` |
|--------|------|---------------|
| `{x:.2}` | Exactly that many decimals, from 0 to 9 | `1234567.89` |
| `{x:,}` | A comma between every three digits of the whole part | `1,234,567.891` |
| `{x:,.2}` | Both | `1,234,567.89` |
| `{x:12}` | At least that wide, with spaces on the left of a number and on the right of a text | `   1234567.891` |
| `{x:<12}`, `{x:>12}`, `{x:^12}` | Padded on the right, on the left, or both | |
| `{x:012}` | A number filled with zeros after its sign | `00001234567.891` |
| `{x:*>14}`, `{x:-<14}`, `{x:.^14}` | Padded with that character instead of a space | `***1234567.891` |
| `{x:.1%}` | The number times a hundred, and a `%` | `123456789.1%` |

A format is `[[fill]<>^][0][width][,][.decimals][%]`, in that order: any one character
written before the alignment fills the width, and without one it is a space. A width is up to 200, and a text
already wider is not cut. A colon that belongs to a `? :` is not a format: `{on ? 1 : 2}` is `1`,
and `{on ? 1 : 2:3}` is `1` padded to three. An `Int` takes a format too: `{7:.2}` is `7.00`.
The decimals and the grouping are for a number and are ignored on anything else; a width and an
alignment are for any text. Rounding is of the number as it is stored, so `{0.125:.2}` is `0.12` and
`{2.675:.2}` is `2.67`. There is no locale: the separator is always `,` and the point
always `.`.

What follows the expression inside the braces is `UnexpectedToken`: `"{1 2 3}"` is an error, a
`{ }` holds one expression. So is more than nine decimals.

## Types

| Type | Holds |
|------|-------|
| `Int` | A whole number. A colour is an `Int`, and `Color` is another name for it. From edition 2027 `Color`, `Duration` and `Angle` are types of their own: see [colours, durations and angles](#colours-durations-and-angles). |
| `Float` | A number with a fraction |
| `Str` | Text |
| `Bool` | `true` or `false` |
| `List<T>` | Any number of `T`, in order. `List` alone is a list of anything. |
| A record type | Named fields, declared with [`type`](#record-types) |
| An enum | One of a closed set of cases, declared with [`enum`](#enums) |
| `Fn(A, B)`, `Fn(A) -> R` | An action or a function, as a [parameter](#callbacks) |
| `Slot` | Elements a caller writes, as a [parameter](#slots) |
| `T?` | A `T`, or nothing |

`Text` is an element and not a type; writing it where a type goes is `TextUsedAsType`, and
the type meant is `Str`.

Every value is immutable. A list method returns a new list, a record is changed by building
another, and the only thing that changes is which value a `var` holds.

### What has to be written, and what is inferred

- A **view parameter** needs its type (`MissingAnnotation`). The one exception is the slot
  named `content`.
- A **function** needs the type of every parameter and of its result.
- A **`var`**, a **`let`** and a **constant** take the type of their first value: `0` is an
  `Int`, `4.5` a `Float`, `"hi"` a `Str`, `true` a `Bool`, `[1, 2]` a `List<Int>`. A type
  may be written after the name, and has to be when the value says nothing: an empty list,
  or a list of mixed things, is `CannotInfer`.
- A **lambda's parameters** may be typed, and otherwise take their types from where the
  lambda is used: the item of the list whose method it is given to, or what the `Fn(…)` it is
  written for says (a view's callback given by name, a `context`'s field, a parameter of a
  `fn`, a binding with that type). Before edition 2027 the `Fn(…)` only tells of a field its
  record does not have (`UnknownField`).

### What the checker checks

`byard check` checks that:

- every name, view, method, field of a declared record type, enum case, attribute and event
  exists, and suggests the nearest one that does;
- a method is called, with its parentheses: `xs.sum` is `MethodNotCalled`, and `xs.sum()` is
  the sum. A list, a text, a map and a set have one field, `len`, and no value of those, of a
  number or of a `Bool` has any other (`UnknownField`);
- the arguments of a view call are the right number, have the right names and the right
  types, and that a binding is given a `var`;
- the two sides of an operator can be combined (`"a" - 1`, `true + 1` and `1 < 2 < 3` are
  `TypeMismatch`), and that two values compared with `==` are of one type;
- a constant with a written type has a value of that type (`ConstantTypeMismatch`); a record
  literal there, alone or in a list or a map, is judged field by field as below;
- a shared `fn` and a constant read a record as a view does: a field it does not have is
  `UnknownField`. From edition 2027 everything else a view is told about what it reads there
  is told in them too (an optional field read without a default, a `match` on a field that
  leaves a case out); before, it is not;
- a call to a `fn`, a named action or a callback gives the number of arguments it declares
  (`ArityMismatch`) and each of the type it declares (`ArgumentTypeMismatch`, and
  `CallbackTypeMismatch` for a callback); an `Int` given for a `Float` is a `Float`. A `fn`'s
  body is of the type it says it returns, and a name that is not a function cannot be called;
- a list's item is found by an `Int` (`xs[0.5]` is `TypeMismatch`), `push` adds an item of the
  type the list holds, a lambda given to `map`, `filter`, `find` or `sortBy` takes one
  parameter and one given to `reduce` two, and what `filter` and `find` give back is a `Bool`
  (`PredicateNotBool`). The parameter of such a lambda is of the item's type when the list is
  of numbers, text, truth, records or, from edition 2027, colours, durations or angles;
- a record literal given where a declared record is wanted (a `var`'s first value or a later
  one, an item of a list, a `fn`'s argument or result, a view's or `provide`'s argument) writes
  only fields the record has (`UnknownField`), of the types it has (`TypeMismatch`), and all the
  fields it needs, the ones not marked `?` (`MissingRecordField`). Before edition 2027 a `fn`'s
  result is held only to writing no field its record does not have;
- `for` goes over a list, a set or a map;
- every type written is one: built in (`Int`, `Float`, `Str`, `Bool`, `Color`, `List<T>`,
  `Map<K, V>`, `Set<T>`, `Fn(…)`, `Slot`, and the `Screen` and `Window` the language provides)
  or declared by the program as a `type`, an `enum` or a `context`, or another package's as
  `package.Name`. Any other name, `Qux` or `Dict<Str, Int>`, is `UnknownType` and suggests the
  nearest;
- the first value of a `var` or `let` has the type written for it, each item of a list on its
  own (`var n: Int = "a"` and `var xs: List<Int> = [1, "a"]` are `TypeMismatch`). From edition
  2027 the same holds for a declared record, an enum, a record literal shape and a parameter's,
  `context`'s or `store`'s default (`let x: P = 3` and `s = "b"` on an enum are `TypeMismatch`);
- what is written to a `var` is a value it can hold: `n = e` a value of its type, `n += e` and
  `n -= e` a number added to a number that keeps its type (`n += 0.5` on an `Int` is not), and
  `n++` and `n--` a number;
- an optional parameter is read only where nothing has been ruled out (`NoneNotHandled`);
- a default given with `??` is of the type it stands in for.

An `Int` may be given where a `Float` is wanted, and is converted: `var w: Float = 3` holds
`3.0`, so `w / 2` is `1.5`. That is so wherever a `Float` is declared: a `var`, a `let` or a
constant, a field of a record, a `store` or a `context`, an item of a `List<Float>`, a value
of a `Map`, what an enum's case carries, a parameter and what a callback is given. Arithmetic
whose result is a `Float` is done with decimals, whatever was written into the values. The
arithmetic of two `Int`s is theirs: `var w: Float = 7 / 2` holds `3.0`. Nothing else converts.

## Values as text

What a value looks like in a text, `"{x}"`, and joined to one with `+`:

| Value | Text |
|-------|------|
| `Int` | Its digits: `-3`, `16711680` |
| `Float` | The shortest digits that give the same number back: `0.1`, `0.30000000000000004`. A whole one has no point: `3.0` is `3`. |
| `Bool` | `true` or `false` |
| `Str` | Itself |
| An enum case | Its name: `medium` |
| A list | From edition 2027, its items as written, `[1, 2, 3]`, a text in it bare: `[a, b]`. Before, nothing. |
| A record | From edition 2027, its fields, `{ name: Ada, score: 3 }`. Before, nothing. |
| Nothing | Nothing at all: an empty text |

A list is also shown with `join`. See [lists](#lists).

From edition 2027 a `Color` is shown as `#RRGGBB` (`#RRGGBBAA` with an alpha), a `Duration`
as its milliseconds, `200ms`, and an `Angle` in degrees, `90deg`. Before, each is the number it
is.

## Expressions

### Operators

From the loosest to the tightest. Operators on one row bind equally and group from the left,
except where noted.

| Level | Operators | Notes |
|-------|-----------|-------|
| 1 | `=` `+=` `-=` | Assignment. Groups from the right. In an [action](#actions) only. |
| 2 | `with` | Animation of an attribute's value |
| 3 | `\|\|` | Or. (In edition 2027 levels 3 and 4 swap: `? :` is looser than `\|\|`.) |
| 4 | `? :` | Choice. Groups from the right. |
| 5 | `&&` | And |
| 6 | `==` `!=` `<` `<=` `>` `>=` | Comparison. Does not chain: `1 < 2 < 3` is an error. |
| 7 | `??` `merge` | A value or its default; one style over another. Group from the right. |
| 8 | `+` `-` | |
| 9 | `*` `/` `%` | |
| 10 | `!` `-` | Not, negation. Before their operand. |
| 11 | `++` `--` | After their operand. In an action only. |
| 12 | `( )` | A call |
| 13 | `.` `[ ]` | A field or a method; an item |

So `1 + 2 * 3` is `7`, `-a * 3` is `(-a) * 3`, `!a && b` is `(!a) && b`, `a ?? 0 + 1` is
`a ?? (0 + 1)`, and `a ?? 0 == 0` is `(a ?? 0) == 0`. Parentheses group as they do anywhere.

In edition 2026 `? :` binds tighter than `||`: `a || b ? x : y` is `a || (b ? x : y)`, which
is not what C or JavaScript make of it, and the checker warns (`MixedTernaryPrecedence`). In
edition 2027 `? :` is looser than `||`, as it is there: `a || b ? x : y` is
`(a || b) ? x : y`. `byard fix` writes the parentheses that keep an old program meaning what
it meant.

### Numbers

`+`, `-`, `*`, `/` and `%` take two numbers. Two `Int`s give an `Int`; if either side is a
`Float` the result is a `Float`.

- **Division of two `Int`s drops the fraction**, towards zero: `7 / 2` is `3` and `-7 / 2`
  is `-3`.
- **`%` is the remainder**, with the sign of the left side: `7 % 3` is `1`, `-7 % 3` is
  `-1`, `7 % -3` is `1`. On `Float`s too: `7.5 % 2` is `1.5`.
- **No arithmetic gives a negative zero**: `-x` of a `0.0`, or `0.0 * -3`, is `0`.
- **Division and remainder by zero are `0`**, of an `Int` and of a `Float`, and the program
  goes on. A zero written as the divisor, `n / 0`, is the warning `DivisionByZero`.
- **An `Int` that overflows wraps around** in edition 2026: one more than the largest `Int`
  is the smallest. In edition 2027 it **stops at the largest or the smallest** instead,
  in `+`, `-`, `*`, `/`, `-x`, `abs()`, `+=`, `-=`, `++` and `--`. Neither stops the program.

```byld,fragment
let none = 0
Text("{7 / 2} {-7 / 2} {7 / 2.0} {-7 % 3} {1 / none}")
```

That draws `3 -3 3.5 -1 0`.

`<`, `<=`, `>` and `>=` compare two numbers, an `Int` with a `Float` included: `1 == 1.0` is
`true`.

A zero divisor that is only known when the program runs, and an overflow, are
[faults](#faults).

| Method | On | Result |
|--------|----|--------|
| `abs()` | both | The number without its sign |
| `min(n)`, `max(n)` | both | The smaller, the larger |
| `toFloat()` | `Int` | The same number as a `Float` |
| `round()`, `floor()`, `ceil()` | `Float` | An `Int`. `round` takes a half away from zero: `2.5` is `3`, `-2.5` is `-3`. |
| `sin()`, `cos()`, `sqrt()` | both | A `Float`. The angle is in radians. |
| `atan2(x)` | both | The angle of the point `(x, this)`, a `Float` |
| `alpha(a)` | `Int` | The colour with its opacity set to `a`, from 0 to 1 |

A method of a literal needs parentheses when the literal is negative: `(-3).abs()`. A method
a number does not have is `UnknownMethod`.

### Text

`+` joins two texts, and a text with a number or a `Bool`: `"n = " + 5` is `n = 5`. No other
operator takes a text and a number. `==` and `!=` compare two texts exactly, and `<` and its
kin order them by character code, so `"B" < "a"` and `"10" < "9"` are `true`.

`len` is a field: the number of characters. In edition 2026 a character is a Unicode code
point; from edition 2027 it is what a reader sees as one (a grapheme cluster), so a family
emoji has a `len` of 1, and `slice`, `indexOf` and `split("")` count and cut the same way.
`s[i]` is the character at `i`, or nothing past the end.

| Method | Result |
|--------|--------|
| `slice(from, to)` | The characters from `from` up to, not including, `to`. `to` may be left out. A range past the end is cut short, and an empty or backward range is empty. |
| `trim()` | Without white space at either end |
| `toLower()`, `toUpper()` | In another case, by Unicode with no locale: `"Straße".toUpper()` is `STRASSE` |
| `contains(t)`, `startsWith(t)`, `endsWith(t)` | A `Bool`. `true` for an empty `t`. |
| `replace(a, b)` | Every `a` replaced by `b`. An empty `a` changes nothing. |
| `split(sep)` | The pieces between each `sep`, empty ones kept: `"a,,b".split(",")` is three. An empty `sep` gives one piece per character. |
| `indexOf(t)` | Where `t` first begins, in characters, or `-1` |
| `toInt()` | The whole number it spells, or nothing. White space around it is ignored and a sign is read; a fraction, or a number too large for an `Int`, is nothing. |
| `toFloat()` | The number it spells, or nothing. `NaN` and `inf` are nothing. |
| `urlEncoded()` | Safe to put in a URL's query |
| `formatDate(pattern)` | A date and time, read from ISO text, written by the pattern. See [the clock](data-and-io.md#the-clock). |

```byld,fragment
Text("{"héllo".len} {"héllo".slice(1, 3)} {"12".toInt() ?? 0} {"x".toInt() ?? 0}")
```

That draws `5 él 12 0`.

### Truth

`&&`, `||` and `!` take `Bool`s. `&&` and `||` stop as soon as the answer is known, so the
right side may depend on the left: `xs.len > 0 && xs[0] > 5`. `a ? b : c` evaluates `a`,
then only the arm it picks.

A number, a text, a list or a record where a `Bool` goes (`1 && true`, `!5`) is `TypeMismatch`.
So is the condition of `when`, `if` and `? :`, and so are the two arms of a `? :` of two types,
though an `Int` beside a `Float` is a `Float`.

### Faults

A **fault** is something a running program does that has no right answer. It never stops the
program, which carries on with the answer given here, and it is told to whoever is running it:

| Fault | The program goes on with |
|-------|--------------------------|
| `DivisionByZero`: `n / 0`, `n % 0` | `0` |
| `IntOverflow`: arithmetic on an `Int` past its range | the wrapped number in edition 2026, the largest or smallest from 2027 |
| `IndexOutOfRange`: `xs[i]` or `s[i]` past an end | nothing |
| `ReadOfNothing`: `x.name` where `x` is nothing | nothing |

Each place in the source is told once, with its line, until the program is reloaded. `byard
dev` prints it and counts it in the status line and the HUD, `byard shot` prints it, `byard
test` fails the step it happened in, and a shipped app prints it and hands it to
[`App::on_fault`](rust-app.md#on_fault).

Asking whether something is there is not a fault: `xs[i] ?? 0`, `xs[i]?.name`,
`xs[i] == none` and `if let x = xs[i] { … }` read past the end on purpose. Nor is what is
never run or shown: the right side of an `&&` that was already settled, a branch a `when` is
not taking, or what is computed before `on mount` has filled it in the same frame.

### Lists

`[1, 2, 3]` is a list; a comma may follow the last item. `xs.len` is how many there are.
`xs[i]` is the item at `i`, counted from zero. `+` joins two lists. Two lists are equal when
they have equal items in the same order.

**An index past either end is nothing**, and so is `min()` or `max()` of an empty list and a
`find` that matches nothing. Give them a default with `??`.

```byld,fragment
let xs = [3, 1, 2]
let none: List<Int> = []
Text("{xs[0]} {xs[9] ?? 0} {none.max() ?? 0} {(xs + [4]).len}")
```

That draws `3 0 0 4`.

`xs + ys` is the items of `xs` and then those of `ys`. From edition 2027 the two hold items
of one type (`TypeMismatch`): `Int`s beside `Float`s make a list of `Float`s, items that may be
`none` a list of items that may be, and a record written in a list literal on either side is
judged field by field against the records on the other.

Every method returns a new value and leaves the list as it was.

| Method | Result |
|--------|--------|
| `push(x)` | With `x` at the end |
| `removeAt(i)` | Without the item at `i`. Unchanged when there is none. |
| `reverse()` | Backwards |
| `slice(from, to)` | As for text |
| `contains(x)`, `indexOf(x)` | Whether `x` is in it; where, or `-1` |
| `join(sep)` | One text: each item's text form, with `sep` between. Empty for an empty list. |
| `map(f)` | `f(item)` for each |
| `filter(f)` | The items for which `f(item)` is `true` |
| `find(f)` | The first of those, or nothing |
| `get(i)` | The item at `i`, or nothing past either end: a `T?` |
| `sort()` | Smallest first, numbers or texts |
| `sortBy(f)` | Ordered by `f(item)`, smallest first. Items that tie stay in the order they had. |
| `reduce(start, f)` | `f(acc, item)` over each, from `start`. `start` for an empty list. |
| `min()`, `max()` | The smallest or largest, or nothing |
| `first()`, `last()` | The item at either end, or nothing: a `T?` |
| `any(f)`, `all(f)` | Whether `f(item)` is `true` for some, or for every, item (`all` of none is `true`) |
| `count(f)` | How many items `f(item)` is `true` for |
| `sum()` | The items added up, `0` for none. A list of anything but numbers is `TypeMismatch`. |
| `insertAt(i, x)` | With `x` put before the item at `i`; `i` may be the length, to put it last. Unchanged for a position the list does not have. |
| `updateAt(i, x)` | With `x` in the place of the item at `i`. Unchanged when there is none. |
| `take(n)`, `skip(n)` | The first `n` items, or all but them. All, or none, when `n` is past the end; none, or all, for an `n` under one. |
| `unique()` | Each item once, where it was first: items are the same as `==` says |
| `chunk(n)` | The items in lists of `n`, the last one shorter when they do not divide: a `List<List<T>>`. None for an `n` under one. |
| `enumerate()` | Each item with its place, `{ index, item }`, from `0` |
| `zip(ys)` | The items of both side by side, `{ first, second }`, as many as the shorter list has |
| `flatMap(f)` | The lists `f(item)` gives, one after another (an item `f` gives that is no list is put in as it is) |
| `groupBy(f)` | A `Map` of each key `f(item)` gives to the list of the items it gave it for, the keys in the order they were first given |

A function given to one of these must be *pure*: it computes and returns, and assigns
nothing (`EffectInPureLambda`).

An index written as a number that a list written beside it does not have, `xs[5]` where `xs`
is a `let` of one item, reads as nothing and is the warning `IndexOutOfRange`; it is not told
where something checks first (the right of `&&` and `??`, an arm of `? :`).

An index that is only known to be past the end when the program runs is a
[fault](#faults). Arithmetic on the nothing it gives joins text.

### Records

`{ name: "Ada", score: 3 }` is a record. `u.name` reads a field. `{ ..u, score: 10 }` is a
copy of `u` with `score` set; the fields written after the spread win.

```byld,fragment
var u = { name: "Ada", score: 3 }
let v = { ..u, score: 10 }
Text("{u.score} {v.score} {v.name}")
```

That draws `3 10 Ada`.

A record literal has the type its fields give it, and a field it does not have is
`UnknownField`, with the nearest one: `u.nmae` on `{ name: "Ada" }`. So has a record with a
[declared type](#record-types). A field read to the left of a `??` may be missing, which is
what the default is for: `u.email ?? "none"` is `none`, and so is `u.a.b.c ?? "none"` as soon
as one step is missing. Only a value that came from outside, such as a reply from a server,
has fields the checker cannot know, and reading one is as free as it ever was.

A field written twice in one literal is `DuplicateField`. The type of `{ ..u, k: v }` is that
of `u` with `k` set, and a `var` that began as one record holds records with those fields.

Two records are equal when they have the same fields, with equal values, whatever order the
fields were written in: `{ a: 1, b: 2 } == { b: 2, a: 1 }`.

`{}` alone is an empty action, not an empty record.

`u.score = 10` writes a field. It means `u = { ..u, score: 10 }`, and `u.a.b = 2` the same one
level down, so the other fields are kept and `u` has to be a `var` (`NotAssignable` for a `let`
or a loop variable). `+=`, `-=`, `++` and `--` work on a field too. A field the record does not
have, or a value it cannot hold, is `TypeMismatch`.

`xs[i] = v` writes an item, as `u.score = 10` writes a field: it means `xs = xs.updateAt(i,
v)`, and `todos[i].done = true` means `todos = todos.updateAt(i, { ..todos[i], done: true })`.
`xs` has to be a `var`, `v` a value the list holds, and a position the list does not have
changes nothing. `+=`, `-=`, `++` and `--` work on an item too.

### Maps and sets

```byld,fragment
var stock: Map<Str, Int> = ["A-100": 3, "B-200": 0]
var tags: Set<Str> = Set(["new", "sale"])

on mount => {
    stock = stock.set("C-300", 12)
    tags = tags.add("clearance")
}
Text("{stock["A-100"] ?? 0} {stock.len} {tags.contains("sale")}")
for sku, qty in stock { Text("{sku}: {qty}") }
```

A `Map<K, V>` holds each key once with its value, written `["ada": 36, "bo": 1]`, and `[:]` for
one with nothing in it, which needs its type written (`CannotInfer`). The keys are of one type
and so are the values; a pair that does not fit the type written is `TypeMismatch`, at the
pair. A key written twice keeps its place and the last value. `m[k]` is the value, or nothing
when the key is not there: a `V?`, which `??` defaults. `m.len` is how many there are,
`m.set(k, v)` is the map with `k` set (its place kept if it was there, last if not), and
`m.remove(k)` is the map without it, and `m.keys()` and `m.values()` are its keys and its
values as lists, in its order. A `Set<T>` is made by `Set(["a", "b"])`, with each item
once (`Set()` has none), and has `s.len`, `s.add(x)`, `s.remove(x)`, `s.contains(x)`,
`s.union(other)`, `s.intersection(other)` and `s.difference(other)`.

`m[k] = v` sets a key of a `var`, as `xs[i] = v` writes an item of a list: it means
`m = m.set(k, v)`, so a key the map does not have is added. Nothing that goes further than the
value is written that way, since the key may not be there: `m[k] += 1` and `m[k].qty = 2` are
`TypeMismatch`, and are written by taking the value first, `m[k] = (m[k] ?? 0) + 1` or
`if let item = m[k] { m[k] = { ..item, qty: 2 } }`. A set has no items to write, nor has a
text (`TypeMismatch`).

```byld,fragment
var stock: Map<Str, Int> = ["A-100": 3]
on mount => {
    stock["B-200"] = 5
}
Text("{stock["B-200"] ?? 0}")
```

Both keep the order things were added in, so `for sku, qty in stock { … }` and
`for tag in tags { … }` are the same every time; with one name over a map, it is the value.
Methods return a new value and leave the old one, as a list's do. Two maps are equal when they
have the same keys with equal values, and two sets when they have the same items, in any order.
To a controller a set is the list of its items and a map the list of its `{ key, value }`.

A lookup in a map or a set, `m[key]`, `has` and `contains`, takes the same time however many
keys it holds: the keys are hashed. (Keys are equal as `==` says, so `1` and `1.0` are one key;
a `Float` with a fraction is compared with the other such keys rather than hashed.) A map or a
set is shared when it is copied, so passing one on or reading it from a `var` costs nothing;
`set`, `add` and `remove` make a new one, at the cost of its size.

### Colours, durations and angles

From edition 2027 a colour, a length of time and an angle are not numbers. The literals read
the same, `0xFF0000`, `200ms` and `90deg`, and a number written for a `Color` is a colour, but
the arithmetic that never meant anything is an error (`TypeMismatch`):

```byld,fragment,edition2027
let brand: Color = 0x3B82F6
let wait: Duration = 300ms
let turn: Angle = 90deg
Text("{brand} {brand.alpha(0.5)} {wait * 2} {wait + 1s} {turn * 2}")
```

That draws `#3B82F6 #3B82F680 600ms 1300ms 180deg`. A `Duration` adds to and subtracts from a
`Duration` and is multiplied and divided by a number (`200ms * n`, `n * 200ms`, `200ms / 2`),
and a `Duration` divided by a `Duration` is a `Float`; it compares with a `Duration`. A
`Duration` is a whole number of milliseconds, so a scaled one is rounded to the nearest, half
away from zero (`300ms / 0.7` is `429ms`). An `Angle` has the same arithmetic. A `Color` has no arithmetic and is compared with `==` and `!=`, to a
`Color` or to its number. It has `alpha(a)`, the colour at that opacity, `mix(other, t)`, the
colour `t` of the way to `other` (`0` is itself, `1` is `other`), and `lighten(t)` and
`darken(t)`, `t` of the way to white or to black. The mix is in OKLab, the space a colour
animation runs through, so a mix is the colour the animation passes and half of the way to
white looks half as light; an opaque result is written as an opaque colour is. `300ms + 1` and `0xFF0000 + 200ms` are errors, and a `Duration`
does not go where an `Int` is wanted (`ArgumentTypeMismatch`). A `Color` does go where an
`Int` does, as a number written for one does. A duration still means milliseconds everywhere
that reads one (`every 1s`, `after 300ms`, `anim.easeInOut(300ms)`).

Before edition 2027, `Color` is another name for `Int`, whose methods these are too, and
`Duration` and `Angle` are not types (`UnknownType`).

### A value or a default: `??`

`a ?? b` is `a`, or `b` when `a` is nothing. `b` is evaluated only then. Zero, an empty text
and `false` are values, not nothing: `0 ?? 9` is `0`.

With a default, an optional is read as what it holds: `rates["eur"] ?? 1.0` of a
`Map<Str, Float>` is a `Float`, to be divided, compared or passed where one is wanted. It is
still optional when `b` is too. From edition 2027 a default of another type than what the
optional holds, `rates["eur"] ?? "none"`, is `TypeMismatch`.

### Functions as values

A lambda is written three ways, which mean the same:

```byld,fragment
let xs = [1, 2, 3]
let a = xs.map(x => x * 2)
let b = xs.map(|x| x * 2)
let c = xs.reduce(0, (acc, x) => acc + x)
Text("{a.len} {b.len} {c}")
```

`x => e` takes one parameter, `(a, b) => e` any number, each optionally typed, and
`|a, b| e` is the same. A lambda sees the names around it. One whose body is a block,
`() => { … }`, is an [action](#actions).

### Tuples

`(8, 16)` and `(top: 4, horizontal: 8)` are tuples, the values of attributes that take two
or four lengths. They are not a general type: a tuple has no fields to read.

## Declarations outside a view

A file is a list of items, in any order, except that every `use` comes before the first
view (`ImportAfterView`):

```text
file    := item*
item    := "private"? ( view | function | record | enum | context | constant ) | use
```

Every item is visible from every file of the project, with no import. Two of one kind with
one name are an error (`DuplicateViewName`, `DuplicateFunction`, `DuplicateRecordType`,
`DuplicateEnum`, `DuplicateConstant`). `private` keeps an item of a
[package](packages.md) to that package, and changes nothing in an app.

There is no `var` outside a view: a program has no global state.

### Constants

```byld
let gap = 8
let pad = gap * 2
let title: Str = "Settings"

View Main() {
    Text("{title}: {gap} and {pad}")
}
```

A `let` outside a view is evaluated once. It may read other constants and call shared
functions, in any order, and nothing else: no clock (`ImpureConstant`). Constants that read
each other in a circle are `ConstantCycle`. A name declared in a view hides a constant of
the same name there.

### Shared functions

```byld
fn clamp(n: Int, lo: Int, hi: Int) -> Int => n < lo ? lo : n > hi ? hi : n

View Main() {
    Text("{clamp(99, 0, 10)}")
}
```

```text
function := "fn" NAME ("<" NAME ("," NAME)* ">")? "(" (param ("," param)*)? ")" "->" type "=>" body
param    := NAME ":" type ("=" expr)?
body     := expr | "{" ("let" NAME "=" expr)* expr "}"
```

The body is one expression, or a block: some `let`s and then the expression that is the
result. A `let` is the name of what the lines after it read. A shared function is pure: it
reads its parameters, its own `let`s, what its `match`es bind, and constants, and calls other shared functions
(`ImpureFunction`; a misspelling of something in reach is `UnknownName`, with what was meant). A function is written into each place that calls it, so it cannot call
itself, directly or through another (`RecursiveFunction`).

```byld
fn area(w: Int, h: Int) -> Int => {
    let a = w * h
    a
}

fn sub(a: Int, b: Int) -> Int => a - b

fn first<T>(xs: List<T>) -> T => xs[0]

View Main() {
    Text("{area(2, 3)} {sub(b: 1, a: 4)} {first(["a", "b"])}")
}
```

A call may give arguments by name, as a view's call does: the positional ones come first and
fill the first parameters, and a named one is the parameter of that name. A name the function
does not have is `UnknownParam`, one given twice is `DuplicateParam`, and one left out is
`MissingParam`.

A parameter may have a default, a value of its type that a call which leaves it out gives it:

```byld
fn total(price: Int, qty: Int = 1, tax: Int = price / 10) -> Int => price * qty + tax

View Main() {
    Text("{total(100)} {total(100, 3)} {total(100, tax: 0)}")
}
```

A default is the function's own, not the caller's: it reads the parameters written before it,
constants, and other shared functions, and is worked out after the arguments the call gives.
One that reads a later parameter is `UnknownName`, one that reads anything else (the clock, a
view's state) is `ImpureFunction`, and one of another type is `TypeMismatch`. A `fn` in a view has defaults the same way, and
its default may read the view's state as its body may. A parameter with a default may come
before one without; the one without is then given by name.

A function may have type parameters, `<T>`, which stand for whatever type the call passes: the
first argument written for a `T` gives it its type, and any other argument for a `T` has to
agree (`ArgumentTypeMismatch`). The result has that type. Inside the function a `T` can be
stored, passed and compared with `==`, and that is all: `a + b` of two of them is
`TypeMismatch`. There are no bounds. A `T` is a type only inside its own function
(`UnknownType` anywhere else).

### Record types

```byld
type Place = { name: Str, country: Str?, latitude: Float }

View Main() {
    var places: List<Place> = [{ name: "Oslo", country: "NO", latitude: 59.9 }]
    for place in places {
        Text("{place.name}, {place.country ?? "at sea"}")
    }
}
```

```text
record := "type" NAME ("<" NAME ("," NAME)* ">")? "=" "{" (NAME ":" type "?"? ","?)* "}"
```

A `?` after a field's type says it may be left out. A `var`, a parameter, a loop variable or
an item with a declared type has its fields checked.

A type may take types, named between `<` and `>`, and use them in its fields:

```byld
type Item = { name: Str, qty: Int }
type Page<T> = { items: List<T>, total: Int }

View Main() {
    var page: Page<Item> = { items: [{ name: "bolts", qty: 40 }], total: 1 }
    for item in page.items {
        Text("{item.name}: {item.qty} of {page.total}")
    }
}
```

`Page<Item>` is the record `Page` with `Item` wherever its fields say `T`: its `items` is a
`List<Item>`, a literal written for it is checked against those fields, and a reply cast
`as Page<Item>` is compared with them when it arrives. A type may use itself in its fields
(`type Tree<T> = { value: T, kids: List<Tree<T>> }`). Every use gives a type for each of
its parameters: `Page` alone, `Page<Item, Int>`, and `Item<Int>` for a type that takes none
are each `TypeArgumentCount`. A `context` and a `store` take none.

### Enums

```byld
enum Size { small, medium, large }

View Main() {
    var size = Size.medium
    Text("{size} {size == Size.large}")
}
```

```text
enum  := "enum" NAME "{" case ","? (case ","?)* "}"
case  := NAME ( "(" NAME ":" type ("," NAME ":" type)* ")" )?
```

An enum has at least one case: `enum Size { }` is a syntax error.

A case is written `Size.large`. Cases are compared with `==` and `!=` and are not ordered.
A case is a different type from text and from the cases of another enum. In a text, to a
controller and in JSON it is its name. Where a view's parameter is declared with the enum,
a call may write the case alone, `.large`; anywhere else that is `EnumShorthand`, also
where a type is written beside it: `var size: Size = Size.large`, `[Size.small]`,
`name(Size.large)`.

`match` says what to do for each case (see [`match`](#match)).

A case may carry values, each named and typed as a record's fields are:

```byld
enum Load { idle, loading, failed(message: Str), ready(count: Int) }

View Main() {
    var state = Load.failed(message: "offline")
    Text(match state {
        .idle => "idle"
        .loading => "loading"
        .failed(message) => "failed: {message}"
        .ready(count) => "{count} items"
    })
}
```

It is built by writing its fields by name, `Load.failed(message: "offline")`: one of a
different type is `TypeMismatch`, one left out is `TypeMismatch` that names it, one the case does
not have is `UnknownField`, and writing `Load.failed` with none is `ArityMismatch`. A case with
values is read **only through `match`**, which binds them in the order they were declared,
`.failed(message) =>`; a pattern that binds a different number is `ArityMismatch`, and one that
binds none matches the case and reads nothing. There is no `state.message`: that is
`UnknownField`. A field cannot be called `case`.

A case with values is a record at run time, `{ case: "failed", message: "offline" }`, which
is what a controller and JSON see; a case with none stays its name. Two of them are equal when
their case and their values are.

### Contexts

```text
context := "context" NAME "{" (NAME ":" type "?"? "=" expr ","?)* "}"
```

A context is a set of values with defaults that a view gives to everything it draws. See
[`provide` and `inject`](#provide-and-inject).

### Stores

```text
store := "store" NAME ("persist" STRING)? "{" (NAME ":" type "?"? "=" expr ","?)* "}"
```

A `store` is state above the views: a context with **one instance for the whole program**,
which any view reads and writes. It is read and written through the same `inject`, and a
write is seen by every view that reads the field, field by field:

```byld
type User = { name: Str }
store Session { user: User? = none }

View Header() {
    inject Session as session
    Text(session.user?.name ?? "Guest")
    Button("Sign out") => session.user = none
}

View Main() {
    inject Session as session
    on mount => { session.user = { name: "Ada" } }
    Header()
}
```

Each field has a type and a default, as a context's does (`ContextFieldNeedsDefault`), and a
write is a value of that type (`TypeMismatch`) to a field the store has (`UnknownField`). `=`, `+=`,
`-=`, `++` and `--` work on a field. A store is never provided: `provide` of one is
`StoreProvided`. A program with no `store` is as it was.

A store starts again when the program does, and keeps what it holds when `byard dev` reloads
a changed file, as a `var` does; a reload that changes the store's fields starts it again.
`persist` keeps it between runs too, under a key of the app's `Store`:

```byld
store Settings persist "settings" { dark: Bool = false, size: Int = 14 }

View Main() {
    inject Settings as settings
    Text("{settings.size}")
    Button("Dark") => settings.dark = !settings.dark
}
```

When the program starts, each field is read from what was saved, checked as `as` checks it
against the field's type; a field nothing was saved for, or saved as something else (an older
version of the app had no such field, or another type), keeps its default, and the others are
read. Every change of a field saves the whole store. The key is a literal that is not empty
(a syntax error otherwise), and the first frame shows the defaults until what was saved is read.

### `use`

```text
use := "use" NAME ( "as" NAME | "." "{" NAME ("," NAME)* "}" )?
```

`use kit` makes a package's views, functions, types and constants reachable as `kit.Name`,
`use kit as k` as `k.Name`, and `use kit.{Card, Badge}` by their own names. The package has
to be in `[dependencies]` (`UnknownPackage`, told once, at the `use`: what the file reaches
through it is not told again). A name the package does not have is `UnknownImportSymbol`, one
it keeps `private` is `PrivateName`, a `use` after the first `View` is `ImportAfterView`, and a
name in braces that is a built-in element's, `use kit.{Button}`, is `ImportShadowsBuiltin`:
the package's is reached as `kit.Button`. See [packages](packages.md).

## Views

```text
view   := "View" NAME "(" params? ")" "{" member* "}"
params := param ("," param)*
param  := "bind"? NAME (":" type "?"?)? ("=" expr)?
```

The view named `Main` is the one a program runs. A view's name starts with a capital letter,
which is how `Card(…)` is told from a name in an expression; `View card()` is a syntax error.

### Parameters

A parameter has a type, and may have a default, which may read the parameters before it.
One with no default is required (`MissingParam`).

```byld
View Pair(a: Int, b: Int = a * 2) {
    Text("{a} {b}")
}

View Main() {
    Pair(2)
    Pair(2, b: 5)
}
```

A call gives arguments by position, by name, or positions first and then names: once an
argument has a name the rest have to, and a bare value after a named one is a syntax error.
An unknown name is `UnknownParam`, too many arguments `ViewArityMismatch`, an argument given
twice `DuplicateParam`, and one of the wrong type `ArgumentTypeMismatch`. A view that declares
a parameter twice, `View Card(a: Int, a: Int)`, is `DuplicateParam` too. An element of the
engine takes no argument by name, `Text("a", size: 3)` is `UnknownParam` (an attribute goes in
`#[ … ]`), except the one `NavStack(path: …)` and `NavHost(active: …)` name.

A parameter is a copy of what the caller gave, and follows it: when the caller's value
changes, so does everything in the view that read the parameter.

A view may call itself only under a condition that ends, as a tree does. Two views that
always draw each other are `RecursiveView`, and a recursion that a condition does not stop
is cut at 64 views deep with the same error. What multiplies is stopped too: one pass draws at
most 50000 views of one view inside itself, as a view that draws itself twice on each level
makes, and 500000 in all; past that it is `ViewExpansionLimit`.

### Bindings

`bind name: Type` is the caller's `var` itself. The view reads and writes it, and every
write is the caller's. The call passes it as `bind: v` when the view has one binding, or
`bind name: v` for each when it has several. What is passed must be a `var` or a binding of
the calling view (`BindNotAVar`), of exactly the declared type. A binding with a default,
`bind n: Int = 0`, may be left out, and the view then keeps a `var` of its own.

### Callbacks

A parameter of type `Fn(…)` takes an action, written in braces at the call and run in the
*caller's* scope: the names in it mean what they mean where it was written.
`{|a, b| … }` names what the view passes back, and `(a, b) => { … }` is the same.

```byld
View Go(on_done: Fn(Str) = {|_| }) {
    on mount => on_done("ready")
    Text("go")
}

View Main() {
    var state = "waiting"
    Go(on_done: {|s| state = s })
    Text(state)
}
```

A default of `{}` does nothing. A default of `none` lets the view ask whether one was
given, `when on_done != none`; calling one that was not given does nothing. Calling a
callback with the wrong number of values is `CallbackArityMismatch`. A view takes no
trailing `=> action` (`ViewCallAction`).

### Slots

A parameter named `content`, written with no type, is the block of elements after the call.
A parameter of type `Slot` is a named one, filled with `name: { … }`. The view places a slot
by writing its name, any number of times. A slot's elements see the caller's names, and the
block may begin with `let`s, as the body of a `when` may, which its elements read.
`= none` makes a slot optional, and `name != none` asks whether it was given.
A view sees the slots it declares and no caller's: `content` in a view that declares none
is `UnknownView`.

```byld
View Card(title: Str, footer: Slot = none, content) {
    Column {
        Text(title)
        content
        when footer != none { footer }
    }
}

View Main() {
    Card("Hello", footer: { Text("the end") }) {
        Text("the body")
    }
}
```

A block given to a view with no slot is `UnexpectedChildren`; a value given to a slot is
`SlotArgument`.

A slot can be handed on to another view by name, `Inner(icon: icon)`, and is required there as
it is where it was declared: leaving it out of the first call is the one `MissingParam`.

### Optional values

`name: T? = none` is a `T` or nothing. It is read with `??`, or inside `when name != none`
and the true arm of `name != none ? a : b`. Any other read is `NoneNotHandled`. The default
of a `T?` is `none` and nothing else (`BadOptionalDefault`), and `none` compared with a
value that cannot be nothing is `NoneNeedsOptional`. A name, or the result of a call, that is a
`T?` is compared with it.

Any value can be optional, not only a parameter (and a parameter's own `T?` is the same): `var picked: Int? = none`, a `let`, a record's
field (`email: Str?`), a result. `none` is a value of every `T?` and of nothing else. It is
written to a `var` as to any: `picked = none`, `picked = 3`, and writing is not reading, so
`NoneNotHandled` is only for reads. Nor is handing an optional on to something written `T?`:
`var other: Int? = picked`, `other = picked`, a field a record may lack, or an argument for a
parameter written `T?`.

From edition 2027 what is written into a `T?` has to be a `T` or nothing:
`var picked: Int? = "x"` is `TypeMismatch`. Before, it was not looked at, except for a field
that a record written there does not have. Nor is `none` a value of a type without the `?`:
`var count: Int = none`, `[1, none]` as a `List<Int>`, or `count = none` where `count` began
as a number, is `NoneForValue`.

From edition 2027 the same holds for a record's field written `T?`, `user.email`, and for a
`T?` that no name holds: what a call gives, `xs.get(i)`, `xs.first()`, a value looked up in a
map, `a?.b`. It is not shown, tested, gone over, indexed, asked for a field or a method, given
to an element, or matched by a `match` without an `else`, until something has answered for the
`none`. A field is ruled out by testing it, `when user.email != none { Text(user.email) }`, or
with `when let`; what a call gives is answered with `??`, bound with `when let`, or named with
a `let` and tested. A choice with a `none` written in it, `#[width: wide ? 40 : none]`, may be
given to an element. Before 2027 all of these read as nothing.

Four forms make it pleasant:

- `a?.b` is `b` of `a`, or nothing when `a` is, so `user.home?.city ?? "unknown"` follows a
  chain that may stop anywhere. Where `a` is optional it is the safe way to read a field of it.
  A method may follow it: `a?.m(args)` is nothing when `a` is, and `a.m(args)` otherwise, so
  neither the method nor its arguments run when there is nothing to call it on. It is checked
  as `a.m(args)` is (`a?.nosuch()` on a `Str?` is `UnknownMethod`), and what it gives is a
  `T?` of the method's result, answered like any other. A controller handle and an element's
  `as` name are never nothing, and `?.` on one is `NeverNone`.
- `when let v = a { … } else { … }` in a view shows the first block with `v` holding what `a`
  holds when there is something, and the `else` block (or `else when let …`) when there is not.
  `v` is only in scope in the first block, and `a` may be any optional expression, including a
  call, a lookup or an `a?.b` chain.
- `if let v = a { … } else { … }` in an action runs the first block with `v` holding what `a`
  holds when there is something, and the second when there is not. `v` is not there after the
  block.
- `xs.get(i)` is the item at `i` or nothing, a `T?`; `xs[i]` is a `T`.

```byld
type Item = { name: Str }

View Main() {
    var query: Str? = "  lamps  "
    var picked: Item? = none
    var tags: List<Str>? = ["new", "sale"]
    Column {
        Text(query?.trim() ?? "anything")
        Text(picked?.name?.toUpper() ?? "nothing picked")
        Text("{tags?.join(", ") ?? "untagged"}")
    }
}
```

A `fn` result and a parameter of a lambda or of a callback are written `T?` the same way:
`fn find(id: Int) -> User? => …`, `(picked: Int?) => picked ?? 0`, `pick: Fn(Int?) -> Str`. The
`?` after `Fn(…) -> T` stays the parameter's: `pick: Fn() -> Int?` is a callback that may be
left out, not one whose result may be nothing. From edition 2027 the type written for a
parameter of a lambda given to a list method has to take what the list holds.

### Layout on a call

A call to a view of yours takes, in `#[ ]`, the attributes a parent reads from a child:
`width`, `height`, `min_width`, `max_width`, `min_height`, `max_height`, `m` and its sides,
`grow`, `shrink`, `basis` and `align_self`. They go to the view's root element. Any other
attribute there is `UnknownParam`.

## What a view holds

```text
member := var | let | function | inject | provide | element | for | when
        | lifecycle | timer | style_block | state_block | route
```

Members may come in any order. A name declared anywhere in a view's body is visible in all
of it, before its line included.

### `var`

```text
var := "var" NAME (":" type)? "=" expr
```

State. Its first value is evaluated once, when the instance is made; if that value read
another `var`, it does not follow it afterwards. A `var` is written in an
[action](#actions) and nowhere else. Writing the value it already holds is not a change.

A `var` is declared at the top of a view. One in the body of a `when`, a `for`, a `match` arm
or a route, in a slot's block, or in an element's braces, is `LetInElementBody`: it would be no
variable. State
that each item of a `for`, or each time a `when` comes back, starts again with goes in a view
of its own, whose instances keep their own `var`s.

Every use of a view is an *instance* with `var`s of its own, which live while it is on
screen. An instance inside a `when` that turns false is gone, and starts again from its
first values when it comes back.

### `let`

```text
let := "let" NAME (":" type)? "=" expr
```

A value derived from others. It is evaluated when first read, kept, and evaluated again
only when something it read has changed. It is never written.

```byld,fragment
var a = 1
let b = a * 2
let c = b + 2
on mount => { a = 10 }
Text("{c}")
```

That draws `22`.

Two declarations of one name in one body, or one over a parameter, are `NameCollision`: the
second would hide the first. A body inside a `when`, a `for` or a `route` is a scope of its
own, and may reuse a name of the view's. `let`s of a view that read each other in a circle are
`ConstantCycle`, once one of them is read. A `var` or `let` that nothing in its view reads is
the warning `UnusedVariable`, as are a `let` of a function's or an action's block that
nothing after it reads and a name a pattern or `when let` binds that its body never reads, a
`var` that is only ever written or read to compute its own next value (`n++`, `n = n + 1`,
`u.x = u.x + 1`, `xs[0] = 1` and nothing else) included, a parameter its view never mentions
`UnusedParam`, and a `private View` no view draws `UnusedView`, and a field read of what a
controller replied, with nothing saying its shape, is `UntypedReply` (see [a reply with a
type](data-and-io.md#a-reply-with-a-type)). A name that starts with `_` says it is meant to be
unused, and `[lints]` in `byard.toml` switches a lint off, by its name:

```text
[lints]
unused-variable   = "allow"
unused-parameter  = "allow"
unused-view       = "allow"
untyped-reply     = "allow"
shadowed-shortcut = "allow"
```

### Functions in a view

A `fn` inside a view is as a shared one, and may also read the view's state. It is
evaluated again when that state changes.

### Elements

```text
element := NAME ("." NAME)? ("(" args? ")")? ("#[" attrs? "]")? ("as" NAME)?
           ( "{" member* "}" | "=>" action )?
attr    := NAME ("." NAME)? ":" expr            a property
         | NAME ("(" NAME ")")? "=>" action     an event
         | ".." expr                            a style spread in
```

An element is one of the engine's, a view of yours, or `package.View`. An unknown one is
`UnknownView`.

- The parentheses hold *content*: for a view its arguments, for an engine element what it
  shows. `Text` takes one `Str`.
- `#[ … ]` holds attributes, separated by commas; a comma may follow the last. An unknown
  one is `UnknownAttribute`, a value of the wrong kind `AttributeTypeMismatch`.
  `translate.y: 2` sets one part of an attribute that has several.
- `as name` names the element, for another element's `anchor_to` or `on name.hover`. On a view of
  yours it names the element at that view's root.
- Braces hold children, and the element's `on state { … }` blocks. An element that takes no
  children is `UnexpectedChildren`.
- `=> action` after an element that has a press of its own, such as `Button`, is its `tap`.
  It may follow the braces: `Button { Text("Save") } => save()`. A `Button` takes a label or
  children, and with children an attribute that only styles a label is
  `LabelAttributeWithoutLabel`.
  After one that is only drawn (`Text`, `Image`, `VectorIcon`, `Spacer`, `Overlay`,
  `NavStack`, `NavHost`) it is `ViewCallAction`: the action would never run.

An event names what it is told with a word in parentheses, `input(text) => …`,
`pointer_down(e) => …`. An event that tells nothing takes none (`EventHasNoValue`).

[Layout](layout.md), [styling](styling.md), [controls](controls.md) and
[events](events-and-actions.md) list the elements, their attributes and their events.

An attribute written twice in one `#[ … ]` is `DuplicateAttribute`, and so is `translate.y`
twice; `translate.x` and `translate.y` are two. A state block twice in one element, with the
same states, is `DuplicateStateBlock`. A `var` or a `let` in an element's braces is
`LetInElementBody`: declare state at the top of the view.

### `when`

```text
when := "when" ("let" NAME "=")? expr "{" member* "}" ("else" ( "{" member* "}" | when ))?
```

Shows its block while the condition holds, and the `else` block otherwise. With `when let v = a`,
shows the block with `v` bound to the unwrapped value while `a` is not `none`, and the `else`
block otherwise (`a` must be optional, or `NoneNeedsOptional`). Only the arm that holds exists:
its instances are made when it starts to hold and gone when it stops. `byard check` checks every
arm, shown or not.

### `match`

```text
match := "match" expr "{" (pattern "=>" body ","?)+ "}"
```

One thing for each case of a value. As an expression its arms are values, as a view member
they are members (one, or a `{ … }` of them) and only the arm that holds is drawn, and in an
action they are actions:

```byld
enum Load { idle, loading, failed }

View Main() {
    var state = Load.loading
    on mount => { state = Load.failed }
    match state {
        .idle    => Text("Nothing yet")
        .loading => Text("Loading")
        .failed  => Text("Could not load")
    }
    Text(match state { .idle => "i", .loading => "l", else => "x" })
}
```

A pattern is `.case`, or `Enum.case`, a literal (`true`, `3`, `"a"`), or `else`. An arm is
separated from the next by a comma or a line break. The arms of a value are of one type
(`TypeMismatch`), and a case that is not the enum's is `UnknownEnumCase`.

**Every case has to be covered**, or there is an `else =>`: a `match` that leaves one out is
`NonExhaustive`, and names it. A `Bool` is covered by `true` and `false`; an `Int` or a `Text`
needs an `else`. A `match` has at least one arm. The word is only `match` where a value follows
it: `match(name)` is still the call that reads an anchor's width.

A chain of `when`s over one enum, `when s == S.a { … } else when s == S.b { … }`, that ends
with no `else { … }` and leaves a case out is the warning `NonExhaustive`: it draws nothing for
that case, which is what `match` would have said.

### `for`

```text
for := "for" (NAME ",")? NAME "in" expr ("key" expr)? "{" member* "}"
```

One copy of the block for each item of a list. With two names, the first is the item's
position. The names belong to the block.

`a..b` is the list of whole numbers from `a` up to, not including, `b`, so `for i in 0..3`
is `0`, `1`, `2`, and `0..0` and `3..1` are empty. Its ends are `Int`s (`TypeMismatch`), and
it reads looser than `+` and `-`: `1..n + 1` is `1..(n + 1)`. A range of more than a million
numbers is an empty list. It is a list wherever a list goes: `let r = 0..4`, `r.len`.

Without `key`, the copies stay where they are in the list: a new first item is shown by
what was the first copy, with that copy's state. With `key`, a copy belongs to its key and
follows it when the list is reordered, and only new keys get new copies. A key is a `Str`,
an `Int`, a `Float`, a `Bool`, an enum case or a record of those (`ForKeyNotComparable`),
and no two items may share one (`DuplicateForKey`).

```byld,fragment
for i, name in ["Ada", "Bo"] key name {
    Text("{i} {name}")
}
```

### Lifecycle and timers

```text
lifecycle := "on" ("mount" | "unmount") "=>" action
           | "on" ("open" | "notification_click") ["(" ident ")"] "=>" action
           | "on" "change" "(" expr ("," expr)* ")" "=>" action
           | "on" "measure" "=>" action
           | "on" "memory_pressure" "(" IDENT ")" "=>" action
timer     := ("every" | "after") expr "=>" action
```

- `on mount` runs once, when the instance appears. `on unmount` runs when it goes.
- `on open(item)` runs when the system hands the app a URL or a file, from a link click,
  a double click or the platform's open-with. `item` is `{ url: Str?, path: Str? }`, and the
  handler stops with the scope it is written in. A URL also routes any `NavStack` with
  `deep_link: true`, as `--deep-link` does.
- `on notification_click(id)` runs when the user clicks a system notification the app
  posted with `system.notify`, `id` being the text it was posted with. It runs while its
  scope is mounted, and also when the click relaunched the app, with the id the launch
  carried. The app is brought forward first. A notification with no `id` delivers an
  empty text.
- `on change(a, b)` runs when the value of any of them becomes different from what it was.
  It does not run for the values they have when the view appears, nor for what `on mount`
  wrote. An action that writes what it watches runs again until the value settles.
- `on measure` runs when the element it is written in changes size, with `it.w`,
  `it.h`, `it.x` and `it.y`.
- `on memory_pressure(level)` runs when the host OS signals memory pressure, after the
  engine has trimmed its own caches (image cache, text measurer, staging belt, arena
  slack, and on `critical`, glyph/vector atlases and hidden surfaces' redraw targets).
  `level` has the built-in enum type `MemoryPressure` (`moderate`, `critical`), which is
  a reserved type name. Mounted handlers run in mount order before
  `App::on_memory_pressure` and native view hooks.
- `after d` runs once, `d` milliseconds after the block it is in appears. `every d` runs
  each `d` milliseconds, first after one interval. Both stop when their block goes: a
  timer inside a `when` lives while that `when` holds. A duration written as `0ms` is
  `InvalidAnimation`: it would never fire.

### Shortcuts

```text
shortcut := "shortcut" STRING ("#[" attrs "]")? "=>" action
```

- A `shortcut` is a member of a view, like `every`. It is
  active while its scope is mounted, in every window of the program, wherever
  focus is. A program with none builds no table at all.
- The chord is modifiers joined by `+`, then one key: `mod+t`, `ctrl+shift+]`,
  `alt+Left`. `mod` is Cmd on macOS and Ctrl elsewhere; `ctrl`, `alt` (or
  `option`), `shift` and `cmd` (or `meta`, `super`, `win`) name exactly that
  modifier everywhere. A key is one character or a named key (`Left`,
  `Right`, `Up`, `Down`, `Home`, `End`, `PageUp`, `PageDown`, `Insert`,
  `Backspace`, `Delete`, `Enter`, `Tab`, `Escape`, `Space`).
- An unreadable chord is `UnknownShortcutKey`, with the nearest key as a
  suggestion. A chord the platform keeps is `ReservedShortcut`.
- A key press first goes to a focused `TextField`'s editing keys (its fixed
  table: `mod+a`, `mod+c`, `mod+x`, `mod+v`, `mod+z`, the arrows, Home, End,
  PageUp, PageDown, Backspace, Delete, Enter), then to the focused element's
  `key_down` handlers, then to the shortcut table. A handler that runs stops
  the key.
- A single-line field yields plain Up and Down to an enabled shortcut.
  A multiline field or an active IME composition keeps both keys.

- The innermost mounted, enabled shortcut for the chord runs. Two in one view
  are `DuplicateShortcut` (a warning); across views the innermost wins, which
  is how a dialog's `Escape` overrides the window's.
- `enabled: Bool` is reactive, read on every press. `repeat: Bool` (default
  false) lets a held chord fire again; without it a held chord fires once.
- `keys: Str` is the chord it answers to instead of the one it is written with,
  for one a person chose. It is reactive, read on every press. With the empty
  text it has no keys, and with a text that is no chord it has the one it is
  written with.
- `byard shot --key` and `byard test`'s `{ key = … }` press the same chord.

### Menus

```text
MenuBar     := "MenuBar" "{" menu-members "}"
Menu        := "Menu" "(" STRING ")" ("#[" attrs "]")? "{" menu-members "}"
MenuItem    := "MenuItem" "(" STRING ")" ("#[" attrs "]")? ("=>" action)?
Separator   := "Separator"
ContextMenu := "ContextMenu" ("#[" attrs "]")? "{" menu-members "}"
menu-members := (Menu | MenuItem | Separator | when | for | match)*
```

- `MenuBar` is the menu bar of a window. It goes at the surface level, the top of
  a single-window program's entry view or inside a `Window` (RFC-0068), and a
  surface has one. `Menu` is a top-level menu in it, a submenu in another
  `Menu`, or the entries of a `ContextMenu`.
- `MenuItem` is one entry. `=> action` is what choosing it runs.
- `MenuItem` attributes: `shortcut: Str` (a chord, RFC-0071 §1), `enabled:
  Bool`, `checked: Bool`, `role: <keyword>` and `icon: Str`. All are reactive,
  the label too: a menu that is open follows a `var` they read.
- `role:` is one of `about`, `quit`, `hide`, `hide_others`, `show_all`,
  `preferences`, `undo`, `redo`, `cut`, `copy`, `paste`, `select_all`,
  `minimize`, `zoom`, `fullscreen`, `close_window`: the item is the platform's
  standard one, placed as that platform places it.
- A `shortcut` on an item is the same binding a `shortcut` member is: it fires
  with the menu closed, and the chord the menu shows is the one it bound.
- `ContextMenu` is written inside the element it belongs to. A secondary press
  (right click, Ctrl-click on macOS, a long press) opens it at the pointer.
- `MenuItem` or `Separator` outside a `Menu` or `ContextMenu` is
  `MenuItemOutsideMenu`; a `Menu` outside a bar or menu is
  `MenuOutsideMenuBar`; a `MenuBar` that is not at the surface level is
  `MisplacedMenuBar`, and two in one surface are `DuplicateMenuBar`.
- macOS and Windows draw the menus natively. Linux has no common global menu,
  so Byard draws the bar at the top of the window and the menus as popups of it;
  `byard shot` draws them the same way on every platform.
- On macOS an app that writes no `MenuBar` still gets the App (About, Hide,
  Quit), Edit (Undo, Redo, Cut, Copy, Paste, Select All) and Window menus.

### `provide` and `inject`

```text
provide := "provide" NAME "(" args ")"
inject  := "inject" NAME "as" NAME
```

`provide` gives a context's values to everything the view draws, the caller's slots
included. `inject` reads the nearest provider above, or the context's defaults when there
is none, and follows it when the provided values change. A field may be an `Fn`, for an
item to report to its container.

`inject` also names a *capability*, a service in Rust: `Http`, `Json`, `Store` and `System`
come with Byard, and an app adds its own. The checker reads [controller descriptors](rust-controllers.md#generating-and-checking-descriptors)
from the package containing the call. An app controller without a file gives
`UncheckableInject`.

### Styles

A *style* is a set of attributes with a name. `style { … }` is a value; `..s` spreads one
into an element; `a merge b` is `a` with `b` over it. Inside a style, and inside an
element's braces, `on hover { … }` gives the attributes a state adds, and
`on width >= 600 { … }` those a window size adds.

```byld,fragment
let card = style {
    bg: 0x222222
    radius: 8
    on hover { bg: 0x333333 }
}
Box #[..card, p: 12] {
    Text("a card")
}
```

After a spread, an attribute written later wins. States are `hover`, `pressed`, `focused`,
`focus_visible`, `focus_within`, `disabled`, `checked`, `selected`, `invalid`,
`indeterminate`, `dragging`, `enter` and `leave`, combined with `+`. An unknown one is
`UnknownStyleState`. `on name.hover { … }` follows the state of the element named `name`.

### Motion

`value with curve` after an attribute's value animates each change of it:
`opacity: on ? 1.0 : 0.4 with anim.spring()`. An attribute that cannot move is
`LayoutPropNotAnimatable` or `NotAnimatable`, and an unknown curve `UnknownAnimation`. A
`with` anywhere but on an attribute's value, in a `var`, a `let` or a condition, is
`NotAnimatable` too. See
[motion](motion.md).

From edition 2027, `Slider`, `Toggle` and `Checkbox` can show a value owned
elsewhere. Pair `value:` with `change(v) => …` to display an expression
without writing to it. The handler receives the proposed value. A slider
follows the pointer during a drag and keeps its position until the source
changes again. With `bind:`, the handler runs before the control writes
the new value.

## Actions

An action is what runs when something happens: after `=>` on an element, an event, a
lifecycle line or a timer, in the braces of a callback, and in the body of a named action,
`let save = () => { … }`.

```text
action    := statement | "{" statement* "}"
statement := target ("=" | "+=" | "-=") expr
           | target ("++" | "--")
           | "let" NAME (":" type)? "=" expr
           | "if" expr "{" statement* "}" ("else" ("if" … | "{" statement* "}"))?
           | "for" NAME ("," NAME)? "in" expr "{" statement* "}"
           | "return"
           | "{" statement* "}"
           | match
           | "latest"? call (("each" NAME "=>" action)? ("done" "=>" action)? ("ok" NAME "=>" action)? ("err" NAME "=>" action)?)
```

Statements run in order, and each sees what the ones before it wrote. A `let` holds for the
statements after it, in its block. `if` needs braces.

A call to a capability or a controller returns at once. Its `ok` arm runs later with the
answer, its `err` arm with the error, a record with a `kind` and a `message`; both arms are
optional. An error with no `err` arm to take it is reported as `ControllerCallFailed`, unless its
kind is `gone`: what the call was about had ended by itself.

An arm belongs to the call right before it, also when that call is the last thing another arm
does. When it is a method of a value and not a controller's, the arm would never run, and it is
`ArmWithoutController`; braces around the arm before it, `ok r => { text = r.body.trim() }`, end it.

A method that returns a stream produces many values instead of one answer. `each name =>
action` runs once per value, in the order they were sent, with the value bound to `name`;
`done => action` runs once when the stream ends, and `err name => action` if it fails.
`each` and `done` belong to a stream and `ok` to a one-shot call: the other pairing is an
error. A stream its controller marks `latest` or `state` gives a view that is behind the newest
value and not each one in between. The subscription belongs to the block it is written in, like a
timer: it ends, and the Rust side is cancelled, when that block unmounts. Writing `latest` before a call cancels
any earlier in-flight call or stream from the same place in that view instance before starting
the new one.

Only an action may change anything or read the clock. An assignment, `now()` or a call with
arms anywhere else, in a `let`, an attribute, a text or a `fn`, is an error
(`EffectInPureLambda`, `ClockOutsideAction`, `ImpureFunction`).

```byld,fragment
var count = 5
var message = ""
let add = (by: Int) => {
    let next = count + by
    if next > 5 {
        message = "that is the limit"
    } else {
        count = next
    }
}
Button("Add") => add(1)
Text(message)
```

What an assignment writes is a `var`, a `bind` parameter, or a field or an item of one. A
`let`, a parameter, a loop variable, a lambda's parameter or a literal is `NotAssignable`. An
assignment, `++` or `--` anywhere but an action, such as inside a text or a `let`, is
`EffectInPureContext`.

An action can loop over a list, and can stop early:

```byld,fragment
var total = 0
on mount => {
    for i, price in [10, 20, 30] {
        if price > 25 { return }
        total += i * price
    }
}
Text("{total}")
```

`for item in items { … }` runs its block once for each item, in order; with two names the
first is the item's position, as in a view. A value that is not a list is `TypeMismatch`. The
names belong to the block. `return` ends the action where it is written, in whatever loop or
`if` it is, and what follows it does not run. There is no `while`: a list has an end, so an
action always does. `return` is a statement by itself, at the end of a block or of a line; a
name that is `return` is still a name elsewhere.

## Previews

A `preview` is a named use of a view with sample values, written at the top of a file next to
the view. Tools draw it; an app never runs it.

```byld
View Main() {
    Greeting(name: "Ada")
}

View Greeting(name: Str, count: Int = 0) {
    inject Http as http
    var status = "loading"
    on mount => {
        http.get("https://example.com/status")
            ok r => { status = r.body }
            err e => { status = e.message }
    }
    Column {
        Text("Hello, {name} ({count})")
        Text(status)
    }
}

preview "plain" { Greeting(name: "Ada") }

preview "busy, dark" #[size: (320, 200), scheme: dark] {
    answer Http.get(_) after 800 => ok({ status: 200, ok: true, body: "3 new", json: {} })
    Greeting(name: "Grace", count: 3)
}

preview "offline" {
    answer Http.get(_) => err({ kind: "connect", message: "no network" })
    Greeting(name: "Ada")
}
```

```text
preview "name" #[size: (w, h), scheme: light | dark] {
    answer Controller.method(pattern, ...) after ms => ok(value) | err(value) | items(list) every ms
    View(arguments)
}
```

- **The name** is plain text, not empty and with no `{ }` in it (`InvalidPreviewName`). With
  the name of the view the preview calls it makes an *address*, `Greeting/busy, dark`, which
  `byard shot --preview`, `byard shot --previews` and a test's `preview` key find it by. Two
  previews of one view with one name are an error (`DuplicatePreview`).
- **The body** holds exactly one call of a view, of the program or built in
  (`PreviewCallCount`), after any `answer` clauses. The call is checked as a call written in a
  view is: an argument of the wrong type, a missing one, or a view that is not there is the
  same error it would be there, told where the preview writes it.
- **The options.** `size` is two whole numbers from 1 to 16384, logical pixels, and is
  `(1280, 720)` when not written. `scheme` is `light` or `dark`, and is the project's when not
  written. Any other option is `UnknownPreviewAttribute`, and a value of the wrong kind is
  `InvalidPreviewAttribute`.
- **`answer`** stands in for a controller while the preview runs. The controller is a type a
  view of the program `inject`s, or one of the capabilities `Http`, `Json`, `Store` and
  `System` (`UnknownAnswerController`); a capability's method must be one it has
  (`UnknownAnswerMethod`). When the package has `controllers/<Name>.json`, the checker also
  verifies the method, argument patterns and reply against that file. Each argument is matched by `_`, which matches anything, or by a literal it equals
  (`InvalidAnswerPattern` for anything else). The first clause whose controller, method and
  arguments match a call answers it. `ok(value)` and `err(value)` reply once, with the `ok` or
  `err` arm of the call; `items(list)` gives a stream its items in order, one each `every`
  milliseconds or all at once without it, and the stream then stays open as a live one would.
  `after` delays the first reply, on the app clock. The values are checked as
  expressions and may read the program's constants and functions; what a Rust controller
  returns is not known to the checker, so a value is not checked against it.
- **A call no clause answers.** `Store` is an empty store kept in memory for that one preview,
  and `Json` runs as it does in the app. Any other call, an `Http` or `System` call among them,
  does not run: it stays pending, so its arms never run, and the tool that draws the preview
  lists it as not run.

A preview checks with the rest of the program, and an error in one holds back that preview
alone. `byard bundle` copies each source file with its previews blanked out line for line, so
a shipped app is the same size it would be without them and the line numbers in its fault
reports still match the source. `preview` is a word only where a declaration starts: a
`let preview` is still a name. Cases: `18_previews.byd`.

## How the screen follows

Evaluating a text, an attribute, a `let`, a `when` or a `for` records every `var` and `let`
it read. Writing a `var` marks the places that read it, and on the next tick those places,
and only those, are evaluated again; what they changed is laid out and drawn. Nothing is
evaluated because of a write that changed nothing. A program with nothing in flight
evaluates nothing and draws nothing.

`untrack(expr)` reads without recording: a `let` that reads `untrack(a)` does not change when
`a` does.

## Built-in names

| Name | Is |
|------|----|
| `window.width`, `window.height` | The window's size, in logical pixels |
| `window.focused` | Whether a window of the program has the keyboard. See [windows](windows.md#in-front-or-behind). |
| `window.system_dark`, `window.reduced_motion` | What the person asked the system for. See [theming](theming.md) and [motion](motion.md). |
| `screens` | The connected screens. See [panels](panels.md). |
| `anim` | The curves `with` takes. See [motion](motion.md). |
| `route` | The parameters of the screen a navigation case draws. See [navigation](navigation.md). |
| `scroll_fraction` | How far a collapsing header has collapsed |
| `now()`, `nowUtc()` | The time, as ISO text. In an action only. |
| `navigate`, `back`, `replace` | Moves in a navigation stack |
| `match(name)` | The width of the element an overlay is anchored to |

## Editions

A change that would alter what a program means, or refuse one that is accepted, does not
happen in a release. It happens in a new *edition*, and a project says which one it is
written in:

```toml
[project]
edition = "2026"
```

A manifest with no `edition` is the first edition, `2026`, the language as it was before
editions, and it keeps that behaviour for as long as the edition exists: a program that
checked and drew `3` yesterday draws `3` tomorrow. An edition the compiler does not know is an
error that lists the ones it does. A library package names its edition under `[package]`.
[`byard new`](cli-reference.md#byard-new) writes the newest edition into the manifest it makes.

An edition belongs to a package. The app and every package it uses are each read, checked and run
in the edition their own `byard.toml` names, and one that names none is `2026` however new the app
is, so using a package never changes what it means. What a construct means is settled by the file
it is written in: a sum in a package of `2026` wraps when an app of `2027` calls it.

Where the two meet, a file of `2026` has no `Color`, `Duration` or `Angle`: what a newer package
declares as one it reads, and gives, as the `Int` it was before, an `Angle` as a `Float`
(`kit.Fade(wait: 300)`). A file of `2027` gives a declaration of `2026` what it asks for, and an
`Int` there is not a `Duration` (`ArgumentTypeMismatch`): write the number, or
`(wait / 1ms).round()`.

[`byard fix`](cli-reference.md#byard-fix) moves a project to the next edition. It rewrites the
sources so they mean what they meant, through the formatter, and then writes the new edition
into the manifest.

Today `2027` differs from `2026` in seven things: `? :` is looser than `||`, an `Int` that
overflows stops at the largest or the smallest instead of wrapping, a character of a text is a
grapheme cluster and not a code point, a list or a record in a text shows its contents
instead of nothing, `Color`, `Duration` and `Angle` are types of their own, a shared
function and a constant are checked against the records they read as a view is, and declared
records, enums, record literal shapes and optional values are judged wherever a type is written
or assigned. `byard fix` writes the parentheses that keep the first one's meaning. For the
other six no rewrite can tell which programs relied on the old behaviour, so it changes no
source. Every change the
[roadmap](https://github.com/Briany4717/byard/blob/main/docs/language/roadmap.md) marked
*(edition)* is in `2027`.

**The promise.** A program that checks under an edition keeps its meaning for as long as that edition exists:
what it drew, it draws; what it refused, it refuses; no release changes it. Anything that would
is a new edition, which a project moves to when it chooses, with `byard fix`.

The conformance suite is the test of that promise, and what it can test is a suite that does not
change. Once an edition is named stable, the cases written in it are *locked*
(`crates/byard-cli/tests/conformance/frozen/<edition>.lock`, one fingerprint for each case), and
`a_frozen_edition_keeps_its_cases` fails for a locked case that was edited or removed. New cases may
join an edition: they are the language being found to do what it always did. No edition is locked
yet.

## One mistake, one error

The checker means to report each mistake once, at the place it was made, and to go on to
find the next. A stray token at the top of a file, a keyword used as a name and an unknown
word in an expression are each one error.

What the parser does after a mistake is chosen so that nothing it reads next is a second one:

- A number too large to hold, and a word with a letter outside the English alphabet, are one
  `UnexpectedChar` over the whole of the number or the word. The number then stands as `0`
  and the word as one name, so the rest of the line reads as it was meant.
- A string that is never closed runs to the end of the file, as the language says a string
  may, and that is its one `UnterminatedString`. Nesting past three levels is one
  `StringNestingTooDeep`, however deep it goes.
- Expressions and elements nested more than 256 levels deep are one `NestingTooDeep`, at the
  first level past it; the parser skips to the bracket that closes that level, so what
  surrounds it is still checked.
- A call that is missing its `)`, or has something before it, skips to the `)` that closes
  it. A `type` with no braces skips to the next declaration. A lambda's `=>` followed, on the
  next line, by an element of the engine is one error, not that element taken for a
  function.
- `size = 12` in an attribute list is `WrongAttributeSeparator`, and `12` is read as the
  value, so what follows is checked as it was written.
- Constants that read each other in a circle are one `ConstantCycle`; the names in it are
  not also unknown.

Attribute errors are found by lowering a view to its elements, and are told in the same run
as the other errors. In a view that has an error of its own, or in any view while there is one
outside them all (in a `type`, a function or a constant), what is told is what the element's
own text settles: an attribute it does not have, two that do not go together, one that needs
focus or a role it lacks. What depends on a value there, an attribute given the wrong kind of
one, waits until the view is clean, so that one mistake is not told twice.

> **Not yet.** A view that could not be read, one with a syntax error in it, has nothing else
> about its attributes told until it can be. (`13_elements_styles.byd`)

No text, however malformed, makes the checker or a running program stop with a panic. The
suite's last file is made of such texts.
