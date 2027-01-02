# Changelog

All notable changes to Byard will be documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/).
Byard uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

<!-- When writing entries use these categories:
     Added / Changed / Deprecated / Removed / Fixed / Security -->

## [Unreleased]

### Added

- **Iris in Spanish.** Switch between English and Spanish in Settings without closing your project. Search for actions and settings in either language, with or without accents.
- **Translations with `App::words`, `byard::Words`, and `byard::Catalog`.** Provide a `Catalog` of `.byd` string translations through `Words` to show an app in another language and switch languages at runtime while keeping view state.
- **Installers for Iris.** A release has a `.deb` for Debian and Ubuntu and an installer for Windows that asks for no administrator, each with `byard` and the language server beside Iris. On Windows Iris opens no console, for itself or for what it runs, and when it cannot open at all it writes why in its data folder.
- **Say what you think, in Iris.** A form makes one page with a person's words, their pictures and some numbers, all of it on the screen before it is written, for them to give to whom they want. Iris sends nothing, and counts how it is used only for who says yes, in a file on their computer.
- **First steps in Iris.** The first project a person opens shows where to press: a picture of a view, its attributes, the code, Run and the search, one tip at a time beside each. Doing what one says brings the next, and they are not shown again unless asked for.
- **The files of a project from Iris's tree.** A right press on a row, or **+** over it, makes a file or a folder, renames one, puts it in the system's trash or shows it in the file manager. A new `.byd` file begins with a view named after it, what is open keeps its tab under its new name, and the `entry` of `byard.toml` follows a rename.
- **Create a project in Iris.** The start screen asks for its name, shows the folder it would go in and lets you choose what it begins as: a screen, a list that is kept, or nothing yet. It opens when it is made. **Create a project** is also in the menu under the project's name and in the search.
- **`byard new --starter`.** `screen` is a view of yours with two previews and is what `byard new` writes now, `list` a list that is kept between runs, and `blank` the window and a word in it. They take their colours from the theme, so they follow light and dark.
- **Estela, a studio for icons and drawings (RFC-0092).** `byard estela` (or `cargo run --release -p estela`) opens a sheet painted by the engine itself: shapes, a pen and a pencil, joints and effects that stay editable, colours for light and dark, icons with their weights and their drop, and poses with springs between them. Its icon is a drop and the echoes of its way, and its loader begins and ends in it. A PNG, JPEG or WebP can sit under the sheet to trace, never exported with the drawing, and when the open file changes on disk Estela reloads it (with `Mod+Z` to go back) or asks which to keep if there are unsaved edits. What you draw comes out as a byld view, an SVG or a picture, and can be written again to your project each time it is saved. The guide has a chapter for it.

- **`EventCtx::capture_pointer` for a native view.** A view that asks for it on a `PointerDown` gets every move of that pointer and its release, over another element or out of the window, so a drag that leaves the view is not lost.
- **The inbox (RFC-0098).** `Mail` has the newest letters of the person's accounts and says when one arrives, over IMAP and with no asking again. A view reads a letter, saves its files, marks it and archives it. The accounts are in the person's own settings, with the program that writes each password in place of it.
- **An app in a panel (RFC-0097).** `AppView #[src: "apps/notes"]` shows another app in a view, in a process of its own: one that hangs or fails takes nothing with it. It has no window and no graphics card, and what it draws is drawn by the program around it. An app that was built can be shown with the feature `inside`. Also, the picture of an icon goes to the graphics card once and not in every frame.
- **Films and cameras (RFC-0096).** `Video #[src: path]` plays a file, an address of the web or `/dev/video0` in a view, with the library of the mpv that is installed. It draws a frame as large as it is shown, when there is another, and none while it is out of sight. `seek` and `save` are its commands.
- **A terminal (RFC-0095).** `TerminalView #[command: ["vim", path]]` runs a program in a terminal and draws its screen, for `vim`, `htop` or a shell, with its colours, its scrollback, selection and the pointer. It runs what `[desktop.processes] allow` lets. It has no thread of its own, and costs nothing while the program is quiet.
- **Text and events from a native view (RFC-0039).** `cx.text` writes a line in `render`, in the pass a `Text` is drawn in, `cx.measure_text` says how big it is, and `cx.raise` runs the element's handler for one of the view's `#[event]`s, which could be declared and never raised.
- **A lock screen of your own.** A `Panel` in the `lock` layer locks the session through `ext-session-lock-v1` and covers its screen, for as long as the program has one. Unplugging a screen or the end of the program does not unlock it. The `Login` service asks PAM whether a password is the one of the person who is here.
- **The windows and the workspaces of the compositor (RFC-0083).** `OpenWindows` lists the windows of every program and activates, closes, minimises or maximises one, and `Workspaces` lists the workspaces, goes to one and sends a window there. They read `wlr-foreign-toplevel-management` and `ext-workspace`, and Hyprland's own sockets for what those leave out. Nothing is polled and neither has a thread.
- **A list that lets the pointer through between its pieces.** `input: content` on a `ScrollView` takes presses and the wheel only where something it holds is, so notifications down the side of a screen leave the window under them usable. A `Panel`'s `input: auto` follows it.
- **The numbers of a curve may change.** `anim.spring(stiffness: k, damping_ratio: 1.0 - bounce)` and `anim.ease(ms)` take any expression, so a program can let a person say how much things bounce and how fast they go. They had to be written out.
- **A password in a `TextField`.** `secret: true` draws a dot for each character and keeps the text from the clipboard, from screen readers, which say it is a password and how long it is, and from what the input method learns. `frame::TextInputState` has a `secret` for a host of its own.
- **A caret the program moves.** `caret: at` on a `TextField` is where its caret is, and `caret: (from, to)` what is selected. The `var`s are read and written, an action that writes the text leaves the caret where they say, and the selection shows without focus, for the result of a search.
- **`selectable: true` on a `Text`.** The pointer selects in it, two presses take a word and three a line, and `mod+c` copies. Only the text something is selected in keeps its glyphs.
- **Refraction Shell, a shell whose apps have no windows.** `examples/refraction_shell` draws the frame, the bar, the launcher and its apps in one surface a screen. What an app shows is loose pieces over the other programs, with nothing behind them, and what it is worked with comes out of the frame. It has the 21 apps of a desktop, from files, a browser and settings to a terminal, a calendar and Little Iris, a light text editor. Any of them can fill the screen and stay in loose pieces. The launcher is the sun of glass of its wallpaper with every app round it, larger the nearer they are to the pointer. Super shows the letter of everything that is pressed, each app is worked with from the keyboard or by gestures of the touchpad, and every part goes on the side one wants. It says hello the first time, its wallpapers follow the hour, and its settings reach the network, the sound and the windows of Hyprland.
- **`byard-compositor`, for an app that is the whole desktop.** It speaks Wayland with programs and gives byld three native views: `ClientSurface` draws one of their windows, menus or panels like any other element, `ClientScreen` is a screen they see, and `ClientCursor` the pointer they draw. The `ClientWindows` controller says what is open and moves it: windows float, split the screen or wait small at a side, on as many desktops as one wants. It runs in a window of another session, or from a console on all the screens there are, where the app's own buffers are what the screen shows. Programs of X11, games that hold the pointer, input methods, fingers, screen lockers and recorders work in it. `examples/compositor` is a desktop made of it, with Refraction Shell in the same process.

- **`refract`, glass with a thick edge.** What is behind an element is bent at its edge, by as many pixels as you say, and less and less towards the middle. It goes with `blur` and `backdrop_tint`, or alone as clear glass, and follows the element's corners, its turns and its animations.

- **`fuse` on a `ZStack`.** Children that share a place, a drawer over the bar it comes out of, can be one surface. It was an unknown attribute there.

- **`RenderCtx::set_cursor` for a native view.** The cursor over a view can change as the view draws, under a pointer that is still. Before, it only changed with an event.

- **`RenderCtx::capture` for a native view.** It gives the view a copy in memory of what its window shows, of the frame it asks in or of the next that has something new. Nothing is read back from the GPU until somebody asks.

- **`RenderCtx::draw_texture_part` for a native view.** It draws a part of a texture, cut to rounded corners, and reads its fourth byte as what it is: straight, premultiplied, as another program's window arrives, or nothing at all. `RenderCtx::external_support` says what buffers the device can import.

- **A native view hears the pointer leave it.** It gets a `PointerExit` when the pointer goes to another view, to something drawn over it or out of the window, which it only heard as silence. One with a `loose_keys` prop takes the keys nothing has the focus for, and a view with the keys is told when the window loses them. The keys with no name come too, a modifier by itself or a dead key, with their place on the board.

- **`EventCtx::capture_pointer` for a native view.** A view that asks for it on a `PointerDown` gets every move of that pointer and its release, over another element or out of the window, so a drag that leaves the view is not lost.

- **Back and Forward from inside a text.** An arrow with `mod+alt` held is not one of a field's keys any more, nor of a `CodeEditor`'s, so a program's shortcut on it works with the caret in one.

- **A debugger in Iris (RFC-0090).** Press beside a line and a program of the project stops there, with the calls it is in, what each of them knows and the expressions you watch. It goes on a line, a call or a stop at a time, stops only when something is so if you say what, and stops at a panic. It debugs what Run runs or one test, with the `lldb-dap` or `gdb` your computer has.
- **`gutter_tap(g) =>` and pins in a `CodeEditor`.** The element says beside which line it was pressed, and `code::Buffer::set_pins` fixes marks of an app's own to lines, which follow them as the text is edited.

- **The Rust half of a project in Iris (RFC-0089).** `rust-analyzer` completes, corrects, renames and goes to where things are declared and used, also in libraries. `cargo` checks, builds, runs and tests from the window, with what it says in the problems and in a panel under the code, and each test has a mark beside it that runs it and says how it went. An app with controllers runs with Run now, and a folder with only a `Cargo.toml` opens. Nothing of a project runs until you trust it.

- **Plugins for Iris (RFC-0088).** A folder with a `plugin.toml` adds themes, the colours of a language, snippets, programs run from the search or with a key, and panels written in byld beside the attributes. **Plugins** makes one that works to begin with, adds one from a folder or a git address, and shows each save at once. Nothing a plugin asks for runs until you say yes to it, word by word.
- **Snippets in a `CodeEditor`'s documents.** `code::Buffer` takes a snippet as VS Code writes it: `Tab` and `Shift+Tab` go through its places, and those with one number change together.
- **Nineteen more languages in Iris's code.** From C and Go to SQL and YAML, they have colours, comments and indentation of their own, each in a small file.
- **`App::project_dir` and `Interpreter::set_theme_colors`.** The folder an app's views are read from, and the colours over a theme written from Rust, for an app that hosts another program's views.
- **Settings for Iris.** More than 150, under the names Zed gives them, in a panel that finds one by any word of it: the caret, the lines and the guides, indentation, pairs, completion, finding, saving by itself, the tabs, the panels and the keys of every action, which you press to choose. They are one `settings.json`, with comments if you want, and a project may have its own over yours, and a language its own over both. What you had not saved is there the next time, a regular expression finds and replaces, and a file can be one not to write.
- **`chord(c) =>`** is told the keys that are pressed as a `shortcut` writes them, `"mod+shift+k"`, and keeps them from running one, for a field where a person chooses the keys of something.
- **What a person chooses of a `CodeEditor` (RFC-0087).** The shape of the caret and how it moves, numbers counted from it, guides of the indentation, brackets coloured by depth, spaces drawn, lines at a column, long lines cut in rows, a small picture of the code, marks beside the scroll bar, how far and how fast it scrolls, and text dragged to another place. A document takes how it is typed in: what goes round a selection, how far in a new line begins, whether a comment goes on and whether what is pasted fits where it is put.
- **`window.focused`** is whether a window of the program has the keyboard, for an app that saves when you go to another one or pales while it is behind.
- **Keys a person chooses.** `shortcut "mod+f" #[keys: chosen]` answers to the chord `chosen` says, while the app runs, and to none when it is empty.
- **A font of the computer.** `font: chosen` with a name worked out as the app runs may be a family that is installed, in the weight nearest to the one asked for.
- **Colours over a theme (RFC-0086).** A program puts colours over those of its theme while it runs: `t.darkColors = ["surface": "#2E3440"]`, and `t.lightColors` for the light scheme. Every token follows with the theme's cross-fade, and so does what Byard draws by itself. `[:]` puts them away.
- **`window.system_dark`** is whether the system asks for the dark, for an app that lets you choose among light, dark and the system's.
- **`App::data_dir`** keeps what `Store` saves in a folder you say, for an app that travels with its data, a test or a shot.
- **Themes for Iris.** Fourteen to choose from, tried on as you go through them, one for the light and one for the dark, following the system if you want. A theme of yours is a small TOML file: four colours are enough and the rest are mixed from them, and it changes on the screen when you save it. Themes made for Zed are read too.
- **Iris, which was Glowjar, in Byard's identity.** The design and inspection tool has a new name, an eye for an icon and an interface made again from nothing: one flat sheet for the work, the project at its left, and at its right the attributes of what is chosen or the app that runs. Azure is for what is chosen, and nothing shines or moves until a hand is near or something works, which the eye tells by going through the mark's forms. It opens in a small window with your projects and the apps that run, which gives way to the project's. `Mod+Z` takes back the last thing you did, on the canvas or in the code, in the order you did them. The command is `byard iris` or `iris`, the setting of the editors `byld.iris.path`, and `byld-lsp` calls its messages `byld/iris…`.
- **Byard Icons.** `assets/icons` has 186 icons drawn as one family, for `VectorIcon` or any page: strokes of 1.75 with round ends that melt where they meet, and a drop in some that can be lit on its own. They are written as lines in `icons.txt`, and `draw.swift` draws the files.
- **A shot of a program with windows.** `App::shot` draws an app that writes its own `Window`s as the first of them that is open, at its own size unless `size` says another, and the shot's gestures are that window's.
- **The title bar may be a condition.** `titlebar: framed ? visible : hidden` is followed while the window is open. It had to be written as one or the other.
- **A name on a view of yours.** `SaveButton() as save` names the element at that view's root, for an `anchor_to` or an `on save.hover`. A name may be inside a `when`, and `anchor_to: small ? few : more` picks between two.
- **The lint `shadowed-shortcut`.** The warning about a shortcut that a field being typed in keeps can be switched off in `[lints]`, for a program that wants it so.

- **An edge of light (RFC-0085).** `light` makes the edge of an element glow, with a bright rim, light inwards and a halo, and `hand_light` makes it answer the pointer, the keyboard's focus and a press with the theme's five lights. `light_look: clear` is the edge of glass, and `light_at` gathers the light at one place, for a selector. A window at rest draws no frames for it.
- **`aurora`, light while something works (RFC-0085).** `aurora: busy` on a container fills it with a soft light that falls from its top edge, drifts, and travels through the theme's five colours. It comes up and goes out by itself, and draws nothing once it is out. `aurora_light` is the colour it starts at.
- **Up to eight colours in a gradient.** `gradient: (stops: [a, b, c, d], at: [0, 0.2, 0.7, 1])` works wherever a gradient does: a box of any kind, a canvas shape's fill and stroke, and an `overlay`. Without `at` they are spread evenly.
- **A ramp along a path.** `stroke_gradient` on a `path` follows its line from the start to the end, round every corner and through a `morph`, with its caps in the colour of the end they are on.
- **An app has an icon from the start.** One whose `byard.toml` names no `icon` has Byard's, in its window, its bundle, its Linux launcher and its web page. On macOS an app that runs outside a bundle, with `cargo run` or `byard dev`, now shows its icon in the Dock.
- **Less motion for who asks for it.** Byard follows the system's setting on macOS, Windows, Linux and the web, also when it changes while the app runs: what would travel, grow or turn is at its goal at once, what repeats without end stays still, and colours still fade. `window.reduced_motion` reads it, `byard shot --reduced-motion` draws it, and a scenario says `reduced_motion = true`.
- **Every axis of a font counts in the layout.** A `variations: (wdth: 120)` is measured as it is drawn, so a wider text takes more room and wraps where its letters say.

- **Light and ramps on a `Canvas` shape.** `halo` puts light round the outline of a shape, in its own colour, and `gradient` is a ramp across its fill, as a `path` already had. Both follow a `morph` and a `fuse`. A shape has one ramp, so `gradient` beside `stroke_gradient` is `ConflictingGradients`. `ngon` takes `notch`, which rounds what is between its points.
- **`placeholder_color` on a `TextField`.** The words of an empty field can have a colour of their own instead of a fainter `color`.

- **Byld in the browser (RFC-0082).** `byard build --web` writes a project as a page any static host can serve: the same views and the same engine on a canvas, with WebGPU or, where a browser has none, WebGL2. The program is checked when it is built and the page refuses one of another version. Text fields work with input methods and phone keyboards, screen readers find every element, keys the program does not use stay the browser's, and a page at rest runs nothing. `Http` is the browser's `fetch` and `Store` is kept in the browser. A first visit downloads 1.9 MB with WebGPU and 2.6 MB with WebGL2. `byard` downloads the module once, so no Rust is needed. The guide has a chapter, *The web*. For a playground, `ci/playground.py` builds a module that also checks byld written in the page: `check(source)` says what `byard check` would and gives a program to run, and `replace` goes on with an edited one as `byard dev` does.

- **The guide's samples run in the page.** A whole program has a Run button in the guide and on the home page. It opens in the page's theme, light or dark, and goes on with each change you type; a mistake is told under the code, as `byard check` tells it. For this `check` takes `like`, a built bundle whose theme and fonts the program wears, and `run` takes `dark`.
- **A window has its theme's background behind it.** A program that wrote no `bg` was drawn over black, so in light its black text could not be read. The window is now cleared to the theme's `background`, or its `surface`, and follows a change of scheme. A `transparent` window, a panel and a popup still show what is under them. A `TextField` and a `VectorIcon` with no `color` take the theme's text colour, as a `Text` does; they were always white. The panel a tool draws where a native or a platform view goes shows on a light window too.

- **`Media` service (RFC-0083).** Follows MPRIS players on the Linux session bus (`status`, `player`, `players`, `position`, `toggle`, `next`, `previous`, `seek`, `raise`) while ignoring `playerctld`. Playback position is tracked locally from monotonic time with no polling and re-queried on seek, pause, track change, rate change or wake from suspend. Cover art accepts validated local `file://` regular files by default; `[desktop.media] remote_art = true` opts into fetching `https://` cover art up to 1 MiB, never from local network addresses, cached in a private directory. Reports `unsupported` on macOS and Windows.

- **`Power` service (RFC-0083).** Exposes UPower batteries (`battery` for the display device, `devices` for peripheral batteries excluding AC adapters and the display device), `power-profiles-daemon` profiles (`profiles`, `setProfile` on `org.freedesktop.UPower.PowerProfiles` or `net.hadess.PowerProfiles`), `/sys/class/backlight` backlights read without polling and written through logind `SetBrightness` (`backlights`, `setBacklight`), and logind session and machine actions (`lock`, `logOut`, `suspend`, `hibernate`, `restart`, `powerOff`; `lock` sends the lock signal and cannot know whether a lock screen is running). Reports `unsupported` on macOS and Windows.

- **Notifications in a shell of your own (RFC-0083).** `Notifications` makes a shell the program that shows the session's notifications on Linux, as the freedesktop specification 1.3 has it. `list()` has them all, and each says whether it is still `fresh`, so pop-ups and a centre are one list and a view has no timers. Actions reach their sender with an activation token, messages can be answered in place, and pictures come by name, by path or in the message. Texts arrive as plain text, and what a program can send has limits. When another program shows them already, `status()` says which, and the shell takes over when it ends. `[desktop.notifications]` in `byard.toml` has `timeout`, `keep` and `replace`. A package reads notifications only when its own dependency line names the service. See the `notifications` example.

- **Applications and desktop images (RFC-0083).** `Apps` follows installed desktop entries on Linux, searches them and launches a selected id or action. `Image` accepts themed icons and bounded pictures from desktop services. The new launcher example runs against the desktop or a scene.

- **Shells with no Rust (RFC-0083).** The new `byard-desktop` crate has services a view injects like any controller: `Clock` (the local time, when it turns), `Files` (a text, a JSON file or a directory, now and whenever it changes, and writing one whole), `Processes` (a program's output, whole or line by line), `Sockets` (a daemon's answers) and `Commands` (what other programs ask of yours). A project names those it uses under `[desktop] services` in `byard.toml`, and what they may read, write, open and run under `[desktop.files]`, `[desktop.sockets]` and `[desktop.processes]`; a call outside those lists ends with `denied` before anything starts. A dependency has the ones its line gives it with `services = […]`. `ServiceNotDeclared` and `ServiceNameTaken` say what to write, in `byard check` and in the editor. Nothing is polled and no service has a thread, and a program a view started ends with it. See the guide's *Desktop services* and the `desk_bar` example.

- **`Audio`, a service for the sound (RFC-0083 §7).** A view follows the output and the input programs use, every other one, and what plays and records, each with its volume, and calls `setVolume`, `changeVolume`, `setMuted`, `setDefault` and `route`. A slider can call `setVolume` as often as it moves: one write is on its way and the newest waits, what was asked is shown at once, and nothing older after it. An output that is pulled out gives way to the one the system chooses, and a sound server that restarts is found again. It speaks to PipeWire and to PulseAudio with no library of either, and says `unsupported` on macOS and Windows. See the guide's *Desktop services*.

- **`byard run` and `byard call`.** `byard run` runs a project that has no Rust as a finished app: it follows its files, keeps what runs when an edit does not check, and is the only instance of the project (`--replace` takes the place of another). `byard call desk volume 5` calls a command of an app that is running and prints its answer.

- **`--desktop <scene>`.** `byard dev`, `run`, `shot` and `test` can play the desktop from a JSON file, on any system, and `sample` comes with Byard. A scenario names one with `desktop = "…"`, changes what it says with a `desktop` step, and asks what was called with `expect_calls`; `byard check` compares the scenes that scenarios name with what the services are.

- **`App::with`.** An app takes what another crate offers in one call, as `App::new(…).with(byard_desktop::services())`. An app that does not depend on `byard-desktop` links none of it.

- **`#[byard_controller(follow = …)]`.** A controller can be told when the view is done with an item of its stream and with the calls it made for it.

- **`byard::bridge::Described`.** What a controller offers is a constant of its type, `T::DESCRIPTOR`, so Rust code can read it without making one. `#[byard_controller]` writes it.

- **`ArmWithoutController`.** An `err` or `ok` after a method of a value, as in `ok r => text = r.body.trim()` with an `err` on the next line, is told as what it is and with the braces that fix it.

- **`byard-dbus` (RFC-0083 §10).** A crate of its own for speaking D-Bus on Linux, on one task and tokio's socket: calls that end by a deadline, signals and who sends them in one stream, names owned and followed, interfaces served by a function, and one connection to each bus for the whole program (`byard_dbus::session()`, `system()`). It is empty on macOS and Windows.
- On Linux, enable `byard`'s `wayland` feature to register a Rust extension with `App::wayland`. Extensions can bind the same protocol on separate queues without sharing events. A panic disables the failing extension even if its teardown also panics. `screen()` follows the most recently entered output still occupied by a window, popup or panel, using a connected panel target only before the first enter. Await the last press's `ActivationToken` on any executor. Dropping the future cancels it, and a dropped request or app shutdown returns `ActivationError::Closed`.

- **`Network` and `Bluetooth` desktop services, and `#[byard(secret)]`.** `byard-desktop` adds `Network` (NetworkManager: connection state, reachability, VPN flag, deduplicated Wi-Fi list scanned only while open, join/leave, and radio control) and `Bluetooth` (BlueZ: adapter radio, devices with pairing and battery state, and connect/disconnect). Controller parameters marked `#[byard(secret)]` emit `"secret": true` in descriptors, are omitted from the inspector call log and scene call records, and are never echoed in invalid-argument errors.

- **Fused elements (RFC-0084).** `fuse: <px>` on a container draws the plain backgrounds of its own children as one surface: children of the same colour join where they come close, with a fillet of that radius, and children of different colours stay apart. The first child of a colour gives the joined body its border. A child whose background is translucent, a gradient, has a shadow or a backdrop blur, or is rotated draws it unfused, and a container fuses up to 16 children (`PerfWarning::TooManyFusedElements` beyond). `RenderFrame::reserve_fusion` and `fill_fusion` place the group before the children are walked, and the `CanvasShape` pipeline draws it in the new `GROUP_FUSE_ALIKE` mode with `CANVAS_SHAPE_BOX` members.
- Mark a controller method `#[byard(read)]` when it changes nothing. Quitting drops the read without waiting for it.

- **Checked controller calls in edition 2027.** A call written in a file of edition 2027 to a controller with a descriptor, or to a built-in capability, checks its arguments before the method runs and the answer before the view reads it. A value of the wrong type, a missing field or a number out of range reaches `err` as `bad_argument` or `bad_reply` with the `path` of the field, where earlier editions put `0`, `""` or an empty list. Every error has `kind` and `message`; a method that fails with text gives `failed`, and `byard fix` rewrites `"{e}"` to `"{e.message}"`. A message holds up to 16 MiB and 32 levels, and a controller runs up to 1,024 calls at once. Files of edition 2026 keep their conversions.

- **Motion, transforms, gradients and shadows in native Byld.** A view compiled with `byard build --aot` moves a value `with` a curve, turns, grows and moves its elements, and paints gradients, shadows, overlays and outlines, with the engine's own code and as the interpreter does. An animation that repeats, waits or has keyframes still stops the build.
- **A native app is a whole app.** `byard build --aot` compiles a program that uses `Store`, `Http`, `Json` or `System`, with only the ones it asks for, and its window has the title, the icon and the id of `byard.toml` and opens at 1280 × 720. An app with a Rust half compiles its views with one call in its build script, `byard_project::native::build_script()`, and `byard bundle --aot --bin` packages it without the project. Stockroom does: 11 MB instead of 18.
- **Long lists in native Byld.** What a `let` makes of a list is kept until something it reads changes, and a list only the next `let` reads is moved into it. With 100,000 products, a frame of a scroll in Stockroom's native views goes from 39 ms to 0.02 and a letter in its search from 126 ms to 13, where the interpreter takes 60.
- **All of a `Canvas` in native Byld.** Its `text`, shapes that melt together with `fuse` or turn into each other with `morph`, a `path` whose commands come from a list, a `Clip` cut by a path and a `border_gap` compile with `byard build --aot`. SVG text in `path(d: …)` still stops the build.
- **Fields of several lines in native Byld.** `lines`, `min_lines` and `max_lines` compile, with the wheel, a selection dragged over lines, two presses for a word and three for a paragraph, as `byard dev` has them. One with no `bind` shows its placeholder.
- **Menus and grids in native Byld.** They take one Tab stop, and the arrows go through them as in `byard dev`.
- **Any axis of a font in native Byld.** `variations` takes up to six, which can move `with` a curve, and a `wght` among them is the weight.
- **More of the language in native Byld.** A `for` and a `return` in an action, a `fn` written in a view, calls that name what they give or leave it out, a record read as another type with `as`, buttons that hold other elements, and text counted by what a reader sees as one character, which is edition 2027's way.
- **More controllers in native Byld.** An answer that may be nothing, is a list of records or holds records of its own compiles, so `Files`, `Media`, `Network`, `Power`, `Processes` and `Sockets` do. One that an `if` reads as a type is only read when the action gets there.
- **`Http` in native Byld.** `reply.json as Forecast` reads records and lists at any depth, and runs `err` with the place that is not what the type says.
- **What comes and goes, in native Byld.** `on enter` and `on leave` compile with `byard build --aot`: a card, a dialog or the other side of a `when` starts from the values of one and is drawn on its way to those of the other, takes nothing while it goes and turns round if it is shown again.
- **Records sent to a controller, in native Byld.** A call takes records and lists of them where the descriptor names their type, checked field by field when it is compiled.
- **`Overlay` in native Byld.** Dialogs and sheets compile with `byard build --aot`: modal or not, with their scrim, `dismiss =>` and Escape, the keyboard that goes in and comes back, and `anchor` at a side of the window.
- **Screens that move in native Byld.** A `NavStack` slides and a `NavHost` fades in a view compiled with `byard build --aot`, by every `transition` and with the finger: `swipe_back` from the edge and `gestures` with two fingers, by the clock and the geometry `byard dev` uses.
- **`formatDate` in native Byld**, and every method of a text that may be nothing.
- **A `var` that is given nothing, in native Byld.** `picked = names[i]` compiles, and holds nothing when `i` is past the end, as it does in `byard dev`.
- **`ScrollView` in native Byld.** A view compiled with `byard build --aot` scrolls what does not fit, sideways and down: with the wheel, a drag, Tab or a screen reader, one inside another, where an `offset` says or where the person left it. With `windowed` and `row_height` it visits only the rows in view, however long the list.
- **Records without a `type`, and ranges, in native Byld.** `{ name: "Ada", score: 3 }` needs no declaration in a view compiled with `byard build --aot`, and `a..b` is a list wherever one is read. A colour or a size read from a list past its end is as if it was not written.
- **`RadioButton` in native Byld.** A view compiled with `byard build --aot` has groups of radio buttons, with the pointer, the arrows, Space and a screen reader, as the interpreter has them.
- **Motion that repeats, waits or has steps, in native Byld.** `repeat`, `reverse`, `delay`, `from`, `restart`, `anim.stagger` and `anim.keyframes` are in a view compiled with `byard build --aot`, with the time of the engine: a loop goes on from where it was when its element comes back, and one who asked for less motion sees where it ends. A shape of a `Canvas` moves too.
- **Light in native Byld.** `light`, `hand_light` and `aurora` are in a view compiled with `byard build --aot`, with the engine's own code: the edge follows the hand, a press runs round it and an aurora comes up while something works. A window is drawn again only while the pointer is near an edge that answers it.
- **What an event hands over, in native Byld.** In a view compiled with `byard build --aot`, `pointer_down(e)`, `pointer_up`, `pointer_move`, `pointer_enter`, `drag_start`, `drag(e)` and `drag_end` say where the pointer is in the element and how far it went, `key_down(key)` and `key_up` say which key, `focus_in` and `focus_out` follow the keyboard through a group, and `on measure` tells an element its size and place. `Toggle`, `Checkbox`, `Slider` and `TextField` take `a11y_*`, `on hover`, `on checked`, `on invalid` and the other states of a style, and `focus`, `blur` and the pointer coming and going.
- **Controllers in native Byld.** `byard build --emit-window` and `--emit-rust` compile the controller calls of edition 2027, with `ok`, `err`, `each` and `done`, checked against the descriptor when the window opens and on every call. Nested records and calls with arms in `on unmount` still stop the build.

- **`#[byard(deadline = "30s")]`** gives a controller method a time limit from its first poll. When it passes the call fails with `timed_out`; a `complete` write still finishes and keeps its turn.

- **Controller descriptors and startup contract comparison.** `byard_core::bridge::contract` defines the static `Descriptor`, owned `Interface`, `Need`, `Mode` and structural `differences` comparison, and `byard_project::controllers` reads, writes and digests `controllers/<Name>.json`. `#[byard_controller]` now accepts `needs("…")` (`devices`, `files`, `network`, `processes`) and `version = N` on the `impl` block, records the mode of each method in the descriptor, and refuses `Option<Option<T>>` and `#[byard(complete)]` on streams. `#[derive(HostValue)]`, `#[derive(FromHostValue)]` and `#[derive(IntoHostValue)]` now support enums (camelCase cases, `#[host(rename = "…")]`), and `#[derive(HostError)]` derives structured error enums with `#[host(message = "…")]`, snake_case kinds, reserved-kind rejection and shared-field type checks; `Duration`, `u64`, `usize`, `BTreeSet`/`HashSet`, `BTreeMap`/`HashMap` and recursive records cross the boundary. `byard controllers [--check] [--bin <name>] [path]` runs the app in debug mode with `BYARD_DESCRIBE` (handled in `App::run` and `App::shot` before the engine, window or controller methods run) to write or verify `controllers/<Name>.json`. When a project or package has a `controllers/` directory, `App::run` and `App::shot` compare each provided controller against its descriptor (skipping on digest match, otherwise comparing `version` and every method the views call) and fail startup on mismatch.
- **Iris edits code (RFC-0079).** Code mode is an editor of its own: the open file is edited in place, with the IDE's keys (pairs, smart indentation, Tab and Shift+Tab on lines, smart Home, word and line motion, selection by mouse, double and triple click, word-wise undo), the system clipboard and input methods. Ctrl+S saves; a modified tab reads `*name`; closing a tab or the project, or running the app, saves first. The Structure window, the run markers, the crumbs, the sticky lines and the design canvas follow the text as typed, and an edit made on the canvas to an open file is one step of the code's undo. Completion (as a word is typed, or Ctrl+Space), hover tips, problems drawn as squiggles, Ctrl+B and Ctrl+click to a declaration, Ctrl+P and a typed parenthesis for a call's signature, and Reformat code in the main menu come from `byld-lsp`; with no editor running one for the project, Iris starts one itself. Ctrl+F and Ctrl+R open a find bar with match counts, case and word toggles, Replace and Replace All; Ctrl+G goes to a line and column. A file the user's editor has open stays the editor's: Iris edits its buffer there, and saving is the editor's.
- **`CodeEditor` (RFC-0079).** A new intrinsic, built with the `code-editor` feature of `byard`, draws and edits a document the app shares (`byard::code::Documents`, `App::share`): only the lines in view are coloured and drawn, with a gutter, the current line, the selection, sticky lines, marks with their messages, find matches and an IME preedit, and the caret blinks only while it has the focus. Its document is edited from Rust through `Document::update`, which wakes the frame. It tells `change`, `caret` (with the word the caret ends), `scroll`, `hover_at`, `navigate` and `text_input`; with `completing: true` the arrows, Enter, Tab and Escape go to its `key_down`. `ci/budgets.toml` gains `[code_editor]`: a keystroke in 20,000 lines drawn within 16 ms (0.73 ms measured), the file opened within 60 ms (10 ms), and an idle frame allocating only its handlers.
- **Language features of Iris's own documents (channel 1.1).** `byld-lsp` takes the text of the files Iris edits itself (`byld/irisOpen`, `byld/irisChange`, `byld/irisClose`), sends their diagnostics and the editor's to Iris as `byld/diagnostics`, and answers `textDocument/completion`, `hover`, `definition`, `signatureHelp` and `formatting` over the channel.
- **Search Everywhere, Recent Locations and sticky lines in Iris.** Search Everywhere (the toolbar's magnifier, `Mod+Shift+N` on the files, `Mod+Shift+P` on the actions) finds the project's files, views, previews and theme tokens and Iris's actions by a few letters of their names, ranked as an IDE ranks them (a letter at a word's start or a hump counts more, a run of them more again) and drawn with the matched letters lit; tabs narrow it to one kind, Ctrl+Tab goes round them, the arrows and Enter drive it. Recent Locations (the clock, `Mod+Shift+E`) lists the places the caret was at and the canvas changed, newest first, each with its lines and its view, kept between runs. The code view keeps the lines that open the blocks of its first line at its top as it scrolls; a press on one goes to it.
- **Iris ships with each release (G17).** The `Release` workflow builds `iris` for each target beside `byard` and `byld-lsp` and packs it as `byard bundle` lays it out: on Linux the RFC-0045 prefix with its launcher entry and a new icon, on macOS `Iris.app`, on Windows a folder; each archive is in `SHA256SUMS`. `byard iris` finds Iris next to `byard`, on `PATH`, in cargo's `bin` folder or in `Applications` (`BYARD_IRIS` names another), asks `iris --version` which inspect protocol it speaks, and starts it on the project; a missing one, or one of another protocol major, is refused with both versions and the one command that installs the right one. Iris's start screen names both versions for an app of another major. A guide chapter, "Designing and inspecting with Iris", has pictures a test takes from its own sample. `ci/budgets.toml` gains `[iris] idle_rss_bytes.linux` and `[binary] iris_stripped_bytes`, measured in CI.
- **The editor plugins and Iris (G16).** The VS Code extension and the JetBrains plugin send the cursor, show what Iris selects, add an **Open in Iris** command and a `byld.iris.path` setting beside the server's path, and say the one command that installs Iris when it is missing.
- **Iris and the editor in step (G16).** Iris connects to the project's `byld-lsp` when one runs, and the status bar names the editor. A change made on the canvas to a file the editor has open lands in its buffer as one step of its undo, refused there if the file changed since; other files are written on disk as before. The previews draw the editor's unsaved text as it is typed. The editor's cursor selects the element written under it on the canvas, outlines it in an attached app, and moves the code view's caret; an element selected on the canvas or inspected in the Live tool window is shown in the editor without taking the focus, and "Open in editor" goes to the connected editor first. "Open in Iris" opens the file at its line beside its canvas.
- **Iris's channel in the language server (RFC-0077 §8, G16).** After `initialize`, `byld-lsp` listens on a second endpoint only the same user can open (a socket of mode `0600` in `byard/lsp/`, or a named pipe for the user alone) and names it in `lsp-<pid>.json`. An Iris that says `byld/hello` gets the editor's open documents and then every change to them as the same ranges; its `byld/applyEdit` goes to the editor as `workspace/applyEdit`, so the edit lands in the buffer and its undo and is refused on a stale version; its `byld/reveal` goes to the editor as `window/showDocument`, or as the plugins' `byld/reveal` where the editor lacks it; and the plugins' `byld/cursor` comes to it. A code lens "Open in Iris" sits above each `View` and `preview`, and runs `byld.iris.show`, which the server serves itself: the connected Iris shows the file, or one is started on it, or the answer names the command that installs one. The crate `byld-channel` holds what both sides share: the methods, the framing, the discovery file, the endpoint and UTF-16 positions.
- **Iris's canvas shows control flow, user views and code (RFC-0078 §3).** Every element of a preview is selectable, and one that is not edited says why: in a package, drawn by Rust, a `Canvas` or an `Overlay`, or an item of a `for` after the first, which **Edit the first** replaces with the same element of the first item, whose edit changes the template once. The `when`s of a pressed preview are listed with **Condition**, **Then** and **Else**, which draw that branch in that preview without a write; the drawn branch is outlined with its condition. A double click enters the view the element is drawn in, with a trail and **Back** to the element it was entered from. A folded code strip lists the file's members with no visual form, each opening its line in the editor. Events are listed in the panel, and **Add handler** writes an empty handler and opens the editor on it. A made-up preview's values are made from the types of the whole program, so a view whose parameter is a record of another file is drawn.
- **Iris marks what does not fit.** Each frame of a preview is checked for text cut by its box and elements past their parent or the preview; each is marked in red where it does not fit, and the cell's label counts them, in every variant.
- **Iris's canvas builds structure (RFC-0078 §4).** A palette beside the canvas lists the intrinsics by group and the project's views; an entry picked there is written where the next click on a preview lands, with the insertion line and the target container drawn while the pointer moves. A drag of the selection moves it, with the comments above it, within its view. Floating tools over the canvas wrap the selection in a `Row`, `Column` or `Box`, unwrap it, duplicate it (`Mod+D`, its anchor renamed), delete it, copy it to the clipboard as formatted byld and paste byld after it. **Extract view** turns the selected elements into a new view whose parameters are the literals that differ between them and calls it where each was. Every edit is one undoable edit, checked before it is written; one that cannot be made writes nothing and says why.
- **Iris's canvas selects and edits (RFC-0078 §2).** A click on a preview selects the element under it (Shift adds to the selection), outlined with its kind and size, and the element under the pointer is outlined as it moves. The Attributes panel beside the canvas lists the element's attributes, grouped as layout, look, text and events, from the intrinsic catalogue or the view's parameters: a number, a text, a switch, a menu of cases, a colour with the theme's tokens, a type style, or a tuple as one field per part, with a button that writes a single padding as its two sides. An attribute set by an expression shows its text, locked, with a way to open it. Handles for `p`, `m`, `gap`, `width`, `height` and `radius`, and a number's label, are dragged: the preview draws each value without writing it, and the release writes one edit. They snap to multiples of 4 and the values the project already uses, `radius` to the theme's shape scale, unless the magnet is off. Every change is one edit through `byard_compiler::edit`, checked with the project before it is written, refused if it adds an error, and undone byte for byte. `Theme::color_tokens`, `typo_tokens` and `shape_tokens` list a theme's tokens of each kind.
- **Iris draws the previews of the file in focus (RFC-0077 §7).** The Design view is a canvas of the file's previews, each in the variants its bar picks (its own size, a narrower and a wider one, and the phone, tablet and desktop presets, light, dark or both), drawn by Iris itself: each preview and variant has its own interpreter, on one of up to four lanes that reload side by side, and its frame is drawn into a texture by `PreviewCanvas`. A save redraws the previews the change reaches, keeping their `var`s across a change that keeps their shape (38 to 41 ms for eight previews of Stockroom's `Tile`, held to `[iris] preview_redraw_ms`). A view with no preview is drawn with values made up from its parameter types, and Write preview puts them in the file as a `preview` block that checks and is formatted, with undo. A preview that faults says so in its place while the others draw; one that panics stops, with Start it again; a file that does not parse, or a program with an error outside the previews, keeps the last drawing and says why on a strip. The play button above a preview makes it live, so its toggles toggle, until `Escape`. A preview can be shown as a matrix of every size in both schemes, and pinned to stay on the canvas while another file is in focus. A native or platform view of the project draws its stand-in.
- **`Interpreter::keep_instance_state`.** With it on, a reactive-compatible reload keeps the `var`s of every user view instance, by the view and its place among that view's instances, not only the root view's, and drops them when the reload is not compatible. Iris's previews use it, since a preview's call is the root and its state is in the views it calls.
- **`Resolution`.** `byard_compiler::resolve::Resolution::program(edition)` (or `::library(name, edition)`) `.without_lints().resolve(files, provider)` resolves a program with the same errors and no lints, for a tool that only runs it; the `resolve_*` functions are this with the lints on.
- **`Interpreter::measure_line`.** Measures a drawn `TextLine` as layout measured it, on one line or wrapped within a width, from the interpreter's own fonts and cache. Iris's canvas uses it to mark text cut by its box.
- **A `when` drawn with a branch a tool picks.** `Interpreter::force_when(span, Some(take))` draws the `when` written at `span` with its `then` (`true`) or `else` branch whatever its condition reads, lowering the branch if it was never taken and keeping its bindings up to date; `None` gives it back to its condition. Iris's canvas shows each branch of a preview this way without changing the file (RFC-0078 §3). An app forces nothing and reads its conditions as before.
- **A view written and removed through the edit module.** `byard_compiler::edit::Change::InsertView { after, source }` writes a whole `View` after another view and the previews right after it, formatted like the file's own, and its inverse is `Change::RemoveView`, which takes it out again. Iris uses it to extract a view from the canvas's selection.
- **A preview written through the edit module.** `byard_compiler::edit::Change::InsertPreview` writes one `preview` of a view after it, after the previews already right after it, with its lines formatted as `fmt` lays them out; `Change::RemovePreview` is its inverse, and the pair gives back the file's bytes. A source that is not exactly one preview of that view is refused with `SourceKind::Preview`.
- **A native view can show another Byard frame (RFC-0077 §7).** `RenderCtx::draw_frame(key, frame, FrameSize, rect)` hands the engine an `Arc<RenderFrame>`, which the encoder draws into the view's persistent texture with the same encoder a window uses, on the same device and before the window's frame, through a surface of its own that shares every pipeline and atlas; with no new frame the texture is drawn as it was left. `FrameSize` names the frame's logical size and the zoom it is shown at, which the engine multiplies by the window's scale and lowers so neither side passes 4096 pixels. `App::share` gives an app's native views a value they take in `attach` with `AttachCtx::shared` (`Interpreter::set_native_shared` for a host that drives the interpreter itself), one per type and per app. Iris draws its previews this way.
- **Telemetry, reloads, faults and the trace over the inspect protocol (RFC-0077 §6, protocol 1.3).** `watch telemetry` sends four times a second the `DevTelemetry` record the HUD draws (now `byard_core::telemetry::dev::DevTelemetry`, filled from the same functions by every surface) with the work of every frame since the reading before, and a `reload` (its kind, files, views and time to apply), a `fault` (its message and span, the ones told before the tool watched included) and a `pressure` event as each happens. `trace` starts and stops RFC-0030's trace file in a directory only the user can open, answered with `traced`. Nothing is measured or sent while no tool watches: each place that could feed one pays a relaxed load. What a tool costs the app is timed under a new `Owner::Inspect`, shown as its own figure and left out of the app's; a watched frame costs 0.03 % of a 60 Hz budget in a release build (ceiling 1 %, `[inspect] telemetry_frame_percent`). `byard dev` and an app built with `inspect` both feed it.
- **Iris's Frames pane (G15).** The pulse button of the Live window shows the attached app's frames: each frame's work charted against the budget, the per-scope breakdown written as the HUD writes it, the last ten minutes a second at a time with a slider that moves the chart back through them, and a timeline of reloads, faults and memory pressure, where a fault opens its line in the editor. The bug button starts and stops a trace and opens it with the system's handler.
- **A controller's fields by value, and when the pool ran each call (RFC-0077 §5, Q4).** With `byard`'s `inspect` feature, `#[byard_controller]` on a struct implements `byard::bridge::InspectFields`, and on the `impl` the new `Controller::inspect_fields`, so an inspect tool sees each field by value: through `InspectValue`, implemented by reference for what `IntoHostValue` covers and for `Arc`, `Box`, `Option`, `Vec`, the maps, the atomics, and `Mutex` and `RwLock` read with `try_lock` (shown as `locked` while the app holds them), and by its type's name for a field without it. `#[derive(IntoHostValue)]` and `#[derive(HostValue)]` emit `InspectValue` for the record too. Without the feature the macros write what they wrote before, held token for token by snapshot tests. While a tool logs calls, each one-shot call's answer carries when the pool started and finished it (`ran` on `call`); with none, a call is placed as before (`benches/bridge.rs` in `byard-core`). Iris shows a controller's fields under its name in the state, and how long each call waited for the pool and ran there.
- **Inspecting an element, picking and the outline in the app (RFC-0077 §3, §4).** `watch element` sends an element's layout (the inputs the layout engine was given that differ from its defaults, and its location, size, content size, padding, border and margin) and its resolved style: each property with the RFC-0016 tier that set it (`theme`, `style`, `state` with the block's states, `inline`) and where it is written, sent again when either changes. `pick` turns the pointer over the app's window into `picked` messages naming the topmost element, a press picks it without reaching the app, and `Escape` ends it. `highlight` outlines elements in the app's window as its last layer, with a label naming each and its size, and with `layout: true` tints the first one's padding and gaps; over a platform view the layer is a child surface above it, and it is gone on the frame after the tool asks for none or detaches. The server offers `pick`.
- **View state, writes and the call log over the inspect protocol (RFC-0077 §5, protocol 1.2).** `watch state` with an instance sends that view instance's parameters, `var`s, `let`s and injected names with their values, and again on each frame in which one changed; a long list, map or text is sent as its first page with its length, and `more` pages the rest. `write_var` writes a `var` at the start of the next tick as an action would, so `on change` runs, and is answered with `wrote`, which names why when the value does not convert to the `var`'s type or the name is not a `var`. `watch calls` logs each controller call on the logic thread: its dispatch with its arguments, each stream item, and its answer or error, timed. Nothing is read or logged while no client watches. The server now offers `state`, `calls` and `write`.
- **Iris shows a view's state and the app's calls (G14).** Inspecting an element also shows the state of the view instance that drew it: its parameters, `var`s, `let`s and injected names with their values, kept current as the app runs. A `var`'s value can be edited in place, and Enter writes it to the app; a refusal is shown under the state. A calls button switches the lower pane to the app's controller calls, newest first and filterable: each with its arguments, its answer or error, and a bar for how long it took, growing while it is pending. The app logs calls only while that pane is open.
- **Iris inspects an element of the attached app (G13).** Selecting a line of the element tree, or picking an element in the app's window with the pick button, shows its attributes under the tree: its resolved style first, each value with the tier that set it and the file and line it is written on, then its box (margin, border, padding, content) and the inputs the layout engine was given. A pick opens the view instance and `for` row that hold what it picked. The app outlines the inspected element, and tints its padding and gaps when the layout button is on; the outline goes when Iris detaches. Pressing a value's line opens it in the editor through the new `Editor` boundary (`editor_command` today, the language server's `showDocument` later). Closed lines of the tree stay closed across a reload, and an idle app with Iris attached and inspecting does not wake.
- **Iris attaches to a running app.** Iris lists running apps and connects to them through the protocol crate (`discovery::scan`, `Client`), behind its `AppSource` boundary, in place of a reader of its own. Attaching opens a session that shows the app's window size, Byard and protocol versions, its window as a wireframe of its elements, and its element tree, with each view instance and each `for` row as a group around what it drew, searchable by view, element or text. Detaching, or the app closing, ends the session with `bye`.
- **Inspect protocol 1.1.** A `tree` names the window's size (`window`, and an `ops` when it changes), and an element that is the root of a `for` row names the row (`[for span, slot]`, with a `row` operation when it changes), so a tool can show a running app's size and group its rows. A client may end a session with `bye`, which the server answers and closes on. `Client::split` gives a reader and a writer on two handles of one connection. `discovery::scan` reports the files that are not discovery files beside the apps it finds, and `discovery::prepare_dir` is the one check of the directory, which the server and Iris both use.
- **Previews in byld.** `preview "name" #[size: (w, h), scheme: dark] { answer Http.get(_) after 800 => ok("...") View(args) }` is a top-level declaration: a named use of a view with sample values, checked like the call it holds, with `answer` clauses that stand in for a controller while it runs (`ok`, `err`, or `items(list) every ms` for a stream; `_` or a literal per argument). An unanswered `Store` is an empty one kept in memory, `Json` runs, and any other call stays pending and is listed as not run. `byard shot --preview "View/name"` draws one and `byard shot --previews out/` draws every preview of a project, one PNG each; `--size` now defaults to the preview's own size, else `440x880`. A `byard test` scenario can start from `preview = "View/name"`, and `byard::Shot::preview` draws one from an app's Rust (an address that is not there is a `ByardError::Project` holding a `PreviewNotFound`, which `ByardErrorExt::as_preview_not_found` gives back). Another tool lists a program's previews in `ResolvedProgram::previews`, picks one with `byard_compiler::preview::find`, and runs it with `Interpreter::use_preview`, which works out each answer once and answers on the app clock, and `Interpreter::not_run_in_preview`. `byard bundle` blanks previews out of the sources it copies, line for line, so a shipped app is no bigger and its fault reports keep their line numbers. The language server gives a preview completion, hover, an outline entry, folding, colours for its words and formatting, and finds its call among a view's references; formatting a range inside a preview prints that preview alone. New diagnostics: `InvalidPreviewName`, `PreviewCallCount`, `DuplicatePreview`, `UnknownPreviewAttribute`, `InvalidPreviewAttribute`, `InvalidAnswerPattern`, `UnknownAnswerController`, `UnknownAnswerMethod`. The inventory example has previews of `Tile`, `Pill`, `Chip` and `ProductList`. RFC-0077 §7, which now says where the built form differs from the draft.
- **Iris, the app shell.** `crates/iris` is Byard's design and inspection tool, written in byld with a Rust controller (RFC-0077, RFC-0078). `iris [path]` opens a project and `iris --attach <pid>` attaches to a running app, found through its discovery file within a second. The code is shown with the compiler's own highlighting, the problems of the project are listed and marked where they are, and the layout is kept per project.
- **`Shot::scale`.** `App::shot` drew every picture at two device pixels per logical pixel; `Shot::scale` sets the scale, so a window can be drawn at one device pixel per logical pixel and set beside a screenshot taken at that scale. A scale that is not a positive finite number is refused with `ByardError::Platform` before anything is drawn.
- **Highlighting shared by the language server and tools.** `byard_compiler::highlight` gives a source's highlights in two passes: `lexical`, from the lexer's tokens and trivia, which colours a file that does not parse, and `semantic`, from the parsed file, which says what each name stands for (a view, a parameter, a property, an event). `Kind` and `Modifiers` are the legend `byld-lsp` sends, and its semantic tokens now come from this module, so the editor and Iris colour a file the same way. The walk goes into an element's arguments, so the text and the names inside `Text("{rows} rows")` are coloured too, and `true`, `false` and `none` are keywords in both passes.
- **RFC-0077 and RFC-0078, Iris (Draft).** `docs/rfcs/0077-iris-and-the-inspect-protocol.md` specifies Iris, a Byard app beside the editor, and the inspect protocol it uses: JSON lines over a socket only the same user can open, a source map from every drawn element to its span and view instance, the element tree with layout and resolved style, view state and controller calls, telemetry, `preview` declarations with `answer` clauses for controllers, editor integration through a second `byld-lsp` channel, and the `ci/budgets.toml` keys that hold its cost. `docs/rfcs/0078-designing-views-on-a-canvas.md` specifies the design canvas: gestures written to the `.byd` file as span edits followed by `fmt` on the edited lines, which comments travel with an element, what the canvas edits and what it locks with a reason, and the palette, drag and drop, wrap and unwrap. The message sizes in RFC-0077 were measured on Stockroom; each RFC names the spike that is still to run before it is accepted.
- **Where each drawn element is written (RFC-0077 §2, §3).** `Interpreter::enable_inspect` turns on a source map kept beside the frame: lowering notes every element's span, kind and structural key, and a frame whose `RenderFrame::inspect_wanted` is set records each drawn element (its key, kind, file and byte range, view instance, parent, rect after transforms and, for a text, what it shows) into a `byard_core::inspect::FrameRecord`, handed to a tool through `Relay::inspect_channel` without blocking. A key is a hash of the element's place in the program (its view calls, its index or `as` anchor among its siblings, the `when` branch, a keyed `for` row's key or a plain row's position, the route), so it is the same after a reload that does not move the element. `set_inspect_sources` names files from the project root (`Manifest::source_dir`); a package's file is marked as the package's. The image, vector, canvas, spacer, native and platform nodes now keep the `uid` lowering gave them, and a `const` assertion holds `RenderNode` at its size. An app that does not enable inspection keeps no table and pays one branch at lowering; with it enabled and no tool watching, a frame allocates exactly what it did before (`ci/budgets.toml [inspect]`, held at 0 by `frame_budget.rs`), and a presented frame never wakes the logic thread.
- **The inspect protocol as a crate of its own (RFC-0077 §1, §3).** `byard-inspect-protocol` is what an inspect server and every client share, so Iris, a test or a script depends on it and never on the server: the versioned handshake (`ServerHello`, `ClientHello`, `negotiate`, majors that differ never talk, minors meet at the lower), the requests and what the server sends (`ClientMessage`, `ServerMessage`, `Refused` with a typed `Reason`), the element tree on the wire (`Tree`, `Ops`, `Op`: elements named by a handle, kinds and views by index into a names table that only grows, operations in an order a client applies as they come), JSON lines (`encode_line`, `decode_client`, `decode_server`, and a `LineBuffer` that refuses a line over 1 MiB before it ends), and `Mirror`, a client's copy of the tree kept by those rules, which refuses a batch that would leave an element under a parent it does not have. A message, an operation or a name a later minor adds reads as unknown by name, never as an error.
- **Finding a running app and attaching to it.** `discovery` names where an app lists itself (`$XDG_RUNTIME_DIR/byard/`, `/tmp/byard-<uid>/` without it, `$TMPDIR/byard/` on macOS, `%LOCALAPPDATA%\byard\run\` on Windows), writes its file through a temporary name so a reader never sees half of it, and lists the apps that are running, removing the file and the socket of one whose process is gone. `Client` is a blocking client: `Client::attach` opens what a discovery file names, checks on Windows that the pipe is served by that process, and runs the handshake; a refusal before it is a typed error.
- **An inspect server (RFC-0077 §1, §3, §9).** `byard-inspect` runs on a thread of its own. On Unix it listens on a socket of mode `0600` in a directory of mode `0700` that the user owns, refusing a directory anyone else could open or a link in its place, and checking every peer's uid; on Windows on a named pipe whose DACL grants the user alone, made as the first instance and refusing remote clients. It takes four clients, refuses a fifth and another major version (naming both), and answers a message it does not know with `unknown`. Until a client watches the tree it never touches the app's `InspectChannel`: nothing is recorded and the logic thread is never woken. A watching client is sent the file table and the tree, then each frame's changes, diffed once for every client and written straight from what the server keeps, at most one frame per frame that reached the screen; a frame that changes nothing sends nothing. A client that stops reading is skipped, told once how many frames it missed with a fresh tree when it reads again, and closed after 30 seconds; the app and the other clients are not slowed. Closing, the server tells every client `bye` and removes its socket and discovery file.
- **`byard dev` and an app can be inspected (RFC-0077 §1, §10).** `byard dev` always runs the server and names its endpoint in the startup header. `byard` gains an `inspect` feature and `App::inspect(bool)`, beside `App::hot_reload`: `App::new(..).hot_reload(dev).inspect(dev)`. Without the feature `App::inspect` does not exist and the app links nothing of the server (`ci/budgets.toml [inspect] binary_symbols`, held at 0 on the release `aura-weather` by the budgets job). The controller demo is inspectable in a debug build. `Manifest::entry_from_root` names the entry as a tool does (`src/main.byd`).
- **Colour swatches, folding and incremental sync in the editor.** `textDocument/documentColor` puts a swatch beside every colour literal (`0xRRGGBB`, `0xAARRGGBB`, `#RGB`, `#RRGGBB`, `#RRGGBBAA`) and every token of the injected theme that the project's theme resolves to a colour (`t.primary`), in the active scheme; a file outside a project uses the base theme. `textDocument/colorPresentation` writes a picked colour back as a literal of the same form, widened to carry alpha when it is not opaque, and for a theme token offers the token itself first, then the theme's other colour tokens, closest first, then a literal. `textDocument/foldingRange` folds views, children blocks, `style { }`, `when`, `for` and `match` bodies, attribute and parameter lists that span lines, `fn` bodies, runs of `//` comments and runs of `use` lines, matched on the lexer's tokens so a file that does not parse still folds. The server now takes edits (`TextDocumentSyncKind::INCREMENTAL`): each change's UTF-16 range is applied to the stored text and its line index, and the document is parsed again when a request or the diagnostics next need it, so a burst of keystrokes is one parse. A position past the end of a CRLF line now lands before its `\r`.
- **Find references and signature help in the editor.** `textDocument/references` finds every place a view, function, constant, type, enum, case, `var`, `let`, parameter or style class is written, by what the name stands for rather than its text: a `var` called like a view is not the view, a loop variable is not the `let` it shadows, and a view's parameter is found at the labels of its calls. A local is looked for in its file; anything declared at the top of a file is looked for in every file of the project and of the path and fetched packages it reaches, through `use` aliases and selective imports. `textDocument/signatureHelp` shows the call being written, on `(`, `,` and `:`: a view's or function's parameters as declared, with their types and defaults, the one being written marked by position or by its label, and the doc comments above the declaration and the parameter; for an intrinsic, its entry in the catalogue (RFC-0005); inside `#[`, the parameter or property the label names. Both work on a file that does not parse yet, and inside string interpolations.
- **Structural edits of source, with their inverses.** `byard_compiler::edit` takes a source and a change made the way a visual editor makes one (set, remove or insert an attribute, set an element's content, insert, remove, move, wrap or unwrap a member, attach or detach a style) and gives back the few bytes of the file that change, never the file printed again, with the change that undoes it. On a formatted file a change and its inverse give back the same bytes. A node is named by its path from the view and the name and span the tool saw there, and a stale reference is refused with a typed error that names it, changing nothing. Comments travel with the member they belong to, only the text the caller wrote is formatted, and the result is checked to parse to the program the change describes before it is handed back. `Document` holds a file between edits so each one parses it once. The parser now records the spans of an element's name, content, attribute list and children, and of each argument. `fmt::format_range` prints only the views the range is in when it can.
- **A Plan example.** `examples/plan` is a floor plan you can furnish, written all in Byld: furniture dragged with `translate` and snapped to 5 cm, measurement tags that follow it and print fresh when a figure changes, undo, room areas worked out from the plan, and saving through `Store`.
- **A Pulse example.** `examples/pulse` is a drum machine: six voices synthesised in Rust on the audio thread through cpal, sixteen steps, four patterns, swing and a tempo dial that clicks into place. The sound card's clock moves the playhead, which reaches the view as a `latest` stream. On Linux it needs `libasound2-dev`, which CI now installs.
- **A Sky example.** `examples/sky` is the night sky over the Atacama on 16 December, worked out in Rust from a small table of stars and drawn on a canvas: drag through the night from 21:00 to 05:00, draw a constellation's lines one by one, and tap a star for what it is.
- **Browser controls for WebView.** Open related tabs, show a context menu, search and zoom the page, display favicons, track and start downloads, report failed loads and TLS state, and draw the app's own page for a failed load with `error_page: false`. See `examples/web_shell`.
- **WebView input on Linux.** Click, select, scroll, type and compose text in web pages. Each touch stays with the page where it began.
- **WebView on Linux.** Register `byard_webview::WebView` to display a page with WPE WebKit 2.54. The engine loads at runtime. On Wayland an unobstructed page presents DMA-BUF frames on a subsurface without redrawing the window. Byard samples the page as a texture on X11 and when content covers it. The page reports its title, progress and navigation, and accepts back, forward, reload and stop commands. See `examples/web_shell` (RFC-0075).
- **WebView process-tree memory measurement and CI budgets.** Added `byard_webview::pss_of_tree(pid)` to sum `Pss` from `/proc/<pid>/smaps_rollup` across a process and its descendants, a reference page fixture and three-scene memory test (`blank_tab_pss`, `reference_page_pss`, `ten_tabs_one_awake_pss`) backed by `[webview]` and `[binary] web_shell_stripped_bytes` ceilings in `ci/budgets.toml`, and an Arch Linux `webview` CI job with WPE WebKit 2.54 (RFC-0075 section 7).

- **WebView tab states, session state, and memory pressure.** `byard_webview::WebView` now exposes `awake` (hiding a page via `wpe_view_set_visible(false)` while keeping its last texture) and `session` (base64-encoded WebKit session state paired with scroll and form state, emitted on load finished, hide and destruction, and restored before the first load) alongside `slept`. Views share one `WebKitNetworkSession`, give each user-opened tab its own `WebKitWebContext` web process (with `related-view` keeping popups in the opener's process), configure `WebKitMemoryPressureSettings` without a kill threshold, trim hidden frames and caches on `Moderate`, destroy hidden views and end their web processes cleanly on `Critical`, and put pages to sleep on `web-process-terminated`. `PlatformView::on_memory_pressure` forwards engine pressure notifications to live platform views, and `examples/web_shell` persists tab sessions across restarts with `store ... persist` (RFC-0075 sections 5 and 6).

- **Memory pressure notifications and cache trimming.** `byard-platform` now watches OS memory pressure (`DISPATCH_SOURCE_TYPE_MEMORYPRESSURE` on macOS, `CreateMemoryResourceNotification` + `GlobalMemoryStatusEx` on Windows, and `/proc/pressure/memory` PSI triggers via `poll(POLLPRI, -1)` on Linux) behind `PressureMonitor::inject` and `Engine::inject_memory_pressure` test seams. On `Moderate`, the engine trims off-screen decoded images, halves the text-measurement cache, shrinks staging and instance-arena slack above the 60-frame high-water mark, and trims the glyph cache; on `Critical`, it also evicts all off-screen images, compacts the glyph and vector atlases to the last frame's working set, releases hidden surfaces' incremental redraw targets at once, and calls `malloc_trim(0)` on Linux glibc, keeping rendered frames pixel-identical. On glibc the threshold above which an allocation gets its own `mmap` stays at 128 KiB instead of rising after every large free, so a large buffer a cache drops goes back to the kernel at once rather than staying resident in a worker thread's arena, where `malloc_trim` cannot reach it. After the engine trim, `on memory_pressure(level)` view handlers run in mount order (with the reserved `MemoryPressure` enum: `moderate`, `critical`), followed by `App::on_memory_pressure` and `NativeView::on_memory_pressure` (RFC-0072 section 4).
- **Memory pressure notifications and cache trimming.** `byard-platform` now watches OS memory pressure (`DISPATCH_SOURCE_TYPE_MEMORYPRESSURE` on macOS, `CreateMemoryResourceNotification` + `GlobalMemoryStatusEx` on Windows, and `/proc/pressure/memory` PSI triggers via `poll(POLLPRI, -1)` on Linux) behind `PressureMonitor::inject` and `Engine::inject_memory_pressure` test seams. On `Moderate`, the engine trims off-screen decoded images, halves the text-measurement cache, shrinks staging and instance-arena slack above the 60-frame high-water mark, and trims the glyph cache; on `Critical`, it also evicts all off-screen images, compacts the glyph and vector atlases to the last frame's working set, releases hidden surfaces' incremental redraw targets at once, and calls `malloc_trim(0)` on Linux glibc, keeping rendered frames pixel-identical. So that the trim can hand memory back, a Byard process on Linux glibc keeps two malloc arenas instead of up to eight per core (`telemetry::limit_heap_arenas`, set first by `App::run`, `byard dev` and the hosts; `MALLOC_ARENA_MAX` or `GLIBC_TUNABLES` still win), since per-thread arenas left nearly everything a critical drop freed resident. After the engine trim, `on memory_pressure(level)` view handlers run in mount order (with the reserved `MemoryPressure` enum: `moderate`, `critical`), followed by `App::on_memory_pressure` and `NativeView::on_memory_pressure` (RFC-0072 section 4).
- **Memory accounting and CI memory budgets.** `byard-core` now tracks GPU allocations by kind through `gpu::Tracked<T>` (`swapchain`, `redraw_target`, `instance_arena`, `glyph_atlas`, `vector_atlas`, `image_cache`, `layers`, `textures`, `staging`, and `package`) and reads process private resident memory via `telemetry::resident_bytes()` (`phys_footprint` on macOS, `/proc/self/statm` minus `RssFile` on Linux, and `PrivateUsage` on Windows). `ci/budgets.toml` gains a `[memory]` table enforced by `frame_budget::idle_gpu_memory_stays_within_budget`, `byard-platform`'s 50-cycle window open/close leak check, and Aura Weather's idle, tour, and 50-tour leak checks (RFC-0072 sections 1 and 2).
- **Memory accounting and CI memory budgets.** `byard-core` now tracks GPU allocations by kind through `gpu::Tracked<T>` (`swapchain`, `redraw_target`, `instance_arena`, `glyph_atlas`, `vector_atlas`, `image_cache`, `layers`, `textures`, `staging`, and `package`) and reads process private resident memory via `telemetry::resident_bytes()` (`phys_footprint` on macOS, `/proc/self/statm` minus `RssFile` on Linux, and `PrivateUsage` on Windows). `ci/budgets.toml` gains a `[memory]` table enforced by `frame_budget::idle_gpu_memory_stays_within_budget`, `byard-platform`'s 50-cycle window open/close leak check, and Aura Weather's idle, tour, and 50-tour leak checks (RFC-0072 sections 1 and 2).
- **An app's own title bar.** `Window #[titlebar: .hidden]` draws the content under where the title bar was and keeps the platform's window buttons over it: the traffic lights on macOS, the caption buttons on Windows and the app's own on Linux. `titlebar_buttons_offset` moves them (macOS), `drag_region: true` on any element makes a press there move the window while buttons inside it keep their presses, and `window.safe_insets` reads where the buttons are so content can stay clear of them, all zero in full screen. `byard shot` draws the buttons' area as a placeholder so layouts can be checked headless. RFC-0073. See `crates/byard-cli/examples/custom_titlebar`.
- **Trackpad gestures and wheel phases.** `pinch(e)`, `rotate(e)`, `swipe(e)` and `smart_zoom(e)` reach any element, with the scale, angle, direction and progress, and where a smart zoom happened; the wheel carries its `phase` (`began`, `changed`, `ended`, `cancelled`, `momentum`) and whether it is `precise`; and `NavStack #[gestures: true]` uses a two-finger swipe for its interactive back, following the gesture and cancelling under halfway. A macOS pinch, rotation and smart zoom come from the platform; a Windows precision touchpad's pinch is Ctrl+wheel; a Wayland compositor's `zwp_pointer_gestures_v1` is bound by the shell backend; and a horizontal precise wheel is the swipe where the platform has no native one. A `ScrollView` takes momentum from the platform instead of flinging again, and stops at once when a precise scroll ends at an edge. `byard shot` takes `--pinch`, `--rotate`, `--swipe` and `--smart-zoom`, and `byard test` steps `pinch`, `rotate`, `swipe` and `smart_zoom`. RFC-0073 §3.
- **The `System` capability.** `system.openUrl(url)`, `reveal(path)`, `openFile(opts)`, `saveFile(opts)` and `pickFolder(opts)` open a link, show a file and ask for one with the platform's own panels, which never block the view. `openUrl` opens `http` and `https`, and any other scheme only when `[system] open_schemes` in `byard.toml` lists it. `byard test` answers a panel from a script with `{ answer_dialog = [...] }`. RFC-0073.
- **URL schemes and file types in a bundle.** `[bundle.url_schemes]` and `[bundle.file_types.<name>]` are written into the macOS `Info.plist`, the Linux `.desktop` entry's `MimeType` and a Windows `register.reg`; `default_browser = true` claims `http` and `https`. `on open(item) => …` receives a URL or file the system opens into the app, and `[bundle] single_instance` forwards a second launch's arguments on Linux over an abstract Unix socket (on by default when schemes or file types are declared). RFC-0073.
- **`System` is opt-in: `features = ["system"]`.** The open and save panels (`rfd`) and single-instance forwarding are behind one `system` feature on `byard`, which turns on `dialogs` in `byard-core` and `system` in `byard-platform`. An app that does not add it links none of that code, and its stripped binary is the size it was; the panel methods answer `err` with kind `unsupported`. `byard-cli` has it, so `byard run` and `byard dev` work with every app.
- **Notifications, dock and taskbar badges and progress.** `system.notify({ title, body, id })` posts a system notification, and a click brings the app forward and runs `on notification_click(id)`, also when the click is what relaunched it. `system.badge(text)` and `system.progress(fraction)` set or clear the dock badge and progress on macOS and the taskbar's on Windows; the free desktop has no equivalent and answers `unsupported`. Permission is asked on the first notification, and a refusal is `err` with kind `denied`. RFC-0073.
- **`System` is opt-in: `features = ["system"]`.** The open and save panels (`rfd`), notifications (the XDG portal client, `UNUserNotificationCenter`, toasts), the dock and taskbar badge and progress, and single-instance forwarding are behind one `system` feature on `byard`, which turns on `dialogs` and `notifications` in `byard-core` and `system` in `byard-platform`. An app that does not add it links none of that code, and its stripped binary is the size it was; the methods that need it answer `err` with kind `unsupported`. `byard-cli` has it, so `byard run` and `byard dev` work with every app.
- **Overlays above platform views.** An `Overlay` (a menu, popover, dialog or toast) that intersects a visible platform view is drawn a second time into its own child surface above the OS view (`CAMetalLayer` on macOS, synchronised `wl_subsurface` on Wayland, child `Window` on X11), sized to the overlay and presented in the same platform transaction as the window, so it is visible instead of hidden behind the embedded content. A modal overlay's scrim is part of that surface, so it dims the platform view too. The child surface exists only while the overlay intersects a platform view, and its GPU memory is released when it closes or moves away. Anything that is not an overlay and is drawn over a platform view is the warning `DrawnUnderPlatformView`, once, instead of being silently invisible. RFC-0069 §6. See the guide's Platform views page.
- **Platform views, an OS view placed by Byard's layout.** `#[byard::platform_view(name = "WebView")]` declares the Rust half of an embedded OS view (a web engine, a video layer, a map SDK), with the same `#[prop]`, `#[event]` and `#[prop(layout)]` machinery a native view has. Byard owns the placement: every frame that moves, resizes, clips or hides it, the OS view is moved in the same platform transaction that presents Byard's content (`CATransaction` on macOS, synchronised `wl_subsurface` on Wayland), so it never lags a frame. It follows the element's rect through resize, scroll, layout motion and scale changes, is clipped to its ancestors' clips, and is hidden (and told, through `visibility(false)`) rather than destroyed when it stops showing or its window is occluded, so a web page keeps its state; unmounting destroys it. An attribute the OS view cannot follow exactly (a rotation, a scale, a `clip(path)`, and on a platform that cannot set them a rounded clip or a partial opacity) is the warning `PlatformViewApproximated`, at check time for a static one and once at run time otherwise. Declared in `byard.toml` under `[platform_views.Name]` with the keys `[native_views.Name]` takes, registered with `App::platform_view::<V>()`, and used from byld like any element. On macOS each host is a layer-backed `NSView` above Byard's `CAMetalLayer`; on Linux each host is a `wl_subsurface` on Wayland (with `wp_viewport` and `wp_alpha_modifier_v1` when available) or a child `Window` on X11. A program with no platform view pays nothing: no placement on its frames, no transaction around its present. RFC-0069 §2 to §4, §9.
- **Platform views, an OS view placed by Byard's layout.** `#[byard::platform_view(name = "WebView")]` declares the Rust half of an embedded OS view (a web engine, a video layer, a map SDK), with the same `#[prop]`, `#[event]` and `#[prop(layout)]` machinery a native view has. Byard owns the placement: every frame that moves, resizes, clips or hides it, the OS view is moved in the same platform transaction that presents Byard's content (`CATransaction` on macOS), so it never lags a frame. It follows the element's rect through resize, scroll, layout motion and scale changes, is clipped to its ancestors' clips, and is hidden (and told, through `visibility(false)`) rather than destroyed when it stops showing or its window is occluded, so a web page keeps its state; unmounting destroys it. An attribute the OS view cannot follow exactly (a rotation, a scale, a `clip(path)`, and on a platform that cannot set them a rounded clip or a partial opacity) is the warning `PlatformViewApproximated`, at check time for a static one and once at run time otherwise. Declared in `byard.toml` under `[platform_views.Name]` with the keys `[native_views.Name]` takes, registered with `App::platform_view::<V>()`, and used from byld like any element. On macOS each host is a layer-backed `NSView` above Byard's `CAMetalLayer`. On Linux a host is a `wl_subsurface` of the window's surface on Wayland (a `Panel` included), moved in synchronised mode so the move lands with the frame and desynchronised again after it, with `wp_viewport` for crop and fractional scale and `wp_alpha_modifier_v1` for opacity when available, or a pair of child windows on X11; where no host fits, the surface falls back to external textures, said once on standard error and forced with `BYARD_PLATFORM_VIEW=texture`. A program with no platform view pays nothing: no placement on its frames, no transaction around its present. RFC-0069 §2 to §4, §9.

- **Native and platform views in the accessibility tree.** `NativeView::accessibility` lets a native view describe itself to a screen reader with a `NativeAccessible` builder: role, name, description, value and numeric range, state, actions, and children with their rectangles (a chart's bars, a map's pins). `a11y_label` on the element still names it, the engine's role and attributes are merged with what the view says, and `on_access_action` delivers the reader's whole request to the view. It is asked only while an assistive technology is connected. A platform view is a `Group` node at its place in Byard's reading order, and accessibility focus moving onto it moves keyboard focus into the OS view, with `focus`, while the OS view letting Tab go moves focus back out. `byard shot --a11y` writes the nodes and `byard test` can `expect` them. RFC-0069 §8.

- **Platform views in the headless tools.** A platform view has no OS view without a window, so `byard shot`, `App::shot` and `byard test` draw a faint placeholder panel at its rect with its name and its `str` props, and `--a11y` names it (`platform view WebView "web"`). From Rust, `App::shot` draws the view's `snapshot()` picture instead when it returns one. `byard test` raises a view's events with `{ emit = { view = "web", event = "title", value = "Docs" } }` and asserts the commands the program sent it, in order, with `{ expect_commands = { view = "web", calls = ["goBack()"] } }`; `page.goBack()` in byld sends one. A platform view's events are declared in `byard.toml` under `events = ["title"]` so the tools check handlers without linking the Rust. RFC-0069 §11.

- **Rust can reach the window a view is drawn in.** `WindowContext` carries a window's `raw_window_handle` and `raw_display_handle` (the `raw-window-handle` 0.6 traits), its scale factor and its surface id. A view registered with `App::window_view` is told its window when the window is made, and told the window is going before it is dropped, so a handle it took never dangles. A controller asks for a window by its `as` name with `byard::on_main`, which runs the closure on the thread that owns the window and answers its result as a future. The context is `!Send` and `!Sync`, borrows from the call that made it, checks the thread it was made on, and answers `HandleError::Unavailable` off that thread, so no handle crosses a thread. A program that never asks for a window pays nothing per frame for this. RFC-0069 section 1.
- **A Linux picture of platform views.** `examples/platform_view_probe` is a `Probe` platform view that fills its OS surface with a colour and rings it in a second one, placed five ways: plain, inside a `ScrollView`, on a `NavStack` screen that another slides over, beside a button whose width springs, and inside a layer-shell `Panel`. Byard's own one pixel frame sits just outside each element, so the OS view can be compared with the hole the layout left. The README says what to look at and how to force the external-texture fallback with `BYARD_PLATFORM_VIEW=texture`. RFC-0069 §3, §9.

- **`byard::Wake` and `NativeView::attach`.** A native view receives a `Send + Sync + Clone` [`Wake`] handle in `attach(&mut self, cx: &AttachCtx<'_>)` after mount on the logic thread, so a worker thread can ask for the view (`wake.view()`) or the program (`wake.frame()`) to render again. Wakes between two frames coalesce into one frame, and waking after unmount or exit is a no-op.
- **Rust can reach the window a view is drawn in.** `WindowContext` carries a window's `raw_window_handle` and `raw_display_handle` (the `raw-window-handle` 0.6 traits), its scale factor and its surface id. A view registered with `App::window_view` is told its window when the window is made, and told the window is going before it is dropped, so a handle it took never dangles. A controller asks for a window by its `as` name with `byard::on_main`, which runs the closure on the thread that owns the window and answers its result as a future. The context is `!Send` and `!Sync`, borrows from the call that made it, checks the thread it was made on, and answers `HandleError::Unavailable` off that thread, so no handle crosses a thread. A program that never asks for a window pays nothing per frame for this. RFC-0069 section 1.
- **Native views take part in focus and input.** A native view with a `focusable` prop (or its own `focusable`) joins the Tab order and takes focus on a click, and while focused it receives keys, text and input-method composition. Its event carries the modifiers, button, pointer id, click count, wheel phase and precision, physical key and key repeat, and it can place the IME candidate window with `cx.set_ime_area`. For Rust code: `NativeProps::focusable`, `PhysicalKey`, `PointerId`, `ScrollPhase`, `ClickCount`, the new `InputEvent` and `Event` fields, and `PlatformHost`'s pointer, key, wheel and scroll callbacks carry them.
- **Native views take part in focus and input.** A native view with a `focusable` prop (or its own `focusable`) joins the Tab order and takes focus on a click, and while focused it receives keys, text and input-method composition. Its event carries the modifiers, button, pointer id, click count, wheel phase and precision, physical key and key repeat, and it can place the IME candidate window with `cx.set_ime_area`. For Rust code: `NativeProps::focusable`, `PhysicalKey`, `PointerId`, `ScrollPhase`, `ClickCount`, the new `InputEvent` and `Event` fields, and `PlatformHost`'s pointer, key, wheel and scroll callbacks carry them.
- **Platform views take part in focus and keyboard.** A platform view is one stop in the Tab order: Tab or Shift+Tab entering it calls its `focus` with the end to start from, and when the OS view lets Tab go past an end, Byard moves to the next or previous stop. Byard follows the OS view's focus, so a click on either side moves focus (and `focus_within`) to it, the focused side is the only one with an IME, and a key the OS view does not handle can be offered back to the app. For Rust code: `PlatformViewChange::Focus` and `Blur`, `FocusDirection`, `PlatformEmitter::focus`, `focus_left` and `key`, and `EventKind::PlatformFocus` with `InputPayload::PlatformFocus`.
- **Rust can reach the window a view is drawn in.** `WindowContext` carries a window's `raw_window_handle` and `raw_display_handle` (the `raw-window-handle` 0.6 traits), its scale factor and its surface id. A view registered with `App::window_view` is told its window when the window is made, and told the window is going before it is dropped, so a handle it took never dangles. A controller asks for a window by its `as` name with `byard::on_main`, which runs the closure on the thread that owns the window and answers its result as a future. The context is `!Send` and `!Sync`, borrows from the call that made it, checks the thread it was made on, and answers `HandleError::Unavailable` off that thread, so no handle crosses a thread. A program that never asks for a window pays nothing per frame for this. RFC-0069 section 1.
- **Native views take part in focus and input.** A native view with a `focusable` prop (or its own `focusable`) joins the Tab order and takes focus on a click, and while focused it receives keys, text and input-method composition. Its event carries the modifiers, button, pointer id, click count, wheel phase and precision, physical key and key repeat, and it can place the IME candidate window with `cx.set_ime_area`. For Rust code: `NativeProps::focusable`, `PhysicalKey`, `PointerId`, `ScrollPhase`, `ClickCount`, the new `InputEvent` and `Event` fields, and `PlatformHost`'s pointer, key, wheel and scroll callbacks carry them.
- **Persistent textures for native views.** `RenderCtx::texture` keeps a GPU texture for a view across frames, `write_texture` uploads only the rectangle that changed, `draw_texture` draws it through the new `texture_quad` pipeline, and `drop_texture` frees it early; unmounting the view frees the rest. The engine budgets them per view, evicts the textures of views that are not on screen when a budget is exceeded, and tells the view through `NativeView::on_texture_lost` so it can upload again. `upload_texture` and `TextureHandle` still work and point here for anything shown more than once. RFC-0069 §10a.
- **`byard::Wake` and `NativeView::attach`.** A native view receives a `Send + Sync + Clone` [`Wake`] handle in `attach(&mut self, cx: &AttachCtx<'_>)` after mount on the logic thread, so a worker thread can ask for the view (`wake.view()`) or the program (`wake.frame()`) to render again. Wakes between two frames coalesce into one frame, and waking after unmount or exit is a no-op.
- **Zero-copy external GPU textures (`external-textures` feature).** `RenderCtx::import_texture`, `RenderCtx::import`, `ExternalChain`, and `RenderCtx::external` import shared GPU buffers (`IOSurface` + `MTLSharedEvent` on macOS, `dmabuf` with modifiers + `sync_file`/timeline semaphore on Linux Vulkan, DXGI shared NT handle + `ID3D12Fence` on Windows Direct3D 12) directly into `wgpu` without CPU readback or upload. The render thread checks fences without blocking, keeps drawing the last complete frame if a producer stalls, notifies producers on `Queue::on_submitted_work_done`, reports device loss via `NativeView::on_texture_lost`, and returns `ImportError` naming why when unavailable (pointing to `RenderCtx::texture` as the fallback). Apps that do not enable `external-textures` compile none of it. RFC-0069 §10b.
- **Persistent textures for native views.** `RenderCtx::texture` keeps a GPU texture for a view across frames, `write_texture` uploads only the rectangle that changed, `draw_texture` draws it through the new `texture_quad` pipeline, and `drop_texture` frees it early; unmounting the view frees the rest. The engine budgets them per view, evicts the textures of views that are not on screen when a budget is exceeded, and tells the view through `NativeView::on_texture_lost` so it can upload again. `upload_texture` and `TextureHandle` still work and point here for anything shown more than once. RFC-0069 §10a.
- **`byard::Wake` and `NativeView::attach`.** A native view receives a `Send + Sync + Clone` [`Wake`] handle in `attach(&mut self, cx: &AttachCtx<'_>)` after mount on the logic thread, so a worker thread can ask for the view (`wake.view()`) or the program (`wake.frame()`) to render again. Wakes between two frames coalesce into one frame, and waking after unmount or exit is a no-op.
- **Zero-copy external GPU textures (`external-textures` feature).** `RenderCtx::import_texture`, `RenderCtx::import`, `ExternalChain`, and `RenderCtx::external` import shared GPU buffers (`IOSurface` + `MTLSharedEvent` on macOS, `dmabuf` with modifiers + `sync_file`/timeline semaphore on Linux Vulkan, DXGI shared NT handle + `ID3D12Fence` on Windows Direct3D 12) directly into `wgpu` without CPU readback or upload. The render thread checks fences without blocking, keeps drawing the last complete frame if a producer stalls, notifies producers on `Queue::on_submitted_work_done`, reports device loss via `NativeView::on_texture_lost`, and returns `ImportError` naming why when unavailable (pointing to `RenderCtx::texture` as the fallback). Apps that do not enable `external-textures` compile none of it. RFC-0069 §10b.
- **A Web Shell example and a foreign-content guide chapter.** `examples/web_shell` is a browser shell whose chrome is byld (tabs in a title bar, an address field with suggestions in an `Overlay`, back, forward and reload, a context menu, a link dropped into a tab, and tabs that sleep while keeping their address and history) and whose page is a platform view. The guide's `foreign-content` chapter covers platform views, external textures, the streams and commands around them, and when to choose which. RFC-0069 §11.
- **`byard::Wake` and `NativeView::attach`.** A native view receives a `Send + Sync + Clone` [`Wake`] handle in `attach(&mut self, cx: &AttachCtx<'_>)` after mount on the logic thread, so a worker thread can ask for the view (`wake.view()`) or the program (`wake.frame()`) to render again. Wakes between two frames coalesce into one frame, and waking after unmount or exit is a no-op.
- **Rust can reach the window a view is drawn in.** `WindowContext` carries a window's `raw_window_handle` and `raw_display_handle` (the `raw-window-handle` 0.6 traits), its scale factor and its surface id. A view registered with `App::window_view` is told its window when the window is made, and told the window is going before it is dropped, so a handle it took never dangles. A controller asks for a window by its `as` name with `byard::on_main`, which runs the closure on the thread that owns the window and answers its result as a future. The context is `!Send` and `!Sync`, borrows from the call that made it, checks the thread it was made on, and answers `HandleError::Unavailable` off that thread, so no handle crosses a thread. A program that never asks for a window pays nothing per frame for this. RFC-0069 section 1.
- **Persistent textures for native views.** `RenderCtx::texture` keeps a GPU texture for a view across frames, `write_texture` uploads only the rectangle that changed, `draw_texture` draws it through the new `texture_quad` pipeline, and `drop_texture` frees it early; unmounting the view frees the rest. The engine budgets them per view, evicts the textures of views that are not on screen when a budget is exceeded, and tells the view through `NativeView::on_texture_lost` so it can upload again. `upload_texture` and `TextureHandle` still work and point here for anything shown more than once. RFC-0069 §10a.
- **`byard::Wake` and `NativeView::attach`.** A native view receives a `Send + Sync + Clone` [`Wake`] handle in `attach(&mut self, cx: &AttachCtx<'_>)` after mount on the logic thread, so a worker thread can ask for the view (`wake.view()`) or the program (`wake.frame()`) to render again. Wakes between two frames coalesce into one frame, and waking after unmount or exit is a no-op.
- **Zero-copy external GPU textures (`external-textures` feature).** `RenderCtx::import_texture`, `RenderCtx::import`, `ExternalChain`, and `RenderCtx::external` import shared GPU buffers (`IOSurface` + `MTLSharedEvent` on macOS, `dmabuf` with modifiers + `sync_file`/timeline semaphore on Linux Vulkan, DXGI shared NT handle + `ID3D12Fence` on Windows Direct3D 12) directly into `wgpu` without CPU readback or upload. The render thread checks fences without blocking, keeps drawing the last complete frame if a producer stalls, notifies producers on `Queue::on_submitted_work_done`, reports device loss via `NativeView::on_texture_lost`, and returns `ImportError` naming why when unavailable (pointing to `RenderCtx::texture` as the fallback). Apps that do not enable `external-textures` compile none of it. RFC-0069 §10b.
- **Pointer cursors (`cursor:`).** Every element accepts a reactive `cursor:` attribute (`default`, `pointer`, `text`, `vertical_text`, `crosshair`, `move`, `grab`, `grabbing`, `not_allowed`, `wait`, `progress`, `help`, `copy`, `alias`, `zoom_in`, `zoom_out`, the resize cursors `resize_n` through `resize_row`, and `none`). `TextField` defaults to `text`, `disabled` elements show their own `cursor:` or `default`, the cursor follows the topmost hit element across `Overlay` and `ScrollView` (including scroll and layout changes under a still pointer), a pressed element keeps its cursor until release, and the host updates the platform cursor only when it changes. Native views can set the pointer cursor from `on_event` via `cx.set_cursor(icon)`. RFC-0073 §4.
- **Drag and drop.** `drop_accept: [.files, .urls, .text, .image]` makes an element a drop target, with `drag_over(d)`, `drag_leave` and `drop(d)` giving `{ files, urls, text, image, at }`, and `on drop_target { … }` styles it while an accepted drop hovers. `drag_out: { kind: .file, value: … }` (or `.url`, `.text`) offers an item to another app when its drag leaves the window, `drag_end(e)` gains `e.outside` and `e.screen` for a drag that ends outside it, and `Window #[position: …]` places a new window in screen coordinates (ignored on Wayland). Drops and drag-out are wired on macOS (`NSDraggingDestination` / `beginDraggingSessionWithItems`) and Wayland (`wl_data_device`), with file drops on X11 and Windows through winit; `byard test` simulates one with `{ drop = { files = ["a.txt"], at = [x, y] } }`. RFC-0073 §2.
- **`shortcut`, app-level key chords.** `shortcut "mod+t" => openTab()` in a view is active while the view is mounted, in every window of the program, wherever focus is; `mod` is Cmd on macOS and Ctrl elsewhere. A key goes first to a focused `TextField`'s editing keys, then to the focused element's `key_down`, and only an unhandled one reaches the innermost mounted, enabled shortcut for the chord. `enabled:` is read on every press and `repeat:` (default false) lets a held chord fire again. `byard check` refuses an unknown chord part with a suggestion and a platform-reserved chord, warns on two in one view and on a chord a text field shadows, and `byard shot --key` and `byard test`'s `{ key = … }` press the same chords. `KeyChord` in `byard-core` parses and labels a chord for the menu bar. RFC-0071.
- **Streams from controllers, and cancellation.** A controller method can return `impl byard::Stream<Item = T>` (or `Result<impl Stream<…>, E>`), and a view handles its items with `each v => …`, its end with `done => …` and its failure with `err e => …`. Items run on the logic thread in the order they were sent, and a whole burst is applied before one re-evaluation, so a thousand values are one frame. A subscription belongs to the block it is written in: when that block unmounts the Rust stream is dropped, a `byard::Sender` sees it closed, and a one-shot call started there is cancelled too (a call marked `#[byard(complete)]` is not). `byard::feed` builds a stream from a closure that pushes, `#[byard(latest)]` keeps only the newest item per tick, `latest` before a call cancels any earlier in-flight call or stream from the same call site, and at most 64 items wait to be applied, so a fast producer is paced instead of filling memory. For Rust code: `Controller::invoke_stream`, `stream_methods`, `latest_methods`, `completes_on_unmount` and the `CallHandle` a spawned call returns.
- **`byard::Wake` and `NativeView::attach`.** A native view receives a `Send + Sync + Clone` [`Wake`] handle in `attach(&mut self, cx: &AttachCtx<'_>)` after mount on the logic thread, so a worker thread can ask for the view (`wake.view()`) or the program (`wake.frame()`) to render again. Wakes between two frames coalesce into one frame, and waking after unmount or exit is a no-op.
- **Commands on a native view.** `#[byard::commands]` on a view's `impl NativeView` block exposes every `#[command]` method to byld, which calls it through the element's `as` name with `ok`/`err` arms: `page.goBack()`, `page.find("rust") ok n => { … }`. A command runs on the logic thread between frames and may return a value or an error; an element that is not mounted answers with `kind: "not_mounted"`. They are declared in `byard.toml` beside the props, and `byard check` validates the name, the argument count and the types, with the nearest name suggested. `examples/sparkline_view` has one. RFC-0070 §4.

- **`byard::image::decode`, image decoding off the IO pool (RFC-0074).** It decodes PNG or JPEG bytes on one or two `byard-decode` threads behind a queue of 64, into a pooled buffer widened or narrowed to RGBA8 in place, and resolves to `DecodedImage { width, height, pixels }` with `pixels` a `Bytes` that gives its buffer back to the pool when the last clone drops. `decode_file` reads the file first. Images past 16384 px a side or 256 MiB decoded are refused from the header. `Image` elements decode through it too, so they no longer hold an IO worker or allocate a fresh buffer and a converted copy per image.

### Deprecated

- **`RenderCtx::upload_texture` and `TextureHandle`**, the one-frame texture path; use `RenderCtx::texture` for anything shown more than once (RFC-0069 §10a).

### Changed

- **The layout engine is taffy 0.17**, from 0.10. It answers a question about a size only with what was measured for that same question, and lays out grids and deep trees faster. Nothing changes in how a program is written.
- **A program's views are kept once.** The host, the interpreter and what a reload is compared with share one copy of them, where each had its own. So is what is in sight where an element is written, which every callback written there copied.
- **An app takes 33 MB less of graphics memory, and more on a Mac.** The atlas its icons are drawn from is as large as they need, from 32 KB, where every app had one of 33.5 MB. And on a GPU that draws in tiles, as Apple's do, the buffer that puts what is drawn in order takes no memory, where it took as much as the window's picture: 14.7 MB for one of 1280 by 720 on a Retina screen, and as much again while something fades.
- **A small app takes a fraction of the graphics memory it did.** It asked for its first block as a game does, 192 MB of it, and now takes 4 MB at a time and more as it draws. What it draws with is made by the first frame that needs it, so an app with no pictures, icons or blur has nothing of theirs, and opens sooner. OpenGL is opened only on a computer whose GPU nothing newer drives.
- **A window at rest gives back the picture it redraws from** after five seconds with nothing to draw, which is as large as the window. The next change makes it again.
- **For Rust code: a host tells the engine to release what is idle.** `PlatformHost::next_visibility_deadline` and `release_hidden_surfaces` are `next_release_deadline` and `release_idle_surfaces`, with the methods of `Engine` they call, since a window that is seen gives memory back too.
- **For Rust code: `ViewTable::build`, `Interpreter::load_views` and `apply_program` take `impl Into<SharedViews>`**, which a borrowed list, a `Vec` or an `Arc` of one is.
- **For Rust code: `RenderFrame::reserve_platform_texture` and `fill_platform_texture`** take the place of `reserve_depth` and `insert_platform_texture_at`.
- **For Rust code: a mesh for `CanvasFill` is made with `FillMesh::new`**, from points and triangles, which gives it the strip its soft edge is. A `FillVertex` has no `uv`: the box a gradient runs across is the mesh's `ramp`.
- **For Rust code: a shader knows the screen's scale.** `viewport.z` in a `Shader`'s WGSL is how many of the screen's pixels a logical one is. It was 0.
- **For Rust code: `WinitHost::with_icon` takes the picture as its file has it**, a PNG or a JPEG, and not its pixels. It keeps no decoded copy, and macOS shows it in the Dock.
- **What opens without a size is 16:9.** A preview, a scenario of `byard test` and a `byard shot` with no `size` are 1280 by 720, as a window opens on a desktop. They were 440 by 880, a phone's. Say `--size 440x880`, or `size = "440x880"` in the scenario file, for the picture it drew before.
- **The examples are one for each subject.** The eighty of one feature each are thirty now: `layout`, `text`, `forms`, `controls`, `components`, `colour`, `surfaces`, `drawing`, `motion`, `scrolling`, `overlays`, `theme`, `data`, `windows`, `shell`, `packages` and a few small apps. Each part is a view in a file of its own, shown on a stage in Byard's identity, and drawn alone with `byard shot --view`. They all have scenarios, and look right in a wide window and in a narrow one.
- **Shadows are as strong as in CSS.** A shadow is now a Gaussian whose deviation is half its `blur`, at half strength on the edge of its shape. It was at full strength there and faded only outwards, about twice as dark as the same numbers in a browser. Shadows are lighter everywhere, and one written by eye may need more alpha.
- **A type style's `line_height` and `tracking` are used.** They were read from the theme and ignored. Text set in a style now has its line height and its letter spacing, Material's built-in styles included, so blocks of text may be a little taller or wider. A line with no `line_height` is 1.2 times its size.
- **The sides of a star with a round `corner` go straight to the notch.** `corner` also pulled the notches of an `ngon` in, so a polygon with round corners had sides that bent inwards. They are straight now.

- **Following the desktop's light or dark setting on Linux takes no process.** On Wayland an app started `dbus-send`, and then kept `dbus-monitor` running with a thread to read it for as long as it lived. It now asks the settings portal over its own connection to the session bus, on a task that sleeps until the portal speaks, so neither program has to be installed, and an app whose theme has a scheme of its own asks nobody. A `PlatformHost` of one's own runs the work that the new `follow_system_scheme` gives it, and is told as before through `on_system_scheme`, which now comes before `on_resume` or `on_start` when the setting is known.
- **byld has a mark of its own.** Square brackets with a caret of light between them, in Aurora's five lights: an attribute list while you write it. The VS Code extension and the `.byd` file icons wear it.
- **Byard has a new visual identity.** The mark is Aurora, five lights in one body, and the slogan is "Alive in every frame". Screens are quiet at rest, light shows what happens and shape shows state. The logos, the app icon, the README, the home page, the guide and the examples wear it, and `docs/design` has the new rules. On the home page the mark is alive: it draws only while it moves, and an idle page draws nothing.
- `App::shot` evaluates and draws a frame only when something can have changed it, as a window does. An app that keeps a stream open is no longer drawn whole every 16 ms while a shot waits.
- In every edition, `#[byard(complete)]` writes to one controller run one at a time in call order. Unmounting, `latest` and reloading leave queued writes in place. Other methods and controllers can still run.

- **Smaller programs.** What runs a controller's stream is compiled once and not again for each stream method. The five services of `byard-desktop` take 60 KB less for it.

- **A native view registered again is no longer refused.** `byard_core::render::registry::register` answered `false` and kept the first entry whenever the name was taken, so a second `App` in one process (as tests make) could not register its views, and a view declared from a manifest as a stand-in (`declare`) could not be replaced by its Rust when that was linked after. Registering the same Rust type again is now `true` and changes nothing, and registering over a declared stand-in replaces it; two different Rust types under one name are still refused.
- **Functions are lowered once and shared across call sites.** Top-level `fn` helpers, view-level `fn`s, named actions (`let f = (...) => ...`), and callbacks used to inline their body at every call site, growing lowering time and closure memory with call sites times body size. Shareable bodies are now lowered once per `fn_table` entry into a reference-counted `SharedFn` whose parameters read runtime slots, while call sites hold only a pointer to it and their lowered argument expressions; calls that depend on the call site (controller calls, `window`/`screens`, probing under `??`, shadowed free variables, or recursive/erroneous bodies) keep inlining. `Interpreter::functions_lowered` counts function body lowerings (50 call sites of one function lower it once).
- **Handlers are lowered once, not on every frame.** The router and the platform views are rebuilt each frame, and each rebuild lowered every handler again, with every function it calls inlined into it. A handler is now handed out again while the expression, the place it is drawn in and every name in sight hold what they held when it was lowered; a lowering that reported an error or made or wrote a signal is not kept, so it runs again as before. A list of 200 rows whose handlers call functions draws an unchanged frame in 0.83 ms instead of 4.7 ms (`cargo bench -p byard-compiler --bench language`), and a browser shell with ten tabs went from 4.8 ms to 0.75 ms a frame. `Interpreter::actions_lowered` counts the lowerings kept.
- **Hidden and minimised windows stop drawing and release GPU targets.** A window that is occluded, minimised, app-hidden, or a Wayland surface whose frame callbacks stop arriving no longer paints frames or advances animations, waking nothing until an event, a wall-clock timer or reveal arrives. After a two-second grace period it drops its incremental redraw target, and a minimised window also reconfigures its swapchain to 1x1 while an occluded one keeps its swapchain for window switchers. Becoming visible redraws the current state in the first frame, and native views hear the change through `NativeView::on_visibility`. RFC-0072 section 3.
- **For Rust code: `NativeView::on_event` takes `cx: &mut EventCtx`.** The context carries `cx.set_cursor(icon)` for setting the pointer cursor while the pointer is over the view, and is re-exported alongside `CursorIcon` from `byard::render`.
- **For Rust code: `HostValue::Bytes` holds `byard::bridge::Bytes`, and `RenderCtx::write_layer` takes `impl Into<Bytes>`.** An image a controller hands a native view used to be copied at every hop: when the reply was delivered, when the view kept it, when it was written to a layer and again when an undrawn frame carried the write over. It is one shared allocation now from the controller's reply to the GPU upload. `Bytes::from(vec)` takes a `Vec<u8>` over without copying, and a `Vec<u8>` can be passed to `write_layer` as is.
- **Hidden and minimised windows stop drawing and release GPU targets.** A window that is occluded, minimised, app-hidden, or (on Wayland) whose `wl_surface.frame` callbacks stop arriving no longer paints frames or advances animations, waking nothing until an event, a wall-clock timer or reveal arrives. On Wayland the host now notifies winit before each present (`pre_present_notify`), so redraws are paced on frame callbacks: on Hyprland a window on another workspace gets the `xdg_toplevel` `suspended` state and no callbacks, and a fully covered window gets no callbacks either, and in both cases the window stops presenting within a frame and idles until reveal, when the outstanding callback completes and drawing resumes. After a two-second grace period it drops its incremental redraw target, and a minimised window also reconfigures its swapchain to 1x1 while an occluded one keeps its swapchain for window switchers. Becoming visible redraws the current state in the first frame, and native views hear the change through `NativeView::on_visibility`. RFC-0072 section 3.

- **Menus.** `MenuBar` with `Menu`, `MenuItem` and `Separator`, and a `ContextMenu` written inside any element: a secondary press opens it at the pointer. An item takes `shortcut` (the same binding a `shortcut` member is, and the chord the menu shows), `enabled`, `checked`, `role` and `icon`, all reactive while the menu is open, and `=> action`. macOS draws them natively, with the standard App, Edit (routed to the focused text field or platform view) and Window menus even when the program writes no `MenuBar`; everywhere else Byard draws the bar at the top of the window and the menus as popups, with `menu_bar`, `menu` and `menu_item` roles for a screen reader. `byard check` refuses a misplaced or duplicate `MenuBar`, a `Menu` outside a bar and a `MenuItem` outside a menu. A `popup: true` anchored `Overlay` is a surface of its own, so it can leave the window. RFC-0071.

- **Linux programs run on Byard's own Wayland shell backend.** In a Wayland session every program (`byard dev`, `byard shot`, `byard test` and a built app, windows and panels alike) opens its surfaces on one Wayland connection instead of through winit: a `Window` is an `xdg_toplevel`, a popup of it an `xdg_popup`. The backend is compiled on every Linux build, and the `wayland-shell` feature remains only as an empty compatibility switch. On Linux `winit` now builds with X11 only (without its Wayland backend, `sctk-adwaita` or `ab_glyph`), so the Wayland crates are linked once through Byard's shell backend. A text field gets an input method through `zwp_text_input_v3`, with the candidate window following the caret, and `scheme = "system"` follows the desktop's light or dark setting, read from the freedesktop portal and watched over D-Bus. Outside a Wayland session (or for a window-only program when `WAYLAND_DISPLAY` cannot connect and `DISPLAY` is set) windows run on winit over X11; startup connects to the Wayland compositor at most once, reusing the probe's connection when `DISPLAY` is also set; a window-only program with no `DISPLAY` and no reachable Wayland compositor stops with a clear error, and a `Panel` still stops with `PanelsUnsupported`. RFC-0068, RFC-0071.

### Fixed

- **Hit targets and native views inside a `ScrollView` under `translate`, `scale` or `rotate` are clipped in the viewport's own frame.** Scroll offsets now compose in the `ScrollView`'s local frame and hit regions track enclosing viewport clips without intersecting local coordinates against window-space clip rects, while untransformed trees keep the unframed fast path.
- **A native view that moves by itself gets its frames.** `cx.request_repaint()` marked the frame being drawn and asked for no other, so such a view stood still until something else drew the window. Iris's loader was one: while a project was built it moved only when the terminal wrote a line.
- **A wheel scrolls what is on top under the pointer.** A code editor or a field took it before a panel drawn over it, and a list at its end gave it to the page behind. Iris's settings, over its code, scrolled the code.
- **A `ScrollView` is not left past the end of what it holds.** When its content got shorter it was drawn as far down as before, with nothing in it until it was scrolled, as the sections of Iris's settings were. It is held to the new end, and its `var` says so.
- **A native view goes where it is scrolled or moved to.** Inside a `ScrollView` that was scrolled, or a container with a `translate` or a `scale`, it was drawn where it had been laid out. A small one was also told where it was pressed from the corner of its grown target instead of its own.
- **A press a native view took does not scroll what holds it.** Dragging something inside a view that draws itself, such as an element on a canvas, also slid the `ScrollView` round it. A drag that begins beside the view still scrolls, and goes on over it.
- **What is out of sight in a `ScrollView` moves nothing after it.** A `windowed` list with no rows, or one scrolled away, was counted as other than what it had been built as, so every element after it took the size, the place and the clip of another. In Iris, opening the Problems panel of a project with none broke the side and the status bar.
- **An element on Iris's canvas is dragged in one go.** It had to be chosen first and dragged after, and the drag was let go of when the pointer left the preview.
- **What a frame drawn into a native view's texture leaves see-through is as see-through as it says.** `cx.draw_frame` multiplied its colours by their alpha twice, so a half clear white came out grey, and so did the soft edges of text on nothing in a preview of Iris's.
- **A `Clip` that is turned or scaled cuts what it holds where it is drawn.** It was cut where the `Clip` would be with no transform of its own, and its `path` did not grow with an ancestor's `scale`.
- **What has left goes when its motion ends.** A window that was at rest kept the last frame of an `on leave` until something else drew it, and a `ScrollView` on its way out still followed the wheel.
- **The page under a modal `Overlay` stays still.** A wheel scrolled it and a swipe from the edge went back in it.
- **`on hover` works inside a modal `Overlay`** on an element that only looks another way and handles nothing.
- **Arithmetic no longer writes `-0`.** `{-x}` of a zero, and a zero multiplied by a negative number, read as `0`.
- **Letting go of a swipe back does not undo another navigation.** One that a program began while a finger had the screen was put back when the finger was lifted.
- **A `ScrollView` inside another is pressed only where both show.** What it had below the edge of the one around it was not drawn, and a press there was still on it.
- **An `align` before the `axis` of a `ScrollView` is kept.** `align: center, axis: horizontal` was laid out from the start, and written the other way round it was centred.
- **A `RadioButton` tells its `change` and Space picks it.** `change(v)` was in the reference and never ran when a button was picked, and Space did nothing on the one that had focus. An arrow goes past the ones that are `disabled`.
- **A controlled `Toggle`, `Checkbox` or `Slider` is laid out with what it is given now.** One written `value: x, change(v) => …` took `x` only when it was painted, so its `on checked` layout and the size around it were a frame late, and wrong on the first one.
- **Elements that share a style do not share its motion.** Two cards with one style that says `on hover { bg: … }` with a curve moved as one: the last drawn told both where to go, so the one under the pointer did not change. Each now goes its own way, and one that is shown again starts from what it is and not from where it was left.
- **The pointer finds a `Slider`, a `TextField` and a `CodeEditor` where they are drawn.** A slider that was moved, was inside something larger or had been scrolled sideways took the value of another place, and a press in a field of several lines on a scrolled page put the caret in another line.
- **`NavStack` and `NavHost` draw what they accept.** `border`, `gradient`, `shadow`, `overlay`, `outline`, `blur`, `light` and `ripple` passed the check and were not drawn. One that is turned or faded takes its text along, and one that is moved is pressed where it is.
- **`byard fmt` leaves alone what it formatted.** A `?` between two long tuples in an attribute was put on a line of its own the first time and taken back the second.
- **A reply that does not fit its type names the field.** `state as Launch` says `Launch.recent[].path` is another type or is not there, where it printed both types whole, and a record with no name is shown by its first six fields.
- **Commands of a view inside a `Window` or a `Panel`.** `name.cmd()` answered `not_mounted` there, and also for an element a `when` showed after the action was first read. Both reach the view now.
- **A shell stays when its last screen goes and comes back.** The first surface after none was made on another graphics instance than the engine's, and a program drawn by software ended there.

- **A view sees its own names and the file's, and none of its caller's.** A `var` or a `let` of a view hid a function or a constant of the same name from every view it used, which then read the wrong thing with no error. What a slot holds still sees the names of the view it is written in.

- **A drag over a native view goes on.** A press that no native view took is of the element it was made on until it ends. The views it went over had its moves and its release, so a panel that is pulled over a map stopped there.

- **The memory of a view that writes its texture on each frame.** A frame that was not drawn in time leaves what it wrote to the next one. On a GPU that was always a frame behind that went on for ever, with all the pixels of each frame, and the app grew by hundreds of megabytes. What was drawn is left behind now, and so is a write that a newer one covers.

- **`screens` in a program of one window on Wayland.** It was empty until a screen was connected or taken away.

- **An app with a page and a Wayland extension opens its window.** What an extension or an embedded view read from the compositor could leave the window's own first size waiting for the next thing to happen, and on some starts nothing did.

- **A press in a `ScrollView` whose parent is moved.** With a `translate` or a `scale` on an ancestor, the list took no press on the side it came from: its edges were moved twice.
- **The edges of what is drawn over joined backgrounds.** The partly covered pixels round a box over a `fuse` container's surface let what was behind the surface through, the desktop in a panel. They blend with the surface now.
- **The text under joined backgrounds.** A `fuse` container drawn over another element's text let that text show through it.
- **`PanelTakesNoKeys` on a `keyboard` chosen by a condition.** A panel with `keyboard: open ? exclusive : on_demand` was told that it never has the keys.
- **A native view goes where it is scrolled or moved to.** Inside a `ScrollView` that was scrolled, or a container with a `translate` or a `scale`, it was drawn where it had been laid out. A small one was also told where it was pressed from the corner of its grown target instead of its own.
- **A choice of a list and an empty one is that list.** `let some = on ? rows : []` was of no known type to `byard check`, so `some.get(0) != none` was refused as never absent and a wrong field of a row was not told.
- **A hidden window's graphics memory is given back.** It was let go of, but the driver was not asked to free it until the next frame, which a hidden window has none of.
- **An app built with `byard build --aot` opens in a Wayland session** without XWayland, and gives memory back when it is hidden or the system asks, as any other.
- **Cmd+Q asks the windows.** On macOS it ended the program at once, so a `close =>` that asks whether to save was never asked. Each window is now asked to close, as its button does.
- **An app's data on macOS is under its identifier alone.** `com.acme.notes` kept it in `dev.byard.com.acme.notes`. What was there is moved the first time the app looks for it.
- **`offset: y` on a `ScrollView`, and a side `on measure` has not, are told.** One number is both axes to a pair, so the list did not move where it was sent; it is `offset: (0, y)` or `offset.y: y`. `it.width` was nothing in silence, and the reference said it was right: the sides are `it.w`, `it.h`, `it.x` and `it.y`.
- **A map is emptied with `[:]`.** `ages = [:]` in an action was refused with `CannotInfer`, though `ages` had its type written. A list could always be emptied with `[]`.
- **What names no colour follows `t.dark`.** After a program wrote it, text with no `color` and a control with none kept the colours of the scheme before.
- **A column was sometimes far taller than what is in it.** One with a chart as wide as its room and a text of more than a line took the height the text has at a word a line, from its second frame on.
- **Iris follows what other programs write.** A branch checked out, a formatter or another editor left Iris with the files as it had opened them, and saving wrote the old text over the new one. The tree, the branch, the problems and the open files now follow the folder. A file that changed under changes not saved is kept, and saving it asks which of the two texts stays.
- **An entry accepted in Iris's completion list closes the list.** It opened again at once with the word just put in.
- **A `shortcut` with Shift works in a window.** `mod+shift+t` was never matched: with Shift held the system names the key `T`, and `}` for the `]` of `mod+shift+]`. The key of a chord is now the one written on it, with Caps Lock on too.
- **A `let` reads what is declared under it.** The members of a view may come in any order, but a `let`, or the first value of a `var`, that read a name declared on a later line got nothing for it, and nothing said so.
- **The window's buttons on macOS stay where `titlebar_buttons_offset` puts them.** They went back to the system's own place when the window's title or size changed.
- **An icon goes where its ancestors go.** A `VectorIcon` stayed where layout had put it when an element round it was moved or scaled, or opened from an anchor, and so did the text of a field and of a `CodeEditor`.
- **A fade takes less memory.** A box that only fades the one element in it is drawn without a picture of its own, and the picture a fade needs, as large as the window, is dropped when the fade is over.
- **A web page or a video drawn by the app fades with what holds it and no more.** One that came after something fading could be drawn in its picture, and fade with it.
- **A new window is drawn at once on macOS.** One could stay blank until something in it changed, since macOS gives it nothing to draw on until it shows it.
- **An icon on macOS has the shape and the margin of the others.** A picture that fills its square was shown smaller, on a grey plate.
- **A preview keeps its controllers through an edit** that leaves its view the shape it had.
- **Three presses in a field select all of it**, or the paragraph in one of many lines.
- **A length read from a parameter checks.** `width: spec.width`, with a record for a parameter, was refused as no length.
- **An app no longer looks for `.svg`.** `"icons/{name}.svg"` with an empty name was looked for as a file, and told as missing.
- **A view with DMA-BUF frames goes away without hanging the app.** On Wayland, the thread that waits for the compositor to let go of a frame could sleep for ever when its view was removed, and the app waited for it.
- **What is written later is painted on top.** Something translucent, with a border or with a gradient was painted under an image, a `Canvas`, a text or a Rust view it covered: in a `ZStack`, with a negative margin, moved by a `translate`, or as the header of a `ScrollView`. So was a circle or a line over a filled `path` of the same `Canvas`. A screen where nothing covers anything is drawn as before, and one where something does still takes a single pass.
- **A Rust view fills the room it has.** Without a `width` it had none in a `ZStack` or in a parent that centres, and one given a `width` or a `height` alone was not that size.
- **A long list that appears builds what shows.** One in a `when` or a screen that opens made every row in its first frame, and not only those in its window.
- **A shader's layers take the memory they use.** The array texture of a `Shader` with `LAYERS` was made whole when the app started, also when no view that draws with it was ever shown. It is made when a layer is written, and grows with them.
- **A program in a page survives losing WebGL2 while it draws.** When the browser took the graphics back in the middle of a frame, the program ended with "Out of Memory" and did not start again.
- **A large preview doesn't shrink the others.** Iris's canvas drew every preview of a file at the scale that fits the widest, so a button beside a whole screen could not be read. Each one is fitted on its own now, with its scale beside its name.
- **Iris's canvas takes no width from the code.** In Split mode, previews wider than their half pushed the code aside for a moment when they were drawn, and a small preview's warning was written over its name.
- **`byard fmt` writes `Fn()?` together.** The type of a function that may not be there came out as `Fn() ?`.
- **Undo gives back the line a comment was on.** Undoing in the editor's outline the element added after one that ends in a comment joined the next line to it.
- **`grow` takes a fraction.** `grow: 0.25` on a box was read as none, in silence.
- **An `Overlay` that opens moves nothing.** It took a `gap` in its parent, a share of `justify: between` and a cell of a `Grid`, so what was under a menu shifted when it opened.
- **A menu above a platform view is drawn where there is no host for the view.** `byard shot` and the apps on Windows left it out.
- **A lambda's item hides what is injected under its name.** With `inject Theme as t`, `tasks.find(t => t.id == 1)` was `UnknownThemeToken`, and a field called as a token was the token.
- **A `translate` or a `scale` can read a field of a view's parameter.** `byard check` said it was no number, and `byard shot` and an app would not draw the program.
- **What a `ScrollView` holds keeps its height.** A child written with a `height`, an `Image` or a `Canvas` right inside one was squeezed to the room there was, so there was nothing to scroll to.
- **A `ScrollView` scrolls without an `offset`.** The guide said the wheel, a trackpad or a drag moves it, but nothing did unless its `offset` named a `var`. A view now keeps where it is by itself, along the axis it scrolls, and the keyboard and a screen reader move it too.
- **A view that comes back starts again.** What was in a `when` that turned false, or a row that left a list, came back with the values its `var`s had, though the guide always said it starts from the first ones. Now it does, windows and the history of a `NavStack` included, and what it held is given back: a screen that opens a dialog a thousand times keeps the memory of one.
- **A branch goes straight to what it shows.** A `when` or a `NavStack` that appeared inside another `when` was drawn for a moment as if its condition were false or its path the first route. The wrong branch was made, its `on mount` ran, and a stack on `/detail` had `/` under it.
- **`window` in an attribute is its own window's.** `pt: window.safe_insets.top` was always 0, so what a hidden title bar covers could not be kept clear, and with two windows open `window.width` in an attribute could be the other one's.
- **A `Spacer` in a padded column takes only what is left.** It counted the column's padding as its own, so a column that nearly filled its window went past it by as much and cut what was at the bottom.
- **Frosted glass is still while the window scrolls or grows.** The blur of what is behind a pane was sampled on a grid tied to the pane, so it shimmered as the pane moved.
- **A `Clip` and a `ScrollView` cut to their corners.** What was in a `Clip` with another inside it, or in a `ScrollView` with a `radius`, showed past the round corners.
- **A border has no dark line inside it, and a ramp stays inside its border.** A border in the colour of its box showed a seam where the two met.
- **A path on a canvas has a soft edge.** The edges of a filled or stroked `path` were steps, the only ones on the screen that were. They are as smooth as a box's corners now, at any scale, and a line thinner than a pixel is fainter and not a row of dots.
- **A path that moves is not worked out again.** Every `path` body on the screen was tessellated once per frame while its canvas scrolled or moved, and each row of a list kept a mesh of its own of the same icon. They share one now, and moving costs nothing.
- **A thick path that moves leaves nothing behind.** What was drawn again was the box of the line's points without its thickness, so the edge of a thick line could stay where it had been.
- **Curves on a canvas are smooth at any size.** A `path` was made of too few lines when it was large or its element was scaled.
- **`align_self: stretch` stretches a `TextField`, a `Slider` and a horizontal `ScrollView`.** They kept the width they have on their own.
- **`width: 0` with `grow: 1` shares out the room evenly.** An element with it was still never narrower than what it held.
- **One line of text in a wide box goes where `align` says.** With `wrap: false` it was always at the start, whether its room came from a `width` or a `grow`.
- **`col_span`, `col` and `row` work on a view you wrote.** In a `Grid` they were read only on an element written there.
- **`match` in more places.** Its arms can call the views of a package, and it can choose a word (`align: match side { … }`), as `?:` could.
- **Errors in a `match` arm, in an `on width` block and in a package's theme say where they are.** They pointed at another line, or another file, and a call on a theme token that does not exist was not an error at all.
- **Hot reload keeps the root's `var`.** One with the same name in a view inside could take its value.
- **A picture gives the keyboard to the panel that asks for it.** `byard shot` and `byard test` did not know `keyboard: exclusive`, so a key went nowhere until something was tapped.
- **The terminal of `byard dev` no longer lists each icon it makes.**
- **A morph keeps its outline.** Half way between two shapes the `stroke` of a `morph` faded where they differ, because the two outlines were blended and not the shape between them.
- **`opacity` stops at 0 and 1.** A spring that overshot drew colours brighter than written.
- **No stripes in a wide backdrop blur.** `blur` read one pixel of every few when its radius was large, so text behind a pane became vertical stripes. The picture is now shrunk by averaging every pixel and blurred after.
- **The words of a `TextField` are in its middle.** They were a tenth of their size too low, and so were those of a `CodeEditor` and of a compiled window.
- **What a frame repaints covers what changed.** Between whole redraws the engine draws only the box around what changed, and that box was wrong for several things: a rotated, scaled or moved element was measured where its layout put it, an opacity group that faded, a recoloured vector icon and a filled path that moved were not measured at all, and a shadow, a wrapped paragraph or a last ripple that went away left its old pixels behind. They showed as rows that never faded in, or parts of an element cut off or left on screen, until something else redrew the window.
- **A vector icon shows as soon as it is ready.** Its distance field is generated on another thread, and nothing asked for the frame it landed in to be drawn: in a program at rest the icon stayed blank until the pointer moved, and in one with several windows until something else in each of them changed.
- **A photo comes the way up its camera was held.** `Image` drew a JPEG as its pixels are stored and ignored the orientation the camera writes beside them, so a photo taken with the phone upright was on its side. The decoder now turns it, for `Image` and for `byard::image::decode`, and the size it reports is that of the picture as shown.
- **A stream marked `latest` or `state` queues one item.** Up to 64 values waited for a view that was behind, which then went through all of them; now only the newest waits.

- **A finger that held a control which went away moves nothing else.** When the row of a held slider was replaced by another, the drag went on in the slider that took its place. It now ends with the element it began on, and the new one waits to be pressed.

- **A failed call about something that is gone is not reported.** An error of kind `gone` with no `err` arm is what the view wanted.

- **`scheme = "system"` is right from the first frame, and on every Linux desktop.** On Wayland the setting was read before there was an app to tell, so a dark desktop got a light app until the setting changed; a change back to light was not seen on desktops that have a value for light (GNOME, KDE); a portal that started after the app was never asked; and on X11 no app followed the setting. On macOS and Windows the first frame could be drawn in the other scheme.
- **`system.reveal` opens the folder when no file manager answers on Linux.** It asked with `dbus-send` and did not look at the answer, so without a file manager on the bus nothing happened. `dbus-send` is no longer needed.
- **`system.openUrl` leaves no ended process behind.** On Linux and macOS each URL opened left a process in the system's table until the app closed.
- **Notifications on Linux go on after the session bus restarts,** and only the desktop's portal can say that one was clicked: any program of the session could before.
- **A window no longer keeps an old frame.** When the surface had no texture for a draw (it had to be configured again, or took too long), nothing drew the frame it missed. If that was the last change, it stayed off the screen until something else happened. Another draw is now asked for.
- **An app that is covered shows its changes to the tool that inspects it.** They waited for a frame to reach the screen, and a covered window presents none. They now wait 250 ms at most. A change published while the server read the one before it could also stay behind.
- **A slider tells what it was dragged to.** `change` on a `Slider` ran for assistive technology only. It now runs for the pointer and the arrow keys too.
- **A one-line field gives Up and Down to a shortcut that asks for them**, so a launcher can move its selection while the text keeps the focus. An input method that is composing keeps both.
- **Only the user who runs an app can hand it links and files.** On Linux nothing checked who connected to the socket a second launch uses.
- **`byard fmt` no longer adds a comma after the answer of a preview** that it breaks over several lines.
- **An app at rest wakes for nothing.** It looked four times a second for work that had not announced itself, and `byard dev` far more often. A saved file or asset now wakes it.
- **A name bound inside a lambda or a handler hides the parameter of that name.** In `loads.map(it => match it { .failed(it) => it, … })` the arm read the whole case and not the field it had just bound, and a handler's `let text = text.trim()` or `for text in …` went on reading the event's payload. A `let`, a `match` binding and a `for` variable are now what the code after them reads, as a nested lambda's parameter already was.
- **An app at rest costs nothing.** The logic thread evaluated and laid out the whole view every 6 ms with nothing on screen changing, so an app with a large view kept a core busy while idle. It now sleeps until input, a result, a wake, a resize or a saved file, and a motion or a press that starts after a rest is timed from when it starts. A runtime of one's own says when it rests with `LogicRuntime::at_rest`; one that does not is ticked as before.
- **Icons with overlapping shapes are whole.** In a `VectorIcon` whose shapes overlap, as a magnifier's handle does its ring, the generator could take one of them for a hole and fill the corner around it instead. Shapes of one nonzero fill are now told from holes by what is filled on each side of their outline; an icon of several colours still reads the part on top as cut out. Fields cached on disk are made again.
- **Ctrl with a letter works as a shortcut on macOS while a field has focus.** `shortcut "ctrl+g"` was taken for typing there, so it never fired from a `TextField` or a `CodeEditor` and `byard check` warned about it. macOS types nothing for Control with a letter or the space bar, so the chord now reaches the shortcut.
- **An unbundled macOS app with `system` starts.** Running the executable on its own (`./target/release/app`, not inside a `.app`) aborted at startup, because the notification center refuses a process with no bundle. The click handler is now installed only in a real app bundle; outside one, `system.notify` still prints what it would have posted.
- **A method called through `?.` gives its value.** `x?.trim() ?? "nothing"` was "nothing" whatever `x` held, and `byard check` accepted any method there, `x?.nosuch()` included: a call whose callee is `a?.m` reached no branch of the interpreter or the checker. `a?.m(args)` is now nothing when `a` is, without running the method or its arguments, and `a.m(args)` otherwise, in both editions. It is checked as `a.m(args)` is (an unknown method is `UnknownMethod`) and gives a `T?`, so from edition 2027 handing it to a `Text` without `??` is `NoneNotHandled`. `?.` on a controller handle or an element's `as` name is the new error `NeverNone`. A native view refuses the form (`unsupported method call through ?.`).
- **An event's payload passed straight to a controller call arrives.** `drag_end(e) => rec.say(e.dx)` sent `Unit`, and `rec.say(e)` sent the text `"e"`: a controller call's arguments (and a native or platform view command's) were lowered without the handler's payload name, so `e` read as an enum token. A `#[byard_controller]` method taking an `f64` saw 0, which is how Iris's canvas handles came to change nothing when dragged. The arguments now read the payload as every other expression in the action does; a result arm still binds its own (`err e =>` is the error).
- **The key that gives a window the focus was typed twice on X11.** winit replays every key held when a window gains the focus as a synthetic press, and the winit host passed it on, so a key pressed as the focus arrived (typing straight after a click, or a key held while switching windows) reached a text field twice. A synthetic press now reaches nothing; a synthetic release still lets the key go. Found by the inspect protocol's acceptance tests, which type through the X server.
- **Iris's canvas redraws on a save when the system has no file watch left.** The canvas watched the project with the system's events and, when it could not get a watch (inotify's instances are shared by every program of the user), it no longer saw saves made in an editor. It now looks at the files every 250 ms in that case. On Linux the canvas also read a file between the truncation and the write of a save, drew nothing from it and lost each preview's state; it now redraws on the close that ends the save (or a rename into place), not on each write.
- **A press on a short row went to the row below it.** A hit area grown to the 44 by 44 minimum (RFC-0003 E8) is kept inside its parent by moving it, so the last of a list of rows shorter than 44 had its area moved up over most of the row before it, and a row whose role takes focus took presses meant for its neighbour the same way. A grown area no longer takes a point that lies on another target, unless that target holds it (a row around a small button keeps the button's area). RFC-0003 E8 says what is built.
- **Function keys and the page keys in shortcuts.** A `shortcut` could not name F1 to F24 (`byard check` refused `F5`), and the winit host never reported PageUp, PageDown, Insert or any function key but F10, so a chord on them could not fire. Chords now take `F1` to `F24`, and both the winit host and Byard's own Wayland shell report those keys.
- **Ctrl+Tab reaches shortcuts.** Tab with Ctrl, Alt or the platform key held moved focus like a plain Tab, so `shortcut "ctrl+Tab"` (switching tabs, as every browser does) never fired. Only Tab and Shift+Tab move focus now; a chord on Tab goes to the focused element and the shortcut table like any other key.
- **A function that calls something nothing declares is told the name is unknown.** `fn twice(x: Int) -> Int => missing(x) * 2` was told `ImpureFunction` ("must be pure: it may read only its parameters"), which sent people looking for state the function reached when the function they called does not exist. A name no view holds is now `UnknownName`; a view's state or an injected controller read from a `fn` or a constant is still `ImpureFunction` or `ImpureConstant`.
- **A `fn` given `now()` in an action reads the clock on every run.** Outside a handler's own payload a call kept its arguments in a memo, and the clock is no signal, so `on change(n) => t = stamp(now())`, an `every` or a named action answered the first run's time forever. Inside an action the arguments are now evaluated at each call.
- **An `inject` of a controller named somewhat like a store is no longer an error.** The checker took an injected name within half its length of a context or store as a misspelling of it, so `inject BrowserMemory as memory`, a controller the Rust half provides, was refused as a misspelt `BrowserData` (`UnknownContext`). Only a name a typo away (two edits at most) is taken for a misspelling now; anything else is left for the running app to resolve, as a controller or capability.
- **A program can keep more than one store between runs.** Each `store … persist` added `inject Store as __byard_store` to the root view, so a second persisted store failed with `NameCollision` on that generated name. Each kept store now injects the capability under a name of its own.
- **A `for` key that calls a function gives each item its own key.** The key is one expression run for every item, and a call in it kept the value it had for the first item, so `for e in engines key name(e)` gave every item the first name and drew only one row (`DuplicateForKey`). A call in a key is now made per item, as in a lambda.
- **A `fn` that takes a function calls it.** `fn apply(f: Fn(Int) -> Int, v: Int) -> Int => f(v)` checked, but `apply(x => x + k, v)` evaluated to nothing, so a text showed nothing. A lambda, a view function or a `let` lambda passed to a `Fn` parameter now runs among the names it was written among, even where the callee has a parameter of the same name.
- **A platform view's handlers are released once it is gone.** The handlers of the last 32 platform views to unmount were kept for good, so that an event a view sends while it is destroyed (a web view's `session`) still reaches its handler; a browser that had closed 32 tabs held about 4 MB of them. The host now says when it has destroyed a view (`InputPayload::PlatformDestroyed`, after every event the view sent), and its handlers go then. The cap of 32 is left only for a host that stops presenting.
- **Commands on a platform view are checked against `byard.toml` and the registered view.** `PlatformViewInfo` now carries `commands`, `#[byard::commands]` supports `impl PlatformView` blocks (requiring `()` return types since platform view commands run fire-and-forget on the main thread, with an optional trailing `&mut Host<'_>`), `[platform_views.Name.commands]` feeds `byard check` and the startup drift check, and `byard check` reports `UnknownCommand` (with the nearest name), `ArityMismatch`, `CommandArgumentTypeMismatch`, and `PlatformCommandHasNoReply` when `ok`/`err` arms are written on a platform view command. RFC-0070 §4.
- **Clicks and hover on a promoted overlay over a platform view on Wayland.** Wayland promoted overlays are `wl_subsurface`s whose pointer, touch and gesture events arrive on that child surface instead of the parent window, so the shell backend previously dropped them. Each live Wayland overlay subsurface now registers its owning surface and logical origin, and the shell backend routes events over it back to the owning window in window coordinates and clears hover cleanly if the overlay closes while hovered. RFC-0069 §6.
- **A button that hides itself while loading.** Calls and streams started by a named action passed to a component now survive when the action hides that component. An action written inside the disappearing branch is still cancelled (#651).

- **Button label colours.** A `Button` label now follows `color` in style states such as `on selected` and `on hover`, including transitions into and out of the state.
- **Theme colours in shadows.** A shadow with `color: t.primary` now draws in the active scheme’s colour, including in a list of layers or a style state. An explicit alpha such as `t.primary.alpha(0.3)` still sets the opacity.
- **Text in a crowded `Row`.** A wrapping `Text` keeps its longest word whole when it fits in the row. A wider word still breaks, and `min_width: 0` lets the row squeeze the text further.
- `Checkbox` uses the theme's `on_primary` for its tick and mixed dash, or contrasting black or white on a custom `bg`. Set `color` directly or in a style state to choose your own (#655).
- **Package fonts.** Naming a package font on one text leaves the default face alone on the others. A bare name such as `font: Display` now suggests `"kit/Display"` when the package `kit` declares that face, including in the package's own views.

- **Platform views in a window or panel.** An element's OS view was asked for when the view was lowered, before any surface had been reached, so its `Create` named the program's main surface instead of the window or panel it was drawn in. It is asked for on the first frame the element is drawn now, with the surface it is actually in; a view in a branch that is not shown asks for nothing until it is.
- **A `NavStack` transition inside a `Window`.** The surface stopped drawing one frame into the animation, leaving the incoming screen half way on and the covered screen's platform view still shown. A structural transition now makes every surface want another frame until it settles.
- **A persisted store kept a stale value.** Setting a key twice in a row, or changing several fields of a `store … persist` in one action, could leave the file with an earlier value: the writes ran as tasks the pool could start in either order. Controller calls now begin in the order the program made them, and `Store` keeps the last value set for each key.
- **Popups from a panel on Wayland.** An anchored `Overlay` in a `Panel` opened a popup the Wayland backend could not make, and the program stopped. It is an `xdg_popup` now, placed by the compositor; one with the grab closes on a click outside it.

- **A drawn menu is no longer a black box.** The menus Byard draws asked the theme for `surface_container`, `on_surface`, `on_surface_variant` and `outline_variant`, but its tokens are `surfaceContainer` and so on; every lookup but `surface` found nothing and fell back to black, so an open menu was black with black labels. The roles are typed now, and one a theme leaves out falls back to the base scheme. A submenu inside an open menu is its title on a row, aligned with the items beside it, then its items, indented; it was one 26 px box that centred the title and let the items spill out of the menu. A drawn item is greyed out while its `enabled:` is false and shows a check mark while its `checked:` is true, as the guide says. An X11 popup is also created hidden and shown once its first frame is presented, and its screen position is computed in physical pixels, so it lands at its anchor on scaled and second monitors. RFC-0071.
- **Wayland shell seat lookup.** `Devices::seat_mut` in `byard-platform` no longer uses `expect` after pushing a new seat, and the shell module now denies `unwrap` and `expect` outside tests.

- **A controller method that panics answers.** The call's `err` arm never ran and the program waited for the answer for good, whether the method panicked at once, after an `.await` or while streaming. It answers now with `kind: "panicked"` and a `message` that says what the panic said; a stream delivers the items it had sent first.
- **Controller methods run in the order the view called them.** Calls left the view in program order, but the body of a method made by `#[byard_controller]` ran in a task the pool could pick up in any order, so two `room.save(…)` in one action could land the other way round. What a method does before its first `.await` is now done before the next call's method begins; after that, calls overlap as before. A method that blocks its thread holds the next one up for 50 ms at most. Two controllers do not wait for each other.
- **Streams start in order with their controller's calls.** A stream was made inside its own pool task, so `room.save(x)` and `room.watch()` in one action could reach the controller either way round. It has its place in the same order as a call now. For Rust code that implements `Controller` by hand: `invoke_stream` is called on the logic thread, as `invoke` is, so work it does before it returns the stream belongs in the stream's first poll.
- **A call with no arms that fails is reported.** `room.save(x)` dropped its error, while `room.save(x) ok r => { … }` reported it as `ControllerCallFailed`. Both report it now, at the call, also when the block that made the call has gone since. A call whose failure does not matter says so with `err e => {}`.
- **`#[byard(complete)]` on a stream is a compile error.** It was accepted, and the stream then ran for as long as the app did, since `complete` is what keeps a block that unmounts from cancelling. Streams always stop with their block now, also those of a controller that implements `completes_on_unmount` by hand.
- **A call whose arguments do not fit the method is refused.** A number past the end of a parameter's integer type wrapped (300 reached a `u8` as 44, -1 a `u32` as 4294967295), a missing argument was `0` or `""`, and an extra one was dropped. The method does not run now: the call answers with `kind: "bad_argument"`, a `message` that names the method and the argument, and a `path` (`size.width`, `levels[2]`). Trailing `Option` parameters may be left out. A value of the wrong shape is still converted to the type's empty value. For Rust code: `FromHostValue` has two provided methods, `try_from_host` and `left_out`, so implementations written by hand compile and behave as before; `bridge::Arguments` does the same checks for a `Controller` written by hand; and `from_host` gives the nearest number in range where it wrapped.
- **A native view's command refuses a number it cannot hold.** `chart.dim(300)` ran a command that takes a `u8` with 44. It answers `kind: "bad_argument"` and does not run, as a controller's method does. A prop, and a platform view's command, have nobody to answer: they get the nearest number the type has, 255.
- **`byard check` checks the calls to `Http`, `Json` and `Store`.** Only `System`'s methods were known, so `http.gett("/x")` and `http.get(1, 2, 3, 4)` passed the check and failed when the app ran. A method a built-in capability does not have is an `UnknownMethod`, with the closest one suggested, and a wrong number of arguments an `ArityMismatch`, for `System` too.

## [0.2.0-beta.1] - 2026-12-05

A beta of the next version, for people trying the language before 1.0. It is not on crates.io:
the GitHub pre-release carries the `byard` command, the language server, the editor extension
and this version's guide.

### Added

- **Editions.** A `byard.toml` names the `edition` its sources are written in, `2026` or `2027`, and `byard fix` moves a project to the next one. A program in `2026` keeps its meaning; the language reference lists what `2027` changes.
- **A language reference and a conformance suite.** The guide has a reference that states every form of the language, and every one of its sections has cases that are run.
- **`T?`, `none`, `if let` and `when let`.** A value that may be missing is written, tested and unwrapped, with `?.` and `??`.
- **`match`, and enums whose cases carry values**, such as `failed(message: Str)`.
- **Functions.** Block bodies, arguments by name, default values and type parameters, and type parameters on `type`.
- **Collections.** `Map` and `Set` with `union`, `intersection` and `difference`, `xs[i] = v` and `m[k] = v`, `for` in actions, ranges and `return`, and many more list methods.
- **`Color`, `Duration` and `Angle`** as types of their own (edition 2027), and colours written as CSS writes them.
- **Typed replies.** `value as Type` checks data from outside, including enum cases with values and `T?`.
- **`store`**, state for the whole program, kept between runs with `persist`.
- **Text.** Strings over several lines, and formats with a width, a fill and a percentage.
- **Doc comments** (`///`), shown on hover and written out by `byard doc`; `byard explain` and an index of every error.
- **A `Button` takes children** in place of its label, and an element's braces may be followed by its `=> action`.
- **`text_input` on a `TextField`**, given what was typed.
- **A screen reader is told a field's caret and selection**, can move them, and hears radio buttons that bind one `var` as one group.
- **`byard fmt` breaks long lines**, reads a buffer with `--stdin`, and the language server formats a selection.
- **More names that nothing reads are told.** A name a pattern binds and its arm never reads, a `let` of a function's or an action's block that nothing after it reads, and a `let` in a body inside an element or a block passed to a view are the warning `UnusedVariable`. For Rust code: `byard_compiler::names::lints` is gone, and the warnings are in `ResolvedProgram::lints`.
- **`T?` for a result and a lambda's parameter.** `fn find(id: Int) -> User? => …`, `(picked: Int?) => picked ?? 0` and `pick: Fn(Int?) -> Str` can be written, an optional is handed on to a parameter written `T?` without being read, and a `fn` result that is a `T?` is compared with `none`. What such a `fn` returns has to be a `T` or nothing, in every edition. From edition 2027 the type written for a parameter of a lambda given to a list method has to take what the list holds.
- **Faults are told.** A division by zero, an `Int` past its range, an index past an end of a list or a text and a field read from nothing never stopped a program, and nothing said they had happened. Each place is now told once, with its line: `byard dev` prints it and counts it in the status line and the HUD, `byard shot` prints it, `byard test` fails the step, and a shipped app prints it and calls the new `App::on_fault`. Asking whether something is there (`??`, `?.`, `== none`, `if let`) is not a fault. Two new kinds, `IntOverflow` and `ReadOfNothing`. For Rust code that builds them: `ParsedFile` has a `source_map`, `CompileError::IndexOutOfRange` says whether it was a text, and `Interpreter::take_faults` returns what happened.
- **`for … key`.** `for t in tasks key t.id { … }` and `for i, t in tasks key t.id { … }` keep a row, with its `var`s, memos and animations, for as long as its key is in the list: inserting at the front, removing from the middle or reordering moves the rows instead of rebuilding them, and the loop variable and index follow the item. A key that goes plays its row's `on leave`. `key` takes a `Str`, an `Int`, a `Float`, a `Bool`, an enum or a record of those (`ForKeyNotComparable` otherwise); two items with one key are a `DuplicateForKey` error and the second is not drawn. A `for` without `key` is as it was, and `key` is still a fine name for anything else. RFC-0068. See `crates/byard-cli/examples/keyed_list`.
- **`Window`, several windows in one program.** `Window #[title: "Settings", width: 360, height: 420, close => settings = false] { … }` is a window of its own, written at the top of the program (the entry view's body, a `when`, a `for`, a view called there), open while its `when` is true and one per item under a `for … key`. All the windows share the program's state: a press in one changes what another shows in the same tick. `title`, `min_width`, `min_height`, `max_width`, `max_height`, `resizable` and `decorations` follow what they read; `width` and `height` are the size it opens at. `close =>` runs on the close button, and a window without one ends the program when it is closed, as the one window does; the last window closing ends it too. `window.width` and `window.height` are the size of the window they are read in, and Tab stays inside the window that has the keyboard. A window is drawn only when something in it changed, so a still program draws nothing and a `var` only one window reads draws that window alone. A program with no `Window` is the one window it was, at no cost. `MisplacedSurface`, `ContentOutsideSurface`, `OpeningSizeIsStatic` and `SurfaceForNeedsKey` check them. `byard dev` and a built app open each window on the desktop, each drawn only when it changed; an edit under `byard dev` keeps the open windows, and the error overlay and HUD show over the window that has the keyboard. RFC-0068. See `crates/byard-cli/examples/two_windows`.
- **`byard shot --surface NAME`, and `byard test` across windows.** In a program with several windows, `--surface` picks the one to draw, by its `as` name or its title, at the size it opens at, and the taps and keys are for it; without it the command lists the names. `byard test` and `--a11y` dump each window as a `Window "title"` line with its tree indented below, a step that names an element finds it on whichever window it is and taps it there, and `--shots` writes a picture of each window.
- **`Panel`, the surface a bar is made of.** `Panel #[edge: top] { Text("Hello") }` is a layer surface, written at the top of the program like a `Window`: against an `edge` or in a corner with `anchor`, in a `layer`, with `exclusive` (a bar on an edge reserves its thickness by default), `keyboard` (`none` unless asked), `namespace`, margins `m`, `mt`, `mr`, `mb`, `ml`, `mx`, `my`, and `screen`. Its background is transparent, and along an axis it is not stretched it is as large as its `width` or `height`, else as large as its content, and follows the content when that changes size. With `input: auto` only what takes the pointer (taps, hover, scroll views, text fields, sliders, modal scrims, minus `interactive: false`) is in its input region, sent when it changes; `input: all` and `none` say the rest. `InvalidAttributeCombination` (`edge` with `anchor`), `ExclusiveNeedsEdge`, `SizeOnStretchedAxis`, `PanelTakesNoKeys` and `RecreatesSurface` check them. `byard shot --surface NAME` draws a panel at the size layer shell's rules give it, with transparent pixels, and `byard test` dumps it as `Panel "namespace" @ screen-1`. RFC-0068. See `crates/byard-cli/examples/simple_bar`.
- **`screens`.** A built-in list of the connected screens (`name`, `description`, `x`, `y`, `width`, `height`, `scale`, ordered by `x` then `y`), so `for s in screens key s.name { Panel #[screen: s, edge: top] { … } }` is a bar on every screen, including one plugged in later. Nothing exists for a program that does not read it. RFC-0068.
- **Popups.** In a `Panel`, an `Overlay` whose first child has `anchor_to` is a popup: a surface of its own, placed against that element by the compositor (`anchor_edge`, `anchor_align`, `anchor_gap` and `anchor_flip` as in a window, flipped when there is no room), as large as its content, so a menu can hang below a 40-pixel bar. It is created when the overlay mounts and destroyed once its `on leave` has settled; a popup that is a focus scope (modal, or holding a `menu` or a `dialog`) takes the keyboard, and Escape or a click outside it runs `dismiss`. An anchored overlay inside a popup is a submenu, a popup of that popup. An overlay with no `anchor_to`, and every overlay in a `Window`, is drawn inside its surface as before. RFC-0068.
- **Headless screens.** `byard shot --screens "DP-1:2560x1440@1.5, HDMI-A-1:1920x1080+1707+0"` and a `screens = "…"` key in a `byard test` scenario simulate the screens `screens` lists. Without `--surface`, a program of windows and panels is drawn as the desktop would: the screens side by side over a checkerboard, panels placed by layer shell's rules, windows centred in the space they left, popups positioned and flipped by the compositor's rules, every surface composited in layer order. `--surface NAME` draws one surface alone and `--screen NAME` says which screen's instance of one made per screen. A tap, hover or drag is a point of the screens and goes to the topmost surface that takes the pointer there, so a tap on a panel's transparent part reaches the window below; a tap outside the popup that has the grab closes it. `byard test` dumps `Panel "bar" @ DP-1` and `Popup "menu" @ DP-1` lines and finds a named element on whichever surface it is. A program with one implicit window is drawn as before. RFC-0068. See `crates/byard-cli/examples/shell_demo`.
- **Panels run on Wayland.** `byard dev` and a built app run a program with a `Panel` on a new backend in `byard-platform` (the `wayland-shell` feature), made of layer surfaces on a compositor that offers `zwlr_layer_shell_v1` (Hyprland, Sway, river, niri, KDE and the like): the bar sits against its edge and reserves its space, a panel is drawn only when it has something new and its compositor frame callback fired, a still one commits nothing, `screens` follows screens being plugged in and out, a panel's input region is the part of it that takes the pointer, and pointer, wheel, touch and keyboard (with key repeat) reach it. A `Window` in the same program opens on the same connection. A program with a `Panel` on a platform or a compositor without layer shell stops at startup with `PanelsUnsupported`, naming what is missing, and does not become a window. The backend is in `byard-cli` and the `byard` command (`cargo install byard`) on Linux and opt-in for an app (`byard = { features = ["wayland-shell"] }`), so an app with no panel carries none of it. A text field in a panel takes no input method yet. RFC-0068. See the guide's Panels and screens page.

### Changed

- **Edition 2027 judges more of what was accepted.** Declared records, enums, record shapes and optionals are checked wherever a type is written or assigned, built-in methods check their arguments, and two lists joined with `+` hold items of one type.
- **A `var` that is only written is unused**, however it is written to, including `n = n + 1`.
- **For Rust code: `ByardError` has `Registration` and `Io`**, for failures that were reported as platform errors.
- **A value that may be none is answered for wherever it comes from.** A record's field written `T?` was read as if it were always there, and what a call or a lookup gave (`find(3)`, `xs.get(9)`, `m["k"]`, `a?.b`) could be shown, tested or gone over and read as nothing. From edition 2027 each is `NoneNotHandled`, and a field is ruled out by testing it: `when user.email != none { … }`. A field that may be lacking is compared with `none` in every edition, which used to be `NoneNeedsOptional`. For Rust code that builds it, `CompileError::NoneNotHandled` has a new field, `computed`.
- **A new project is written in the newest edition.** `byard new` writes `edition = "2027"` into the `byard.toml` it makes. A project that names no edition is still read in `2026`, and `byard fix` moves it.
- **Soft edges keep what is behind them.** The anti-aliased edge of a shape now blends over the translucent boxes and shadows painted behind it, in paint order, instead of leaving a one-pixel dark or see-through outline (an opaque line on a translucent panel, a card on its own shadow).
- **A view called `Panel` is now `IntrinsicShadowed`.** `Panel` is an element (RFC-0068), as `Window` is, so a program's own `View Panel` has to be called something else.
- **For Rust code that reads `byard-core`'s accessibility tree: a node can name the view it belongs to.** `AccessNode` has a `foreign` field (`AccessForeign::Native` for a Rust view by slot, `Platform` for an OS view by id), `NativeAccessible` is the builder a view describes itself with, and `EventKind` has `AccessAction` and `PlatformFocusLeft` carrying `InputPayload::Access` and `FocusLeft`. `NativeView` gains `accessibility` and `on_access_action`, `PlatformView` the same pair, and `PlatformViewChange` has `Focus` and `Blur`. RFC-0069 §8.

- **For Rust code that drives `byard-core` directly: an `InputEvent` names its surface.** It has a `surface: SurfaceId` field, `SurfaceId::MAIN` for the one window every program has today, so an `InputEvent { … }` written out in full needs `surface: SurfaceId::MAIN` (or `..` from one that has it). `Engine` also gains `add_surface`, `resize_surface`, `drop_surface` and `render_surfaces` on a shared `Gpu`, the ground RFC-0068's windows and panels are built on. Apps written in byld, and `byard::App`, see no change.

### Fixed

- **A relative path to a picture or an icon is looked for in the project's directory**, so `byard dev`, `byard shot` and a bundled app find it from any folder.
- **A `ScrollView` reaches all of its content.** Tab and a screen reader reach what is scrolled out of view, and the view scrolls to show it. A view whose offset is written `offset.y:` or `offset: (y: …)` can be scrolled.
- **An overlay written inside an `a11y_hidden` element is hidden from screen readers too**, and `a11y_hidden` works on a `NavStack`.
- **A solid square is painted whole on Direct3D 12**, where a line of pixels along its diagonal was missing.
- **What the app asked to save as it quit is saved.** A controller call still running when the app quit was cut off where it was, so a `store.set` made just before the window closed could be lost, and on macOS nothing was shut down at all after Cmd+Q. Quitting now waits for the calls still running, two seconds at most, except an `http.get`. For Rust code: `Controller::abandoned_on_exit` and `PlatformHost::on_exit` are new, both with defaults.
- **A case written short where nothing resolves it is an error.** `var size: Size = .large`, `[.small]`, a record field, a `fn`'s argument or result and a case with values written `.failed("x")` passed `byard check`, and ran as a text that no case is equal to: a `match` drew nothing. Each is `EnumShorthand`, in every edition, since it never meant anything.
- **A `fn` and a constant can use what their `match` binds.** `fn line(l: Load) -> Str => match l { .failed(message) => message, … }` was rejected as `ImpureFunction`, a constant as `ImpureConstant`, and a `let` or a constant whose pattern bound its own name (`let message = match l { .failed(message) => message, … }`) as a circle (`ConstantCycle`). A name bound by a lambda or a block is now also only bound where it reaches.
- **A function that reads out of its reach is told once.** It was `UnknownName` and `ImpureFunction` (or `ImpureConstant`) at the same place.
- **One run tells attribute errors too.** A misspelt attribute, or two that do not go together, was only reported once every name and type error of its view, and every error outside the views, had been fixed. It is told in the same run now.
- **A `none` written as an argument is nothing.** `orZero(none)` and `pick(none)` handed over the text `"none"`, so `n ?? 0` did not take its default. A `none` that is an argument, a parameter's default or what a `fn` or a lambda gives is now nothing, and a `fn` may write it where a `T?` is wanted.
- **`none` is only a value of a `T?`.** `var count: Int = none`, a list of `Int` with a `none` in it, `name = none` where `name` is a text and `Pill(n: none)` for an `n: Int` were all accepted. From edition 2027 each is the new `NoneForValue`.
- **What is written into a `T?` is checked.** `var picked: Int? = "x"`, `let name: Str? = 4` and `picked = "y"` were accepted. From edition 2027 what is written into a `T?`, a list or a map of one included, has to be a `T` or nothing; a field a record literal writes that its type does not have is `UnknownField` in every edition. And handing an optional on to another is no longer taken for a read: `var other: Int? = picked`, `other = picked` and a field a record may lack take one as it is, where each was `NoneNotHandled`.
- **What is not on screen is not computed.** A branch a `when` had stopped taking, and the rows past the end of a list that had shrunk, went on computing everything they read on every change, for nobody, and against the very state the condition ruled out. They are now left alone until they are shown again, when they show what there is then. A branch or a row on its way out (`on leave`) is drawn with what it last showed, where `when selected != "" { Text(selected) }` faded out an empty line.
- **A record a `fn` returns is checked.** `fn origin() -> Point => { y: 2 }` was accepted for a `Point` that has an `x`. A field the record does not have is `UnknownField` in every edition; from edition 2027 the result is held to the fields it needs and their types, as a `var` of that type is. A record literal that leaves a field out, wherever it is written, is now `MissingRecordField`, which names the fields; it was a `TypeMismatch` whose message came out garbled.
- **A callback's parameter is of the type its `Fn(…)` says.** The reference said a lambda's parameters take their types from where it is used, and only the ones given to a list method did: in `on_pick: item => chosen = item.nmae` nothing was checked and nothing drawn. A misspelt field there is now `UnknownField` in every edition. From edition 2027 the parameter is of the declared type in everything, so a `Duration` it is given is shown and scaled as one and `label = n` of a `Str` and an `Int` is a `TypeMismatch`.
- **A value with a default is of the type it holds.** `rates["eur"] ?? 1.0` and `xs.first() ?? 0` were still typed as optional, so comparing one was an error (`cannot compare Float? with Int`) and dividing one lost track of being a `Float`. They are now of the type the optional holds, in every edition, and optional only when the default is. From edition 2027 a default of another type than that one is `TypeMismatch`. An optional `Duration`, `Color` or `Angle` in a text is shown as one.
- **A scaled `Duration` is a whole number of milliseconds.** From edition 2027, `300ms * 1.5` and `300ms / 0.7` held a decimal that was shown as one and that no `Duration` can be: the result is now rounded to the nearest millisecond, half away from zero. The parameter of a lambda over a list of colours, durations or angles is now of that type, as it is over a list of numbers, so `waits.map(w => w * 1.5)` rounds too, and `waits.map(w => w + 1)` is a `TypeMismatch`. A list written out with no annotation, `[90deg]` or `[300ms]`, is now known to hold them, where its items were of no known type: they are shown as angles and durations, and `[300ms, 1]` is `CannotInfer`.
- **A view no longer sees its caller's slot, and a program that multiplies as it is drawn is stopped.** A view with no `content` that named `content` in its body was told `UnknownView` and then drew its caller's block there, which could put the view inside itself. A recursion past the depth bound that called itself twice was expanded twice at every level above the bound, one that grew as it was drawn doubled on every pass without ever getting deep, and a block placed twice by views nested in each other doubled at each: `byard check`, `byard dev` and the app never came back, or ran out of memory. A view now sees only the slots it declares, the depth bound counts a branch, a row or a route drawn later as deep as where it is written, and a pass that would draw more than 50000 views of one view inside itself, or 500000 in all, stops there with `ViewExpansionLimit`.
- **A method that is not called, or a field a list or a number does not have, is an error.** `xs.sum`, `x.round` and `n.nope` were accepted and drew nothing. A method named without parentheses is `MethodNotCalled`, which says to call it, and any other name read on a list, a text, a map, a set, a number or a `Bool` that is not `len` is `UnknownField`. In every edition, since none of them ever had a value.
- **An `Int` kept where a `Float` is declared divides as a `Float`.** It was converted in a `var`'s first value and in parameters, and nowhere else: through a constant, a `let`, a record field, a list or a map, an enum's value, a `store`, a `context` or a function's result, `7 / 2` of a declared `Float` was `3`. Arithmetic whose type is `Float` (or, from 2027, `Angle`) is now done with decimals wherever its values came from, in every edition, and a callback is given each argument as its `Fn(…)` says. A `Duration` over a `Duration` keeps its fraction.
- **A shared `fn` and a constant are checked against the records they read.** They were checked without the program's record types, so a misspelt field (`p.nmae`) was accepted and drew nothing: it is `UnknownField` now, in every edition. From edition 2027 they are told everything else a view is told about a field (an optional one read without a default, a `match` that leaves a case out). A constant of a record type now takes a record literal, alone or in a list or a map, where every one was a `ConstantTypeMismatch`, and from 2027 a `Color`, a `Duration` or an `Angle` shown in the text of a function or a constant shows as one instead of as its number.
- **Each package has its own edition.** A package was parsed in `2026` whatever its manifest said, and then checked and run in the edition of the app that used it: an app on `2027` changed what a `2026` package meant (its integers stopped wrapping, its `len` counted graphemes), and a package written in `2027` could not be used with its `? :` or its durations read as written. The app and each package are now read, checked and run in the edition their own `byard.toml` names; a file of `2026` sees a newer package's `Color`, `Duration` and `Angle` as the numbers they were. For Rust code that drives `byard-compiler`: `ViewDecl::edition` is now `ViewDecl::editions`, `ResolvedProgram::with_edition` is gone, and `PackageProvider` has `package_edition`.
- **A `when` with an `on leave` inside a `Window` or a `Panel` is removed once its motion has settled.** A program with several surfaces that went quiet while an element was leaving kept it drawn until something else happened.

## [0.1.0] - 2026-11-15

The first release.

### Added

- **The window as a value.** `window.width` and `window.height` (`Float`s, logical pixels) are readable in any expression and follow the window: `when window.width >= md { rail } else { bar }` chooses which elements are there, in the frame the window crossed the width. Beside `window.width` or `window.height` in a comparison a bare name is a breakpoint from `[theme.breakpoints]`, the names `on width >= md` takes (`UnknownBreakpoint` otherwise). A program that never writes `window` pays nothing. RFC-0067. See `crates/byard-cli/examples/window_and_roles`.
- **`a11y_role: spin_button`**, with `a11y_value` and `a11y_value_min`/`_max`/`_step`, a reader's Increment and Decrement being the Up and Down keys the control handles; AccessKit's `SpinButton`. RFC-0067.
- **`grid`, `row` and `grid_cell` roles.** A `grid` is an arrow group and one Tab stop, entered at the selected cell: Left and Right move by cell and on to the next row, Up and Down by row, Home and End to the ends of the row; PageUp, PageDown and an arrow with nowhere to go are the cell's own `key_down`. A layout `Grid` with no `row` elements takes its rows from its `columns:` template. RFC-0067.
- **`typo:` on a canvas `text`**, the token's size, weight and family, as on a `Text`. RFC-0067.
- **`TextField #[text_align: start | center | end]`**, for the text, the placeholder and the caret of a one-line field (`InvalidAttributeCombination` on a multiline one). RFC-0067.
- **A drag step.** `byard shot --drag 200,600:200,300` and `{ drag = ["200,600", "200,300"] }` in `byard test` press at the first point, move to the second in eight moves a frame apart, and release: a scroll, a swipe or a sheet pulled down, with no `--hold`, `--hover` and `--release` to put together.
- **Context.** `context TabsStyle { current: Int = 0 }` declares values with defaults, `provide TabsStyle(current: current)` in a view gives them to everything it draws, slots included, and `inject TabsStyle as s` reads the nearest one above (or the defaults), live, so a `Tab` written in a caller's block follows the `Tabs` that draws it. A field may be an `Fn`, for an item to report to its container. A view that neither provides nor injects pays nothing. `DuplicateProvide`, `UnknownContext`, `UnknownField`, `ContextFieldNeedsDefault`, `MisplacedProvide`. RFC-0065. See `crates/byard-cli/examples/context_and_optional`.
- **Optional values.** `color: Color? = none` may be left out or passed `none`, and is read with `??` or inside `when color != none` and the true arm of `color != none ? a : b`; any other read is `NoneNotHandled`. `bind selected: Int = 0` may be left out too, and the view keeps its own `var` (`BadBindingParam` no longer applies to a default). RFC-0065.
- **`it.x` and `it.y` in `on measure`**, the element's position in its parent, for a sliding indicator. RFC-0065.
- **Overlays, motion in and out, and what a reader is told.** An overlay that is modal, or holds a `dialog` or a `menu`, is a focus scope: focus goes in (`autofocus: true`, else the first element Tab reaches), Tab stays inside, and focus goes back to the opener when it closes, or to what is nearest if the opener is gone; `focused: v` is two-way. `menu` is an arrow group (Up, Down, wrap, Home, End) with submenus that Right opens and Left or Escape closes, and Escape dismisses only the topmost overlay with a `dismiss`. `on enter { … }` and `on leave { … }` give how an element arrives and goes: a leaving element is kept drawn, inert, out of the Tab order and the accessibility tree until its motion settles, and comes back if shown again; a delayed or staggered `with` with no `from:` starts from the value before it, so tokens and `anim.stagger` need no `from:`. `a11y_live`, `a11y_described_by` and `a11y_value_min`/`_max`/`_step` tell a reader what changes, what describes an element and a value's range. `anchor_to: name` names an element per view instance (a text is still accepted, with a warning); `pointer_enter`, `pointer_leave`, `focus_in` and `focus_out` fire once per crossing of an element's subtree; `interactive: false` lets the pointer through. New checks: `AutofocusNeedsFocus`, `DuplicateStateBlock`, `AttributeNeedsRole`, and `UnknownStateTarget` for `anchor_to` and `a11y_described_by`. RFC-0066. See `crates/byard-cli/examples/overlays_and_motion`.
- **`after` and `every` take any duration expression,** `after wait * 1ms => …`, read when the timer starts, besides a literal such as `300ms`.
- **`sin()`, `cos()`, `sqrt()` and `atan2(x)` on numbers** (radians, a `Float` back).
- **A stroke on a `Canvas` path with a body:** `path(stroke: 0xFF0000, stroke_width: 4, cap: round, join: round) { … }`, alone or with a `fill`. A dash, and a stroke on `path(d: …)`, are still `PathStrokeUnsupported`.
- **`opacity` on `Text`,** as on every other element, to fade a label on its own (it was `UnknownAttribute`; a `Row` around it was the workaround).
- **Several slots, optional callbacks and layout on a call.** A view takes any number of slots, `View ListItem(headline: Str, leading: Slot = none, trailing: Slot = none)`, filled at the call with `leading: { Icon("wifi") }` (the parameter's type, not the block's contents, says whether braces are a slot or a callback, so `{ Api.save() }` stays an action), placed in the body by name, and tested with `when leading != none`. `on_tap: Fn() = none` makes a callback optional: `when on_tap != none` asks whether it was given, and calling one that was not does nothing. `none` compared with anything else is `NoneNeedsOptional`. `m.Icon("x") #[ml: 8, grow: 1, align_self: center]` puts the layout attributes (`width`, `height` and their `min_`/`max_` bounds, `m` and its sides, `grow`, `shrink`, `basis`, `align_self`) on the view's root element; any other name that is not a parameter is `UnknownParam`, which now lists them. RFC-0062. See `examples/composing_components`.
- **States that reach other elements.** An element tagged `as field` publishes its states, and the elements after it in the view, and its descendants, write `on field.focused { … }`, `on field.hover + pressed { … }`, so a floating label or an indicator follows a field without a `var`. `focus_within` is a state of every element with focus inside it. A name belongs to the whole view, so a label may be written before its field; a name nothing is tagged with is `UnknownStateTarget`, and a layout attribute in such a block is `LayoutInStateBlock`, which says to use `translate` or `scale`. RFC-0062.
- **`Row #[wrap: true]`.** A row moves the children that do not fit onto new lines, `gap` apart and `row_gap` between lines (`gap` when it is not written), as a chip set does. `row_gap` without `wrap` is an error. RFC-0064. See `crates/byard-cli/examples/layout_and_text`.
- **`min_width`, `max_width`, `min_height` and `max_height`** on every element, to bound the size layout settles on (the minimum wins when they disagree). A `Button` that writes its own replaces the theme's touch minimum. Static, like every layout attribute.
- **`max_lines` and `overflow` on `Text`.** A text stops after that many lines, ending the last in `…` (`overflow: ellipsis`, the default) or cutting without a mark (`overflow: clip`).
- **A multiline `TextField`.** `lines: 3` is a field three lines high, `min_lines` and `max_lines` one that grows with its content and then scrolls. Enter inserts a line break (`Mod`+Enter submits), long lines wrap, PageUp, PageDown and the wheel scroll it, a screen reader is told it has several lines, a paste keeps its breaks, and Up, Down, Home, End and the selection work by line.
- **Nested scrolling.** A wheel goes to the innermost scroll view or multiline field under the pointer that can still move that way, and on to the one around it at its end; a `ScrollView` inside a `ScrollView` used to keep every event.
- **`border_gap: (start, length)`** cuts a gap in the top edge of a border, for the label of an outlined field, with what is under it showing through instead of a patch over the border.
- **Shadow presets `"xl"` and `"2xl"`,** Material's elevation levels 4 and 5, and the mapping of every preset to a level in the styling guide.
- **Layout properties animate.** `width`, `height`, `gap`, padding (`p`, `pt`, `pr`, `pb`, `pl`) and margin (`m`, `mt`, `mr`, `mb`, `ml`, `mx`, `my`) take `with`, also inside `on pressed`, `on hover` and the other state blocks, and a held Space shows it too. Layout is redone only on the frames a motion is in flight; a still screen costs nothing. The properties that still cannot (`grow`, the keywords, text shaping, grid placements) are `LayoutPropNotAnimatable`, and the error says which and why. RFC-0061. See `examples/layout_motion`.
- **Radius, padding and margin tuples take expressions and move slot by slot.** `radius: (a ? 4 : 8, 4, 4, 4) with spring`, `radius: c ? (4, 4, 0, 0) : 4` and `p: (8, open ? 16 : 8) with spring` were `AttributeTypeMismatch`.
- **Keys on any element the keyboard can reach.** `key_down` and `key_up` are accepted on a `Box` or `Row` with a `focus`, a `blur` or a `focused:`, or with a `tap` and a role that takes focus, so a composed chip can remove itself on Backspace and a composed slider can take Home and End. On an element Tab cannot reach it is still an error, and now says how to make it reachable. RFC-0063.
- **The pointer's position, and dragging.** `pointer_down(e)`, `pointer_up`, `pointer_move`, `pointer_enter`, `pointer_exit` and `hover` give `e.x`, `e.y` (in the element), `e.width` and `e.height`; the new `drag_start`, `drag` and `drag_end` add `e.dx` and `e.dy` and set `dragging`. See `examples/composed_slider`. `byard shot --release X,Y` and `release` in `byard test` end a held press.
- **`a11y_description`.** The text a screen reader reads after the name, for a field's supporting or error text; `byard shot --a11y` prints it.

- **A control's states written in the control.** `on hover { … }`, `on pressed { … }` and `on focus_visible { … }` can be written inside an element, among its children, as well as in a `style`. A state that animates an attribute with `with` animates it back when the state ends, so a pressed corner springs open on release without a `with` on the resting value. A held Space or Enter now shows `on pressed`, as a press of the pointer does. RFC-0059. See `examples/interaction_styles`.
- **`outline`, `outline_width` and `outline_offset`.** A ring drawn outside the element's shape, following `radius`, taking no layout room and animating with `with`: a focus ring that no longer needs a sibling and a `var`.
- **`overlay`.** A colour or gradient drawn over `bg` and under the children, clipped to the element's shape, and animated with `with`: the state layer of a Material control without a wrapping view.
- **`a11y_role` from a value.** `a11y_role: toggle ? toggle_button : button`, a `let` or a parameter holding a role as text, so one root can be a toggle and a plain button. A word that is no role is still an error that names the closest one.
- **`align` on `Text`.** `start`, `center`, `end` and `justify` place a text's lines inside its width; the attribute was accepted and did nothing. It can be chosen with `?:`, and a `Text` that does not write it is shaped as before.
- **A keyword chosen with `?:`.** `align: on ? center : end`, and the same for `justify`, `direction`, `align_self`, `alignment`, `fit`, `axis`, `snap`, `transition`, `blur_quality` and a nested conditional, uses the word the condition picks and follows it; it was ignored without a word. Every word in it is checked.
- **A state-only `with` animates back.** `on pressed { radius: 8 with anim.spring() }` now returns to the resting value on the same curve when the press ends; it used to snap back.
- **`shadow` from a `let`, a `?:` or with a `with`.** A list of shadow tuples kept in a `let`, chosen between with `?:`, or followed by `with` is drawn, and a `with` moves it; a value that is no shadow is an error.
- **`byard test`, and `byard shot --view`.** `shot --view Settings` draws a named view instead of `Main`, and `--wait MS` lets time pass between inputs. `byard test` runs a project's `tests/*.toml`: each test draws a view, taps, holds, hovers, presses keys and types, and checks the accessibility tree after any step. It needs no window and no GPU, so a package written only in byld can test its own gallery in CI; `--shots DIR` also writes each test's picture where there is a GPU. RFC-0058.
- **`shrink` on every flex child.** `shrink: 0` keeps a fixed-size child, such as a 24 wide icon beside a growing sibling, from being squeezed. It is `1` by default, and a `width` is still a size to start from and not a floor.
- **`align_self` on every flex child** (`start`, `center`, `end`, `stretch`), to place one child across the axis whatever its parent's `align` says.
- **A bare `TextField` a design system can style.** A field with `grow` and no `width` has no width of its own, so `grow: 1` between two icons no longer squeezes them, and `indicator: none` leaves out the focus line along its bottom edge.
- **`bg` and `radius` on `Text`**, drawn behind the words over the whole box, `p` included, for a label that sits over a border.
- **Top-level constants.** `let gap = 8` outside any view is a constant: typed, pure, shared by every file of
  the project or package, evaluated once, and reached from an app as `k.gap`. Constants may use other
  constants and functions; two that need each other are `ConstantCycle`, with the path. RFC-0055.
- **Enums.** `enum Variant { filled, tonal, outlined }` declares a closed set of cases, written `Variant.tonal`
  (`k.Variant.tonal` from an app) and usable as a parameter type. A misspelt case is `UnknownEnumCase` with the
  closest one, a string is not an enum, and a case is its name as text in a string, to a controller and in JSON.
  A call writes `variant: .tonal` where the parameter says which enum it is.
- **`private` names.** `private` before a `View`, `fn`, `type`, `let` or `enum` keeps it inside its package:
  every file of the package sees it, and an app that uses one is told it is private (`PrivateName`). In an app
  it is accepted and changes nothing.
- **`else when`.** `when a { } else when b { } else { }` is the nested form without the nested blocks, with
  every arm checked by `byard check`.
- The formatter, completion, hover, outline and highlighting of the language server, and the VS Code grammar know
  all of them; the `workspace` example uses each.
- **Motion on colours and gradients (RFC-0057).** `with` after a whole gradient animates it stop by stop, a conditional of gradients is the gradient it picks, and two that cannot be blended (another `kind`, another number of stops) are `GradientShapeMismatch`. A `with` after a shape's `fill` or `stroke`, a shadow's `color` or a gradient stop now blends as a colour (it ran the packed integer as a number), and `color.alpha(x with anim..)` animates.

- **`Text` takes the layout attributes of an element in a `Row` or `Column`.**
  `Text("x") #[grow: 1]`, `height`, `p` and its sides, and the margins
  used to be `unknown attribute`, or in the case of `m`, accepted and ignored.
  A `Text` that writes none of them is laid out exactly as before.

- **Numbers from text.** `"12".toInt()` and `"4.5".toFloat()` read a field's text
  as a number, or as nothing when it is not one, so `qty.toInt() ?? 0` is the
  whole parser; a number too big for an `Int` is nothing, not a wrapped one.
  Numbers get `round()`, `floor()` and `ceil()` (each an `Int`), `toFloat()`,
  `abs()`, `min(other)` and `max(other)`, and `{x:,.2}` in a string puts a comma
  between thousands (`193,440.70`). A method a number does not have is now
  `UnknownMethod`, with the closest name. RFC-0048.

- **`now()` and `nowUtc()` read the clock.** They answer the local time, or UTC, as
  ISO text with seconds (`2026-11-05T14:03:12`), straight away, with no controller
  and no `ok` arm. They may be called only in an action: in a `let`, an attribute,
  a text or a `fn`, `byard check` reports `ClockOutsideAction` and says to write
  the time to a `var` from `every 1s`. `formatDate` gains the `ss` token for the
  seconds, and `byard shot --now 2026-11-05T09:00:00` fixes the time so a picture is
  the same every run.

- **`Shot::now` fixes the clock in a Rust app's shot.** `App::shot` with
  `Shot::after(1000).now("2026-11-05T09:00:00")` draws `now()` at that time, as
  `byard shot --now` does for a project without a Rust half.

- **`basis` works on a `Box`, `Row`, `Column`, `Button`, `ScrollView`, `Grid`,
  `ZStack` and `Clip`.** It was accepted on them and ignored. It is the size a
  child starts from on the main axis before `grow` shares out what is left.

- **A warning for `a || b ? x : y`.** `? :` binds tighter than `||`, so this is
  `a || (b ? x : y)`, which is rarely what was meant. `byard check` says so and
  suggests the parentheses; the precedence itself is unchanged.

- **`byard::data_dir(app_id)`.** The directory where an app's data lives, the
  one `Store` writes in, so a controller can put a file beside the store
  without rebuilding the platform path by hand. The guide's controllers
  chapter shows it.

- **`cargo install byard` installs the `byard` command.** The command used to
  be the `byard-cli` crate's binary, installed from a clone with `cargo install
  --path crates/byard-cli`. The `byard` crate now carries it too, behind a
  `cli` feature that is on by default, so one name is both the library an app
  depends on and the command a person types. An app that depends on `byard`
  never links the command; `default-features = false` only saves compiling it.

- **`[bundle] homepage`.** The app's web page, an `http` or `https` address,
  written into the Linux bundle's AppStream file as `<url type="homepage">`.
  Without it `appstreamcli validate` warned `url-homepage-missing` on every
  bundle, and Flathub does not take a component that has none. Aura Weather
  sets one, and the bundle test now holds the file to no warnings at all.

- **The language server checks a file in the context of its project.** It parsed
  the one file in front of it, so in a real app every view, function or record
  type from another file, every custom theme token, every `[native_views]`
  element and every `inject Http` was a red line in a file that compiled:
  Aura Weather opened with twenty-three of them. It now finds the nearest
  `byard.toml`, reads the files `byard check` reads (the same function names
  them), resolves the program the way the command does and keeps the
  diagnostics that are about the file you opened. The files you have open stand
  in for what is on disk, so an unsaved rename next door is already the
  program. The project is read when it is first needed and again on a save or
  when the editor reports a changed file (the server asks to be told about
  `*.byd`, `byard.toml` and `byard.lock` where the editor allows), never on a
  keystroke; a burst of edits is answered once. A file next door that does not
  parse holds back the semantic checks, as in `byard check`, and the editor
  says so in a note instead of looking clean. The check itself moved to
  `byard_project::check`, so the editor and `byard check` cannot drift, and
  `project_source_paths` and `declare_native_views` came out of
  `resolve_project` for the same reason. A manifest's `[native_views]` is read
  once per server session: changing a declared property needs a restart.

- **The outline lists the types and functions at the top of a file, and the
  semantic colours reach every expression.** Document symbols showed only
  views, and the colouring stopped at a catch-all, so a name inside an
  operator, a ternary, an assignment, a lambda, an `if`, a record, an index, a
  controller call's arms or a `style { … }` value was left plain; the angle
  literal and top-level function bodies were too.
- **A struct crosses the controller boundary as a record, with a derive.**
  `#[derive(FromHostValue)]`, `#[derive(IntoHostValue)]` and
  `#[derive(HostValue)]` (both, the name RFC-0028 and RFC-0029 gave it) turn a
  struct with named fields into a `HostValue::Record` and back, so a controller
  takes and returns `Customer` instead of building records by hand. Structs
  nest, and `Vec<T>`, `Option<T>` and generic structs work; a missing or
  misshapen field takes its type's empty value, as the hand-written conversions
  do; `#[host(rename = "…")]` renames a field in the record. An enum, a tuple
  struct or a union is a compile error that says what to do instead.
  `Option<T>` now converts too (`Unit` is `None`), and a type that cannot
  cross says so by name and points at the derive.

- **A synchronous method of a controller is a controller method.**
  `#[byard_controller] impl` dispatched only `async fn`s, and skipped every
  other function without a word, so a view calling one failed at run time with
  "unknown controller method". Every method taking `&self` is now exposed,
  `async` or not. A method taking `&mut self` (its change would be made on a
  copy and lost), a generic method, and an `async fn` that cannot be called
  (no `&self`) are compile errors with the reason; `fn new() -> Self` and
  other functions that are not methods are left as they are.
  
- **The `%` operator, and the text methods an app needs.** `%` is the
  remainder, binding like `*` and `/`: `7 % 3` is `1`, `-7 % 3` is `-1` (the
  sign of the left side, as in Rust) and `n % 0` is `0`, as `n / 0` is. Text
  gains `trim`, `toLower`, `toUpper`, `contains`, `startsWith`, `endsWith`,
  `replace`, `split` and `indexOf`, and lists `reverse` and `join`, all pure and
  all known to the checker, so a search box that ignores case is
  `names.filter(|n| n.toLower().contains(query.trim().toLower()))` and a misspelt
  one is an `UnknownMethod` with the closest name. `contains` on text used to be
  reported as a method text does not have. `10%3` with no spaces is a remainder
  too: a percent literal is one only before a `:`, in a keyframe step, and
  `byard fmt` writes `10 % 3`. RFC-0047 has the rules, down to what
  `split("")` and `"ß".toUpper()` give. `examples/text_methods` shows them
  (`byard shot crates/byard-cli/examples/text_methods`).
  
- **A `Button`, a `Toggle` and a `Slider` take keyboard focus.** Only a text
  field, a checkbox and a radio button were in the Tab order, so a person on a
  keyboard could not reach a button at all (#347). Now Tab walks them in the
  order they are written and Shift+Tab walks back; Space or Enter presses a
  focused button or flips a focused toggle, once however long the key is held,
  and the arrow keys step a focused slider by its `step` (a tenth of the range
  without one). A disabled control is skipped by Tab and by a click, and a
  button with no action is not a stop. Space also reaches the controls from a
  real keyboard now: it arrived only as typed text, never as the key, so a
  focused checkbox did not flip. In the accessibility example the three gain
  `[focusable]`. Focus draws nothing on its own; `on focused` styles it, and
  `examples/keyboard_focus` shows the ring.

- **A user guide, and a test that keeps its samples honest.** Byard had a README
  and forty design documents written for the people building it, and nothing for
  someone using it. `docs/guide` is an mdBook: install, the dev loop, one chapter
  for each part of the language, theming, the Rust half, packages, shipping and
  every command. Read it with `cargo install mdbook`, then `mdbook serve
  docs/guide`. Every `byld` block in it is parsed and checked the way `byard
  check` checks a file, the errors it quotes are compared with what the compiler
  really says, the TOML parses, the Rust is quoted from files that build, and
  every link and heading it points at exists, so the guide fails the build when
  it stops being true. The conventions are in `docs/guide/CONTRIBUTING.md`.
  
- **`byard bundle --layout linux` writes an install tree for a Linux
  desktop.** Bundling gave a Linux app a directory and nothing the desktop
  could see: no launcher entry, no icon, nothing a package could install
  without inventing a layout. Now the tree is a prefix: the binary in `bin/`,
  the project in `share/<exe>/project/`, a `.desktop` entry, the icon at every
  hicolor size up to its own, and an AppStream metainfo file, and `cp -r
  aura-weather/* ~/.local/` installs it for one user. `--archive` also packs it
  as `<exe>-<version>-linux-<arch>.tar.gz`. `[bundle]` takes `categories`,
  `summary` and `license` for the entry and the metainfo. If
  `desktop-file-validate` or `appstreamcli` is installed, it checks what was
  written and its warnings are printed. An app finds its project at
  `../share/<exe>/project` when its build path is gone, one more path probed
  at start-up and only then.
  
- **`byard fmt` formats `.byd` files, and the editor formats them the same way.**
  There was no command for it, and the language server's formatter counted
  braces at the ends of lines without reading the tokens, so a brace in a
  string could move the indentation of every line after it, and it left the
  spacing inside lines as typed. Now `byard fmt` rewrites a
  project's files (its entry directory and its path dependencies) with one
  layout and no options: four-space indentation, one space around operators,
  an `#[ ... ]` list on one line when it fits in 100 columns and one attribute
  per line otherwise, at most one blank line in a row. Comments stay where
  they were, and strings are copied byte for byte. `byard fmt --check` lists
  the files that are not formatted and exits 1, for CI. Before a file is
  written the output is parsed and compared with the input's tree, and a file
  that would change meaning, or does not parse, is reported and left alone.
  The language server's format-on-save calls the same function and ignores the
  editor's tab size. The examples were formatted once with it.

- **A Byard window can be read by a screen reader.** Each control, label and
  image the user can read or operate is a node with a role, a name, its
  bounds and its state, handed to the platform's accessibility API through
  AccessKit, and the reader's actions (press, focus, set a value, increment,
  decrement, scroll into view) come back as the events a pointer or a
  keyboard would have sent. Nothing changes for an app already written with
  text in its controls: a button is named by its text, a text field by its
  placeholder, a switch, checkbox or radio button by the `Text` beside it in
  its `Row`. A control with no text of its own takes `a11y_label: "Close"`
  (a string expression, so `"{count} unread"` updates), and decoration comes
  out of the tree with `a11y_hidden: true`; `byard check` accepts and
  type-checks both on every element. The tree is built only while a reader is
  connected: with none, an app pays one relaxed atomic load per frame and
  allocates nothing more than before. `byard shot --a11y tree.txt` writes the
  tree as text, marks every control a reader could not name with
  `(unnamed)`, and needs no GPU or screen reader; see the `accessibility`
  example. A `Slider` now writes its `var` when its value is set from
  outside the pointer. `#[byard::native_view(role = "image")]` says what a
  native view is called. Handing the tree to the screen reader is opt-in:
  `byard = { ..., features = ["a11y"] }` (and `byard-cli`'s `a11y` feature
  for `byard dev`). It brings in `accesskit` and `accesskit_winit` (53
  packages in `Cargo.lock`) and adds about a fifth to a stripped release
  binary, so an app that does not ask for it carries none of it. An element
  with a tap handler is read as a button, and a
  `Toggle`, a `Button` or a `Slider` is still not in the Tab order; both are
  follow-ups.

- **A `TextField` edits like a text field.** It appended what was typed and
  removed the last character on Backspace, so a typo in the middle could only
  be fixed by deleting everything after it, and nothing could be pasted. Now the
  caret moves by grapheme with the arrows, by word with Ctrl (Option on macOS)
  and to either end with Home and End, and Shift selects. A press places the
  caret, a drag selects, a double press selects a word, and a text wider than
  the field scrolls to keep the caret in view. Mod+A, Mod+C, Mod+X and Mod+V
  select all, copy, cut and paste (a paste is one line), and Mod+Z with
  Mod+Shift+Z or Mod+Y undo and redo, typed text a word at a time. The
  selection is painted in the theme's `primary` at 30 %, or in a `selection:`
  colour the field sets. The caret blinks, from one timer wake per phase and
  only while the field and the window have focus. Nothing changes in `byld`:
  every `TextField #[bind: …]` already written edits this way. The clipboard
  is the system's (`arboard`, with its Wayland support) and is opened on the
  first copy or paste.

- **`byard shot` can press keys and type.** `--key shift+Left` and `--type
  "text"` run in order with `--tap`, and `Shot::key` and `Shot::type_text` do
  the same for an app, so a caret and a selection can be drawn to a PNG without
  a window. `examples/text_editing` has the command.

- **`App::trace(path)` profiles an app with a Rust half.** Only `byard dev
  --trace` wrote a trace, and `byard dev` cannot link an app's controllers,
  views or shaders. Now a running app writes the same Chrome trace: the
  logic thread, the render thread and the GPU's passes, frame by frame.
  `Shot::trace` does the same for an offscreen run, and `Shot::drag` and
  `Shot::wait` script what it does first, so a trace can hold the frames a
  pan or a scroll costs. The trace writer moved into `byard_core::telemetry`.

- **`let` inside an action names a value for the statements after it.**
  An action could only write `var`s, so a value used twice was computed
  twice or parked in a `var` the screen never showed. Now `let next = count
  + 1` holds for the rest of the block, an arm of a call placed after it
  reads it when the reply lands, and a written type checks it:
  `let reply: GeoReply = res.json` makes `reply.resluts` a `byard check`
  error, and what the server sent is compared with `GeoReply` when it
  arrives. A misspelt field of a JSON reply no longer reads as nothing.

- **`byard bundle --bin <exe>` packages an app to run on another machine.**
  An app read its project from the path it was compiled at
  (`App::new(env!("CARGO_MANIFEST_DIR"))`), so the binary ran nowhere else,
  and nothing packaged it. Now `byard bundle` writes a macOS `.app` (Info.plist,
  an `.icns` made from `[project] icon`, the binary, the project) or, with
  `--layout dir`, a directory with `project/` beside the binary. The project's
  packages are carried inside it and every manifest pointed at the copies, and
  the bundle is resolved before the command succeeds, so a file named from
  outside the project is an error there. An app whose build path is gone looks
  for its project beside its executable. A new `[bundle]` table names the
  package: `name`, `id` (reverse-DNS) and `version`.

- **`icon = "assets/icon.png"` in `[project]` gives the app's window an
  icon.** An app had no way to set one. `App` and `byard dev` show it in the
  title bar and taskbar on Windows and Linux; macOS takes an app's icon from
  its bundle and ignores it. A path that is not there is a manifest error.

- **`color.alpha(0.16)` is a colour at an opacity.** A translucent tint of a
  theme colour had to be written as a hex of its own, which stayed put when
  the theme or the scheme changed. `t.primary.alpha(0.16)` follows the token.
  The opacity is clamped to 0–1; an alpha the colour already had is replaced.

- **`scheme = "system"` follows the system's light or dark appearance.** A
  theme could start light or dark and flip on `t.dark = …`, but not follow
  the operating system. Now the window reports its appearance when it opens
  and whenever the user changes it, and a theme declared `scheme = "system"`
  takes it, with its `transition` if it has one. `byard dev` and `App` both
  report it; `App::shot` takes `Shot::system_dark(…)` in its place.

- **A value written into a `var` of a record type is compared with it.** A
  record type checked the code that reads a value; a JSON reply is whatever
  the server sent. Now, when a reply is written into `var found: List<Place>`,
  the first difference is reported once, where the assignment is written:
  "the value written into `found` is not a `List<Place>`: item 3 has no
  `country`". A field written `country: Str?` may be left out.

- **`text.formatDate(pattern)` writes out an ISO date or date-time.** An API
  sends `2026-10-16T14:00` and a screen shows `Fri 16 Oct` or `14:00`; the
  weekday was out of reach in `byld`, and month names were a table every app
  wrote. Tokens: `YYYY`, `MMMM`, `MMM`, `MM`, `M`, `DD`, `D`, `dddd`, `ddd`,
  `HH`, `H`, `mm`; anything else is kept. Text that is not a date reads as
  nothing, so `?? "unknown"` gives it a default. English names only for now.

- **`App::hot_reload(true)` follows the project while an app runs.** An app
  with a Rust half (controllers, native views, shaders) could not be
  developed live: `byard dev` cannot link that Rust, and the app itself read
  its project once. Now an edit to a `.byd`, the manifest or its theme
  applies to the open window with the app's Rust linked in; an edit that does
  not compile is reported and the last good program keeps running. For
  development; a shipped app has no project to follow.

- **`type Place = { name: Str, latitude: Float }` declares a record type.**
  Data that arrives as records (JSON) had no declaration, so a misspelt field
  checked clean and drew nothing. A declared type gives a `var`, a loop
  variable over a list of them, a parameter or an indexed element its fields:
  `hit.nmae` is an error (`did you mean name?`), and each field's own type is
  checked further. Types are the program's, across files; two of one name
  are an error. `type` stays an ordinary name everywhere else.

- **A lambda's parameters can say their types.** `let search = (asked: Str,
  page: Int) => { … }` used to be a parse error, so a named action took its
  values untyped and its body was checked against nothing. A written type is
  checked inside the body (`asked.uper()` is an unknown method on `Str`);
  unwritten ones are inferred as before.

- **`a ?? b` is the left value, or the right one when the left has none.**
  A missing JSON field, an empty `find` or the `min` of an empty list read as
  nothing, in silence, and every such read needed a test written around it.
  `res.json.results ?? []`, `user.email ?? "no email"`. The right side is only
  read when it is needed; a default of another type is a type mismatch.

- **`[native_views]` in `byard.toml` declares the elements an app draws in
  Rust.** `byard check`, `byard dev` and the editor cannot link that Rust, so
  a project using one of its own elements failed with "unknown view". Declare
  it (`[native_views.Map]`, `lat = "float"`) and they check its properties
  and draw a faint panel in its place. The app refuses to start if a
  declaration stops matching the view registered under that name. An app
  also now prints what lowering refused (an attribute an element does not
  take) when it starts, where it used to run on without it.

- **An app can draw with a shader of its own.** A native view could only
  emit into the engine's pipelines. Now the app describes one
  (`byard::render::Shader`: the instance record, its fields, and the WGSL for
  a quad per instance), registers it with `App::shader::<S>()`, and a view
  draws through it with `cx.shader::<S>()`. The engine builds the pipeline;
  the app never holds a GPU object. A shader may declare **layers**, one
  array texture a view writes images into once (`cx.write_layer`) and samples
  by index, so any number of images draw in one batch. A controller hands a
  view an image as `HostValue::Bytes`. See the glow behind the bars in
  `examples/sparkline_view`.

- **`App::shot(path, &Shot::after(ms))` draws an app to a PNG without a
  window.** The
  same program `App::run` opens, with its controllers, native views and
  shaders, run for a stretch of real time: controller calls are made and
  their answers applied, and `.tap(x, y)` opens the screen wanted first.
  `byard shot` cannot draw an app with a Rust half;
  this can. Try `cargo run -p sparkline-view -- --shot out.png`.

- **`on change(a, b) => action` runs an action when a value changes.** A
  screen that loads in `on mount` had no way to load again when the place it
  was asked for changed; now it writes `on change(lat, lon) => load()` beside
  it. It runs once per change, not on mount, not when a value is written to
  what it already was, and not while its view is off screen. Coming back on
  screen is a mount, not a change. See `crates/byard-cli/examples/on_change`.

- **`text.urlEncoded()` makes text safe to put in a URL.** A request is a
  string with values interpolated into it, and a value could not be made
  safe: a `&` or a `#` typed into a search field cut the query short. Write
  `http.get("/search?name={query.urlEncoded()}")`. Letters, digits and
  `- . _ ~` stay; everything else, a space included, becomes `%XX`.

- **A path can be drawn from data.** `for` and `when` work inside a `path`
  body: `for i, t in temps { line(i * 40, 120 - t) }` writes one command per
  sample, so a chart's curve comes straight from a list. It used to be skipped
  in silence, and a chart over data drew nothing. The commands inside are
  checked like written ones, and unchanged data is not tessellated again. See
  the last chart of `crates/byard-cli/examples/area_chart`.

- **Registries over HTTP, and version requirements.** A dependency can come
  from a registry served over HTTP, `registry = "https://…"`, and name a
  version requirement, `version = "^0.3"` (Cargo's rules). `byard get` picks
  the highest version that satisfies everything and pins it in `byard.lock`;
  when nothing can, it explains which requirements conflict and lists the
  versions published. A lock that still satisfies the manifest is kept, and
  no registry is contacted. Any static file server over a directory `byard
  publish` wrote is a registry. `byard add weather --registry <url>` writes
  `^` the newest version published. See
  `crates/byard-cli/examples/package_theme/app_http`.

- **A theme can take its colour from an image.** `[theme] seed = { image =
  "brand.png" }` derives both schemes from the picture's dominant colour: the
  most common colour weighted by how colourful it is, so a small logo on a
  large grey background is still the brand. The result is the same on every
  machine. A missing or unreadable image is a `byard.toml` error that names
  it. See `crates/byard-cli/examples/seed_image`.
- **Paths of different structure can morph.** `morph_mode: resample` on a
  morphing `Canvas` lets two body paths morph even when their commands differ,
  a heart of cubics into a star of lines, for example. Both outlines are
  resampled to the same number of points and lined up so the shape turns
  into the other rather than twisting through itself. Without it, a mismatch
  is still an error, and the message now names `morph_mode: resample`. The
  paths must have the same number of subpaths. See section 6 of
  `crates/byard-cli/examples/shape_morph`.
- **Text turns with its transform.** `Text` takes `translate`, `scale`,
  `rotate` and `origin`, and a label inside a rotated card now turns with the
  card instead of staying flat. Scale and translate are applied to the run
  itself, so scaled text is shaped at its drawn size and stays sharp; a
  rotation draws the run, or the rotated card, upright into an offscreen
  picture and turns the picture. A `Clip` inside a rotated card is cut along
  the card's edges as before. Run `crates/byard-cli/examples/transform_stack`
  and press "tilt" to see both.

- **Top-level functions.** `fn describe(code: Int) -> Str => …` at file level
  is visible to every view of the project, and to other projects as
  `w.describe(…)` through the package's name. A function may read only its
  parameters, so it cannot depend on which view called it; a view's own name
  wins over it; recursion and duplicates are errors. There is still no
  top-level state.

- **`sort`, `sortBy`, `reduce`, `find`, `indexOf`, `min` and `max` on lists.**
  A week's range is `highs.max()` and `lows.min()`, a total is
  `xs.reduce(0, (acc, x) => acc + x)`, and `days.sortBy(d => d.high)` orders
  records by a field, keeping ties in place. Like every list operation they
  return new values, and `byard check` knows them (a typo suggests the name).

- **`if` in actions.** `if cond { … }`, `else if` and `else` run inside
  any action: a button's, `on mount`, a `let` action, an `ok`/`err` arm. It
  used to parse as three unrelated statements, check clean and do nothing, so
  a guard like `if n > max { n = max }` was silently inert.

- **A package can ship a widget that draws itself (RFC-0039).** A native view is
  a Rust type in a package that lays out, draws and handles events like an
  intrinsic, and costs what one costs, because it is compiled into the same
  binary and reaches the GPU by the same code:

  ```rust
  #[byard::native_view(name = "Sparkline")]
  #[derive(Default)]
  struct Sparkline { #[prop] data: Vec<f32>, #[prop] bar: u32 }

  impl NativeView for Sparkline {
      fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
          let pipeline = cx.pipeline::<SolidBoxPipeline>();
          cx.emit(pipeline, &self.bars(layout));
      }
  }
  ```

  ```byld
  Sparkline #[data: series, bar: 0x5B8DEF, width: 680, height: 220]
  ```

  Nothing at that call site says "package": a registered view is looked up in
  the same catalog an intrinsic is, so its props are type-checked with spans,
  carry the classes the invalidation model reads, and a typo in one is a
  compile error rather than an attribute nobody reads.

  The handle it draws through hands out no device, no queue, and no way to keep
  a texture past the frame that asked for it. A view calls a controller for
  anything asynchronous and is answered on the logic thread, keyed by whatever
  it asked with, so a widget that fetches a tile never blocks the frame and
  never sees a thread. `cargo run -p sparkline-view`.

- **A curve can be filled, and faded (RFC-0037).** A `path { … }` body
  tessellates into a mesh, cached under a fingerprint of the numbers its
  commands produced, and fills with a colour or with the *same* gradient
  descriptor a box fill uses, read by the same parser and interpolated by the
  same shader block. Ten frames of an unchanged chart tessellate nothing; a
  path whose data moved tessellates again. `winding: even_odd` makes a ring out
  of two squares. `cd crates/byard-cli/examples/area_chart && cargo run -p byard-cli -- dev`.

  `path(d: …)` is untouched and still bakes into the icon atlas: static art
  amortises a bake, geometry that changes with the data does not.

- **A view can call Rust, and the answer arrives on the logic thread
  (RFC-0028 §4–§7).** `api.forecast("Tokyo") ok res => { … } err e => { … }`
  converts its arguments to the `Send` boundary type, hands them to the async
  pool and returns; the reply resumes into the written arm on the logic thread,
  writes a `var`, and the ordinary reactive path repaints. `on mount` /
  `on unmount` give a data-backed screen somewhere to ask for its data, because
  every other action position is behind an input the user has to perform first.

  Effects are nodes with no pixels, so their position in the tree decides when
  they fire: the structural walk reaches exactly the mounted subtree, which is
  how `when`, `for`, routes, instances and hot reload all get correct mount
  edges without any of them knowing effects exist.

  The result channel is split by destination, a reply belongs to the logic
  thread and a decoded image to the render thread, and the logic loop drains its
  half at tick step 0, before input and before the pull. A tick that applied an
  async result now wakes a `Wait`-mode renderer, which it previously did not: a
  reply has no input behind it, so it would write its `var`, publish a correct
  frame, and the host would keep showing the previous one.

  `byard::App` is the shipped-application runner, and the only path that can
  register controllers at all.

- **HTTP and JSON, so a weather app needs no Rust (RFC-0029 §3–§4).** `Http`
  (reqwest + rustls with bundled roots) and `Json` are first-party capabilities
  the engine provides by default, reached through the same `inject` and
  answering through the same arms as anything an app writes. A JSON object *is*
  an RFC-0027 record, so `res.json.current.temperature_2m` reads a parsed
  response the way it reads a literal, with key order preserved.

  A non-2xx goes to `err` with its status and body attached; a body that lies
  about its content type leaves `json` unset and `body` intact rather than
  failing the request. `Http`, `Json`, `Store` and `Timer` are reserved names,
  and `App::provide` rejects a controller taking one instead of shadowing it.

- **A view can react to the clock, and stops when it leaves (RFC-0029 §5).**
  `every 5min => …` and `after 2s => …` are structural effects: armed on mount,
  cancelled on unmount by ownership rather than by a `stop` anyone could forget,
  and delivered through the same continuation path a controller reply travels.
  The first tick of `every` waits out its interval, and a zero interval is
  refused rather than armed. The lexer learned `min`, because `every 300000ms`
  hides a mistyped zero.

- **Durable key/value storage (RFC-0029 §6).** `Store` persists any value to one
  readable JSON file in the platform data directory, written atomically to a
  per-write temporary file in the same directory and then renamed, so a crash
  mid-write leaves the old file or the new one and two processes writing the
  same store cannot collide. A corrupt file loads empty with the failure
  reported, and the next write recovers. `store.get(key, default)` answers the
  missing key every app hits on its first run. The store is filed under a stable
  app identity, the manifest project name under `byard dev` and the executable
  name (or `App::app_id`) for a shipped app, never the entry file's stem.

- **Corners with continuous curvature, on every box the framework draws
  (RFC-0031 §S1–§S3).** `radius` gains a companion `smooth: 0…1`, the corner
  *profile* the radius is measured with. `0` is the circular arc every surface
  drew before and remains the default; `≈0.6` is the Apple continuous-corner
  profile; `1.0` a pronounced squircle. A circular corner meets its straight
  edge at a curvature discontinuity, and that discontinuity is the single
  strongest reason a UI reads as "web" rather than "native" at a glance.

  It is one substitution in the rounded-box field, the L² norm becomes an Lⁿ
  norm, with `n = 2` short-circuiting to the historical expression verbatim, so
  a view that does not set `smooth` produces bit-identical pixels. One read per
  element reaches the fill, the border, every shadow it casts, the backdrop pane
  and ripple ink clipped to its outline, a rounded `Image`, and the `Canvas`
  `rect` kind: a shadow whose corner differs from its caster's reads as a
  rendering bug, and so does a blur pane. `smooth` is paint-class, so it
  animates and moves no layout.

- **`ngon`, and morphing between shapes from one animated scalar (RFC-0031
  §S9–§S10).** `ngon(n, r, corner, inner, rotate)` is one parametric shape kind
  covering the n-fold symmetric half of Material 3 Expressive's vocabulary, 
  `inner: 0.82, n: 8` is a scallop, `inner: 0.42, n: 5` a burst, with no asset
  pipeline. `morph: <scalar>` on a `Canvas` reinterprets its shapes as a
  sequence and indexes it, wrapping at the end.

  Because the scalar is an ordinary animatable one, the M3E loading indicator is
  seven shapes and *one* `anim.linear(4550ms, repeat: infinite)`, and an
  interaction-state shape change is two shapes and a spring, the same code
  path. The morph interpolates the shapes' *fields* rather than their vertex
  counts, so it has no seam and works between any two kinds: a circle morphs to
  a seven-pointed star. Colour rides the same scalar, blended in OKLab.

- **Organic fusion (RFC-0031 §S7–§S8).** `fuse: <px>` on a `Canvas` unions its
  shapes by a polynomial smooth minimum, metaball and blob merging, with the
  colour blended by the same factor that produced the geometry, so the surface
  bridge and the colour transition are one event. `fuse: 0` and an absent `fuse`
  are exactly the previous behaviour. A fused group draws one outline, the
  boundary of the union, rather than one per shape.

- **Diagnostics can be advisory.** Every diagnostic in the compiler was fatal.
  A stroke on a member of a fused group is inert rather than wrong, the shape
  still renders correctly, so it is now a *warning*: `byard check` prints it in
  full, counts it separately (`0 errors, 1 warning`), and exits 0. The default
  is still fatal, so a diagnostic added without a thought about severity stays
  an error.

- **RFC-0021 advanced scroll behaviours, page snap, pagination, infinite
  scroll (first slice).** `ScrollView` gains the full RFC-0021 prop/event surface
  (`snap`, `snap_align`, `pull_refresh`, `refreshing`, `collapse_header`, `page`,
  `page_count`, `end_threshold`; events `end_reached`/`page_change`/`scroll_end`/
  `refresh`). Implemented in this slice: **`snap: page`** glides the offset to the
  nearest viewport-sized page with a **spring** (RFC-0010) when scrolling stops, 
  on drag release *and* after wheel/trackpad scrolling goes quiet (there is no
  release event for a wheel). The settle is momentum-aware: it waits for the
  fling's shrinking deltas to actually stop before snapping, so the snap animation
  never fights an in-progress scroll, and any fresh scroll/drag cancels the glide
  so the user always takes over cleanly. It reflects the `page:` var **both ways**:
  `page` tracks the current page *continuously* as you scroll (wheel or drag,
  firing `page_change`), and setting `page` scrolls the offset to that page
  (edge-triggered so it never fights a drag). **`on_end_reached`** fires once when
  the visible bottom crosses `end_threshold` (debounced until the offset falls
  back, so appending items re-arms it), the infinite-scroll trigger. All other
  props parse and validate. `snap: item` boundary snapping, pull-to-refresh
  (overscroll + indicator), and collapsing headers (layout-during-scroll +
  implicit `scroll_fraction`) are follow-up passes, each needs a new
  physics/layout subsystem. See `crates/byard-cli/examples/scroll_snap`.
- **RFC-0021 collapsing header.** `collapse_header: true` on a `ScrollView` pins
  its **first child** (the header) to the viewport top while the rest scrolls
  under it, and exposes an implicit reactive **`scroll_fraction`** binding
  (`0` = expanded, `1` = collapsed) scoped to that header's subtree, its children
  read it to interpolate their own size/opacity (e.g. a subtitle
  `opacity: 1.0 - scroll_fraction`). The fraction runs over the header's
  collapsible range (its natural height minus `collapse_min`, default 56) and
  clamps past it. Per RFC-0021's rationale this avoids sticky-positioning layout
  complexity: the header keeps its laid-out height and the collapse is expressed as
  ordinary reactive interpolation. New example
  `crates/byard-cli/examples/collapse_header`. Parallax
  (`collapse_parallax`) is accepted but not yet applied, a follow-up.
- **RFC-0021 pull-to-refresh.** `pull_refresh: true` makes a downward over-drag
  past the top of a `ScrollView` grow an elastic pull region (a diminishing-returns
  resistance curve); releasing past the threshold fires the `refresh` event and
  rests a default indicator (a ring drawn in the revealed gap that grows and fades
  in with pull progress). With a reflected `refreshing: Bool` the app owns the
  lifecycle, the engine sets it `true` on trigger and holds the indicator until
  the controller clears it, which springs the region away; without the binding the
  pull is a momentary trigger that retracts immediately. Works with or without an
  `offset` var (the pull region is engine state, not the scroll offset), and the
  spring reuses RFC-0010's `Motion`. `refresh` was parsed since the first slice but
  never fired; it fires now. Custom indicator slots (`pull_refresh: { … }`) and the
  platform-specific edge overscroll rubber-band remain follow-ups. See
  `crates/byard-cli/examples/scroll_snap`.
- **RFC-0021 `snap_spring` + fling-velocity projection (snap physics).** A
  `snap_spring: anim.spring(stiffness: …, damping: …)` prop overrides the snap
  glide's spring per `ScrollView` (reusing RFC-0010's curve grammar; a malformed
  curve is diagnosed and falls back to the default). And a settle now projects the
  fling: above 150 dp/s it advances one boundary in the fling direction, clamped
  to ±1 of the nearest, so a fast flick that stops short of the midpoint still
  turns the page while a moderate one never skips, reusing the same boundary
  geometry for `snap: page` and `snap: item`. Velocity is estimated from the
  offset change between scroll inputs over their timestamps, so it needs no extra
  gesture plumbing. This completes RFC-0021's snap-scrolling pillar. See
  `crates/byard-cli/examples/scroll_snap`.
- **RFC-0021 `snap: item` + `snap_align`.** `snap: item` settles the scroll to
  the nearest **direct-child boundary** instead of a fixed page, so a carousel of
  unequal-width cards snaps each card to the viewport edge. `snap_align` places
  the snapped item at the viewport's `start` (default), `center`, or `end`. The
  item boundaries are read from the laid-out child rects each render (offset is a
  paint-time translate, so layout positions are the natural content coordinates),
  aligned, and clamped to the scroll extent, the settle then picks the boundary
  nearest the current offset and reuses the same spring glide and momentum-aware
  quiet detection as `snap: page`. When the content is wrapped in a single
  `Row`/`Column` (the usual scroll layout), the items are that container's
  children. New engine surface: `LayoutAtlas::children`. `snap_spring` overrides
  and fling-velocity projection remain follow-ups. See
  `crates/byard-cli/examples/scroll_snap`.
- **RFC-0024 extended style states + combined selectors.** The style-state
  system (RFC-0012/0016) gains five engine-managed pseudo-states, `checked`
  (a value-widget's value is true), `selected` (the `selected:` prop, or a
  `RadioButton` whose `bind == value`), `invalid` (the `invalid:` prop),
  `indeterminate` (a `Checkbox`'s mixed prop), and `dragging` (the element being
  dragged past an 8px threshold), plus **combined selectors**: `on focused+hover
  { … }` applies only when *all* its states are active. `selected`/`invalid` are
  universal opt-in props on any element; `checked`/`indeterminate` are mutually
  exclusive. Resolution is by specificity (a combined selector beats a
  single-state one) then declaration order. This completes RFC-0012's remaining
  states and lets `Checkbox`/`RadioButton`/`TextField` theme their states through
  `on <state>` blocks instead of duplicating the element tree with `when/else`.
  See `crates/byard-cli/examples/style_states`.
- **RFC-0018 `ZStack` intrinsic.** Overlapping children within the layout tree:
  all children occupy the same rect (painted in declaration order, last on top),
  the stack sizes to its largest child (the SwiftUI model), and
  `alignment: Align2D` (`center` default, plus the eight edge/corner tokens)
  positions children smaller than the stack. Implemented as a single-cell CSS
  grid, so it composes with the rest of the layout system; unblocks badges on
  avatars, a play button over a thumbnail, and floating action buttons over
  content. See `crates/byard-cli/examples/zstack`.
- **RFC-0018 `Grid` intrinsic.** A CSS-grid container backed by Taffy's grid
  mode. `columns`/`rows` take a template string (`"1fr 2fr 100"`,
  `"repeat(3, 1fr)"`, `auto`) parsed into engine tracks, a malformed template
  is a `CompileError::InvalidGridTemplate`. `gap`, plus per-axis `col_gap`/
  `row_gap`, space the cells. Children auto-place left-to-right, top-to-bottom by
  default, or place explicitly with the child props `col`/`row` (1-based grid
  lines) and `col_span`/`row_span`. Replaces the nested-`Row`/`Column` "wrapper
  hell" for two-dimensional layouts (dashboards, galleries, label+field forms);
  see `crates/byard-cli/examples/grid`.
- **RFC-0018 `RadioButton` intrinsic.** Single-selection within a group: each
  button carries a `value: Str` identity and a `bind: Str` to the shared group
  `var`, and is selected when `bind == value`. Tapping a button writes its
  `value` to the group var, so the previously selected sibling deselects
  reactively, automatic mutual exclusion, no explicit coordination (the
  standard group-var model). Focusable by default; arrow keys move selection
  within the group (Down/Right next, Up/Left previous, wrapping at both ends).
  Visual is an engine-owned outer ring plus an inner accent dot when selected;
  `bg` is the selected accent. Fires `change` with `bind:` write-back
  (RFC-0003 E1). See `crates/byard-cli/examples/radio_button`.
- **RFC-0018 `Checkbox` intrinsic.** A first-class boolean control with a
  distinct square identity from `Toggle`: reflected two-way `value`/`bind: Bool`
  (`true` = checked), an `indeterminate` mixed state, focusable by default
  (Space toggles), and a `change` event with `bind:` write-back (RFC-0003 E1).
  It owns its visuals, a rounded square that fills with the `bg` accent and
  shows an engine-drawn checkmark when checked, an outlined box (or a muted
  filled slot) when unchecked, and a horizontal dash when indeterminate. The
  container is a `DecoratedBox`, so a style can give it a `border`/`on checked
  { border }` (RFC-0024); `bg` is the checked accent, not a background slab
  (parity with `Toggle`/`Slider`). Replaces the Box+Text approximation design
  systems used for selection controls; see `crates/byard-cli/examples/checkbox`.
- **Binary arithmetic in `byld` (`+ - * /`).** Expressions can now compute:
  `width: base * 2 + 10`, `sweep: percent * 3.6 with anim.spring()`. Standard
  precedence, left-associative, Int/Float promotion; required by RFC-0020's
  reactive shape parameters and useful everywhere a prop is derived.
- **RFC-0020 `Canvas` intrinsic & path/shape primitives.** A fixed-size
  drawing surface whose children are declarative shape commands, `arc`,
  `circle`, `line`, `rect`, `bezier`, `path(d: …)`, and `text`, rendered by
  a new analytic-SDF GPU pipeline: resolution-independent anti-aliasing,
  stroke caps (`butt`/`round`/`square`), dash patterns with an animatable
  `dash_offset`, fills (including arc sectors), and per-parameter reactivity
  (`sweep: percent * 3.6` animates with no re-tessellation, no atlas churn).
  Complex SVG `path` data rasterizes through the existing MSDF pipeline at
  icon quality. Unblocks circular progress indicators, spinners, gauges, and
  custom decorations; see `crates/byard-cli/examples/canvas_shapes`.
- **RFC-0009 `VectorIcon` renders live in `byard dev`.** The `VectorMSDF`
  pipeline is now actually wired into the render loop (atlas + pipeline built
  at startup, drawn every frame) and participates in cross-pipeline paint
  order like every other primitive. A background dev-mode dispatcher generates
  each icon's field on its own worker thread the first time it's referenced;
  the call site paints a zero-opacity placeholder until the field lands, then
  the icon appears, no stall, no re-render trigger needed from the caller.
- **RFC-0009 vector/icon MSDF generator.** `byard_compiler::vector` turns an
  SVG icon into a multi-channel signed distance field: a structural complexity
  guardrail (rejects gradients, patterns, filters, and oversized path sets),
  and a generator that parses/normalizes with `usvg` and produces the field
  with a pure-Rust generator, deterministically and with sharp corners
  preserved at any scale.
- **RFC-0008 package ecosystem.** The `use` import surface with explicit
  namespacing (`use material as m` → `m.Card`, `use material.{Card}`); a
  module resolver in `byard_compiler::resolve` with package-cycle detection
  and a program-wide span `SourceMap`; strict `[dependencies]` parsing;
  `byard add`/`byard install`/`byard get` with a content-hashed `byard.lock`
  and a global `~/.byard/cache`; multi-file + `path`-dependency hot-reload; and
  package-aware LSP completions (`use <TAB>`, `m.<TAB>`, package-view params).
- Repository scaffolding: README, licenses, contributing guide, CI workflow.
- `docs/rfcs/0001-core-architecture.md`, consolidated design document covering
  the memory model, multi-pipeline renderer, spatial hit-testing grid, threading
  model, and the `byld` compiler pipeline.
- RFC template at `docs/rfcs/0000-template.md`.

### Changed

- **The shadow presets are Material's elevations, exactly.** `"sm"` to `"2xl"` are levels 1 to 5 as Material defines them for the web: a key shadow at 30% black over an ambient one at 15% with spread. They were one shadow each, tuned by eye under linear blending; with sRGB blending (RFC-0060) Material's own numbers look as they do on Android and in a browser.
- **Translucent colour blends in sRGB, like the design tools.** The surface, `byard shot`, `group` layers and backdrop copies are `Unorm` targets and every colour-writing shader ends in one shared `byard_out`, generated from `byard_core::color`, so a 10% white layer over `#6750A4` reads `(118, 98, 173)` as in Figma, a browser and Android, where it read `(130, 116, 176)`. Opaque colours and images are byte for byte as before; shadows, scrims, state layers, antialiased edges and text change. `blur` and `backdrop` read and write the encoded bytes, as CSS `backdrop-filter` does. A package shader (`App::shader`) still returns linear colour from `fs_main`; the engine wraps it. RFC-0060.
- **A `list_item` with a `tap` is in the Tab order,** as a `button` is, and Space and Enter press it. A tappable row in a list no longer needs an empty `focus =>` to be reached from the keyboard; one with nothing to press stays out.
- **`a11y_label` or `a11y_description` on a `Box`, `Row`, `Column`, `Grid`, `ZStack` or `Clip` with no role and no `tap` is an error.** Such a container is not in the accessibility tree, so the label was read by nothing; give it an `a11y_role`. RFC-0063.
- **Tab enters a `tab_list` or `radio_group` once, at its selected member.** The group is one stop, as WAI-ARIA has it: the next Tab leaves it and the arrow keys move inside it; with nothing selected Tab enters at the first. This changes the Tab order of an app with one; it used to stop at every member. RFC-0063.
- **`tap(e)` is an error.** A `tap` carries no value, so a name on it read as empty; the error points to `pointer_down(e)`, which has the position.

- **A disabled element shows no hover or press.** `disabled: true` stopped the handlers and Tab but still let `on hover` and `on pressed` style the element, so a disabled button tinted under the pointer. It is now only `disabled`, and `on disabled+hover` (or `pressed`, `focused`, `focus_visible`, `dragging`), which could never apply, is the error `DisabledStateNeverMet`. RFC-0059.
- **`byard check` no longer slows with the number of calls.** A view's body is lowered once for each way a call is written, and every call is still checked against the view's signature; a screen with 1000 calls of a button checks in 37 ms where it took 340. `byard shot` runs the same check first, and a gallery's now takes 46 ms of its 377.
- **`byard shot` and `App::shot` skip the frames of an app at rest.** Once two frames in a row ask for no more (nothing animating, no timer or call in flight, no field being generated), the run goes to its last frame, the same picture; the gallery of 190 buttons takes 199 ms where it took 503, and 1000 buttons 604 ms where it took 4.6 s. `Shot::every_frame` (and `BYARD_SHOT_EVERY_FRAME` for the command) draws them all.
- A font in `[assets.fonts]` is read straight into the shared buffer instead of being copied once more, which saves about 5 ms for the 15 MB Material Symbols.
- Colour animations mix in OKLab with premultiplied alpha, so a fade to or from a transparent colour keeps the other end's hue instead of passing through grey.
- **Named motion in the theme (RFC-0053).** `[theme.motion]` declares springs
  (`spatial_fast = { stiffness = 800, damping_ratio = 0.6 }`) and durations
  (`short_2 = 100`), and byld reads them as tokens wherever a curve goes:
  `with t.springSpatialFast`, `anim.ease(t.durationShort2)`. `byard-base` ships Material 3
  Expressive's six springs and sixteen durations, a package's come in with `extends`, and a
  misspelt or misused token is a check error that names it. `anim.spring` takes
  `damping_ratio:` (1.0 is no bounce) beside `damping:` (the coefficient), and every duration
  position, `anim.keyframes(duration:)` included, takes a duration token.
- **The rest of Material's colour roles in `byard-base`, and from a seed**: `surfaceContainerLowest`,
  `surfaceContainerHighest`, `surfaceDim`, `surfaceBright`, `inverseSurface`, `inverseOnSurface`,
  `inversePrimary`, `scrim`, `shadow`, the `primary`, `secondary` and `tertiary` fixed roles, and the
  `tertiary` family, `surfaceVariant` and `errorContainer` the base lacked. A seed derives all of them,
  and they are held to the same contrast pairs. The expressive corners (`cornerLgIncreased`,
  `cornerXlIncreased`, `cornerXxl`) and an `...Emphasized` twin of every type style are in the base too.

- A modal overlay's scrim is the theme's `scrim` at 32% (black unless the theme says otherwise), not
  a constant.
- **Variation axes on text.** `variations: (FILL: 1, wght: 500, GRAD: 0, opsz: 24)` on `Text` and `TextField` sets a variable font's axes, and an axis can move with `with` (`FILL: liked ? 1 : 0 with anim.spring()`). `wght` there is the weight; with `weight:` as well it is `VariationWeightConflict`.
- **Icon fonts.** `[assets.fonts] symbols = { path = "..", icons = true }` declares an icon font, and `byard bundle` keeps only the glyphs for the names the program writes: four icons from Material Symbols Rounded ship as 16 KB, not 15 MB. `icons_include = [..]` lists names built at run time; without it `byard check` warns (`IconNameNotStatic`) and the font ships whole.
- **`byard shot --hold X,Y` and `--hover X,Y`.** A held press (with `--at` for how long) and a hovering pointer, so `on pressed`, a press morph, a ripple and `on hover` can be pictured.

- **`byard.lock` no longer pins a `path` dependency by checksum.** It went stale on every edit and `check` stayed green on the old one; a path package is the files on disk, so the lock lists it (`name`, `source`) and nothing more. Old locks still read. A package repository whose `gallery/` depends on `..` needs no lock diff per commit.
- **A git dependency is cached as what `byard publish` archives**, from the same file list: the gallery, `.github` and undeclared fonts are not kept. The checksum is the same as from a path or a registry.
- **A directory registry is written relative to the project** by `byard add --registry`, so `byard.toml` and the lock name `../registry`, not `/tmp/.../registry`; `byard get` warns when a manifest already has an absolute one. Registries served under a path, with a trailing slash, are tested end to end.
- Stockroom's timed budget test is `#[ignore]`d in the normal run, which keeps its counter checks, and CI's budgets step runs it with `--ignored`.
- **Composed controls** (RFC-0052). A control built from a `Box` can say what it is. Every
  element takes `a11y_role` (23 keywords: `button`, `toggle_button`, `switch`, `checkbox`,
  `radio`, `radio_group`, `slider`, `tab`, `tab_list`, `menu_item`, `menu`, `link`, `text_field`,
  `progress_bar`, `list`, `list_item`, `dialog`, `alert`, `navigation`, `toolbar`, `group`,
  `image`, `heading`), `a11y_value`, `a11y_checked`, `a11y_mixed`, `a11y_selected`,
  `a11y_expanded` and `a11y_disabled`. A misspelt role is a check error that names the closest,
  and a misspelt keyword written as a string (`fit: "covr"`) is one too, where it used to be
  ignored. They reach the screen reader and `byard shot --a11y`.
- **The keyboard on a composed control.** A `Box` with a `tap` and a role that implies focus is
  in the Tab order, and so is one with a `focus =>`; Space and Enter press it as its role says
  (a checkbox and a radio take Space, a link takes Enter, the rest both). The arrow keys walk
  a `tab_list` and a `radio_group` (Home and End too in a tab list), and a radio group selects
  as it goes.
- **`on focus_visible`**, a style state set when focus arrived by the keyboard (Tab, Shift+Tab,
  the arrows of a group) or into a `TextField`, and not by a pointer press. `on focused` is
  unchanged.
- Example `composed_controls`: a switch, a checkbox and a link made from `Box`es.

- **The focus ring of `keyboard_focus` is `on focus_visible`.** A click on its buttons no longer
  leaves a ring, a key still draws it. No built-in control had a default ring (focus draws nothing
  by itself), so nothing else moves; an app that wants a ring for the keyboard only changes
  `on focused` to `on focus_visible` on a `Button` or a `Box`.
  
- **Bindable parameters (RFC-0051).** A view can declare `bind on: Bool`, and the caller passes
  a `var` with `Switch(bind: wifi)` (`bind name: var` when the view has several). The view reads
  and writes the caller's `var` as its own, in a text, an action, a control's `bind:` or another
  view's binding, with no copy and no callback between the two. A `let`, a literal, an
  expression or a loop variable is `BindNotAVar`, and a value where a binding is declared (or the
  reverse) is `BindArgMismatch`. `BindNotAVar` on a plain parameter now names the fix. Hover,
  completion, the formatter and hot reload know it. See `examples/bindable_params`.

- **`basis` on an element it cannot affect is an unknown attribute.** `Image`,
  `Canvas`, `TextField`, `Toggle`, `Slider`, `Checkbox`, `RadioButton`
  and `VectorIcon` laid themselves out from their own size and ignored it.

- **A method is camelCase in byld, wherever it comes from.** A controller's
  `fn export_csv` is now `room.exportCsv(...)`, and the animation curves
  `anim.ease_in`, `anim.ease_out` and `anim.ease_in_out` are now
  `anim.easeIn`, `anim.easeOut` and `anim.easeInOut`, and so is the easing word
  on a keyframe step (`60%: 100 easeOut`). An app must rename those
  in its `.byd` files: the old spelling is an error that names the new
  one. The Rust names do not change, `#[byard(rename = "...")]` on a controller
  method sets another name, and attributes, events and record fields keep the
  names they were given.

- **Images stop piling up in video memory.** The texture cache kept every
  decoded image for the life of the app, so a gallery, a feed or a list of
  avatars grew VRAM without a limit. It now holds up to 128 MiB of decoded
  pixels (`EncoderSubsystem::set_texture_budget` changes it), and past that
  drops the ones no frame has drawn for half a second, least recently drawn
  first. An image drawn this frame is never dropped, so a screen that shows
  more than the budget goes over it rather than decoding the same pictures
  again every frame; it comes back under when the view moves on. A decode in
  flight and a hot reload are never cut off, and an app that stays under the
  budget pays one comparison per frame. `EncoderSubsystem::texture_cache_bytes`
  reports what is held.
  
- **A frosted pane creates no bind groups on a steady frame.** Every
  `backdrop` pane built three bind groups, one for each blur pass and one for
  the composite, on every frame it was drawn. They now live with the pane's
  scratch textures and are rebuilt only when those are recreated (the pane
  changed size or the surface format changed) or the instance arena replaced
  its buffer, so a pane that sits still, moves, or shifts inside the arena
  because something drawn before it changed costs none. The blur parameters
  are picked by dynamic offset for this reason. A path `clip` whose outline
  animates likewise stops creating its three buffers and bind group each frame:
  it keeps them and writes into them, growing only when a frame needs more than
  it has held. Pixels are unchanged; `EncoderSubsystem::backdrop_bind_groups_created`
  and `clip_mask_gpu_creations` count what is left.
  
- **Handing the layout to the encoder costs one pass, and allocates nothing.**
  `LayoutAtlas::populate_frame` found each node's position by climbing its
  parent chain to the root, and cloned each node's child list on the way down;
  the hit-test grid rebuilt after every layout did the same. Both now walk the
  tree once, passing each node's position to its children, and the interpreter's
  path (`populate_frame_dirty`) reuses its buffers and tracks dirty nodes in a
  flat list instead of a hash set. On a 3,906-node tree the call goes from about
  470 us to 165 us and from 787 heap allocations to none; on 8,191 nodes in a
  12-deep tree, from 1.6 ms to 0.29 ms. The rectangles are the same ones, to the
  bit: a test holds every node of an irregular tree to the old answer.

- **Every app's window now carries its own id, so its window class changes.**
  Wayland's `app_id` and X11's `WM_CLASS` were `dev.byard.Byard` for every
  Byard app, so a compositor grouped them as one application, a taskbar could
  not find the right icon and a window rule could not tell two apps apart. The
  id is now the manifest's `[bundle] id` (`dev.byard.aura-weather`), or else
  `dev.byard.<executable name>`. `byard dev` keeps `dev.byard.Byard`, as it is
  the tool's window. A window rule written for `dev.byard.Byard` (Hyprland's
  `windowrule = ..., class:^(dev.byard.Byard)$`) no longer matches an app;
  it never named one, and it now can.

- **An app whose views do not compile prints what `byard check` prints.**
  `cargo run` on an app with a misspelt name printed
  `Error: Platform("... did not compile: nothing here is named ...")`: the
  wrong subsystem, the headline and nothing else. `App::run` and `App::shot`
  now print each diagnostic with its file, line and column, the source line,
  a caret under the span and the suggestion, through the renderer `byard check`
  uses (`byard_compiler::diagnostics::render`, which moved out of the CLI;
  `byard check` is byte for byte as it was), and then return one short line
  (`1 error in the project's views (shown above)`), so the
  `fn main() -> Result<(), ByardError>` every example writes reads well. A program that declares no `View` is a
  diagnostic in the entry file like any other.

- **`ByardError` says whether the project or the program is what failed.**
  Breaking, though the enum was already `#[non_exhaustive]`: it gains
  `Project` and `Compile`, which hold the error boxed, and
  `byard::ByardErrorExt` gives them back by name (`as_project()` is a
  `ProjectError`, `as_compile()` a `CompileReport` with each diagnostic and
  its source). `Platform` goes back to meaning the window, the surface or the
  event loop. Its `Debug`, which is what a returned `main` error prints, shows
  the two new variants as their message and every other variant as before.

- **`byard-project` returns a `ProjectError`, not a `String`.** Breaking for
  anything that calls it: `Manifest::discover`, `Manifest::require_app`,
  `resolve_project`, `project_source_files`, `parse_dependencies`, `dep_root`,
  `package_checksum`, `publishable_files`, `declared_assets`, `Lockfile`,
  `Registry`, `RegistryIndex`, `fetch_git`, `fetch_registry`, `solve::resolve`
  and `archive::{pack, unpack}` now answer with a matchable error (a missing
  manifest, a manifest that does not parse and on which line, an I/O failure,
  an unsatisfiable requirement with the solver's explanation, a fetch, a
  lockfile, an archive) whose text is the message that was there. Two
  signatures grew an argument to say where they were reading from:
  `parse_dependencies` takes the manifest's path and `fetch_git` the package's
  name. A directory with no project in it now names the directory, and a
  `byard.toml` that does not parse is led by its path, so an app started
  from `cargo run` says which file.

- **A record-shaped property value reads its fields' bare names as names.**
  `shadow: (y: sze)`, `p: (vertical: sze)` and `gradient: (to: blak)` checked
  clean (or, for `p`, said only "expected a length") and drew with nothing.
  Now each misspelling is told, with the name it meant. A gradient's `kind:`
  keeps its words, and so does an unnamed item of a pair.

- **A canvas shape's numeric argument reads a bare name as a name.**
  `circle(r: raduis)` and `line(x: wdth, y: 40)` checked clean and drew with
  nothing; now the misspelling is told, with the name it meant. An argument
  that takes a word (`cap: round`) keeps it.

- **`byard check` catches three more kinds of misspelling.** A property that
  takes a number, a colour, a length, an angle or a list reads a bare name
  as a name, so `bg: prmary` is told (`did you mean primary?`) where it used
  to draw nothing. A called name has to be a function (`serach(query)`). And
  text given to a number property (`zoom: "near"`) is a type mismatch, for an
  intrinsic and for a native view alike. A project that checked clean with
  one of these in it now fails there.

- **A name nothing declares is an error.** `Text("{cuont}")` drew the word
  "cuont" and `count = cuont + 1` wrote text into a number, and `byard check`
  passed both. A bare name read as a value (in a text, an expression, a
  condition, a loop, an action, an argument to a view) now has to be
  declared, and the error suggests the closest name in scope
  (`did you mean count?`). A word an element understands (`align: center`,
  `repeat: infinite`) is still the element's to judge. A project that passed
  `byard check` with a misspelt name in it now fails there.

- **A registry `version` is a requirement now, not an exact version.**
  `version = "0.1.0"` accepts any compatible `0.1.x` (Cargo's rules), where it
  used to accept `0.1.0` only. Write `"=0.1.0"` to keep exactly one. An
  existing `byard.lock` keeps its pins, but the package cache is now keyed by
  content, so run `byard get` once to fill it again before `check` or `dev`. A
  published package can depend only on registry packages, and `byard publish`
  refuses one with a path or git dependency. A requirement naming a
  pre-release (`"=1.2.3-alpha"`) is an error: pre-releases are never chosen.

- **`byard check` and `byard dev` run the type checker.** It used to run only
  in the editor, so a misspelt method (`xs.pusj(1)`), a type mismatch or an
  impure lambda passed the command line clean and failed silently at runtime.
  An unknown method on a list or a string is now an error with a suggestion
  (`did you mean push?`), and every other check the editor showed now stops
  `byard check` too. One consequence: a view parameter with no type,
  `View Card(label)`, is now an error; write `View Card(label: Str)`. The
  `content` slot is the one parameter written bare.

- **The system fonts are read once per process.** Building a font system scans
  every font installed on the machine, tens of milliseconds each time, and the
  engine builds two (one to measure text, one to paint it), so every app paid
  the scan twice at startup. The scan now happens once, and each font system
  starts from a copy of its result; a font a project registers still goes into
  its own copy only.

- **A pipeline may only ask for the vertex attributes every GPU has.** The
  engine requests the adapter's limits with the attribute budget held down to
  the sixteen the WebGPU specification guarantees, so a layout that overruns
  the floor fails on the machine it was written on rather than only on a user's.
  `DecoratedBox` was over the line, which is why it stopped existing on Linux;
  its transform now reads as two wide lanes instead of four narrow ones, which
  changes not one byte of what is uploaded.

- **The colour transfer moved into the engine** (`byard_core::color`). A
  package's widget writes colours too, and a second implementation of a
  transfer function is a second chance to spend a release displaying every
  colour lighter than it was written.

- **A text appearing or disappearing no longer re-shapes every text in the
  window.** The glyph cache was compared line by line only while the number of
  texts stayed the same, so adding one line to a list, or opening and closing
  the dev HUD, shaped every line of the window again (eight lines plus one
  appended: nine shaped, now one; the HUD opening on eight app lines: 29, now
  its own 21; the HUD closing: 8, now none). A line is kept whenever what it
  is made from (text, size, wrap, weight, family) still matches the buffer at
  its place, and the buffers a shrinking window gives up are kept, up to 256,
  for the next one that opens. A frame whose text count changed is still
  redrawn in full, as its redraw region is tracked by position. The seven
  lists of last-frame bounds the encoder keeps are refilled instead of
  collected anew, seven allocations fewer on every frame.
  
- **Measuring a text that was measured before allocates nothing, and the
  cache has a ceiling.** Layout asks for the size of every `Text` and `Button`
  on every tick, and each ask built a `String` and an `Arc<str>` for its cache
  key before finding the answer it had. The key is borrowed now: a hit hashes
  the string and compares it, with no heap allocation (a test counts them), and
  takes about 80 ns where it took about 490 ns; a screen of 200 labels measured
  again each tick went from about 109 us to about 12 us. The cache kept every
  string it was ever asked about, so a clock, a counter or a download's progress
  line grew it for as long as the app ran; it now holds at most 4,096 answers
  and drops the half used least recently when it is full. A string that is
  new each time shapes through one reused `cosmic-text` buffer instead of
  building one, and the measurements come out bit for bit as before.

- **Glyph shaping is content-addressed.** A text line is re-shaped when the run
  it would produce actually differs, `(text, font_size, wrap)`, not when its
  upstream `dirty` flag says so. That flag's producer is the interpreter, which
  re-walks the tree every tick with no per-element change signal, so it set
  `dirty: true` on every line of every frame: "trust the flag, hash nothing"
  bought zero skips in a real `byld` app and degenerated to *re-shape
  everything, every frame*. Hashing a short string is tens of nanoseconds and
  shaping it is tens of microseconds, so the trade was the wrong way round.

  It is also strictly more robust. A producer that changed a line and forgot to
  set `dirty` used to render stale glyphs in release, in silence; now it renders
  correctly, because the key is derived from the content rather than asserted
  about it. Colour and position stay out of the key, neither reaches the
  shaper, so folding either in would re-shape a run for a change that provably
  cannot alter a glyph.

  The `encode.glyphs` row carries `N/M re-shaped`, read rather than inferred:
  "is the cache working" and "was the frame fast" are different questions and
  only one of them is answerable from a duration.

- **The profile block's header colours on `work`, not on the frame period.**
  Under FIFO a frame that misses a vsync waits for the next one, so its period
  is two intervals, ~200 % of budget, while the engine used a fraction of a
  millisecond. That rendered in `err`, reporting a compositor event as an app
  regression. `err` now means the engine overran; a late frame whose engine
  work fit says `waited` in amber instead. The period and its percentage are
  printed unchanged, only the verdict on them moved.


- **RFC-0006's three outstanding commitments are closed (RFC-0030 §C1–§C3).**
  The error overlay renders the last good view beneath a blurred backdrop
  instead of an opaque field; a reload held behind an in-flight gesture shows
  `↻ pending` instead of looking like a dead watcher; and diagnostics carry a
  caret-anchored block beneath their machine-readable first line, with `--short`
  restoring the one-line form for scripts.

- **`byard check` gained `--short`**, and `byard dev` gained `--trace <path>`
  and `--profile`.

- **The PR template asks one new question**, answered even when the answer is
  no: *"Does this add or modify a path that exists to be cheaper than an
  alternative? If yes, which assertion fails when production stops taking it?"*
  The rule that an incremental path needs an assertion that fails when
  production stops taking it already existed; there was nowhere anyone was asked.
- **RFC-0017, 0019, 0021, 0022, 0023, 0025, 0026 and 0027 read `Active`, not
  `Draft`.** All eight were shipped. Each was checked against what actually
  landed rather than assumed, and each carries a status note recording what
  shipped and, for RFC-0017's coordinate anchoring, RFC-0022's dynamic colour
  and RFC-0026's system back button, what did not.

- **One GPU buffer for every pipeline's instance data (RFC-0033).** Each render
  pipeline used to create its instance buffer from scratch on every frame, 
  nine or more `create_buffer_init` calls per frame. The correct pattern (a
  persistent buffer written with `queue.write_buffer`) existed in the crate in
  exactly one place, `viewport_buffer`, and there was no design reason for the
  asymmetry. Now there is one arena: one buffer, one reused staging `Vec<u8>`,
  one `write_buffer` per frame, per-pipeline draws reading from offsets into it.

  - **Grow-only, doubling, never shrinking within a session.** Shrinking
    recreates the buffer, the operation being removed, at the least
    predictable moment. `grows_this_session` is exposed so a churning arena is
    diagnosable rather than mysterious.
  - **Uniform regions pad to `device.limits().min_uniform_buffer_offset_alignment`**,
    read from the device rather than hardcoded to 256. It is 256 on many
    backends, which is exactly what makes assuming it work on the machine you
    are writing on and silently corrupt elsewhere.
  - **Staging happens before the first render pass opens.** Not a style
    choice: `wgpu` binds a buffer *range* eagerly and growing the arena
    replaces the buffer, so every pipeline is split into a `stage` half and a
    `draw` half. The backdrop pipeline, the one whose data is not known until
    the geometry behind the pane has been rasterised, *reserves* its regions
    up front and fills them while recording.
  - **The acceptance condition is a counter, not a benchmark:** a steady-state
    frame creates **zero** GPU buffers and grows the arena zero times.

  **What it is worth, measured rather than projected: about 0.1 ms.** RFC-0033
  named per-frame buffer creation as the leading suspect for `encode.frame`'s
  ~6 ms; sub-scoping that row put every `create_buffer_init` combined at
  0.3–3.4 % of it, and the rest was glyph shaping. The RFC reasoned from a
  mechanism to a magnitude without measuring the magnitude, and the RFC now
  carries an erratum saying so. It ships anyway, on the two grounds that
  survive: RFC-0001 §2 claims *"sin spikes de VRAM"* and recreating every
  instance buffer each frame is precisely VRAM churn; and "zero buffer
  creations per frame" is a deterministic assertion, where a frame time on
  shared CI hardware is not.

- **Element invalidation (RFC-0032).** An audit of the incremental paths
  found three incremental layers that production never took, and PR #148
  established they had one cause rather than three: the evaluation model did
  not produce the signal the invalidation model consumed. It does now, and the
  three layers are live.

  - **Two value fingerprints per element**, hashed from the *resolved* values
    the render walk already computes, never from a dependency graph. RFC-0032
    §R1 rejects reactive attribute bindings for one reason: a missing edge
    yields a false "clean", and a false clean is an element that renders in its
    new position and answers taps in its old one. A value comparison has no
    edge to miss. Every `f32` is hashed through `to_bits`, because `NaN != NaN`
    makes an element permanently dirty and `-0.0 == 0.0` makes it permanently
    clean, and the second one is silent.
  - **The retained layout path.** A frame with no structural change, no
    resize, no hot reload, no theme flip and no overlay/route movement restyles
    the Taffy tree in place instead of tearing it down, keeping its cached
    geometry, its parent map, its spatial grid and its view generation. The
    eligibility list is a **default-deny whitelist** and every clause has its
    own test.
  - **`recompute_dirty_with_text`**, the incremental pass, with a text sizer.
    The sizer-less `recompute_dirty` sizes every wrapping `Text` it touches at
    its natural *single-line* width, which would silently un-wrap every
    paragraph on the frame after any retained one; it is now documented as
    benchmark-only.
  - **A real dirty set, end to end.** `populate_frame` receives the
    layout-dirty targets, every primitive carries a `dirty` bit derived from
    comparing its resolved values against the same pool position last frame,
    and the encoder's scissor union is built from those instead of
    `vec![true; …]`.
  - **`AttrClass` is a required field of every attribute definition**, so an
    attribute cannot be added without saying whether it can move geometry, and
    the class is answered per intrinsic (`align` on a `Column` and `align` on a
    `Text` are different questions). RFC-0010's rule, "an animated property
    must never trigger relayout", becomes a lower-time diagnostic rather than
    a sentence in an RFC: `#[size: 20 with anim.spring()]` on a `Text` is now a
    compile error naming `transform` as the alternative, where before it
    compiled and relaid out the tree every frame.
  - **`byard dev` prints which path each frame took**, 
    `atlas  retained · 3 node(s) marked · 3/3 matched`. The answer to "am I on
    the fast path?" is on the readout instead of inferred from a timing that
    got smaller.

  Measured on a scene of twelve wrapping paragraphs under one spinning icon
  (Apple M2, debug build): `encode.glyphs` 45.1 ms → 2.0 ms, `layout.taffy`
  0.19 ms → 0.01 ms, frame total 46.4 ms → 17.1 ms, i.e. from ~21 fps to a
  vsync-locked 60 with 13 ms of headroom to spare.

  Example: `crates/byard-cli/examples/incremental`.

- **The encode breakdown (RFC-0030 §I1, second pass).** `encode.frame` was a
  single ~6 ms row, the largest term in the frame and the least explained
  one. It now has five sub-scopes whose self-times add up to it exactly:
  `encode.uploads` (vector atlas + texture cache), `encode.glyphs` (shaping and
  atlas residency), `encode.passes` (render-pass recording) with nested
  `encode.buffers` children (one per draw group), and `encode.submit` on the
  queue submission.

  - **`present.acquire` and `present.submit`** wrap the swapchain acquire and
    commit in `Engine::render_latest`. Both previously sat outside every scope,
    which meant **vsync backpressure was invisible**: a frame that was slow and
    a frame that was well paced and waiting printed the same `measured total`,
    and nothing on the readout could tell them apart.
  - **What the breakdown found:** `encode.frame` is glyph shaping, not GPU
    buffer creation. `encode.glyphs` is 84 % of it on the `profiling` example
    and 98 % on a text-heavy scene; every `create_buffer_init` in the encoder
    combined is 0.3–3.4 %. Text is re-shaped every frame whether or not it
    changed, because every `TextLine` is emitted `dirty: true`. Both scenes'
    numbers and what they mean for what gets optimised next are in the
    `encoder` module docs.
  - **Assertions, not just rows**: `byard-core/tests/instrumentation.rs`
    fails if a sub-scope stops being entered, if one is recorded at depth 0
    (which would double-count it into the frame total), or if the subtree's
    self-times stop summing to `encode.frame`'s inclusive time.

  Example: `crates/byard-cli/examples/profiling`, run it and read points 7–9
  of its header.

- **Real frame instrumentation (RFC-0030 §I1–§I3).** RFC-0013's zero-allocation
  profiler shipped complete and then went unused: `profile_scope!` had exactly
  one call site in the whole engine, and it was inside a `#[cfg(test)]` block,
  so `byard dev`'s telemetry block printed a header and a GPU row and nothing
  else. Six scopes now cover a frame end to end, each declared inside the
  subsystem it measures so no dependency edge moves:
  `interp.dispatch_events`, `interp.tick`, `interp.render` (`Interpreter`),
  `layout.taffy`, `encode.frame`, `relay.publish` (`Native`).

  - **`Sample` carries a nesting `depth`**, maintained by the RAII guard in the
    low byte of padding the type already reserved, `size_of::<Sample>()` is
    unchanged, so the block still crosses the frame boundary as plain `Pod`
    data (RFC-0001 §5). The guard *restores* the entry depth on drop rather
    than decrementing, so a leaked or unwound-through scope cannot skew the
    counter permanently. GPU samples set depth `0` explicitly: a pass resolves
    two frames later on a different timeline and does not nest in a CPU scope.
  - **New `SampleBlock` accessors:** `total_ns` (depth-0 inclusive, the frame),
    `self_ns` (inclusive minus direct children, recovered from the flat block in
    one reverse pass with no allocation), `sum_self_by_kind`, and
    `for_each_root`/`for_each_direct_child` for consumers rendering the scope
    forest.
  - **The `byard dev` block** now prints the scopes as an indented tree, parents
    first, with self-time as each row's headline number and inclusive time
    beside it where the two differ. `encode.frame` shares the render thread's
    ring with the `gpu.*` rows but is ordinary CPU wall-clock, so it is listed
    plainly, counted in the CPU total, and shown even where `TIMESTAMP_QUERY` is
    unavailable. Durations moved to three decimals: at two, a scope costing a
    few microseconds and a scope that had stopped being entered printed
    identically.
  - **Integration assertions** (`byard-core/tests/instrumentation.rs`,
    `byard-compiler/tests/instrumentation.rs`) fail if production stops entering
    a scope. A benchmark proves a path is fast, not that anyone walks it.
  - **`byard-compiler` gains a `telemetry` feature** (default on) forwarding to
    `byard-core`'s, so `--no-default-features` turns both off together.

  Example: `crates/byard-cli/examples/profiling`.

- **Navigation & routing (RFC-0026).** Two new intrinsics, `NavStack(path: navPath)`
  and `NavHost(active: tab)`, plus a `route "/detail/:id" {|params| … }` /
  `tab "home" { … }` sub-syntax, and the `navigate`/`back`/`replace` actions.
  Navigation state is a reactive `var` and nothing else: setting
  `navPath = "/detail/42"` *is* the push, setting it back *is* the pop. There is
  no navigation controller, no route object and no widget reference (RFC-0003).

  - **Route matching** compiles each pattern once at mount time and matches in
    declaration order, first match wins: literal segments, `:param` segments
    (`Str` in v1, exposed as `route.params.id` and through the optional
    `{|params| … }` binding), and a trailing `*` catch-all. `route.path` carries
    the concrete path. A malformed pattern (`/detail/:`, a non-final `*`, a
    repeated parameter) is a compile error; a path no route matches is a runtime
    warning that leaves the last matched screen up, reported once per path.
  - **State preservation** falls out of the entry model: a screen's View subtree
    is lowered the first time navigation reaches it and kept alive underneath
    whatever covers it, so its `var`s, scroll offsets and controllers are exactly
    where you left them on the way back. A multi-pop discards what it skipped;
    tabs are preserved permanently. Nothing is instantiated up front, a
    ten-route table costs ten compiled patterns, not ten View trees.
  - **Transitions** (`slide`, `slide_up`, `fade`, `none`) run two screens at once
    and place both from a single progress scalar, driven by a fixed-duration
    **monotone** ramp, decelerating into place for the positional ones,
    symmetric for the cross-fade. Deliberately not a spring: RFC-0010's default
    spring is underdamped, and a screen's arrival must not overshoot its own
    edge and wobble back. A duration ramp is bounded to `0..=1`, never reverses,
    and lands on exactly `1.0` at exactly its duration, so the frames stop the
    same instant the pixels do. The screen the navigation
    names stays in the container's normal flow and its transitioning partner is
    laid out absolutely over the same rect, so a transition costs two `f32` and
    an alpha folded into the transform every subtree already inherits, no
    relayout, no extra pass, and the frames stop the moment it settles.
  - **`swipe_back: true`** is the Cupertino interactive edge pop: a drag from the
    leading 24 px follows the pointer in real time over the *real* preserved
    screen underneath, and on release the finger's progress hands over to the
    spring, commit past halfway, spring back otherwise, with nothing jumping at
    the hand-off.
  - **`deep_link: true`** accepts OS URL intents through
    `Interpreter::apply_deep_link`, which takes `byard://item/42`,
    `https://app.example/item/42` and a bare `/item/42` alike; `byard dev
    --deep-link <url>` delivers one at startup so the path is verifiable without
    a platform integration. A URL no route matches is rejected rather than
    navigating anything to a blank screen.
  - **Guards.** `max_depth` (default 10, `0` disables) refuses a push past its
    limit with a `PerfWarning::DeepNavStack` and reflects the refusal back into
    the navigation `var`, so app state and screen never diverge, a runaway push
    loop is flagged, not crashed. `route_change(e)` fires once a navigation
    settles. Nested stacks (one per tab) each keep their own independent history.

- **Gradient fills (RFC-0001 §3.1).** Two new paint properties on every box-path
  intrinsic, `gradient: (angle: 90deg, from: <color>, mid: <color>, to: <color>,
  mid_pos: 0.5)` and `gradient_offset: Float`, fulfilling the `DecoratedBox`
  pipeline's declared remit ("rectangles with border-radius, **gradients**,
  box-shadows"). The ramp is three-stop by design: two stops cover the ordinary
  fade (`mid` defaults to their midpoint), and the third is what makes a
  *highlight band* (transparent → bright → transparent) expressible, which is the
  shape a shimmer needs. It composites over the element's own fill with
  straight-alpha src-over, a translucent ramp brightens the surface, an opaque
  one paints it, is clipped by the element's border radius for free, and each
  stop is an ordinary colour value, so `with`/keyframed stops crossfade in OKLab
  like any other animated colour. `gradient_offset` shifts the ramp along its
  axis and **wraps**, so an animated offset (`gradient_offset: 1.0 with
  anim.linear(1.4s, from: 0.0, repeat: infinite)`) is a seamless travelling sweep
  with no extra elements: the RFC-0025 example's shimmer is now a gradient inside
  each skeleton bar rather than a rectangle floating over them. Engine surface:
  `frame::{Gradient, DecoratedBox::gradient}` + four instance slots on the
  `DecoratedBox` pipeline (inactive gradients cost one `misc.w` compare).

- **`restart: <expr>` on any animation (RFC-0025 §5).** A replay trigger: when the
  witness value changes, the animation's timeline starts over and its delays are
  honoured again, so a staggered entrance replays *in item order*. Without it a
  mount-time animation is observable exactly once, its endpoints never change,
  so nothing ever retargets it, which left RFC-0025's own stagger cascade
  unrepeatable. This is the reference-free equivalent of changing a `key`
  (RFC-0003 forbids handles), and it works on curves, keyframe sequences and
  staggers alike (`anim.stagger(spring(), 90ms, i, restart: attempt)`).

- **Looping & indefinite animations (RFC-0025).** `with anim.*(…)` grows the
  modifiers that turn a one-shot transition into continuous motion, 
  `repeat: N | infinite` (`loop: true` is sugar for the latter),
  `reverse: true` (alternate plays run back-to-front, so one curve becomes an
  oscillation), `delay: <duration>` and `from: <value>` (the explicit second
  endpoint a loop needs), plus two new curve surfaces:
  - **`anim.keyframes(0%: …, 50%: … ease_out, 100%: …, duration: 2s, loop: true)`**
    - a multi-step sequence *in value position* (it supplies its own values, so
    it is the property value rather than a `with` clause), with per-segment
    easing, capped at 8 steps (`TooManyKeyframes`). Steps may be scalars,
    colours (blended in OKLab), or coordinate pairs (interpolated
    component-wise, so `translate` keyframes work).
  - **`anim.stagger(spring(), 50ms, i)`**, sugar for `delay: i * 50ms` over a
    `for` loop's index, with entrance semantics: a retarget replays the cascade
    in order instead of cancelling the offset, while a plain `delay:` *is*
    cancelled by a retarget so a delayed transition can never overwrite a more
    recent interaction (RFC-0025 §5).

  Every curve family (`spring`, `linear`, `ease`, and now the individually
  addressable `ease_in`/`ease_out`/`ease_in_out`) repeats through one integer-
  millisecond clock: a fixed-duration curve wraps at its duration, and a spring
  wraps at its *analytic* settle time, so "restart when it settles" needs no
  per-frame state. Infinite animations stay in the active set (frames keep
  flowing at the display rate); a finite repeat holds its final value and lets
  the app idle; and an animation that stops being drawn, offscreen, or in a
  collapsed `when` branch, is **paused** and later resumes in phase rather than
  jumping (RFC-0025 §2), at zero cost while it is away. New grammar: percentage
  literals (`50%`), seconds durations (`1.5s`), and the `for i, item in items`
  index binding. Engine surface: `frame::{RepeatMode, LoopPhase, loop_phase,
  KeyframeCursor, keyframe_cursor, ease_progress, MAX_KEYFRAME_STEPS}` and
  `Motion::{sample_secs, natural_duration_ms}`.
  Example: `crates/byard-cli/examples/looping_animations`.

- **Backdrop blur & vibrancy (RFC-0023 §2).** Four new paint-time style
  properties, `blur: Float` (frosted-glass backdrop blur in logical px,
  clamped to 40), `backdrop_tint: Color` (blended over the blurred sample; the
  vibrancy pair with `blur`, a plain translucent wash without it),
  `blur_saturation: Float` (vibrancy boost, default 1.8) and `blur_quality:
  auto | high | low` (always the two-pass separable Gaussian, the tiers pick
  the base resolution: 0.75× forced high, 0.25× forced low, GPU-probed 0.5×
  or 0.25× on auto), on every box-path intrinsic. `blur` is the Gaussian σ,
  the CSS `backdrop-filter: blur(N)` convention. A blurred element samples
  the scene behind it (its own background included), blurs it off-screen at
  adaptively reduced resolution (tap spacing stays gap-free at any radius, 
  no ghosting), saturates and tints it, and draws the result as its
  background clipped to its border radius; children render crisply on top
  and overlapping panes stack naturally (painter's-order double blur). Both `blur` and `backdrop_tint` animate through the RFC-0010 `with`
  chokepoints (`blur: 0 with anim.spring()` + `on hover { blur: 16 }`).
  Engine surface: `frame::BackdropInstance` + `RenderFrame::{push_backdrop,
  backdrops, backdrop_marks, backdrop_clips}` + `LayerMark::backdrop`,
  `encoder::backdrop` (blur + composite pipelines), pass segmentation at
  backdrop barriers, `EncoderSubsystem::set_blur_auto_capable`, and a runtime
  `PerfWarning::OverlappingBlurs` diagnostic (≥ 3 stacked panes) surfaced by
  `byard dev`. Example: `crates/byard-cli/examples/frosted_glass`.

- **Material ripple ink (RFC-0023).** Four new paint-time style properties, 
  `ripple: Color` (enables the effect and sets the ink colour),
  `ripple_active: Bool` (the trigger, typically `on pressed { ripple_active:
  true }`), `ripple_radius: Float` (max-radius override) and `ripple_duration:
  Int` (fade-out ms, default 300), on every box-path intrinsic. A press spawns
  an ink circle at the exact tap point that expands (ease-out) to cover the
  element and fades linearly, composited *above* the element's background and
  *below* its children, always clipped to the element's border radius. The ink
  is alpha-composited over the surface, a light ink brightens a dark surface,
  a dark ink darkens a light one, and rapid taps spawn one ripple each,
  pooling where their circles overlap. Backed by a new `Ripple`
  render pipeline (the seventh): `frame::RippleInstance`,
  `RenderFrame::{push_ripple, ripples, ripple_clips}`, `LayerMark::ripple`,
  `encoder::ripple`, and `EventRouter::press_gesture` (the tap-point source).
  Live ripples participate in the RFC-0010 active-animation set (frames keep
  flowing until the ink fades) and in the incremental dirty-scissor union.
  Example: `crates/byard-cli/examples/ripple`.

- **RFC-0001's memory and invalidation model, corrected to what runs
  (`docs/rfcs/0001-erratum-memory-and-dirty-model.md`).** §2 describes per-view
  arenas, signal-carried dirty flags and a minimal dirty-rectangle scissor in
  the present tense. All three mechanisms exist and are correct; none of them is
  on the per-frame path. Measured rather than asserted: the layout rebuild the
  interpreter runs every frame costs ~30/112/424 µs at 50/200/800 leaves and
  performs 111/270/664 heap allocations (~134 KB/562 KB/2.3 MB) at steady state,
  because `TaffyTree::clear()` drops each node's children storage rather than
  retaining it. "No garbage collector, no pauses" stands; "allocation-free hot
  path" does not, and was never measured. `ViewArena` is real, correct and
  unused per frame. §2.2's dirty flags have no producer: element attributes are
  raw expressions re-evaluated every frame, so the interpreter cannot say which
  nodes changed, which is why `populate_frame` receives an empty dirty set, why
  the atlas is cleared every frame, and why the encoder's scissor decides by an
  instance-count heuristic. One missing mechanism, three symptoms; closing it is
  a design change and gets its own RFC. `cargo bench --bench atlas` reproduces
  every number.
- **RFC-0020 status corrected** from `Draft` to `Active, partially
  implemented`: its Tier-1 `CanvasShape` pipeline has been landed and in use
  since RFC-0020's own implementation. Tier-2 tessellated paths remain deferred.
- **The RFC template now teaches `## Resolved questions`.** It carried an
  `## Unresolved questions` section with a "before merge / during
  implementation" split, the exact opposite of the house rule that an RFC ships
  no open questions.

- **`SampleBlock::interpreter_tax_ns` is now self-time, not inclusive time
  (RFC-0030 §I2b).** `layout.taffy` is `Native` and nests strictly inside
  `interp.render`, which is `Interpreter`, so summing the interpreter bucket
  inclusively billed Taffy to the interpreter, and an AOT build still pays for
  layout in full. `project_aot`, which computes
  `total − interpreter + interpreter × ratio`, therefore returned a projection
  optimistic by the entire cost of layout, and would have pushed the RFC-0014
  JIT decision towards "the interpreter is the problem". This is a behavioural
  change to a public accessor; `sum_by_kind` is unchanged and still reports
  inclusive time, which remains correct for the disjoint `Gpu` bucket. Nothing
  could have observed the old value in practice, because nothing was
  instrumented, the fix lands before the bug could ever have been read.
- **`profile_scope!` now works outside `byard-core`.** The macro tested
  `#[cfg(feature = "telemetry")]` inside its own expansion, which is evaluated
  against the *calling* crate's feature set, so it silently compiled to nothing
  in every crate but the one that defined it. The feature is now resolved at the
  definition site by selecting between two macro definitions.

- **Text now wraps to its parent's width by default (RFC-0005).** A `Text` with
  no explicit `width` reflows to the width its container offers, like a block of
  text in a browser, instead of overflowing on a single line. This is done
  properly through Taffy's measure protocol: `Text` becomes a measured leaf that
  the layout atlas sizes via the shared, cached `TextMeasurer` during layout
  (`LayoutAtlas::add_text_leaf` + `compute_with_text`), so it re-wraps when its
  container resizes with no per-`Text` bookkeeping. `wrap: false` opts out to a
  single line; an explicit `width` still pins the wrap width. Previously wrapping
  required both `wrap: true` and an explicit `width`, so unbounded text overflowed
  - the catalog documented `wrap` as defaulting to `true`, but the leaf-measured
  model couldn't honour it. New engine surface: `atlas::TextLeaf`,
  `atlas::LayoutAtlas::{add_text_leaf, compute_with_text}`, and the
  `text::TextSizer` trait.

### Fixed

- **A redrawn region no longer keeps a line of the old picture on WARP.** The wipe before an incremental redraw ran the box shader, which drops fragments whose coverage is zero from screen-space derivatives; along the diagonal the quad's two triangles share, WARP did, and one pixel of the previous frame's ink stayed. The wipe now has its own fragment stage that writes every pixel.
- **Variable fonts no longer need a patched swash.** swash 0.2.10 still leaks one variable font's weight into the next (dfrg/swash#149), and crates.io ignores a `[patch]`, so a published `byard` would have shipped the leak. A line with any glyph from a font that has variation axes is now drawn as custom glyphs by Byard's own rasteriser, with every axis set and the same hinting, subpixel bins and sizes as before, and `third_party/swash` is gone. A test fails when swash fixes the leak and says what to remove.
- **`byard publish` takes an icon font.** A font declared as a table (`symbols = { path = "…", icons = true }`) stopped `publish` with "must be a string path", and the same check broke the checksum of a git dependency on such a package. A font's licence file beside it (`LICENSE…`, `OFL…`, `COPYING…`, `NOTICE…`) is now published with it, since Apache-2.0 and the OFL require it to travel with the font; it is shipped, not pinned.
- **`autofocus` fires for an element drawn into an overlay that is already open.** It only did when the overlay opened; now it takes focus the first time it is drawn if nothing in the overlay has focus (a month grid replaced inside an open dialog).
- **`scroll_fraction` reaches the whole header.** It was only bound for a direct child of a `ScrollView` with a literal `collapse_header: true`; `collapse_header: top != none`, and a `when` arm that passes it as an argument to a view, now work.
- **A function can read a constant.** `fn bump(x: Int) -> Int => x + step` with a top-level `let step` (private or not) was `UnknownName`, though the guide lets a function read constants.
- **A parameter's name no longer leaks into the next view `check` lowers.** A view with `min: Str` made `translate: (x1, 0.0)` in another view that reads its own `min: Float` fail with "expected a number".
- **`byard shot` and `byard test` draw the same picture on any machine.** A field generated on another thread (a `path` filled through the vector atlas, an SVG icon) landed on whichever frame the worker finished by, so a slow or busy machine drew it later or not at all. A headless frame now waits for what the last one asked for, and a windowed app still never waits.
- **`focus_in` after a press is documented, not changed.** A click on a focusable control fires `focus_in` as Tab does (a browser's `focusin`); only the `focus_visible` state tells the keyboard from the pointer. A tooltip that wants keyboard focus only has to be built on that state; an event for it would be new syntax and is written up in the reviewer notes.
- **`byard shot` no longer draws every frame of an endless animation.** A page with a loop that never ends (a progress bar, a spinner) was drawn frame by frame up to `--at`, 17 s for a page of keyframed paths in a debug build; a loop depends only on the clock, so the frames in between are skipped when nothing else is in motion, and the picture is the same bytes (`BYARD_SHOT_EVERY_FRAME=1` compares).
- **More than eight `anim.keyframes` stops is `TooManyKeyframes` everywhere.** In a path body (`line(anim.keyframes(…), y)`) or a shape argument the sequence was not checked and drew flat; the error now comes from there too.
- **A path inside a `Clip` is drawn, and cut at the clip.** A filled or stroked `Canvas` path ignored the content clip it was in (a `Clip`, a `ScrollView`), so it showed past the edge, and next to a clipped shape it could vanish. See `crates/byard-cli/examples/path_in_clip`.
- **A drag over a `tap` scrolls inside a focusable ancestor.** `Box #[focus => {}, key_down(k) => …] { ScrollView { Box #[tap => …] } }` took every press on the inner box for a tap, because something around it could take focus; only a focusable that is itself the tapping element keeps the press now.
- **A modal overlay's scrim fades with its content.** It appeared and went at once while the dialog faded; it now follows the opacity of the overlay's first element, so `on enter { opacity: 0.0 }` and `on leave` fade both.
- **`on enter` waits out a delayed `with`.** `opacity: 1.0 with anim.ease(150ms, delay: 2s)` and `on enter { opacity: 0.0 }` showed the element at once; the move off the `on enter` values counted as a retarget, which cancels a delay. A `with` inside `on leave` already gave the way out its own speed; the guide says so.
- **The first `on measure` of an element lands without motion.** A value it wrote (a tab indicator's width and position, a line's length) used to spring from its starting 0 on the first frame; now the first measurement is drawn where it is, and later changes, and any other change on that frame, move as before. Only an animation whose value reads what the first measure wrote starts from it.
- **`a11y_described_by` reaches a bare `Text`, and a name tagged inside a `when`.** `Text("…") as tip` gave the reader nothing to point at, and an `as` in a `when` branch was `UnknownStateTarget` for an attribute outside it; it now describes while the branch is shown.
- **`none` in a `?:` arm is none.** `provide C(color: on ? 0xFF0000 : none)` and `Pill(color: on ? red : none)` gave a `Color?` the text "none", which `!= none` took as present and drew as colour 0.
- **`after` and `every` run in `byard shot` and `byard test`.** They followed the app clock only in `App::shot`; the command line never armed them, so a snackbar's timeout or a ticking clock stayed where it started however long a `--wait`, `--at` or `wait` step was. Skipping idle frames stops at the next timer, so it fires on the frame it is due.
- **A `let` inside an element's braces is `LetInElementBody`.** It was ignored, and the first thing said was an unrelated `AttributeTypeMismatch` where its name was used. A `let` goes at the top of the view or inside a `when` or `for`.
- **A `ZStack` places a child on both axes.** `alignment` (`center`, `top_end`, `bottom_start`, …) had no horizontal effect when every child was narrower than the stack, which packed its one column at the start: the column is now the whole stack.
- **A `Clip` lays out its children at their own size at every width,** not only at 0: they are stretched to it only if they ask (`align_self: stretch`). A label sliding open in a clip is no longer measured at the width it has reached.
- **`long_press` fires while the press is held,** after about half a second, and not only on release, so a held press in `byard shot` or `byard test` fires it. A `long_press` on a wrapper fires over a child that takes the tap.
- **`after` and `every` follow the app clock in `byard shot` and `byard test`,** so a timeout can be tested with a `wait`.
- **A press on a child that taps, inside a `ScrollView`, scrolls it** once it travels past the tap slop, and the tap is cancelled; a child with its own `drag` or `change` keeps the gesture.
- **A `ScrollView` culls a child by where it is drawn,** its own `translate`, `scale` and `rotate` included, not by its layout rect.
- **`dismiss =>` on an anchored panel runs in the scope of the view it is written in.** An action that wrote a `var` or a binding of its view (a docked search view's `expanded`) did nothing.
- **A press lands where the element is drawn.** An element's own `translate` carried its children's targets with it but not its own, so a box moved 100 to the right was still pressed where it was laid out. Its own `scale` and `rotate` still leave its target alone, so a hover that scales it does not move its own edge. Found by Byard Material's slider handle.
- **A `ZStack` child that stretches and has a `height` or a `width` of its own** (`align_self: stretch`, `grow`) now sits where `alignment` puts it along that axis, not at the start: a 1 high rule across a `bottom_start` stack is at the bottom.
- **`a11y_label` on an `Overlay` reads the view it is written in.** `a11y_label: headline` named the dialog `headline`, the word, when `headline` was a parameter.
- **An explicit `height` on the header of a `collapse_header` `ScrollView`** is kept: the header no longer shrinks when the content below is taller than the view.
- **`byard test` and `shot --key` know `PageUp`, `PageDown` and `Insert`** (`Home` and `End` were there), and a key they do not know is an error that lists the ones they do.
- **A slot inside `when`, `else` and `for`.** `content` placed in a branch of a `when`, or in a `for` body, was "unknown view `content`"; it is spliced there as anywhere else, to any depth of nesting, and a slot placed in each row of a `for` is a set of elements of its own in every row. RFC-0062.
- **A `let` in a `for` or `when` body** is defined where it is written. It was dropped, so a length it fed was "expected a length" (or, on `width`, silently the default size).
- **A `pointer_down`, `key_down` or `change` written on a built-in `Slider` never ran**, and neither did its `tap`, `hover` or any other event. They run now, before the slider's own handling; `Toggle`, `Checkbox` and `RadioButton` had the same gap and the same fix. A `pointer_down(e)` on any element inside a `ScrollView` reads `e.x` and `e.y` from the element as drawn.

- **`typo:` chosen with `?:` keeps its font family and weight.** `typo: big ? t.titleLarge : t.labelLarge` drew in the default face at regular weight, with the right size.
- **A `Box` with a `border` and no `bg` draws its border.** It drew nothing.
- **A `ZStack` child with `grow: 1` or `align_self: stretch` fills the stack.** It came out a pixel wide.
- Saving a file no longer reloads an empty program first: a save that truncates the file before writing it is read once, after the writing has stopped.
- **Text reads the parameters of its view.** `Text("Aa") #[size: dim]` in a view with a
  `dim` parameter drew at the default size, and so did `weight`, `color`, `wrap` and `typo`
  when they named a parameter, a `let` or a `var` of the view. They now use the value of
  each call, and follow it when it changes. A `Float` works as a `size`, and `weight: w`
  with `w` a number no longer fails `byard check`.
- **`Image` and `VectorIcon` read the parameters of their view too.** `width`, `height`,
  `opacity`, `size` and `color` written as a parameter used the default; they now use the
  value of each call.
- **`lines:` on a `Text` is an error.** It was accepted and did nothing, so a text meant to
  stop at two lines ran on. `byard check` now says the attribute is unknown.
- **A view with motion can be used twice on one screen.** Every call of a view shared the
  animation of each `with` inside it, so `Pill(round: true) Pill(round: false) Pill(round: true)`
  drew all three like the last (springs, curves, keyframes, staggers, loops, `on hover` changes and
  `morph:` alike). Each call now animates on its own, including inside an `Overlay`, and one that
  goes away starts over when it comes back.
- **A package can declare a view named like a built-in.** `View Button` in a package made
  its own `byard check` fail with `IntrinsicShadowed`, though an app would write `m.Button`.
  Now the package checks clean: a bare `Button` is still the built-in, the package's is
  `m.Button` outside and `package.Button` inside, and `use package.{Button}` says to write the
  qualified name. An app declaring such a view is still an error. The editor completes,
  hovers and jumps to the qualified name.
- **An action on a view call is an error, not silently dropped.** `Card("x") => count++`
  and `Card("x") #[tap => count++]` checked clean and did nothing on a tap. `byard check`
  now says the view takes no trailing action and names the `Fn()` parameter to pass it to.
- **`byard shot` no longer draws a program `byard check` rejects.** It runs the same check
  first, prints the errors the same way, exits non-zero and writes no PNG.
- **An unknown key in `byard.toml` is an error.** `[theme.motion]`, a misspelt `[package]` or
  `[project]` key, an unknown `[theme.color]` scheme or a stray top-level table now name the key
  and suggest the closest one, instead of being accepted or only warned about.
- **Using a package's views without its theme says what to add.** A token only the package's theme
  declares now reads "`surfaceContainerHighest` is declared by package `material`'s theme; add
  `[theme] extends = "material"`, or declare it yourself" (or, if the theme already extends
  another package, to declare it or extend that one instead).
- **`byard publish` runs `byard check` first** and publishes nothing when the package has errors.

- **A lambda sees its own item.** A `fn` called with the item inside a list
  lambda (`products.filter(p => isLow(p.qty))`) was computed once, for the
  first item, and gave every item the same answer. A lambda inside another
  (`cats.map(c => products.filter(p => p.cat == c))`) could not read the outer
  item. Both now give the right result.
- **A callback you pass to a view runs in your scope, as the guide says.** The braces
  used to be read in the view that ran them, so a parameter, `let` or `var` of the same
  name there made a write do nothing, or sent `byard check` into a stack overflow. They
  now read and write the names visible where you wrote them.
- **An argument you pass to an action is read once.** `on_x(items[0])` gave the callback
  the value of `items[0]` every time its braces read the parameter, so a write earlier in
  the braces (`xs = xs.filter(...)`) changed what `id` meant on the next line. The same held
  for a `let` action and a `fn` called with an argument. The value is now taken when the
  call runs.
- **A modal overlay is a dialog you can use.** A press on its panel, a `Text` or a
  `TextField` in it no longer runs `dismiss`; only a press outside the content
  does, and a press on a field focuses it. The page under the overlay is dimmed by
  a scrim (black at 32%, or `scrim: <colour>`), as the guide said it was. A press
  no longer reaches a `tap` on an element under the one pressed, so `tap => {}` on
  a panel is not needed and a panel's `tap` is not run by a field inside it. A
  `TextField`'s placeholder, and a value longer than the field, stop at its edge.
- **A `TextField` keeps its focus when something before it appears or goes.** A
  message that showed above a field as you typed (a `when` before it in the
  same parent, or inside a view placed before it) took the keyboard with it, so
  typing went dead after the first character. Focus, the caret, the selection
  and the undo history now follow the field itself, as its state does, whatever
  a `when` or a `for` before it adds or removes. A focused field that is
  removed lets go of its `focused:` var.
- **An element keeps what the engine holds for it when something before it
  appears or goes.** A message that showed above a `TextField` as you typed (a
  `when` before it in the same parent, or inside a view placed before it) took
  the keyboard with it, so typing went dead after the first character. Focus,
  the caret, the selection and the undo history now follow the field itself, as
  its state does, whatever a `when` or a `for` before it adds or removes. The
  same holds for a press in flight, the element under the pointer (`on hover`)
  and a `ScrollView`'s `end_reached`, which fired again when a `when` before the
  view opened. A focused field that is removed lets go of its `focused:` var.

- **A change to only a container's minimum size is laid out again.** A `Button`'s
  touch floor (and any `min_width`/`min_height`) was left out of what decides
  whether a container changed, so a frame that moved nothing else kept last
  frame's geometry.

- **A windowed `ScrollView` fills the space it is given.** With `grow: 1` and no
  `height` it built only a handful of rows and left the rest of the view blank,
  and a growing one asked its parent for the height of its whole list. It now
  shows every row that fits and takes only what is left. A `ScrollView` that
  scrolls sideways is laid out whole instead of being windowed.

- **`Text #[width: N, wrap: false]` is `N` wide.** It was as wide as its text.
  A single line that is wider than its `width` is clipped at the edge of it, so
  the cells of a table stay in their columns.
- **`byard check` looks inside what is not shown at the start.** A tab that is not the active one, a route the first path does not match, both arms of a `when` and the body of a `for` over an empty list were not checked, so an unknown view or attribute in them said `0 errors` until somebody opened them. They are now, in `byard check` and in the editor.

- **`TextField #[bind: value]` on a view parameter did nothing, and `check` said
  nothing.** A parameter is a copy of what the caller passed, so a control
  cannot write it. `bind:` and `value:` on a control now have to name a `var`: a
  parameter, a `let`, a loop variable or a literal is an error, and the one for a
  parameter shows how to pass the value down and the edits back up.

- **A `Bool` given to a `Str` parameter drew `Bool(false)`.** Arguments to a view
  are now checked against the parameter's declared type (an `Int` may go where a
  `Float` is wanted), and a value that is not text is drawn as interpolation
  writes it, `false`, never as its Rust debug form.

- **A keyword used as a name gave dozens of errors, none about the name.**
  `fn when(at: Str) -> Str => at` is now one error at `when`, and so is a keyword
  naming a view, a type, a parameter, a `var`, a `let`, an `inject` or a record
  field. Any other stray token between top-level items is also one error, not one
  per token that follows it.

- **`App::app_id` and `without_default_capabilities` no longer discard the
  controllers provided before them.** `App::new(dir).provide(room).app_id("x")`
  failed at start with `no ambient Stockroom`; the chain now means the same in
  any order.

- **`Text` takes `basis`.** `Text("x") #[grow: 1, basis: 0]` starts from nothing and
  gets an equal share, so the cells of a table line up whatever they say. Without
  it a `grow` text starts from its words, as a `Box` does.

- **The language server shows a warning as a warning.** Every diagnostic was an
  error, including the ones `byard check` prints and passes (`UncheckableInject`
  on an app's own controller). Each diagnostic also carries the compiler's name
  for it as its code now (`UnknownAttribute`).

- **"Convert `var` to `let`" no longer rewrites your code.** The action printed
  the initializer through a function that knew integers, floats and names and
  wrote `0` for everything else, so applying it to `var total = price * qty`
  produced `let total = 0`. It now changes the keyword and nothing else, so the
  initializer, the declared type and a trailing comment stay as written.

- **"Remove invalid attribute" appears, and leaves a list that parses.** It
  looked for "unknown property" in a message that says "unknown attribute", so
  it never showed; it follows the diagnostic's code now, and removes the comma
  with the attribute (`#[gap: 4, bogus: 1]` becomes `#[gap: 4]`).
  
- **A controller argument that is left out is an empty string, not "Unit".**
  `String::from_host(HostValue::Unit)` gave the text `Unit`, so a view that
  called `greet()` without its argument greeted "Unit". It is `""`, as the
  guide always said and as a number is `0`.
  
- **A focusable control no longer adds a signal every frame.** A checkbox, a
  radio button or a text field with no `focused:` made a signal of its own each
  time it was drawn, and nothing freed them, so the signal table grew with
  every frame of a window that had one. They share a single signal now, which
  nothing reads: focus is drawn from the router, not from that signal.
  
- **A screen that is popped, a list that shrinks and a frame that is drawn give
  their reactive scopes back.** Nothing retired a scope, so the table of them
  only grew. Each visit to a route lowered its screen into scopes (and, for a
  `when`, a `for` or a `NavStack` in it, pools that kept a copy of their
  branches), and popping the route threw the screen away and kept all of that:
  100 visits to a screen of nine scopes left 900 behind. A handler that calls a
  `fn` is lowered again every frame, and each call opened a scope for its
  argument that nothing closed: 1,000 frames of an idle window, 1,000 scopes.
  And a `for` that shrank from 1,000 rows to one still held 1,000 lowered
  bodies and the 1,000 records behind them. Now a popped screen's scopes, pools
  and lifecycle effects are released once its `on unmount` has run, the
  arguments a frame's handlers opened go with the next frame's handlers (kept
  while a controller call raised from them is waiting for its reply, which may
  read them), a pool that is left more than four times larger than its list
  keeps twice that many bodies, and a row that leaves lets go of its value at
  once. Those runs now end at 2 scopes live, 3 slots in the table, and 33
  scopes with 32 bodies kept. A scope's slot is reused, and an id that outlived its scope names nothing
  rather than the scope that took its place. Signals are still never freed:
  `var`s declared inside a screen leave theirs behind.
  
- **A hot reload keeps every `var` when a `let` is added, removed or moved.**
  A `let` was part of what a reload compared, so adding one derived value
  (`let doubled = count * 2`) counted as a change to the view's state and
  reset every `var` in it. A `let` or `fn` holds no state of its own, so it no
  longer counts, and neither does the order the `var`s are written in. A
  `var` that appears or disappears still resets the view, and so does one
  whose written type changes (`Int` to `Str`), which used to keep a value of
  the old type.

- **A text at size 0 takes no room instead of crashing.** `Text("x")
  #[size: 0]`, or a size bound to a `var` that holds 0 or springs through it,
  panicked inside the text shaper ("line height cannot be 0"), and because
  laying a view out measures its text, `byard check` panicked with it. Text at
  a size of 0, below 0 or not a number now measures as nothing and draws
  nothing, in the check, a shot and a window alike.

- **Delete in a `TextField` removes one character, not the whole field.** It
  wrote an empty string, which lost the user's work with one key. It removes
  the grapheme after the caret, and nothing at the end of the text.
  
- **`byard build` prints the version it is.** It always said `0.0.0`.

- **An animation ticks once per frame drawn.** With an animation in flight
  the logic thread ticked as fast as it could, computing frames the display
  never showed, and a hidden or minimised window kept spinning a core. It now
  waits for the frame it published to be drawn, so animations run at the
  display's rate, and slows to ten ticks a second while nothing is drawn.
  Aura Weather's start-up went from 1.6 s to 0.7 s of CPU in its first
  eight seconds.

- **A hot reload keeps the root view's state.** A reload that changed only how
  state is shown kept each `var`, and the root was then lowered again, which
  gave every `var` a fresh signal at its initial value: under `byard dev`,
  every edit reset the root's state one step after keeping it.

- **An element drawn over a native view gets the press first.** A native view
  was offered every pointer event under it before any element, so a view that
  claimed presses starved a button placed on top of it. Now what is on top is
  what the pointer is on: an element drawn over the view that takes presses
  there gets the event, and the view is offered it only where nothing drawn
  over it does.

- **A `TextField` or a `Slider` with `grow: 1` fills its row.** Both stayed
  200 wide whatever `grow` said, and nothing reported it, so a search field
  could not span its window. `grow` now gives them their share of the free
  space, as it does for a `Box`; without it they keep their width.

- **A reply's `ok` and `err` arms see the arguments their function was called
  with.** In `let search = (asked) => { http.get(...) ok res => { ... } }`,
  `asked` inside the arm read the argument again when the answer arrived, so
  after `search(query)` it was whatever `query` had become by then. A late
  answer to an old question could not be told from the current one. The call
  now keeps its function's parameters as they were when it was placed, each
  outstanding call its own.

- **The events written on a `TextField` run.** `input`, `change`, `submit`,
  `key_down`, `key_up`, `focus`, `blur` and the pointer events were accepted
  on a field and never ran: the field registered its own editing and nothing
  else. Now `input` and `change` run after every edit (typed text, Backspace,
  Delete, a committed composition) and see the value already written,
  `submit` runs on Enter, and the rest run as on any element. A handler can
  name what it is told: `input(text) => search(text)`. A `key_down` written
  on a field does not replace the field's own editing.

- **A `TextField` reads its `color:`, its padding and its `typo:` size.** The
  text was always white, the placeholder always the same grey and both
  always 10 from the left edge, so a field on a light theme drew white on
  white. `color:` now colours the text and the caret, and the placeholder is
  that colour fainter; `p:` or `pl:` sets where the text starts; a `typo:`
  token gives its size as it does for a `Text`. A field that writes none of
  them looks as it did.

- **`byard get` limits what a registry can send and where it can point.** A
  response over 128 MiB is refused instead of read into memory, and a path
  an index names (an archive) must be inside the registry, so an index cannot
  point `byard get` at a file elsewhere on disk or another server.

- **A theme's seed image is followed through every change in `byard dev`.**
  It is matched by its path, so one with an unusual extension (`brand.asset`)
  is seen; deleting it re-reads the manifest and shows the missing-file
  error; and when `byard.toml` points the seed at another image, that image
  is watched from the same save on, even outside the project.
- **A package's seed image is published with it.** `byard publish` left a
  theme's `seed = { image = "…" }` out of the archive and the checksum, so a
  package theme that worked from a path failed once installed. It is now a
  declared asset, and must live inside the package.
- **`byard check` works inside a library package.** In a package with
  `[package]` and no `[project]`, it failed looking for a `main.byd` the
  package never declared. It now checks the package's own files, the ones an
  app gets through `use`, with its fonts and theme named as that app sees
  them. `byard dev`, `shot` and `build` there say it is a library and point
  at `check`.

- **`byard dev` reloads a changed image.** Editing or replacing a PNG or
  JPEG while the app runs now updates every `Image` drawn from it on save;
  it used to keep showing the old picture until restart. The old picture
  stays up until the new one has loaded, and a file caught half written
  keeps it rather than going blank. The whole project directory is watched
  now, so images in `assets/` beside `src/` count, while `target/`,
  `.byard/` and `.git/` are ignored.

- **`byard dev` applies `byard.toml` edits live, theme included.** Only the
  source directory was watched, so a manifest next to it was never seen, and
  a reload never replaced the theme even when it was. Both the manifest and a
  seed image are now watched, and a changed theme takes effect on save.

- **A hot reload no longer drops the theme.** After any reload, an app that
  used `inject Theme` lost it: its theme colours resolved to nothing and it
  drew nearly black until restarted.

- **An `Image` appears as soon as it has loaded.** It used to stay blank until
  something else redrew the window, such as moving the pointer.

- **Text is not reshaped every frame after something unmounts.** The shaped
  text cache kept its longest length, so once a panel or a dropdown closed,
  every later frame looked shorter than the cache and reshaped every line on
  screen. The cache now follows the frame's own length: the frame something
  unmounts on reshapes, and the still frames after it reshape nothing.

- **Two quick taps on a button are two taps.** A second tap within the
  double-tap window became a double tap instead of a tap, whether or not
  anything listened for double taps, so clicking a `+` twice quickly counted
  once. A second tap now becomes a double tap only where a `double_tap`
  handler is under the pointer.

- **An animation belongs to an element, not to the line that wrote it.**
  Animation state was keyed by the source span of the `with` node alone, and a
  `for` body is lowered once per row but *written* once, so every row in a list
  shared one `Motion`, one set of OKLab channels and one `LoopClock`. Each
  frame, row A retargeted the shared state to its own goal (reseeding `from` and
  restarting the clock) and row B immediately retargeted it back. Neither
  advanced: the set stalled near the start and crept. Anyone with a list of
  animated components was affected, and "my springs are sluggish in a list"
  points nowhere near the cause.

  The key now carries the element instance as well. A row that leaves the list
  drops its animation and a re-grown row starts fresh, which is forced rather
  than chosen, because a pool's slots are reused, so state left behind would be
  inherited by a *different* element.

- **A telemetry sample now carries who it belongs to (RFC-0030 self-accounting
  erratum).** The dev HUD runs a second interpreter, so when it was open two
  `interp.render` samples and two `layout.taffy` samples arrived in one frame.
  The profile block merged them by name and printed `×2`, honest that a merge
  had happened, silently wrong about whose time it was, and enough to make the
  HUD look like it cost a tenth of what it did. It is the same class of defect
  as the nested double-count §I2b fixed, one level out: there a parent and a
  child were summed, here two peers were summed and billed to one of them.

  Every sample is now stamped `App` or `DevTools` at scope entry, from a
  thread-local set at the boundary, so the interpreter, the layout atlas and
  the shaper are all attributed correctly without any of them knowing that
  owners exist. `Sample` is still 24 bytes: the owner lives in padding that was
  already reserved. Consequences a developer sees: the block's scope rows are
  the app's alone and do not move when the HUD opens, the `hud.render` row is
  what the dev surfaces cost *on every thread*, the statusline's `work` and the
  interpreter tax exclude the profiler, and `--trace` tags dev-owned events so
  hiding them is a checkbox in Perfetto.

- **The render thread's half of the same problem.** A logic-thread scope cannot
  enclose the encoder, it has been dropped by the time the frame is encoded, 
  so `RenderFrame` carries a cursor marking where the dev runner's primitives
  begin, and the encoder charges their shaping, staging and pass recording to
  `encode.glyphs.dev`, `encode.buffers.dev` and `encode.passes.dev`.

- **`encode.frame`'s breakdown now adds up to something readable.** Three new
  rows: `encode.scissor` (the dirty-region scan over every pool),
  `encode.bookkeeping` (its matched pair, recording this frame's bounds for the
  next one) and `encode.finish` (`wgpu` assembling the command buffer). On a
  text-heavy frame two of the three largest terms inside `encode.frame` were in
  no sub-scope at all, so they appeared only as self-time that no row explained.


- **The dev loop is something you can see (RFC-0030).** `byard dev` spent every
  session dumping a multi-line telemetry block to stderr once a second, three
  hundred of them in five minutes, whose practical effect was to bury the parse
  errors a developer actually needed to read. It now prints a startup header, a
  log that scrolls, and one line anchored to the bottom that redraws in place:

  ```
   ● 60fps  work 3.4ms · idle 15.0ms  ▁▂▁▂▃▁▂  264 boxes  ↻0  retained 64/64
  ```

  `Mod+Shift+P` (or `--profile`) swaps it for the full per-scope breakdown,
  charted against the frame budget in fixed execution order and redrawn with the
  cursor rather than by scrolling. The budget defaults to the display's refresh
  interval, on a 120 Hz panel that threshold is 8.3 ms, and bars drawn against
  16.7 ms there would report a comfortable frame for one that visibly stutters, 
  and is printed in the header so it is never ambiguous which number a bar is
  drawn against. `[dev] frame_budget = "8ms"` pins it for CI.

- **One output grammar for all seven commands (RFC-0030 §P1–§P4).** A 5-column
  prefix, a message, and a right-aligned duration, in ~80 lines with no
  dependency. Roles rather than colours, the 16 base ANSI colours rather than
  truecolor, a terminal's palette is a preference the user set deliberately, 
  and `Palette::plain()` empty throughout, so there is no `if colour` at any
  call site. The rustc-compatible diagnostic first line is untouched.

- **`byard dev --trace out.json` (RFC-0030 §V5).** Chrome Trace Event format, so
  Perfetto, `chrome://tracing` and speedscope all read it natively and Byard
  never has to build a flame-graph viewer. The array terminator is maintained
  continuously rather than written on shutdown, so the file parses at every
  instant, including the one where you `Ctrl-C`'d, which is usually the session
  you most want to look at.

- **An in-window HUD, written in `byld` (RFC-0030 §V3–§V4).** `Mod+Shift+D`.
  Drawn by the engine from an embedded `.byd` source, in its own interpreter, as
  an ordinary z-layer with an ordinary backdrop blur and an ordinary `Canvas`
  sparkline. It is a permanent, self-executing test that the framework can
  render a non-trivial animated overlay inside its own frame budget, and it
  passes: 0.163 ms against a 16.667 ms budget, 1.0 %, well inside RFC-0030
  §V4's 5 % bar, measured against the frame delta rather than against what the
  profiler says about itself. It displays and colours its own cost (0.107 ms of
  that 0.163 ms, the rest is `encode.finish`, which has its own row), so the
  reading is checkable rather than quoted.

- **A reload flash (RFC-0030 §V6).** A 2 px inset border, green for a reactive
  reload and amber for one that waited behind the gesture gate. Never suppressed
  on a save that changed nothing visible, the only case it exists for.

- **A `Canvas` can draw a chart (RFC-0020 erratum).** `for` and `when` are
  admitted inside a shape body, so a canvas's shape *count* can come from data.
  Previously a canvas could animate every coordinate, colour and sweep from live
  values and still could not draw `n` bars for `n` data points.

- **The in-window HUD no longer leaves stale text on screen.** The encoder's
  glyph cache is index-addressed and assumes a single producer; the HUD is a
  second interpreter appending after the app, so index `i` can hold the HUD's
  line where it held the app's, with both producers truthfully reporting
  themselves unchanged. The first fix marked the HUD's primitives dirty only
  when the app's cursor had moved or the HUD had re-lowered, a condition that
  cannot be proved from where it was made, and a real session tripped the
  encoder's debug assertion two seconds in. It is now unconditional.

- **A panic can no longer be erased by the statusline.** The painter erases by
  walking the cursor up over as many lines as its last block occupied. That is
  valid only while the painter was the last thing to write to the terminal, and
  a panic breaks the assumption, then runs the drop guard that depends on it,
  erasing the crash message. A panic hook now retires the statusline first, so
  the message lands on a clean line.

- **A trace file no longer ends mid-object when the session is interrupted.**
  `Drop` does not run on `SIGINT`, so "closed on shutdown" meant "closed except
  when it matters".

- **A second interpreter drawing into a frame no longer risks stale glyphs.**
  The encoder's glyph cache is index-addressed and assumes a single producer;
  an overlay appended after the app moves its own indices whenever the app's
  counts change. `RenderFrame::mark_dirty_since` lets the frame, the only thing
  that sees both producers, resolve it.

- **The error overlay's mount and dismiss force a full redraw.** Both change the
  whole composition at once, while the encoder's scissor union is derived from
  what changed between two frames.

- **A steady-state frame budget, enforced on every PR.**
  `crates/byard-platform/tests/frame_budget.rs` drives a checked-in reference
  scene and asserts recorded ceilings: heap allocations per frame, GPU buffer
  creations (zero), atlas rebuilds (zero), the encoder taking its scissored
  path, `populate_frame` receiving real targets on a layout-affecting frame,
  and an idle frame marking nothing at all.

  The last three are the three incremental layers the audit found inert. They
  had unit tests and they had benchmarks; what none of them had was an
  assertion that fails when production stops taking the path, which is why they
  stayed inert for several phases with everything green. Each ceiling was
  demonstrated red by deliberately regressing what it guards before being
  trusted.

  **The ratchet rule** is in the file's own header: a ceiling may be lowered by
  any PR that improves things, and raised only by one whose description states
  the old value, the new value, and why the regression is acceptable.

- **Three assertions that could not fail, in the suite written to stop exactly
  that.** Phase 9's own thesis is that a path nothing asserts is a path nobody
  notices going inert; the same question, asked of the phase's own tests, found
  three of them proving less than they claimed.

  - **The retained-path eligibility tests passed with the whitelist deleted.**
    A frame RFC-0032 §R4 wrongly admits is refused by `end_retained_build` and
    rebuilt, correct, and indistinguishable in every counter from a frame the
    whitelist rejected outright, differing only in that the build walk ran
    twice. `path_counters` gains `retained_attempts` and `retained_rollbacks`;
    the eligibility tests now assert the frame was rejected *before* the atlas
    was touched, and the frame budget pins rollbacks at zero.
  - **The wrapping-text test passed with the text sizer removed.** It provoked
    its retained frame with a colour change, and Taffy re-measures only the
    leaves it recomputes, so the paragraph was never measured and the
    assertion held either way, on the hazard RFC-0032 itself called the most
    likely visible bug in the phase. The retained frame now changes the bound
    that governs the leaf's wrap width, and each of RFC-0005's three wrap modes
    (available width, fixed `width`, `wrap: false`) has its own test; restoring
    the sizer-less call collapses two of them from 84 px and 50 px to 17.
  - **The RFC-0032 example was the only example with no `byard check` guard**,
    so the scene the retained path is demonstrated on was the one a grammar
    change could break silently. It has one, plus a test that the seven
    numbered checks in its header still describe what a reader is asked to
    verify.

- **Dirty bits survive a skipped frame.** The relay is latest-wins, so a logic
  thread that outruns the display, every logic thread, has most of its
  frames dropped. That cost nothing while every primitive was emitted dirty;
  with a real dirty set it meant the frame carrying "this paragraph changed"
  could be dropped and the next one would truthfully report it clean.
  `Relay::publish` now merges an unrendered frame's dirty bits into its
  replacement. The previous mechanism, detect the version gap, force a full
  redraw, was correct but fired on nearly every frame, which handed back the
  entire benefit.
- **The incremental scissor no longer under-covers three kinds of primitive.**
  Each was unreachable while the dirty union spanned the whole frame: the
  antialiased fringe every analytic pipeline paints just outside its rect (a
  one-pixel halo of the previous frame around anything that moved), a wrapping
  `Text`'s true line count (stale glyphs below the first line), and a drop
  shadow's reach outside the box it belongs to.

- **A settled app now genuinely idles at zero frames (RFC-0010 / RFC-0025 §2).**
  `Interpreter::has_active_animations()` existed and **nothing consulted it**:
  `byard dev` set `ControlFlow::Poll` once at start-up and requested a redraw on
  every event-loop iteration forever, so a completely static scene still cost a
  full core, the active-set settling that the whole animation design is built
  around had no consumer. The event loop now asks the host each iteration
  (`PlatformHost::wants_frames`, default `true` so no other host changes
  behaviour) and spins **only while something is in motion**, dropping back to
  `Wait` the moment everything settles. The logic thread publishes the flag
  across the boundary as an `AtomicBool` and wakes the loop on the rising
  edge, plus on a hot reload or a fresh error overlay, which change the frame
  with no input behind them, so live-reload stays immediate. Visible in
  `byard dev`: the once-a-second telemetry line stops printing when the scene
  settles and returns when it moves.

- **An over-large corner radius no longer deforms the box.** The rounded-rect SDF
  is only well-defined for `radius <= min(half_width, half_height)`; past it the
  distance field folds in on itself and the silhouette is pulled *inside* its own
  rect, visible on any pill button (`radius: 20` on a 33 px-tall button, the
  everyday case: its ends curved inward and looked pinched). The radius is now
  reduced to fit at the one place it is consumed, in every pipeline's
  `sd_rounded_box` (solid, decorated, ripple, backdrop, texture, canvas rect), so
  a too-large radius renders as the pill it is asking for, the CSS rule. Proven
  on a real GPU by `an_over_large_radius_is_reduced_to_a_pill_not_a_deformed_box`.

- **`Spacer` actually flexes (RFC-0005).** The catalog specifies `Spacer` as a
  "flexible gap" with `grow: Int` (default 1) and `basis: Int`; the
  implementation ignored both and laid out a fixed 0×12 leaf, so `Row { Text …
  Spacer Text … }` left the trailing item glued to the leading one instead of
  pushing it to the far end. It is now a real flex leaf (`LayoutAtlas::add_flex_leaf`):
  `basis` is its size before growing, `grow` its share of the free space, and
  both are ordinary reactive props.

- **An unmounted `when` branch now drops its animation state (RFC-0025).** "No
  separate stop-animation API, the animation lives and dies with its element"
  now holds literally: collapsing a branch forgets the animations inside it, so a
  spinner that comes back starts its turn again instead of resuming a stale phase.
  §2's offscreen rule is unchanged and now covers only what it was written for, 
  an element that is still mounted but not painted pauses and resumes *in phase*.

- **Hit targets now follow the scroll offset (RFC-0005).** Interactive
  elements inside a `ScrollView` registered their hit rects at the laid-out
  position: after scrolling, a button reacted at the stale location and was
  inert at its on-screen one. The scroll displacement (which paints through
  the transform, deliberately excluded from hit-testing by RFC-0011)
  now travels separately through the render walk and shifts every hit rect, 
  handlers, hover/press regions, focusables, to its on-screen position,
  clipped to the scroll viewport (content scrolled out of view is no longer
  tappable). Ripple tap points and backdrop-blur sample regions map through
  the same displacement.

- **Colour `with` animations now animate the alpha byte.** A translucent
  colour transition (`backdrop_tint: 0x00FFFFFF` → `0x80FFFFFF` on hover)
  collapsed to an instant opaque colour: the OKLab interpolator dropped the
  alpha byte, and `0x00FFFFFF` is numerically identical to opaque `0xFFFFFF`.
  Hex colour literals written with more than six digits (the RFC-0005 §1
  `0xAARRGGBB` form) are now tagged at lex time, every alpha-aware colour
  consumer shares one auto-detect, and colour animations carry a fourth
  alpha channel, so translucent tints, ripple inks, and shape colours fade
  the way they read.

- **Enum keyword props can no longer be shadowed by a same-named `var`.** A
  keyword-valued prop (`snap: page`, `axis: horizontal`, `align: center`,
  `justify: …`, `direction: …`, `fit: …`, `alignment: …`, `anchor: …`) is a
  closed token set the type-checker reads as a bare identifier, but the runtime
  was resolving that identifier through the reactive environment, so a view
  declaring a `var` with the same name as the keyword silently evaluated the
  *variable* instead of the token. Most visibly, RFC-0021's `snap: page` carousel
  reflects its page through a `var page`, and `snap: page` next to `var page`
  read as the page index (`0`), disabling snapping entirely. Enum props are now
  read directly from the AST at the single resolution point, matching the
  checker: they can never be shadowed, and the read skips lowering an expression
  for a value that is always a compile-time keyword. Fixes the `scroll_snap`
  example (`cargo run -p byard-cli -- dev` in
  `crates/byard-cli/examples/scroll_snap`).
- **`DecoratedBox` inner border edge is now anti-aliased.** The rounded-rect
  SDF shader smoothed only the *outer* edge; the transition from the border to
  the (possibly transparent) interior used a hard threshold, leaving the inner
  edge jagged. Most visible on thin rings such as `RadioButton`. The inner edge
  now uses the same screen-space-derivative smoothstep as the outer edge, so
  both edges of any border are crisp at every size and DPI.

---

<!-- New versions go above this line, oldest at the bottom. -->
<!-- Example entry:
## [0.1.0] - 2026-MM-DD
### Added
- First working renderer prototype.
-->

[Unreleased]: https://github.com/Briany4717/byard/compare/v0.2.0-beta.1...HEAD
[0.2.0-beta.1]: https://github.com/Briany4717/byard/releases/tag/v0.2.0-beta.1
[0.1.0]: https://crates.io/crates/byard/0.1.0
