---
title: State and data
description: Hold state in a view, derive values from it, show lists, and change data without mutating it.
---

State lives in the view that owns it. When it changes, only what reads it is
recomputed: there is no diffing of the whole view.

## Variables and derived values

```byld
View Main() {
    var price = 12.5
    var quantity = 2
    let total = price * quantity

    Column #[gap: 8, p: 24] {
        Text("Total: {total:.2}")
        Button("One more") => quantity++
    }
}
```

`total` is recomputed when `price` or `quantity` changes, and only then.

## Lists

```byld
View Main() {
    var todos = [
        { id: 1, text: "Buy milk", done: false },
        { id: 2, text: "Call Ana", done: true }
    ]
    let open = todos.filter(t => !t.done)

    Column #[gap: 6, p: 24] {
        Text("{open.len} open")
        for t in todos {
            Row #[gap: 8,
                  tap => todos = todos.map(x => x.id == t.id ? { ..x, done: !x.done } : x)] {
                Text(t.done ? "●" : "○")
                Text(t.text)
            }
        }
    }
}
```

Data is never changed in place: `todos.map(...)` returns a new list and the
assignment replaces the old one. That is what lets Byard know exactly what
changed.

## Passing state down, and events up

A child view receives values as parameters and reports back through callback
parameters. A callback's type lists what it passes up (`Fn(Int)`), and the
caller's block names those values between bars: `{|v| n = v}`. `{|_|}` is a
callback that ignores its value, a useful default.

```byld
View Stepper(value: Int, on_change: Fn(Int) = {|_|}) {
    Row #[gap: 8, align: center] {
        Button("−") => on_change(value - 1)
        Text("{value}")
        Button("+") => on_change(value + 1)
    }
}

View Main() {
    var n = 3
    Stepper(value: n, on_change: {|v| n = v})
}
```

## Two-way binding

Input elements bind to a variable with `bind:`, and write it as the user
types, drags or toggles. See [Forms and text input](/guides/forms/).

## Data from outside

State that comes from the network or disk arrives through a controller's
`ok` arm. See [Networking and storage](/guides/networking/).
