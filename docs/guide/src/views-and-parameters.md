# Views and parameters

```byld
View Main() {
    Column #[p: 24, gap: 12] {
        Badge("new")
        Badge(label: "sale", tint: 0xEF4444)
        Pane(title: "Profile") {
            Text("Ada Lovelace")
            Text("Analyst")
        }
    }
}

View Badge(label: Str, tint: Int = 0x3B82F6) {
    Box #[bg: tint, radius: 12, p: (4, 10)] {
        Text(label) #[color: 0xFFFFFF, size: 12]
    }
}

View Pane(title: Str, content) {
    Column #[bg: 0x1F3B82F6, radius: 12, p: 16, gap: 8] {
        Text(title) #[size: 18, weight: bold]
        content
    }
}
```

Everything on screen is a *view*. A view is a named piece of interface with
parameters, like a function that returns a picture. `Main` uses `Badge` and
`Pane`, and those use `Box`, `Column` and `Text`, which come with the engine.
You will not see a difference at the call site between a view you wrote and one
the engine provides.

## Declaring a view

```text
View Name(parameters) {
    …members…
}
```

A view's name starts with a capital letter. Its body is a list of *members*: state
(`var`, `let`, `fn`), elements, and a few control forms (`when`, `for`) that this
guide introduces one by one. Most of a body is elements.

A file holds as many views as you like. Every view in a project can use every
other by name, whichever file it is in.

An element is a name, then optionally content in parentheses, then attributes
between `#[` and `]`, then children in braces:

```byld,fragment
Text("Hello") #[size: 20, color: 0xFFFFFF]
Column #[gap: 8] {
    Text("one")
    Text("two")
}
```

`Text("Hello")` has *content*, the one value it shows. `#[size: 20]` has
*attributes*, which style and configure it. Children go inside braces. A view you
write is used the same way: its parameters take the place of content.

## Parameters

Parameters go in the parentheses of the declaration. Each one needs a type.

```byld,fails
View Card(label) {
    Text(label)
}
```

```diagnostic
error[MissingAnnotation]: missing type annotation on view parameter
```

The types you will use:

| Type | What it holds | Example |
|------|---------------|---------|
| `Int` | A whole number. In edition 2026, colours are `Int`s too. | `42`, `0x3B82F6` |
| `Float` | A number with a fraction | `0.5`, `-12.0` |
| `Str` | Text | `"Ada"` |
| `Bool` | `true` or `false` | `true` |
| `List<T>` | A list of `T` | `["a", "b"]` |
| `Fn(…)` | A callback | `{ count++ }` |

A [record type](expressions.md#record-types) you declare yourself works as a
type too.

### Names

A view, a function, a type, a parameter, a `var`, a `let` and a record's field are
all named with a word of your own. The words the language uses itself cannot be
names: `View`, `var`, `let`, `fn`, `inject`, `as`, `for`, `in`, `when`, `else`,
`style`, `untrack`, `with`, `merge` and `use`. One of them in a name's place is one
error, at the name:

```byld,fails
fn when(at: Str) -> Str => at

View Main() {
    Text("x")
}
```

```diagnostic
error[KeywordAsName]: `when` is a keyword and cannot name a function
```

A parameter belongs to its own view: two views may name a parameter the same and give it
different types (`min: Str` in one, `min: Float` in another), and neither sees the other's.

### Defaults

Put `= value` after a parameter's type and callers may leave it out. `Badge`
above has one: `Badge("new")` gets the default blue, and `Badge("sale",
0xEF4444)` overrides it. Parameters that have no default are required.

### Enum parameters

A parameter typed with an [enum](expressions.md#enums) takes one of its cases. A parameter with
a closed set of looks is what an enum is for:

```byld
enum Variant { filled, tonal, outlined }

View Chip(label: Str, variant: Variant = Variant.filled) {
    Box #[bg: variant == Variant.filled ? 0x6750A4 : 0x262636, radius: 16, p: 10, border: 0x6B6B85] {
        Text(label) #[color: 0xFFFFFF]
    }
}

View Main() {
    Row #[gap: 8, p: 16] {
        Chip("Save")
        Chip("Cancel", variant: .tonal)
        Chip("More", Variant.outlined)
    }
}
```

Where the parameter is declared with the enum, the call may write the case alone, `.tonal`,
and so may the parameter's own default (`variant: Variant = .filled`). Anywhere else `.tonal` is
still a style class, and `variant == .tonal` is an error that says to write `Variant.tonal`. A
misspelt case, `.tonl`, is `UnknownEnumCase` with the suggestion, in an argument, in a default and
in an expression alike.

### Calling a view

Pass arguments by position, by name, or a mix, as long as the positional ones
come first. Names read better when a view has more than two parameters or when
the values are numbers.

A call that does not fit is an error, and the message names the problem:

```byld,fails
View Main() {
    Badge(lable: "new")
}

View Badge(label: Str) {
    Text(label)
}
```

```diagnostic
error[UnknownParam]: `Badge` has no parameter `lable` (did you mean `label`?)
error[MissingParam]: missing required argument `label` for view `Badge`
```

An argument has to be the type the parameter declares. A `Bool` given to a `Str`
parameter is an error that names both, instead of text nobody meant. An `Int` may go
where a `Float` is wanted, and nothing else converts:

```byld,fails
View Main() {
    var failed = false
    Badge(failed)
}

View Badge(label: Str) {
    Text(label)
}
```

```diagnostic
error[ArgumentTypeMismatch]: parameter `label` of view `Badge` is a `Str`, but this is a `Bool`
```

A parameter is a copy of the caller's value. A control cannot write to one, so
`TextField #[bind: label]` on a parameter is an error, unless the parameter is a
[binding](#binding-a-var).

## Passing children

A view takes children when it declares a parameter named `content`, written with
no type. Place `content` where the children should go:

```byld
View Main() {
    Callout(kind: "tip") {
        Text("Save often.")
        Text("Hot reload keeps your state.")
    }
}

View Callout(kind: Str, content) {
    Column #[bg: 0x1F1B8A4B, radius: 10, p: 14, gap: 4] {
        Text(kind) #[color: 0x1B8A4B, size: 12, weight: bold]
        content
    }
}
```

`content` is a *slot*, not a value. You cannot store it or inspect its elements. It can go
anywhere in the body: in both branches of a `when`, in a `for`, as many times as you need. The
block is written in the caller and sees the caller's names wherever the view puts it.

```byld
View Card(on_tap: Fn() = none, content) {
    when on_tap != none {
        Box #[tap => on_tap(), a11y_role: button] { content }
    } else {
        Box { content }
    }
}
```

### Several slots

A parameter of type `Slot` is a slot of its own. The call fills it with `name: { … }`, in
the parentheses or in `#[ ]`, and the view places it by writing its name, as it does `content`.
The trailing block of a call is still `content`.

```byld
View ListItem(headline: Str, leading: Slot = none, trailing: Slot = none) {
    Row #[gap: 16, align: center] {
        when leading != none { leading }
        Text(headline) #[grow: 1]
        when trailing != none { trailing }
    }
}

View Main() {
    var on = true
    ListItem("Wi-Fi", leading: { Text("W") }, trailing: { Toggle #[bind: on] })
    ListItem("About")
}
```

The call writes `leading: { … }` for a slot and `on_tap: { … }` for a callback in the same way; it is the
parameter's type that says which the braces are, so `{ Api.save() }` is an action for an `Fn` and
`{ Text("x") }` is an element for a `Slot`. A block that is neither says what each expected
(`BlockFitsNeither`). A slot is the block written where the call is, lowered where the view places
it, so a slot placed in each row of a `for` is a set of elements of its own in every row.

`= none` makes a slot optional; without it the call has to give one (`MissingParam`).
`leading != none` is true when the call gave it, decided when the view is instantiated, and
`content != none` asks the same of the trailing block. A slot can be passed on to another view,
`Inner(icon: icon)`. A value given to a `Slot`, or a block given to anything else, is
`SlotArgument`.

## Layout on a call

A view call takes the layout attributes a parent reads from its children, besides its parameters.
They apply to the view's root element, as if written on it:

```byld
View Main() {
    Row #[gap: 8, height: 40] {
        Dot() #[ml: 8, align_self: center]
        Text("Wi-Fi") #[grow: 1]
    }
}

View Dot() {
    Box #[width: 12, height: 12, radius: 6, bg: 0x3B82F6] {}
}
```

They are `width`, `height`, `min_width`, `max_width`, `min_height`, `max_height`, `m`, `mx`, `my`, `mt`, `mr`, `mb`, `ml`, `grow`, `shrink`, `basis` and
`align_self`. A view with several roots, a `when` at its root, gives them to each root that is drawn,
and what the call writes wins over what the root wrote. A parameter of the same name takes the value
instead. Any other name is `UnknownParam`, and its message lists these.

## Passing behaviour

A parameter of type `Fn()` takes an action. The caller writes the action in
braces and the view runs it when it likes:

```byld
View Main() {
    var count = 0

    Column #[p: 24, gap: 12] {
        Text("count = {count}")
        ActionButton(label: "Add one", on_tap: { count++ })
        ActionButton(label: "Reset", on_tap: { count = 0 })
        ActionButton(label: "Does nothing")
    }
}

View ActionButton(label: Str, on_tap: Fn() = {}) {
    Box #[bg: 0x3B82F6, radius: 8, p: (10, 18), tap => on_tap()] {
        Text(label) #[color: 0xFFFFFF, size: 15]
    }
}
```

The braces run in the *caller's* scope. `ActionButton` never sees `count`, yet a
tap inside it changes it. That is the whole trick, and it is how a reusable
component stays ignorant of what it is used for. A default of `{}` is an action
that does nothing, so the callback is optional.

When the view has to behave differently depending on whether it was given one, the default is
`none`: `on_tap: Fn() = none`. `when on_tap != none { … }` asks whether the call passed a callback,
and calling one that was not given does nothing, so `tap => on_tap()` needs no guard. `none` can
only be compared with a parameter that declared it (or `content`); comparing anything else is
`NoneNeedsOptional`.

### Leaving a value out

`Fn` and `Slot` may be left out with `= none`, and so may a value of any type: write
the type with a `?`. `color: Color? = none` is a colour or nothing. (`Color` is a type of
its own from edition 2027, and another name for `Int` in 2026.)

```byld
View Main() {
    Row {
        Pill(label: "Default")
        Pill(label: "Custom", color: 0x557799)
    }
}

View Pill(label: Str, color: Color? = none) {
    Box #[bg: color ?? 0x2A2A3A, p: 10] {
        Text(label) #[color: 0xFFFFFF]
    }
}
```

Read it with `??`, which gives the right side when there is nothing, or inside
`when color != none { … }` and the true arm of `color != none ? a : b`, where `color`
is a colour. Any other read, such as `bg: color`, is `NoneNotHandled`, which shows both
ways to write it. The default of a `T?` is `none` and nothing else; a call may pass
`none` too, also as the arm of a `?:` (`color: on ? 0xFF0000 : none`), in a call or in
a context's `provide`. Without a default the parameter is required.

The names in the braces mean what they mean where you wrote them, always. If
`ActionButton` has a parameter, a `let` or a `var` called `count` of its own, the
braces above still change the caller's `count`, and a callback that passes
through several views reaches the same place as one that goes straight up.

A callback can pass values back. Declare them in the type, `Fn(Str)`, and name
them between bars in the caller's braces:

```byld
View Main() {
    var picked = "none"

    Column #[p: 24, gap: 12] {
        Text("picked: {picked}")
        Choice(options: ["red", "green", "blue"], on_pick: {|choice| picked = choice })
    }
}

View Choice(options: List<Str>, on_pick: Fn(Str) = {|_| }) {
    Row #[gap: 8] {
        for option in options {
            Button(option) => on_pick(option)
        }
    }
}
```

A callback goes in by name. A view does not take a trailing `=> action` the way
`Button` does, because `Button` is built in and knows what a tap on it is; your view
only knows the parameters you gave it. Write the action after a view call, or an
event handler in its `#[...]`, and the checker stops you instead of dropping it:

```byld,fails
View Card(label: Str, on_tap: Fn() = {}) {
    Box #[bg: 0x3B82F6, p: 12, tap => on_tap()] { Text(label) }
}

View Main() {
    var count = 0
    Column { Card("Add") => count++ }
}
```

```diagnostic
error[ViewCallAction]: `Card` takes no trailing action; pass it as `on_tap: { … }`
```

If the view has one `Fn()` parameter the message names it. If it has none or
several, it says to declare one.

Callbacks are how views talk to the views that contain them. Data flows down as
parameters and actions flow back up as callbacks. [Events and
actions](events-and-actions.md) covers what an action may contain.

## Binding a `var`

A callback hands one change up. When a view only shows and edits one of the caller's
`var`s, as a switch or a text field does, declare the parameter a *binding* with `bind`
before its name. The caller passes the `var` itself, and the view uses it as if it were
its own:

```byld
View Switch(bind on: Bool, label: Str = "") {
    Row #[gap: 12, align: center] {
        Toggle #[bind: on, bg: 0x3B82F6, width: 52, height: 30]
        Button(label) #[bg: 0x00000000, color: 0xFFFFFF] => on = !on
    }
}

View Main() {
    var wifi = true

    Column #[p: 24, gap: 12] {
        Switch(bind: wifi, label: "Wi-Fi")
        Text(wifi ? "on" : "off")
    }
}
```

Inside `Switch`, `on` is used as a `var` is: read it in a text or an attribute and
the place follows it, assign it in an action, give it to a control's `bind:`, pass it
on to another view's binding. Every write goes to `wifi` in `Main`. There is no copy
in the view and no callback between the two, so tapping the button changes the
caller's text in the same frame, and `Main` changing `wifi` moves the switch.

A binding is declared with its type. Without a default it is required: the call has
to pass a `var`. With one, `bind selected: Int = 0`, the call may leave it out, and
the view keeps a `var` of its own that starts at the default, as if it had written
`var selected = 0`. A caller that passes `bind: page` owns the state, and one that
passes nothing leaves it to the view; the view reads and writes it the same way
either time. Compose's controls work like this, taking state when you hoist it and
keeping it when you do not.

```byld
View Counter(bind n: Int = 0) {
    Button("Taps: {n}") => n = n + 1
}

View Main() {
    var shared = 10
    Column { Counter() Counter(bind: shared) }
}
```

### At the call

With exactly one binding, write `bind:` where you would write a name, and give it a
`var`. With several, name each one after `bind`, as it was declared:

```byld
View FormField(label: Str, bind text: Str, bind valid: Bool) {
    Column #[gap: 4] {
        Text(label) #[color: 0xA0A8B8]
        TextField #[bind: text, input(t) => valid = t.len > 2, width: 240, height: 36]
        Text(valid ? "" : "Too short") #[color: 0xFF6B6B, size: 12]
    }
}

View Main() {
    var name = ""
    var ok = false

    Column #[p: 24] {
        FormField(label: "Name", bind text: name, bind valid: ok)
    }
}
```

`bind text: name` is the long form and is always allowed, also for a view with one
binding; `bind: name` is its short form. In `#[...]` only the short form is accepted, so
a view with several bindings takes them in the parentheses. A binding is never
positional: `FormField("Name", name, ok)` fills only the value parameters, in order.

The argument has to be a `var` of the calling view, a binding of the calling view, or
`theme.dark`. It must have the type the parameter declares exactly: an `Int` var is not
a `Float` binding, since the view writes to it. Anything else cannot be written and is an
error:

```byld,fails
View Switch(bind on: Bool) {
    Toggle #[bind: on]
}

View Main() {
    var wifi = true
    let off = !wifi
    Switch(bind: off)
}
```

```diagnostic
error[BindNotAVar]: `Switch(bind: off)`: `off` is a `let`, which is computed and cannot be written
```

A `for` row's variable, and a field of it, are copies of the list's item, so they are
the same error. Bind a `var` of the row's own view instead, or hand the change up with a
callback.

A value where the view declares a binding, and `bind` where it declares a value, are
errors that say which each parameter is:

```byld,fails
View Switch(bind on: Bool) {
    Toggle #[bind: on]
}

View Main() {
    var wifi = true
    Switch(on: wifi)
}
```

```diagnostic
error[BindArgMismatch]: parameter `on` of view `Switch` is a binding, so the caller passes a `var` of its own: write `bind: wifi`, not `on: wifi`
```

### Passing it on

A binding can be handed to another view's binding, and it is still the caller's `var`,
however many views down:

```byld
View Settings() {
    var dark = false
    Column #[p: 24, gap: 12] {
        Pane(bind: dark)
        Text("dark is {dark}")
    }
}

View Pane(bind enabled: Bool) {
    Row { Row2(bind: enabled) }
}

View Row2(bind enabled: Bool) {
    Button("flip") => enabled = !enabled
}

View Main() {
    Settings()
}
```

If the view that owns the `var` goes away (a `when` turned false) while a view holding
its binding is still being used, nothing breaks: the binding keeps reading and writing
the cell it was given, and the view that owned it starts over with a new one when it is
shown again.

## Context: values for everything a view draws

A container often decides something for all its items: which tab is selected, how
the bar looks. Writing it on every item invites a mixed bar, and an item written in
the caller's block cannot see the container that places it. A *context* hands values
down instead.

```byld
context TabsStyle {
    current: Int = 0
    select: Fn(Int) = none
}

View Tabs(bind current: Int = 0, content) {
    provide TabsStyle(current: current, select: {|i| current = i })
    Row { content }
}

View Tab(label: Str, index: Int) {
    inject TabsStyle as s
    Button(label) #[color: index == s.current ? 0xFFFFFF : 0x8A8AA0] => s.select(index)
}

View Main() {
    Tabs {
        Tab("Flights", 0)
        Tab("Hotels", 1)
    }
}
```

`context Name { field: Type = default }` declares the values, each with a default.
`provide Name(field: value)` at the top of a view gives them to everything it draws,
slots included: a `Tab` written in the caller's block and drawn inside `Tabs` reads
`Tabs`' context, not the caller's. `inject Name as s` reads the nearest provider above,
at any depth, or the defaults when there is none, so a `Tab` alone still works. Values
are live: change what `Tabs` provides and every `Tab` follows. A field may be a callback
(`Fn`), which is how an item reports to its container, and may be `T?`. Providing a
context twice in one view is `DuplicateProvide`, a name that is no context is
`UnknownContext`, a field the context lacks is `UnknownField`, and a field without a
default is `ContextFieldNeedsDefault`.

Use a parameter for what one call decides and a context for what a container decides
for all its items. A view that neither provides nor injects pays nothing for any of this.
See `context.byd` in `crates/byard-cli/examples/components`.

## Views from other places

A view in a package is used through the package's name:

```byld,ignore
// Needs a `[dependencies]` entry in byard.toml, so it cannot be checked alone.
use brand as b

View Main() {
    b.Badge(label: "from a package")
}
```

[Packages](packages.md) explains `use`. Views and functions from your own
project need none of this.

A package can keep a view to itself: `private View Hint() { … }` is visible to every file of
the package, and an app that writes `b.Hint()` is told it is private. In an app `private` is
accepted and changes nothing. [Packages](packages.md#what-a-package-shares-and-what-it-keeps)
has the rest.

## Where views come from

Three sources, and a call site cannot tell them apart:

1. The **engine's elements**: `Box`, `Column`, `Row`, `Spacer`, `Text`, `Button`,
   `TextField`, `Toggle`, `Slider`, `Checkbox`, `RadioButton`, `Image`,
   `VectorIcon`, `ScrollView`, `Overlay`, `Canvas`, `Grid`, `Clip`, `ZStack`,
   `NavStack` and `NavHost`. The chapters ahead cover them.
2. **Views you write**, as in this chapter.
3. **Native views**, written in Rust and declared in `byard.toml`. See
   [native views](rust-native-views.md).

An element the compiler does not know is an error with a suggestion:

```byld,fails
View Main() {
    Colum { Text("hi") }
}
```

```diagnostic
error[UnknownView]: unknown view `Colum` (did you mean `Column`?)
```
