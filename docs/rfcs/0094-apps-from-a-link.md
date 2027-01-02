# RFC-0094: Apps from a link

- **Status:** Draft. It moves to Accepted when three things are measured and their numbers
  are written here:
  1. **A real GPU (§11).** The table of "What was measured" on an RTX 4060 Ti. The numbers
     in it now are of a software renderer.
  2. **The window on Wayland (§4).** Buffers painted by one process and shown by another.
     What ran was X11.
  3. **The other two systems (§4, §7).** The same handover and the same lock on Windows and
     on macOS.
- **Author(s):** Briany4717
- **Created:** 2026-12-30
- **Last updated:** 2026-12-30
- **Amends:** RFC-0009 (who places an icon in the atlas), RFC-0034 (which faces an app may
  name), RFC-0069 (a chain of buffers that Byard gives and not only takes), RFC-0072 (a tab
  nobody sees), RFC-0082 (what a web build writes). All in §13.
- **Depends on:** RFC-0008 and RFC-0056 (packages), RFC-0029 (capabilities), RFC-0068
  (surfaces), RFC-0074 (image limits), RFC-0076 (runtime directory and sealed snapshots),
  RFC-0080 (the controller contract). It shares its permissions and its list of files with
  RFC-0093 (*Headless apps*).

> **Placement:** `docs/rfcs/0094-apps-from-a-link.md`

---

## Summary

A Byard app can be opened from an address, with nothing to install:

```sh
byard open https://apps.example/stockroom
```

It opens in a tab beside the others. All of them are painted by one renderer on one surface,
and each runs in a process of its own that has no GPU, no files and no network. When an app
fails, its tab closes and the rest go on painting. When the renderer fails, another takes
its place on the same window and the apps, which never stopped, send it what they were
showing.

One renderer is what saves the memory. Ten of the repository's examples take 645 MB as ten
programs and 154 MB this way, and look the same. Keeping each app in a process of its own
costs 14 MB of that, 1.4 MB an app, so the design does not trade safety for memory.

Only Byld is downloaded. The Rust half of an app stays where its author runs it.

## Motivation

Trying a Byard app today means building it, or trusting an executable from somebody you do
not know. A web page has neither problem, and that is most of why people write web pages
that would be better as programs. RFC-0082 lets a Byld program be one of those pages, on a
canvas, inside a browser, with what a browser costs.

Byard is in a good place to do it natively:

- **Byld can only act through what it injects.** It has no pointers, no `eval` and no way to
  call the system. A program in it can be read, checked and run without trusting whoever
  wrote it, which is not true of an executable.
- **A frame is already a value.** Everything an app draws ends in a `RenderFrame`, which one
  thread fills and another reads. Nothing in it is a GPU object.
- **The memory is in the renderer.** An app is its views and its state. What makes a small
  program weigh 100 MB is the driver, the device, the pipelines and the atlases, and ten
  apps need one of each.

RFC-0076 already shares a renderer among windows with `HostSession`, and says what is
missing: its applets share an interpreter, a project and their privileges, "a crash can
bring down the whole suite", and independently trusted applications belong in separate
processes. This RFC keeps what is shared there, the renderer, and separates the rest.

## Guide-level explanation

### Opening one

```sh
byard open https://apps.example/stockroom
```

A window opens with a tab. Another `byard open` adds a tab to it, and so does an address
typed in its bar or a link with the `byard:` scheme pressed in a web page. The tab's name is
the app's, and beside it is always the host it came from, which the app cannot change.

The second time, the app is on your disk already. It is asked for again, only what changed
is downloaded, and with no network it opens as it was.

### What an app may do

| | |
|---|---|
| Draw in its tab, read what you type in it, know the time and the colour scheme | Always |
| Keep its own data, up to 10 MB | Always |
| Talk to the site it came from, and to the ones it names | Always |
| Open a web page | When you press something |
| Post notifications | Asks, and remembers the answer |
| Your files, clipboard, programs, home network, camera and other apps | Never |

There is no list to accept when it opens. The question is a strip that Byard draws above the
app, where the app cannot draw:

```text
Stockroom, from apps.example, wants to show notifications.         [ Allow ]  [ No ]
```

### When something fails

**An app.** Its tab says so and offers to open it again. What it had not stored is lost, as
with any program that crashes. The others do not notice.

**The renderer.** The window keeps the last picture for as long as it takes to start another
one, 231 ms where it was measured, and goes on from there. What was typed, selected and
scrolled is still there, because it was never in the renderer.

**An app whose picture brings the renderer down** is closed the second time it does, and its
tab says why. The others are back at once.

### Publishing one

```sh
byard build --web --link
```

With `--link`, RFC-0082's directory gains one file, `byard.app.json`, and the sources of the
views. Without it nothing changes, since that directory has never had your sources in it.
Put it on any static host and the address works in both places: a web browser opens the page
on its canvas, and `byard open` opens the app natively. So an app can be shared with people
who have never heard of Byard, and there is one thing to publish.

An app whose controllers are in Rust, `inject Stock as stock`, cannot be opened from a link,
and `byard build --web` already says so with the line. Its data has to come by `Http`. On a
machine of your own, *Headless apps* is the answer: there the Rust runs on the other side.

### What this is not

It does not open web pages. There is no HTML, no CSS and no JavaScript in it, and none is
planned: a program that shows the web embeds an engine (RFC-0069, RFC-0075).

## Reference-level explanation

### 1. What exists today, and what is new

Checked in the source at `11af38d5`.

| Part | Today | Here |
|---|---|---|
| One renderer for several views | `HostSession`: one process, one interpreter, one project, a window each | One renderer, a process for each app, one window |
| What a view draws | `RenderFrame`, handed from the logic thread to the render thread by the relay | The same frame, written as bytes and read in another process (§3) |
| Where an icon goes in the atlas | The app chooses the cell (`VectorJit`) and sends the texels in the frame | The renderer chooses |
| Fonts | The app measures with a face and the renderer paints with the same one, both from the `FontTable` of the frame | The same rule, with the bytes in shared memory (§3.5) |
| A lost device | On the web the program starts again from its beginning. On the desktop the engine reports it | The renderer is replaced and the apps go on |
| A window | Belongs to the process that paints it | Belongs to one that does not (§4) |
| Buffers shared between processes | `ExternalSource`, for taking another program's pictures | The other direction too |
| Capabilities | `Http`, `Store`, `System` and the rest, in the app's process | Asked of the supervisor, by the same contract (§8) |

### 2. The processes

```text
                       ┌────────────┐
        window, input  │ supervisor │  starts, joins, ends and answers for all
                       └─────┬──────┘
         ┌──────────┬────────┼─────────┬──────────┐
     ┌───┴───┐  ┌───┴───┐ ┌──┴──┐  ┌───┴────┐ ┌───┴────┐
     │ fetch │  │ shell │ │ app │  │  app   │ │  app   │
     └───────┘  └───┬───┘ └──┬──┘  └───┬────┘ └───┬────┘
                    └────────┴────┬────┴──────────┘   scenes
                            ┌─────┴────┐
                            │ renderer │  the GPU
                            └──────────┘
```

| Process | Has | Does not have |
|---|---|---|
| **Supervisor**, one | The window, the input, the list of tabs, the permissions, the cache and `Store` on disk | A GPU, a parser of anything that was downloaded |
| **Renderer**, one | The GPU | The network, the person's files, input |
| **App**, one a tab | Its program, its fonts, its state, two sockets | Anything else |
| **Shell**, one | What an app has, and a socket to ask the supervisor for a tab or an address | What an app does not have |
| **Fetch**, one | The network | The person's files, the GPU, the other processes |

The supervisor is small because everything that can go wrong was taken out of it. It reads
no HTTP, no JSON that a server wrote, no font and no picture. A message to it is a tag, a
few numbers, at most a name of 64 bytes, and then bytes that it passes on or keeps without
looking at them. The one thing it reads whole is an app's accessibility tree (§4).

The tabs, the address bar and the questions are a Byard app too, the shell. It is written in
Byld and runs like the others, with one more thing it can ask for. If it fails it is
replaced, and since the list of tabs is the supervisor's, it draws the same one.

**One process for each tab,** also for two tabs of one site. An app from one origin is never
in a process with another's (Q1).

**Joining them.** The supervisor makes a pair of sockets for each app and renderer, and
gives an end to each. Scenes go straight from one to the other, so the supervisor is not on
the path of a frame. When there is another renderer, it makes other pairs.

### 3. The scene

#### 3.1 Where the cut is

At the `RenderFrame`. The app has the interpreter, layout, text measurement, hit testing and
the accessibility tree. The renderer has the encoder and nothing of Byld. It is the cut that
the relay makes between two threads today, and the only one where neither side has to ask
the other anything to finish its work.

#### 3.2 What crosses

One list, in paint order. A `RenderFrame` keeps a pool for each kind of primitive with a
depth beside each entry, and an app that could write those could write a depth, a clip or a
range that points somewhere else. So they do not cross. A scene is

```text
ground, clips, then until the end:
    clip n | group opacity | end of group | layer
    solid … | decorated … | light … | text … | icon … | shape … | ripple …
    | blur … | fill … | picture …
```

and the renderer builds a frame of its own from it with `push_instance`, `push_decorated`,
`push_text_wrapped` and the others, inside a clip that is the tab's rectangle. Depths, clip
indexes and group ranges are therefore always the renderer's. An app has no way to name a
place outside its tab, and what it draws there is cut by the clip it is in.

Ten examples of the repository were drawn both ways. Between 99.75 and 99.99% of their
pixels are equal, and no channel of the rest is more than 1 of 255 away.

#### 3.3 What it costs

| Ten examples, scrolled and pressed | |
|---|---:|
| A scene | 20 to 26 KB |
| Writing it, in the app | 6 to 8 µs |
| Reading and checking it, in the renderer | 13 µs |
| Drawing the frame it is made from: evaluate, lay out, emit | 321 to 478 µs |

A whole scene for each frame at 60 a second is 1.5 MB a second, so version 1 sends whole
scenes and no differences. A frame whose bytes are those of the last one is not sent. A
scene of thousands of rows will want differences, and a list can say which entries of the
last one stay (Future possibilities).

#### 3.4 What the reader refuses

The reader is the wall between somebody else's program and the driver, so what it accepts is
written down:

| | |
|---|---|
| Bytes in a scene | 32 MiB |
| Primitives | 48,000. The depth buffer tells 65,536 apart, and the shell needs some |
| A number | Finite, and within ten million either way |
| A count | No more than could fit in the bytes that are left, so it cannot ask for memory by itself |
| A clip, an icon, a picture, a corner of a triangle | One that the same scene, or an earlier one of the same app, has given |
| Shapes in a group | 16 |
| Groups and layers | 256, and 8 one inside another |
| Blurs, which each take a pass of their own | 32 |
| Corners of all its triangles | 1,000,000 |
| Text | UTF-8, and a size of at most 2,048 |
| A kind of gradient, light, shape, blur, alignment | One that exists |
| After the end | Nothing |

A scene that breaks one is refused whole, and its app is closed. The rows with a number are
also checked where the app writes the scene, so an honest app that draws too much hears of
it from its own error and not from a closed tab. The limits on groups, blurs and corners are
not in the prototype, and their numbers are to be set from what a frame costs on a card.
`fuzz/` gains a target that reads bytes into a frame and encodes it.

The bytes are copied out of the socket before they are read. Memory that the app could still
write to would let it change a number after it was checked.

#### 3.5 Faces, icons and pictures

They are sent once, by their hash, and named in scenes by a number that means something only
between that app and the renderer.

- **Faces** arrive from the supervisor and not from the app, as sealed memory that the app
  and the renderer both map. What measures and what paints are then the same bytes, which is
  RFC-0034's rule, and ten apps with the same face have one copy. An app has the faces of
  its own `[assets.fonts]` and the system's default with its fallbacks. A family installed
  on the computer and named in a style is not found: which fonts somebody has is a way to
  tell who they are. A face is the one file from a stranger that the renderer opens, because
  glyphs are drawn there. Its readers are in Rust, and they join the fuzz target of §3.4.
- **Icons.** The app makes the distance field, 32 by 32, and the renderer finds a cell for
  it. Two apps with the same icon share the cell and neither is told so. Today the app
  chooses the cell, and two apps would choose the same one.
- **Pictures** are decoded in the app's process, where a fault in a decoder reaches nothing,
  and cross as pixels in sealed memory. The limits of RFC-0074 apply to the size the app
  says before anything is allocated.

Each app has at most 64 MB of pictures and 2,048 icons in the GPU, by the counters of
RFC-0072. Past that, its oldest go first, and never another app's.

#### 3.6 What is not in a scene

Native views, package shaders (RFC-0039) and platform views (RFC-0069). The first two are
code that runs in the renderer or on the card, and a shader that does not end can hold the
whole card, which no process boundary helps with. `byard build --web` refuses them already,
so an app that can be published has none.

### 4. The window

The window belongs to the supervisor. If it were the renderer's it would close with it, and
the person would see every tab vanish for the fault of one.

How a process paints in a window that is not its own differs in each system:

| System | How | State |
|---|---|---|
| Linux, X11 | The renderer opens its own connection and makes its surface from the window's number. The server keeps the last picture while nobody paints | Ran, and is what §6 and §11 measure |
| Linux, Wayland | A `wl_surface` belongs to one connection, so the number means nothing to another process. The renderer paints into a chain of three dma-bufs, and the supervisor attaches each one when its fence has passed | To be tried. The pieces are RFC-0069's, in the other direction |
| Windows | A composition surface handle, made by the supervisor and duplicated into the renderer, which makes its swap chain on it. `wgpu` 29 takes one (`SurfaceTargetUnsafe::SurfaceHandle`) | To be tried |
| macOS | `IOSurface`s, passed as mach ports, set as the contents of a layer | To be tried |

The three that hand over buffers are one design: a chain that the renderer writes and the
supervisor shows, with RFC-0069's fences, and the last buffer stays on screen while there is
no renderer. X11 is the exception, as it is there.

**Input** arrives where the window is. The supervisor sends each event to the tab that
shows, in that tab's coordinates, and those above it to the shell. An app is never told of
one that was not for it. The keys that change tabs, close them and reach the address bar are
the supervisor's and do not reach the app.

**Accessibility** (RFC-0042) works as input does, the other way. The app sends its tree when
it changes and a screen reader is there, as a list with limits of its own: 20,000 nodes, a
parent that came before, text in UTF-8. The supervisor puts it under a node with the app's
name and its host.

### 5. Whose turn it is

An app may have one scene on its way. The renderer answers a scene when it has taken it, and
the app may then send another, made from its state at that moment. So:

- an app that draws faster than the screen draws less, and nothing piles up;
- one that is slow, or stopped, keeps its last picture, and the frame of the others does not
  wait for it. The renderer paints with what it has;
- a tab nobody sees is told so. It sends nothing and does not animate (RFC-0072), its timers
  go on at most once a second, and the renderer forgets its scene. Its icons and faces stay
  until the budget needs the room.

### 6. When something ends

**An app** that ends, that sends something the reader refuses or that uses more memory than
it may (§7) is closed. Its tab stays with a message and a button. In the measurement the tab
was gone 24 ms after its process was killed, and the renderer was the same.

**The renderer.** The supervisor starts another, joins it with each app, and tells the tab
that shows to draw. An app that finds its scene socket closed keeps running and waits for
the other. With three apps open, the app was on screen again 231 ms after the renderer was
killed, in the same processes, and every pixel was the one of before, with the row that had
been pressed among them.

An app by itself takes about as long to open on that machine, since it is the same work: a
device, the pipelines and the atlases. Keeping a renderer started and waiting would save
most of it, and would cost another renderer's memory for something that should be rare (Q6).

**Whose fault it was.** The renderer says which tab it is about to paint and, when the card
has finished, that it did. If it ends in between, that tab is blamed.

- The second time in a row with the same tab, the tab is closed, and the renderer starts
  without it.
- The count goes back to nothing when a frame *with that app in it* has been painted. A new
  renderer paints the shell several times before the first scene arrives, and those frames
  prove nothing. The first version of the prototype counted any frame, and one bad scene
  went round again and again, a new renderer each time, with its tab never closed.
- Three renderers in a minute with nobody to blame twice is the driver, or the card. The
  next one is started on the software renderer if the system has one, and the shell says so.
  If that one ends too, the window closes with a message and its list of tabs is kept for
  the next time.

**One that does not end.** A renderer that said it was painting and has said nothing for two
seconds is ended by the supervisor, and the rules above apply. That covers a scene that
keeps every limit of §3.4 and still takes too long to paint. The shell is held to the same
two seconds. An app that does not answer for five seconds, while it shows, gets a strip that
offers to close it.

**A lost device** (a driver that was updated, a laptop that changed card) ends the renderer
on purpose. The way back from a device that is gone and from a process that is gone is then
the same one, and it is tried every time.

**The supervisor.** If it goes, everything goes: the others end when their socket closes.
That is why it does so little.

### 7. The walls

A process keeps an app's *memory* apart. That matters by itself: since Spectre, a program
can read what shares its address space without a single fault in the language it is written
in, and Chrome's answer, after trying the others, was a process for each site. To keep an
app from the *system*, the process has to give up what it could ask of it.

**Linux.** An app starts with empty namespaces for users, network, mounts and processes. Its
program and its faces arrive as descriptors. *Then*, before it reads the first of their
bytes, it gives up every system call but these, and any other ends it:

```text
recvmsg sendmsg recvfrom sendto read write writev ppoll close fcntl
clock_gettime clock_nanosleep
mmap munmap mremap madvise brk futex getrandom
sigaltstack rt_sigprocmask rt_sigreturn exit exit_group
```

That is twenty-four, and none of them opens a file, a socket, a process or a thread. An app
has one thread, and its pictures are decoded there. `mmap` is refused when it asks for
memory that can be run, which Byard's interpreter never does.

The list was tried, by itself. The prototype has no namespaces and takes any `mmap`, and it
locks after the project is read, since it reads it from the disk. The ten examples scroll
and take presses with that list, and past the first frame they use eleven calls of it.

| | Linux | Windows | macOS |
|---|---|---|---|
| App, shell | Namespaces and the list above | A low-privilege AppContainer with no capabilities, no `win32k`, a job that cannot start processes | A sandbox profile that denies by default |
| Fetch | Network, and nothing of the disk | An AppContainer with the internet client capability | The same, with outgoing connections |
| Renderer | The device files of the card, the driver's libraries, no network, no home directory | An AppContainer with the display's access | The same, with the GPU's services |

The renderer's wall is the thinnest, since a driver asks for a great deal and differs in
each vendor. That is the reason for §3.4: what reaches it was read and rebuilt by code that
is Byard's.

**Memory.** An app has at most 512 MB, by a cgroup or `RLIMIT_AS`, a job or a footprint
limit. Past it, it ends and only it.

**No wall, no app.** If the system refuses one of these (a kernel with user namespaces
switched off, say), `byard open https://…` says which and stops. It does not go on without.

### 8. What an app can reach

Everything an app does outside its views is an `inject`, so the list is closed and short.
The rows and the questions are those of *Headless apps* §10, where the reasons are, with the
origin of the address in the place of the machine: the scheme, the host and the port that
the person opened. The answers are kept by origin and app id.

| Capability | In an app from a link |
|---|---|
| `Json`, `Theme`, `every`, `after`, `now()` | In the app's process |
| `Store` | Its own, by origin and app id, up to 10 MB. `byard grants` shows it and clears it |
| `Http` | Its origin, and the hosts in the `[http]` it was published with, at most 16. HTTPS only |
| `System.openUrl` | With a press, or a question |
| `System.notify` | With an answer that is kept |
| `System.badge`, `progress` | On its tab |
| `System.openFile`, `saveFile`, `pickFolder`, `reveal` | `unsupported` in this version |
| Desktop services (RFC-0083), `Window`, `Panel`, controllers in Rust | Refused when the app opens, with the line |

The app's process asks and never does. A call crosses as RFC-0080 §14 has it, and the
supervisor goes by its tag: it answers a `System` one, keeps the bytes of a `Store` one, and
hands an `Http` one to fetch with the origin it is for. Fetch reads the request and compares
its host with the list. A `System` method that is added some day answers `denied` here until
this table has a row for it.

**`Http`** carries nothing of the person's. There are no cookies and no saved credentials,
for any site, so a request to another host says no more than one from any computer, and
there is nothing for a rule like CORS to protect. What is left to protect is what only this
computer can reach. So fetch resolves the name, refuses an address that is not public, and
connects to the address it checked and not to the name, at each redirect too. An app that is
allowed to talk to a name today cannot make it mean your router tomorrow. A server that lets
in whoever comes from an office's public address would still take such a request for yours.
Byard cannot know of one, so `byard grants` shows the hosts of each app.

**Who is speaking.** An app can draw anything in its tab, a bank's page included. What it
cannot do is draw outside it, so the origin beside the tab's name is the thing to trust. The
shell writes it from the address the supervisor has, in ASCII when the name mixes alphabets,
and cuts the app's part when there is no room.

### 9. What an address gives

`https://apps.example/stockroom` is asked for `byard.app.json` under it:

```json
{"format": 1, "byard": "0.3.0",
 "app": {"id": "dev.byard.stockroom", "name": "Stockroom"},
 "files": [["byard.toml", 212, "b1946ac9…"], ["src/main.byd", 11866, "3b5d5c37…"]]}
```

(the hashes are cut here). The list is the *interface* of *Headless apps* §5: the views, the
faces, the pictures and the icons the program names, and a `byard.toml` without what is only
the author's. Its `[http]` stays in, which there it does not. A path is refused by the same
rules, and the same limits apply, 4,096 files and 64 MiB.

- The app's process reads the list and asks for the files the cache lacks. Fetch downloads
  them over HTTPS. The supervisor hashes what arrives and keeps what matches, which is all
  it does with a byte that a server wrote.
- The cache is kept by origin. If it were shared, how fast a file arrives would tell one
  site that you have opened another's app.
- `[http]` comes from the same list, so an app whose process was taken over could claim
  other hosts. It gains nothing: whoever published it could have written them.
- The program is resolved and checked there, by `byard check`'s own code. One with an error
  is not run, and its tab says the first one.
- It is source, and not RFC-0082's checked program, because that format belongs to one
  version of Byard. What an old source means is what editions promise. An app written for a
  newer Byard says which one it needs.
- TLS says who sent it. There is no signature: it would say again what the address says
  (Q7).
- `http:` is taken only for `localhost`, to try an app before publishing it, and only when
  the person typed it. That port is then the one private address its app can reach.
- `byard:` is a scheme that `byard` registers for itself (RFC-0073 §6), so that a page can
  offer a button. `byard://apps.example/stockroom` is the `https:` address with the same
  words. An address that came from outside opens a tab only after a press on its question.

**A new version** is looked for when a tab opens, and while one is open, never. The tab that
is open goes on with what it has.

### 10. A tab nobody sees

RFC-0072 releases what a hidden window can draw again. A hidden tab has no window and, after
§5, no scene, so what is left is its process: 3 to 4 MB each in the measurement, most of it
the interpreter, the layout and a face.

Under `moderate` pressure, each hidden app hears `on memory_pressure` and trims. Under
`critical`, the supervisor closes hidden apps, the one unseen for longest first, until the
pressure ends. The tab stays, says it was put away, and opens the app again when it is
pressed. What was not in `Store` is lost, which is why it is the last thing done and never
happens to a tab that has something typed in a field.

### 11. What was measured

On Ubuntu 24.04 on a virtual machine with an Intel Xeon at 2.30 GHz and no graphics card.
Vulkan was Mesa 25.2.8's llvmpipe, which draws on the processor, and the display was Xvfb.

A prototype of 2,500 lines on the public API of Byard, with the supervisor, the renderer and
the apps of §2, the scenes of §3, the X11 row of §4, the rules of §6 and the list of §7. It
has no fetch, its tab strip is drawn by the renderer, and it reads projects from the disk.
The apps are ten examples of `crates/byard-cli/examples`, unchanged, at 900 by 640 (`todo`,
`navigation`, `modal_dialog`, `forms`, `controls`, `scrolling`, `data`, `text`, `components`
and `layout`), each in a release build with `lto = "fat"`. Every app was on screen at least
once before it was measured, and then one showed.

Memory is the median of three runs. Opening is the median of the ten apps, and the times
after a kill are of one run each.

Three arrangements:

- **separate**, as today: a program each, with `App::run`;
- **together**: one process with one renderer, and a thread for each app. Nothing isolates
  them, so this is the least that sharing can cost;
- **split**: this RFC.

| Apps | | PSS, MB | Private, MB | Sum of RSS, MB |
|---:|---|---:|---:|---:|
| 1 | *separate* | 109 | 88 | 134 |
| 1 | *together* | 113 | 91 | 137 |
| 1 | *split* | 116 | 90 | 154 |
| 5 | *separate* | 352 | 283 | 672 |
| 5 | *together* | 122 | 100 | 147 |
| 5 | *split* | 131 | 99 | 220 |
| 10 | *separate* | 645 | 572 | 1350 |
| 10 | *together* | 140 | 118 | 166 |
| 10 | *split* | 154 | 121 | 310 |

*PSS* counts a page that several processes map once, divided among them, so its sum is what
the arrangement costs. *Private* is what closing it would give back. The sum of *RSS*, which
is what adding up a system monitor gives, counts the driver's code once for each process,
and is here to show how far off it is.

What it says:

- **Sharing the renderer is the saving**, and it grows with each app: 60 MB for each one
  more as a program, 4 MB as a tab.
- **The walls are cheap.** Between *together* and *split* there are 14 MB at ten apps.
- **For one app there is nothing to gain.** *split* is 7 MB more than a program by itself.

With fifty apps, the same ten five times over, *together* took 233 MB and *split* 284. So a
tab goes on costing 3 to 4 MB, and the renderer hardly grows.

| | |
|---|---:|
| From asking for an app to seeing it, in a tab | 30 ms |
| The same, alone in a process with its window and device | 220 ms |
| From killing an app to the frame without its tab | 24 ms |
| From killing the renderer to the app on screen again | 231 ms |
| From a scene that kills its renderer to the other tabs back, two renderers later | 263 ms |

What it does not say:

- **It is a software renderer.** Mesa's llvmpipe keeps in the process what a card keeps in
  its own memory, and has no driver of NVIDIA's size. RFC-0083 §17 measured 33 to 53 MB
  private and 162 to 224 MB of PSS for one program on an RTX 4060 Ti, most of the second
  being driver, which processes share. I expect a smaller difference there in the memory of
  the computer, and one in the card's that this table cannot show.
- **The apps are small.** One with a thousand pictures or a hundred thousand rows costs what
  it costs in any arrangement.
- *separate* has ten windows and *split* has one, which is the comparison that a person
  makes. With no window manager on that display, the windows were covered by the last one,
  as tabs are, and had let go of what RFC-0072 lets go of.

### 12. Budgets

In `ci/budgets.toml`, read by a test on the software renderer:

| Key | Ceiling | How it is read |
|---|---:|---|
| `[link] app_private_bytes.linux` | 5,000,000 | `todo` in a tab at rest, `Private_Clean` and `Private_Dirty` |
| `[link] ten_apps_over_together_percent` | 15 | PSS of ten apps *split*, over the same *together* |
| `[link] supervisor_private_bytes.linux` | 2,000,000 | With ten tabs |
| `[link] idle_wakes_per_minute` | 0 | Every thread of every process, ten tabs at rest |
| `[link] scene_read_us` | 200 | Reading and checking the largest scene of the ten examples |
| `[link] renderer_back_ms` | 1,000 | From the end of a renderer to the frame with the app |
| `[link] app_syscalls` | 24 | The list of §7, compared with the one in the code |

A ceiling that has no measurement on CI yet is set again by the PR that brings its test.

### 13. What this changes in the accepted text

**RFC-0009.** §2-C has the logic thread allocate the cell. It keeps making the field, and
the one that paints finds the cell, also in an app by itself, so that there is one way.
`VectorInstance` leaves the app with the icon's number and not with texture coordinates.

**RFC-0034.** The table of faces says where each came from, and an app from a link may name
only its own.

**RFC-0069.** §10b gains the direction in which Byard is the producer: an engine that paints
into a chain that somebody else gave it.

**RFC-0072.** §3 names a hidden tab, whose timers are held to one a second, where a hidden
window's keep their time. §4 gains the order in which hidden tabs are closed.

**RFC-0076.** Nothing changes. `HostSession` stays for the windows of one trusted suite, and
its advice to keep the rest in separate processes now has a way that does not cost a
renderer each.

**RFC-0082.** `byard build --web --link` writes `byard.app.json` and the sources beside its
bundle, and says that it published them. The page offers *Open in Byard* when the author
asks for it.

### 14. How each rule is tested

| Rule | Test |
|---|---|
| §3.2 same picture | Every example that `byard build --web` takes, drawn through a scene and by `App::shot`: no channel differs by more than 1 |
| §3.2 the tab's rectangle | A scene that draws, clips and blurs far outside its tab: the pixels outside are the shell's |
| §3.4 the reader | A row of the table each, and the fuzz target, which starts from the scenes of the examples |
| §3.5 icons | Two apps with the same icon and two with different ones in the same cell of their own |
| §3.5 faces | An app that names an installed family measures the same as one that names none |
| §4 | On X11 in CI under Xvfb. On Wayland under a headless compositor. Windows and macOS on their runners |
| §5 | An app that never stops drawing, one that sleeps ten seconds and one at rest, together: the frames of the third on time |
| §6 an app | Killed while it shows, while hidden, while its scene is half sent |
| §6 the renderer | Killed at rest, in the middle of a frame, and before its first. State and pixels compared |
| §6 blame | A scene that ends its reader, one time, two times, and in turns with a good one. A renderer that hangs |
| §7 the list | An app process that tries each family of calls that is not in it, and is ended by each. The number of calls in the code against the budget |
| §7 no wall | With user namespaces switched off, `byard open` stops and says so |
| §8 closed | A walk over the capabilities and their methods: each has a row, and one without fails the test |
| §8 `Http` | A public name that resolves to `127.0.0.1`, one that changes between two answers, a redirect to a private address, a host that is not in the list |
| §9 | Wrong hashes, a list that grows while it is read, a path that leaves the directory, a file that is missing, an older and a newer Byard |
| §10 | Virtual pressure: the order of closing, and that a tab with something typed is kept |

### 15. Order of work

Each step is useful if the next never comes:

1. **The scene in a crate of its own,** `byard-scene`, with its writer, its reader and its
   fuzz target, and the atlas of §13 given to who paints. `App::shot` through it, in a test.
2. **The renderer and an app as processes,** on X11, with projects from the disk: `byard run
   --tabs a b c`. Finished when the measurement of §11 is a test and not a prototype.
3. **What happens when something ends** (§6), and the walls on Linux (§7).
4. **Wayland** (§4). Until here nothing is downloaded.
5. **`byard open https://…`:** fetch, the cache, `byard.app.json` and all of §8. An app from
   a link never exists without its permissions.
6. **The shell** in Byld, with the address bar, the questions and `byard:`.
7. **Windows, and then macOS.**

It is for after 0.2.0. Step 1 is also what *Headless apps* would need to show a remote app
whole, and what a test needs to compare what two versions draw.

## Drawbacks

- **Nobody publishes such apps yet.** The technical part is the easier one. §9 is the answer
  this RFC has: the same directory opens in any web browser, so publishing for Byard costs
  an author one flag.
- **Five kinds of process** to start, watch and end, on three systems, where each does it in
  its own way. The table of §4 has three rows that nobody has tried.
- **Two versions of a promise.** The scene is private to one `byard`, which starts both
  ends. `byard.app.json` and what a source means are not, and will be read by versions that
  do not exist yet.
- **Security that is only as good as its upkeep.** A program that opens strangers' code has
  to answer for a hole in days. Byard is one person's project today, and until there is
  somebody to answer, `byard open https://…` says it is a preview and has to be switched on.
- **The views are published as source.** Whoever opens an app can read them, as with a web
  page. That is why `--link` has to be asked for.
- **The renderer has everybody's pictures.** A fault that takes it over from a scene sees
  the other tabs. §3.4 and the fuzz target are what stands before that, and a renderer for
  each origin would give back what this RFC saves.

## Rationale and alternatives

- **Everything in one process,** with an interpreter for each app. It was measured, and
  saves 14 MB more at ten apps. In exchange, a fault in any of them ends all, one can read
  another's memory, and a crash cannot be told to be anybody's.
- **A process for each app with its own renderer,** which is `byard open` for *Headless
  apps*. It is simpler and needs no scene. It is right for one app, and the first row of §11
  for ten.
- **An app paints a texture and somebody composes them,** as a desktop does. No scene to
  check, but every app then has a device, a driver and its atlases, which is the memory this
  is about, and a program from a stranger has the card's driver in reach.
- **Let the web do it.** RFC-0082 does, and §9 publishes for it. A tab in a web browser
  costs the browser, and its canvas has no window, no system fonts and no notifications of
  its own.
- **WebAssembly for the whole app.** The engine would be in each app again. For the Rust
  half it is the way (Future possibilities).
- **Not doing it.** Byard stays something to build and install, and showing somebody an app
  goes on taking a page or a compiler.

## Prior art

- **Chrome.** One process owns the windows, one the GPU, and each site has a renderer. Its
  Site Isolation paper is why §7 begins with memory: its authors weighed defending one
  address space, with coarser clocks and with the compiler, and did not find it enough. It
  cost them 9 to 13% more memory in the field. The `ten_apps_over_together_percent` budget
  is the same question asked of this design.
- **Chrome's GPU process** is started again when it ends, and falls back to a simpler one
  after about three crashes in a short time. An old crash is forgiven after a while without
  one.
- **Firefox** sends display lists from its content processes to WebRender in a GPU process,
  the cut of §3.1. Its counter of failed starts was never set back, so a long session with a
  few crashes far apart ended in the software renderer. It was fixed in Firefox 124, and is
  the mistake §6 describes from the other side: what sets a counter back is part of the
  design.
- **Wayland** itself. Clients hand over finished pictures and cannot name each other's. The
  room of §3.2 is the same idea one level down, before the picture is made.
- **Fuchsia's Scenic** composes scenes from several processes. It was a shared graph that
  clients changed with commands, and was replaced with Flatland, which is smaller and flat.
  A whole list for each frame is as flat as it gets.
- **Java applets and Flash** are why §7 has no way to go on without a wall, and why no
  native code is ever downloaded.

## Resolved questions

### Q1, a process for each app, each origin or each tab

**Question.** What shares an address space.

**Options.** (a) One for each origin, as browsers do. (b) One for each tab. (c) A few,
shared.

**Resolution: (b).** Browsers use (a) because pages of one site can touch each other's
objects through `window.open` and frames. Byld has neither, so two tabs of one origin have
nothing to share but `Store`, which is the supervisor's. (b) also makes "close the tab" and
"end the process" the same thing. At 4 MB an app there is nothing to save with (c).

### Q2, where the app is cut

**Options.** (a) At the controllers, as *Headless apps* does. (b) At the element tree, with
layout in the renderer. (c) At the `RenderFrame`. (d) At a texture.

**Resolution: (c).** (a) leaves the interpreter beside the GPU, and it is the part that
reads the stranger's program. (b) makes the renderer the place where text is measured and
`on measure` runs, so it would wait for each app and each for it, and one deep tree would
hold up all. (d) gives every app a driver. (c) needs no answer in the middle of a frame, and
its pieces are numbers and strings.

### Q3, scenes in shared memory or through a socket

**Options.** (a) A ring of shared memory that the renderer reads in place. (b) Shared memory
that it copies and then reads. (c) A socket.

**Resolution: (c) for scenes, sealed memory for faces and pictures.** With (a) the app can
change a number between the check and the use. (b) has a copy too, and a size to agree on. A
socket copies 25 KB in a few microseconds, and has the end of the other side built in. Faces
and pictures are large, are written once, and a sealed one cannot change.

### Q4, who owns the window

**Options.** (a) The renderer, and another window when it fails. (b) The supervisor.

**Resolution: (b).** (a) is less work on Wayland and is what was first imagined: launch
another surface and nobody sees the difference. They would. A new window has another place
in the stack, another entry in the task bar, no focus, and on a tiling desktop everything
moves. (b) keeps one window with its last picture, and the renderer becomes something that
can be replaced at any time, also on purpose.

### Q5, whole scenes or differences

**Options.** (a) Whole. (b) What changed.

**Resolution: (a),** by the measurement of §3.3. With (b) the two sides have to agree on a
state, and a new renderer has none. The day a scene is worth cutting, a whole one is still
what a new renderer is sent.

### Q6, a renderer in reserve

**Options.** (a) Start one when it is needed. (b) Keep one waiting.

**Resolution: (a).** (b) hides about a fifth of a second, rarely, and costs a driver, a
device and the pipelines, always.

### Q7, signatures

**Options.** (a) TLS and hashes. (b) A key of the author's. (c) A registry that reviews.

**Resolution: (a).** What a person decides by is the address, and TLS proves that. (b)
proves that two versions have the same author, which matters to something installed and
kept, and an app here can do no harm that a signature would prevent. (c) is a gate, and
somebody has to stand at it.

### Q8, what happens with no sandbox

**Options.** (a) Refuse. (b) Warn and go on. (c) Go on with less.

**Resolution: (a).** Whoever runs into it cannot tell what they would be accepting. The
person's own projects do not need it: `byard run` opens those.

### Q9, whether an app may ask for more

**Question.** A photo editor needs a file, a chat needs the microphone. Is there a longer
list of questions?

**Options.** (a) None beyond §8. (b) One for each thing, as the web has.

**Resolution: (a) for this version.** Each new row is something a stranger can ask of a
person in a hurry. Files are the first that will be wanted, and *Headless apps* settles how:
choosing the file is what gives it, and the app learns its name and never its path.

### Q10, `byard open` or a program of its own

**Options.** (a) `byard open` with an address. (b) Another command. (c) A separate program.

**Resolution: (a).** With *Headless apps*, `byard open` takes a machine and a command. An
address with `https://` cannot be mistaken for one, and to the person both are the same act.
What opens is the installed `byard`, so there is nothing else to install.

### Q11, one surface for all, or one for each tab

**Options.** (a) One surface, and the renderer draws the tab that shows in it. (b) A child
surface for each tab, put together by the compositor.

**Resolution: (a).** (b) is one swap chain for each tab, and they are the largest buffers
there are. With (a), two tabs side by side, a preview of one or a transition between them
are the same draw with another rectangle.

## Future possibilities

- **The Rust half, as WebAssembly.** A controller that is a component, with RFC-0080's
  descriptor as its interface, in the app's process and behind the same wall. RFC-0015 names
  this runtime.
- **Files,** by choosing them.
- **Differences** for large scenes: the entries that stay, by position, and the ones that do
  not.
- **Native tabs in a web browser written with Byard,** beside those of its web engines.
- **Suites with walls:** `HostSession` over this, for widgets of different authors on one
  desktop.
- **Remote apps whole.** A scene crosses a network as well as a socket, for an app whose
  views should run on the other side.
