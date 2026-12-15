# Learn

Four short courses, each with exercises. Read them in any order once Byard is
[installed](../getting-started.md), and keep a project open beside you: every
exercise is something to type, save and see.

<div class="cards">

- [**Learning byld**](byld.md) One small app, a row of tags, grows a step at a
  time: views, state, styles and motion.
- [**Building principles**](building.md) How a Byard app is put together: small
  views, state where it is used, values down and actions up, the theme in place
  of literals.
- [**Development**](development.md) A working session from `byard new` to a
  check in CI: the reload, the errors, pictures and the formatter.
- [**The Byard principles**](principles.md) Why Byard is built the way it is,
  and how each choice shows in the code you write.

</div>

## How the exercises work

An exercise says what to change and what you should see. Most start from the
code above them. Try it first, then open the solution under it.

Every solution is checked by the guide's tests, like every other sample here,
so a solution that compiles is one you can paste. The exercises are written for
a project made by `byard new`, which uses the newest edition of the language.

To work through them, make one project and keep it:

```sh
byard new learn
cd learn
byard dev
```

Paste each sample into `main.byd`, replacing what is there, and save. The window
follows.
