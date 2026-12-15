# Learning byld

One small app grows a step at a time: a row of tags, then a field to add more,
then a key with its own style, then tags that arrive in amber and dry to ink.
Each step is a whole `main.byd`. Paste it, save, and look at the window before
you read on.

## Step 1: views

```byld,edition2027
View Main() {
    Row #[bg: #F3F1EC, p: 24, gap: 8, align: start, grow: 1] {
        Tag("Draft")
        Tag(label: "In review", tint: #45474D)
    }
}

View Tag(label: Str, tint: Color = #101114) {
    Box #[bg: tint, radius: 2, p: (4, 10)] {
        Text(label) #[color: #F3F1EC, size: 13]
    }
}
```

A view is a function that returns what to draw. `Main` is where the app starts,
and it calls `Tag` twice. `Tag` takes a label and a colour, and the colour has a
default, so the first call leaves it out. The second names both arguments, which
reads better once there is more than one.

An element is a name, its content in parentheses, its attributes between `#[`
and `]`, and its children in braces. `Row`, `Box` and `Text` come with the
engine; `Tag` is yours, and you call it the same way.

<div class="exercise">

### Exercise 1: an amber tag

Add a third tag, `Ready`, on amber (`#E8A300`). White or paper lettering is hard
to read on amber, so the tag needs ink lettering (`#101114`): give `Tag` a
parameter for it, with paper as its default, so the other two calls stay as
they are.

<details>
<summary>A solution</summary>

```byld,edition2027
View Main() {
    Row #[bg: #F3F1EC, p: 24, gap: 8, align: start, grow: 1] {
        Tag("Draft")
        Tag(label: "In review", tint: #45474D)
        Tag(label: "Ready", tint: #E8A300, ink: #101114)
    }
}

View Tag(label: Str, tint: Color = #101114, ink: Color = #F3F1EC) {
    Box #[bg: tint, radius: 2, p: (4, 10)] {
        Text(label) #[color: ink, size: 13]
    }
}
```

</details>
</div>

<div class="exercise">

### Exercise 2: read the error

This file does not check. Run `byard check` on it, or save it with `byard dev`
running, and fix what it reports.

```byld,fails,edition2027
View Main() {
    Row #[p: 24, gap: 8] {
        Tag(lable: "Draft")
    }
}

View Tag(label: Str) {
    Text(label)
}
```

<details>
<summary>What it says, and the fix</summary>

```diagnostic
error[UnknownParam]: `Tag` has no parameter `lable` (did you mean `label`?)
error[MissingParam]: missing required argument `label` for view `Tag`
```

Two errors from one typo: `lable` is not a parameter, and so `label`, which is
required, was never given. Write `Tag(label: "Draft")`, or `Tag("Draft")`.

</details>
</div>

## Step 2: state

```byld,edition2027
View Main() {
    var tags = ["Draft", "In review"]
    var name = ""

    Column #[bg: #F3F1EC, p: 24, gap: 16, align: start, grow: 1] {
        Row #[gap: 8] {
            for tag in tags key tag { Tag(tag) }
        }
        Row #[gap: 8, align: center] {
            TextField #[bind: name, placeholder: "New tag", width: 160, color: #101114]
            Button("Add") => {
                tags = tags.push(name)
                name = ""
            }
        }
    }
}

View Tag(label: Str, tint: Color = #101114) {
    Box #[bg: tint, radius: 2, p: (4, 10)] {
        Text(label) #[color: #F3F1EC, size: 13]
    }
}
```

`var` is a value the view keeps, and changing it changes the screen. Nothing
tells the row of tags to update: it reads `tags`, so it follows `tags`.

The field is bound to `name`, so typing writes `name` and writing `name`
clears the field. The button's action, after `=>`, adds the name to the list
and empties the field. A list is a value, so `push` gives a new list and the
action writes it back.

`for tag in tags key tag` draws one `Tag` per item. The `key` says which row is
which when the list changes, so a row keeps its own state when others come and
go.

<div class="exercise">

### Exercise 3: no empty tags

Pressing Add with nothing typed adds an empty tag, and typing `Draft` again adds a
second one. Change the action so that it adds the name only when it has text in
it once the spaces around it are taken off, and only when no tag has that name.

<details>
<summary>A solution</summary>

```byld,edition2027
View Main() {
    var tags = ["Draft", "In review"]
    var name = ""

    Column #[bg: #F3F1EC, p: 24, gap: 16, align: start, grow: 1] {
        Row #[gap: 8] {
            for tag in tags key tag { Tag(tag) }
        }
        Row #[gap: 8, align: center] {
            TextField #[bind: name, placeholder: "New tag", width: 160, color: #101114]
            Button("Add") => {
                let tag = name.trim()
                if tag != "" && !tags.contains(tag) {
                    tags = tags.push(tag)
                }
                name = ""
            }
        }
    }
}

View Tag(label: Str, tint: Color = #101114) {
    Box #[bg: tint, radius: 2, p: (4, 10)] {
        Text(label) #[color: #F3F1EC, size: 13]
    }
}
```

`let` inside an action names a value for the lines after it. `if` needs braces
around its branch.

</details>
</div>

<div class="exercise">

### Exercise 4: remove a tag

Make a tap on a tag remove it. `Tag` should not know about the list: give it a
callback parameter, and let `Main` say what a tap does.

<details>
<summary>A solution</summary>

```byld,edition2027
View Main() {
    var tags = ["Draft", "In review"]
    var name = ""

    Column #[bg: #F3F1EC, p: 24, gap: 16, align: start, grow: 1] {
        Row #[gap: 8] {
            for tag in tags key tag {
                Tag(tag, on_tap: { tags = tags.filter(|t| t != tag) })
            }
        }
        Row #[gap: 8, align: center] {
            TextField #[bind: name, placeholder: "New tag", width: 160, color: #101114]
            Button("Add") => {
                tags = tags.push(name)
                name = ""
            }
        }
    }
}

View Tag(label: Str, tint: Color = #101114, on_tap: Fn() = {}) {
    Box #[bg: tint, radius: 2, p: (4, 10), tap => on_tap()] {
        Text(label) #[color: #F3F1EC, size: 13]
    }
}
```

The braces passed as `on_tap` run where they are written, in `Main`, so they can
change `tags`. `Tag` only calls them. A default of `{}` makes the callback
optional.

</details>
</div>

## Step 3: styles

```byld,edition2027
View Main() {
    var tags = ["Draft", "In review"]
    var name = ""

    let key = style {
        bg: #FBFAF7, border: #64666C, border_width: 1.5
        radius: 2, p: (8, 14)
        on hover { bg: #E8E5DD }
        on pressed { translate: (0, 2) }
    }

    Column #[bg: #F3F1EC, p: 24, gap: 16, align: start, grow: 1] {
        Row #[gap: 8] {
            for tag in tags key tag { Tag(tag) }
        }
        Row #[gap: 8, align: center] {
            TextField #[bind: name, placeholder: "New tag", width: 160, color: #101114]
            Box #[..key, tap => {
                tags = tags.push(name)
                name = ""
            }] { Text("Add") #[color: #101114] }
        }
    }
}

View Tag(label: Str, tint: Color = #101114) {
    Box #[bg: tint, radius: 2, p: (4, 10)] {
        Text(label) #[color: #F3F1EC, size: 13]
    }
}
```

A style is a set of attributes with a name. `..key` spreads it into the box,
as if the attributes were written there. A style also says how an element
reacts: `on hover` while the pointer is over it, `on pressed` while it is held
down. The box replaces the button, so the key looks the way this app wants.

<div class="exercise">

### Exercise 5: a style for the tags

`Tag` writes its look inline. Move it into a style named `chip` inside `Tag`,
and make a tag sink 2 px while it is pressed, as the key does. The box keeps
`bg: tint`, since that changes from tag to tag.

<details>
<summary>A solution</summary>

```byld,edition2027
View Main() {
    Row #[bg: #F3F1EC, p: 24, gap: 8, align: start, grow: 1] {
        Tag("Draft")
        Tag(label: "In review", tint: #45474D)
    }
}

View Tag(label: Str, tint: Color = #101114) {
    let chip = style {
        radius: 2, p: (4, 10)
        on pressed { translate: (0, 2) }
    }

    Box #[..chip, bg: tint] {
        Text(label) #[color: #F3F1EC, size: 13]
    }
}
```

What is written beside a spread adds to the style, so each tag keeps its own
colour.

</details>
</div>

## Step 4: motion

```byld,edition2027
View Main() {
    Row #[bg: #F3F1EC, p: 24, gap: 8, align: start, grow: 1] {
        Tag("Draft")
        Tag(label: "In review")
    }
}

View Tag(label: Str, tint: Color = #101114) {
    Box #[bg: tint with anim.easeIn(1600ms), radius: 2, p: (4, 10)] {
        on enter { bg: #E8A300 }
        Text(label) #[color: #F3F1EC with anim.easeIn(1600ms), size: 13] {
            on enter { color: #101114 }
        }
    }
}
```

`with` and an animation after a value make the property move to it instead of
jumping. `on enter` gives the values an element has on its first frame, so each
tag starts amber with ink lettering and moves to ink with paper lettering over
1.6 seconds: new ink, drying.

<div class="exercise">

### Exercise 6: a tag that leaves

Start from your answer to exercise 4, where a tap removes a tag. Make a removed
tag fade out over 160 ms instead of vanishing.

<details>
<summary>A solution</summary>

```byld,edition2027
View Main() {
    var tags = ["Draft", "In review", "Ready"]

    Row #[bg: #F3F1EC, p: 24, gap: 8, align: start, grow: 1] {
        for tag in tags key tag {
            Tag(tag, on_tap: { tags = tags.filter(|t| t != tag) })
        }
    }
}

View Tag(label: Str, tint: Color = #101114, on_tap: Fn() = {}) {
    Box #[bg: tint, radius: 2, p: (4, 10), tap => on_tap()] {
        on leave { opacity: 0.0 with anim.ease(160ms) }
        Text(label) #[color: #F3F1EC, size: 13]
    }
}
```

`on leave` gives the values an element moves to when it goes, here when the
`for` loses its row. It stays on screen until the motion ends, and takes no
taps meanwhile.

</details>
</div>

## Where to go next

Each step has a chapter of its own: [views and parameters](../views-and-parameters.md),
[state](../state.md), [styling](../styling.md) and [motion](../motion.md). The
[building principles](building.md) put the pieces together into an app.
