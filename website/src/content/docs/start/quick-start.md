---
title: Quick start
description: Create a project, open it with live reload, and change it while it runs.
---

## Create a project

```sh
byard new hello_app
cd hello_app
```

That writes three files:

```
hello_app/
  byard.toml   # the project: its name and the file it starts from
  main.byd     # the app's view
  .gitignore
```

## Run it

```sh
byard dev
```

A window opens with a counter, a button and a text field. The terminal shows
one status line with the frame time and what the last frame cost.

## Change it while it runs

Open `main.byd`. It holds one view:

```byld
View Main() {
    var count = 0
    var label = "hello"

    Column #[gap: 20, p: 32, align: center, justify: center] {
        Text("{label}, tapped {count} times") #[size: 24, color: 0xFFFFFF]

        Button("Tap me") #[bg: 0x3B82F6, radius: 8, p: (vertical: 10, horizontal: 20),
                           color: 0xFFFFFF, weight: bold] => count++

        TextField #[bg: 0x374151, radius: 6, p: (horizontal: 12), height: 36,
                    color: 0xFFFFFF, bind: label]
    }
}
```

Tap the button a few times, then change `0x3B82F6` to `0x10B981` and save. The
button turns green and the count stays where it was: a reload keeps every
`var` whose declaration did not change.

Now make a mistake: delete the closing `"` of `"Tap me"` and save. The window
keeps showing the last good version behind an overlay with the error, and the
terminal prints it with the line and a caret under the problem. Fix it and the
overlay goes away.

## What just happened

- `var count = 0` is **state**. `count++` in the button's action changes it,
  and the `Text` that reads it updates. Nothing else is recomputed.
- `#[...]` holds an element's **attributes**. `gap`, `p` and `align` lay out
  the column; `bg`, `radius` and `color` paint.
- `=> count++` is the button's **action**, what runs when it is pressed.
- `bind: label` connects the field to the variable in both directions.

## Next

[Your first app](/start/first-app/) builds something with several views,
a theme and data from the network.
