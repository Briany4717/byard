# Building principles

How a Byard app is put together. None of these are rules the compiler
enforces. They are what keeps an app easy to change once it has more than one
screen.

## Describe the screen, do not update it

```byld,edition2027
View Main() {
    var done = 3
    let total = 8

    Column #[bg: #F3F1EC, p: 24, gap: 12, align: start, grow: 1] {
        Text("{done} of {total} done") #[color: #101114, size: 20]
        Text(done == total ? "All done" : "{total - done} to go") #[color: #45474D]
        Button("Done one more") => done = (done + 1).min(total)
    }
}
```

The two texts are written as what they show for any value of `done`. The button
changes `done` and nothing else. There is no code that finds a text and sets it:
when `done` changes, every place that reads it follows.

So when you add a feature, ask what state it needs and what the screen shows
for each value of it. Write that, and let the engine keep the two in step.

<div class="exercise">

### Exercise 1: a progress bar

Add a bar under the two texts that fills as `done` grows: a 240 px track in
`#E8E5DD` with an ink fill whose width is the share that is done.

<details>
<summary>A solution</summary>

```byld,edition2027
View Main() {
    var done = 3
    let total = 8

    Column #[bg: #F3F1EC, p: 24, gap: 12, align: start, grow: 1] {
        Text("{done} of {total} done") #[color: #101114, size: 20]
        Text(done == total ? "All done" : "{total - done} to go") #[color: #45474D]
        Box #[bg: #E8E5DD, width: 240, height: 8] {
            Box #[bg: #101114, width: 240 * done / total, height: 8] {}
        }
        Button("Done one more") => done = (done + 1).min(total)
    }
}
```

The width is written once, as a sum of `done`. It is right after every tap
because it is never set by hand.

</details>
</div>

## Small views, each with one job

A view that grows past a screen of code usually holds two or three ideas.
Give each its own view with parameters, as you would split a long function.
The call reads like the screen: `Header(...)`, `TaskRow(...)`, `Footer(...)`.

A view is easiest to reuse when it does not know where it is used. It takes
values as parameters and hands decisions back as callbacks, as `Tag` does in
[Learning byld](byld.md#exercise-4-remove-a-tag).

## Values down, actions up

State lives in the lowest view that every reader shares. A view below gets the
value as a parameter, and when it wants to change it, it calls back up or is
given a binding.

```byld,edition2027
View Main() {
    var volume = 4

    Column #[bg: #F3F1EC, p: 24, gap: 16, align: start, grow: 1] {
        Text("Volume {volume}") #[color: #101114]
        Stepper(bind: volume)
        Stepper(bind: volume)
    }
}

View Stepper(bind value: Int) {
    Row #[gap: 8, align: center] {
        Button("-") => value = (value - 1).max(0)
        Text("{value}") #[color: #101114, width: 32, align: center]
        Button("+") => value = (value + 1).min(10)
    }
}
```

`volume` belongs to `Main`, because the text and both steppers read it.
`Stepper` declares a binding with `bind`, so its writes go to `Main`'s `var`
and both steppers move together.

<div class="exercise">

### Exercise 2: one stepper of its own

Add a third `Stepper` that keeps its own value, starting at 0, without a new
`var` in `Main`.

<details>
<summary>A solution</summary>

```byld,edition2027
View Main() {
    var volume = 4

    Column #[bg: #F3F1EC, p: 24, gap: 16, align: start, grow: 1] {
        Text("Volume {volume}") #[color: #101114]
        Stepper(bind: volume)
        Stepper(bind: volume)
        Stepper()
    }
}

View Stepper(bind value: Int = 0) {
    Row #[gap: 8, align: center] {
        Button("-") => value = (value - 1).max(0)
        Text("{value}") #[color: #101114, width: 32, align: center]
        Button("+") => value = (value + 1).min(10)
    }
}
```

A binding with a default may be left out, and then the view keeps the value
itself. The caller decides who owns the state.

</details>
</div>

## Say what a value can be

When a value has a few fixed cases, declare them as an enum. The checker then
knows every case, refuses a misspelt one, and tells you where a case is not
handled.

```byld,edition2027
enum Status { open, blocked, done }

View Main() {
    Column #[bg: #F3F1EC, p: 24, gap: 8, align: start, grow: 1] {
        Task("Write the guide", status: .done)
        Task("Ship 0.2.0", status: .open)
    }
}

View Task(title: Str, status: Status) {
    Row #[gap: 12, align: center] {
        Text(status == Status.done ? "Done" : "Open") #[color: #45474D, width: 48]
        Text(title) #[color: #101114]
    }
}
```

The same goes for data: a record type such as `type Task = { title: Str, done:
Bool }` turns a misspelt field into an error at the place it is read, and a
reply from a server is compared with it when it arrives. See
[expressions and data](../expressions.md).

<div class="exercise">

### Exercise 3: the blocked case

`Task` shows `Open` for a blocked task. Make it show `Blocked`, and add a task
that is blocked.

<details>
<summary>A solution</summary>

```byld,edition2027
enum Status { open, blocked, done }

View Main() {
    Column #[bg: #F3F1EC, p: 24, gap: 8, align: start, grow: 1] {
        Task("Write the guide", status: .done)
        Task("Ship 0.2.0", status: .open)
        Task("Publish the site", status: .blocked)
    }
}

View Task(title: Str, status: Status) {
    let label = match status {
        .open => "Open"
        .blocked => "Blocked"
        .done => "Done"
    }

    Row #[gap: 12, align: center] {
        Text(label) #[color: #45474D, width: 64]
        Text(title) #[color: #101114]
    }
}
```

A `match` names every case. Add a fourth case to `Status` and the checker
points at this `match` until it handles it.

</details>
</div>

## Name your looks

A colour written as a literal in forty places is forty edits when it changes.
Write a look once and use it by name: a `style` for a set of attributes, and
the theme for colours, type and corners that the whole app shares.

```byld,edition2027
View Main() {
    inject Theme as t

    Column #[bg: t.surface, p: 24, gap: 12, grow: 1] {
        Text("Settings") #[typo: t.headlineSmall, color: t.onSurface]
        Text("Changes are saved as you make them.") #[typo: t.bodyMedium, color: t.onSurfaceVariant]
    }
}
```

`inject Theme as t` reads the app's theme. Every colour above follows it,
dark scheme included, and the theme itself is declared in `byard.toml`. See
[themes, colours and fonts](../theming.md).

<div class="exercise">

### Exercise 4: a primary action

Add a box under the texts that reads `Save`, filled with the theme's `primary`
colour, with its lettering in `onPrimary` and the corner `t.cornerSm`.

<details>
<summary>A solution</summary>

```byld,edition2027
View Main() {
    inject Theme as t

    Column #[bg: t.surface, p: 24, gap: 12, grow: 1] {
        Text("Settings") #[typo: t.headlineSmall, color: t.onSurface]
        Text("Changes are saved as you make them.") #[typo: t.bodyMedium, color: t.onSurfaceVariant]
        Box #[bg: t.primary, radius: t.cornerSm, p: (10, 20), align_self: start] {
            Text("Save") #[typo: t.labelLarge, color: t.onPrimary]
        }
    }
}
```

</details>
</div>

## byld first, Rust when you need it

Write the interface and what it does in byld: state, lists, network calls,
JSON and storage are all there (see [data and I/O](../data-and-io.md)). Reach
for Rust when you need something byld does not do, such as a database, a
protocol that is not HTTP, or drawing code of your own. Then a
[controller](../rust-controllers.md) is a Rust struct your views call by name,
and the bindings between the two are generated.

Starting in byld keeps the first version small, and the views do not change
when a piece moves to Rust later: a call to a controller reads like a call to
a built-in capability.
