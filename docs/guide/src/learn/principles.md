# The Byard principles

Seven choices shape Byard. Each one is here with what it means for the code you
write, and a small thing to try that shows it.

## Nothing between the interface and the GPU

Your views, your Rust and the GPU. There is no web view, no browser engine, no
JavaScript runtime and no garbage collector. A frame is laid out by `taffy`,
its text shaped by `cosmic-text` and the whole frame drawn on the GPU by
`wgpu`.

For you this means one language for the interface and one for the rest, no
bridge to serialise through, and an app that does not pause to collect garbage
in the middle of an animation.

## The screen follows the state

A view says what is on the screen for its state. When a `var` changes, every
place that reads it follows, and nothing else is touched.

```byld,edition2027
View Main() {
    var name = ""

    Column #[bg: #F6F7F8, p: 24, gap: 12, align: start, grow: 1] {
        TextField #[bind: name, placeholder: "Your name", width: 220, color: #0E1217]
        Text(name == "" ? "Hello" : "Hello, {name}") #[color: #0E1217, size: 20]
        Text("{name.len} letters") #[color: #454E5A]
    }
}
```

There is no listener on the field and no code that sets the two texts. Each
text is written as a sum of `name`, and that is all it takes.

<div class="exercise">

### Try it: one more reader

Add a line that shows the name in capitals, and only while the name is longer
than three letters. Write it the same way: as what it shows, not as something
that happens when the name changes.

<details>
<summary>A solution</summary>

```byld,edition2027
View Main() {
    var name = ""

    Column #[bg: #F6F7F8, p: 24, gap: 12, align: start, grow: 1] {
        TextField #[bind: name, placeholder: "Your name", width: 220, color: #0E1217]
        Text(name == "" ? "Hello" : "Hello, {name}") #[color: #0E1217, size: 20]
        Text("{name.len} letters") #[color: #454E5A]
        when name.len > 3 {
            Text(name.toUpper()) #[color: #454E5A]
        }
    }
}
```

</details>
</div>

## A view never waits

A call to the network, to storage or to your own Rust starts the work on a
thread pool and returns at once. The window keeps drawing. When the answer
arrives, the arm you wrote for it runs, and it usually writes a `var`:

```byld,edition2027
type Ip = { ip: Str }

View Main() {
    inject Http as http

    var shown = "Asking"

    on mount => {
        http.get("https://api.ipify.org?format=json")
            ok res => shown = (res.json as Ip).ip
            err e => shown = "No answer: {e.message}"
    }

    Column #[bg: #F6F7F8, p: 24, grow: 1] {
        Text(shown) #[color: #0E1217, size: 20]
    }
}
```

There is no `await` and nothing to mark as asynchronous, because no line of a
view ever blocks. A slow server makes the text wait, never the window. See
[data and I/O](../data-and-io.md).

## Draw only what changed

Parts of a frame that did not change are not laid out or drawn again, and when
nothing moves, the app draws nothing at all. It waits for an input, a timer or
an answer to wake it. An animation that loops belongs to its element, so
removing the element stops the loop.

<div class="exercise">

### Try it: watch an idle app

Run any example with `byard dev` and watch the status line at the bottom of
the terminal while you leave the window alone. Then move the pointer over a
button, and type in a field.

<details>
<summary>What to look for</summary>

The first figure on the line is frames per second, counted from redraws. Left
alone, the app draws nothing and that figure falls to 0. Hovering, typing or
an animation brings it back up for as long as something moves. The dot at the
start of the line lights while anything is animating.

</details>
</div>

## Checked before it runs

`byard check` reads a whole project without opening a window: every name,
every type, every attribute, every view, including screens that are not
showing and both sides of every `when`. A misspelt name or a wrong type is an
error with a line and a suggestion, not a blank screen later. It is what CI
runs, and it is why every sample in this guide is a test.

```byld,fails,edition2027
View Main() {
    var count = 0
    Button("{count} taps") => count = count + "1"
}
```

<details>
<summary>What it says</summary>

The text `"1"` cannot be added to an `Int`, and `check` says so at the line,
before anyone taps the button.

</details>

## byld for the interface, Rust for the rest

byld is small and made for interfaces: views, state, styles, motion, and the
network and storage an app needs. Everything else is Rust. A controller is a
plain Rust struct your views call by name, a native view is a Rust type that
draws itself, and the bindings between them and byld are generated. Many apps
never need the Rust half.

## Yours to ship

Byard is free software under the MIT license or the Apache License 2.0, at
your choice, and an app you build with it is yours. `byard build` and
`byard bundle` make a binary and a package for your platform. See
[shipping](../shipping.md).
