# Development

A working session with Byard, from an empty folder to a check that runs on
every push. Each part uses one command; [the dev loop](../dev-loop.md) and the
[CLI reference](../cli-reference.md) have every flag.

## Start a project

```sh
byard new tally
cd tally
byard dev
```

`byard new` writes `byard.toml`, `main.byd` and a `.gitignore`. `byard dev`
opens the window and watches the folder. Replace `main.byd` with this and save:

```byld,edition2027
View Main() {
    var count = 0

    Column #[bg: #F6F7F8, p: 32, gap: 16, align: center, grow: 1] {
        Text("{count}") #[color: #0E1217, size: 48]
        Row #[gap: 8] {
            Button("Add one") => count++
            Button("Reset") => count = 0
        }
    }
}
```

## Change it while it runs

Tap Add one a few times, then change `size: 48` to `size: 64` and save. The
number grows and keeps its value: an edit to what a view shows keeps its
state.

An edit to what a view declares, such as a new `var` or a changed parameter,
starts that view again, and only that view. You will see the count go back to
0 once.

<div class="exercise">

### Exercise 1: keep the state

With the app running and the count at 3, change the label `Add one` to `Add`
and save. Then add `var step = 1` under `var count = 0` and save again. Before
each save, say what you expect the count to be.

<details>
<summary>What happens</summary>

After the first save the count is still 3: only a text changed. After the
second it is 0: `Main` declares something new, so it starts again.

</details>
</div>

## Break it on purpose

Delete the closing brace of `Row` and save. The window keeps the last good
picture, blurred and darkened, with the errors in front of it. Put the brace back and the app
returns where it was.

A reload checks what it needs to draw. `byard check` checks the whole project,
including views that are not on screen and both sides of every `when`, so run
it before you commit:

```sh
byard check
```

<div class="exercise">

### Exercise 2: what check finds

This file draws, but `byard check` reports a mistake in it. Find it before you
run the check, then run it.

```byld,fails,edition2027
View Main() {
    var signed_in = false

    Column #[p: 24, gap: 12] {
        when signed_in {
            Text("Welcome back") #[colour: #0E1217]
        } else {
            Button("Sign in") => signed_in = true
        }
    }
}
```

<details>
<summary>What it says</summary>

```diagnostic
error[UnknownAttribute]: unknown attribute `colour`
```

The attribute is on a text that is drawn only after signing in, so the window
looks right at first. `check` lowers both sides of the `when`.

</details>
</div>

## Take a picture

```sh
byard shot -o tally.png
```

`byard shot` runs the app with no window and writes a PNG. It takes the same
inputs a person would give, in order, so a picture can show the app after an
interaction:

```sh
byard shot --size 400x300 --tap 150,126 --tap 150,126 -o two.png
```

Pictures are how you check a change you cannot see in a test: a colour, a
spacing, a scheme. `--dark` and `--light` force the scheme.

<div class="exercise">

### Exercise 3: three taps

Take a picture of the counter after three taps on Add one, in the dark scheme.
`--size` and `--tap` are in logical points. `--a11y tree.txt` writes where
every control is, as a line like `Button "Add one" @ x,y WxH`.

<details>
<summary>A solution</summary>

Ask for the tree first, at the size of the picture:

```sh
byard shot --size 400x300 --a11y tree.txt
```

It has `Button "Add one" @ 99,106 106x40`, so the button's centre is at
152,126. Tap anywhere inside it three times:

```sh
byard shot --size 400x300 --dark --tap 150,126 --tap 150,126 --tap 150,126 -o three.png
```

The number in the picture reads 3. If it reads 0, the point missed the
button: a tree written with the same taps says `Label "0"`.

</details>
</div>

## Lay it out the same way

```sh
byard fmt
```

`byard fmt` gives every `.byd` file one layout, so a diff shows what changed and
not how it was indented. `byard fmt --check` changes nothing and exits with 1
when a file is not formatted, which is what CI wants.

## Test what a screen says

`byard test` runs scenarios from `tests/*.toml`. Each one draws a view, taps
and types as `shot` does, and checks the accessibility tree: the names and
values a screen reader would be told. It needs no window and no GPU.

```toml
[[test]]
name = "adding counts up"
steps = [
    { tap = 'Button "Add one"' },
    { tap = 'Button "Add one"' },
]
expect = ['Label "2"']
```

Save it as `tests/counter.toml` and run `byard test`. A `Text` is a `Label` in
the tree, as a screen reader names it. A failing test prints the tree it saw,
so you can tell a wrong name from a wrong value.

## Check every push

The same three commands make a CI job. This one is for GitHub Actions:

```yaml
name: check
on: [push, pull_request]
jobs:
  byld:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - run: cargo install byard --locked
      - run: byard check
      - run: byard fmt --check
      - run: byard test
```

`check` and `fmt` read files only. `test` draws without a GPU. None of them
opens a window, so they run on a server.
