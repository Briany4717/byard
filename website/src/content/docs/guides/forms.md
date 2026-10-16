---
title: Forms and text input
description: Text fields, toggles, sliders, checkboxes and radio buttons, bound to state, with keyboard focus and input methods.
---

Every input binds to a variable with `bind:`, and writes it as the user
types, toggles or drags:

```byld
View Main() {
    var name = ""
    var notify = true
    var volume = 0.5
    var agree = false
    var plan = "free"

    Column #[gap: 14, p: 24, width: 320] {
        TextField #[bind: name, placeholder: "Your name"]
        Row #[gap: 8, align: center] {
            Toggle #[bind: notify]
            Text("Notifications")
        }
        Slider #[bind: volume, min: 0.0, max: 1.0, step: 0.1]
        Row #[gap: 8, align: center] {
            Checkbox #[bind: agree, width: 20, height: 20]
            Text("I agree")
        }
        Row #[gap: 8, align: center] {
            RadioButton #[bind: plan, value: "free", width: 20, height: 20]
            Text("Free")
            RadioButton #[bind: plan, value: "pro", width: 20, height: 20]
            Text("Pro")
        }
        Text("{name} · {volume:.1} · {plan}")
    }
}
```

Radio buttons that bind the same variable form a group: selecting one
deselects the others.

## Events

| Element | Events |
|---|---|
| `TextField` | `input` (every keystroke), `change`, `submit` (Enter), `key_down`, `key_up` |
| `Toggle`, `Checkbox`, `RadioButton`, `Slider` | `change`, `key_down`, `key_up` |

```byld
View Main() {
    var query = ""
    var edits = 0
    var sent = ""
    TextField #[bind: query, placeholder: "Search",
                input => edits++, submit(text) => sent = text]
}
```

`input` and `change` run after every edit (typed text, Backspace, Delete, a
committed composition) and see the value already written; `submit` runs on
Enter. A handler can name what it is told: `input(text) => search(text)`.

## How a field looks

A field takes the layout and decoration attributes of any element, and its
own text style: `color:` for what is typed (the placeholder is the same colour,
fainter), `p:` for where the text starts, and `typo:` or `size:` for its type.
`grow: 1` fills its row.

```byld
View Main() {
    inject Theme as t
    var city = ""
    Row #[p: 20, gap: 8] {
        TextField #[bind: city, placeholder: "Search for a city", grow: 1, height: 44,
                    bg: t.surfaceContainer, radius: 22, p: (horizontal: 18),
                    color: t.onSurface, typo: t.body]
        Button("Go")
    }
}
```

## Validation

`invalid: true` marks a field, and `on invalid { ... }` in its style shows it:

```byld
View Main() {
    var email = ""
    let field = style {
        border: 0x3C3C52, border_width: 1, radius: 8, p: (horizontal: 12), height: 40
        on invalid { border: 0xEF4444 }
        on focused { border: 0x3B82F6 }
    }
    TextField #[..field, bind: email, placeholder: "At least 3 characters",
                invalid: email != "" && email.len < 3]
}
```

## Focus and keyboard

Inputs are focusable: Tab moves focus, and `focus` / `blur` fire as it
arrives and leaves. `focused:` bound to a variable reads and sets it.

## Input methods

Text fields support input methods (IME) for Chinese, Japanese, Korean and
other scripts: the composition is drawn in place and becomes part of the
value only when the input method commits it, and the input method's candidate
window follows the caret.
