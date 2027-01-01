# RFC-0096: Films and cameras

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2027-01-01
- **Last updated:** 2027-01-01
- **Depends on:** RFC-0039 and RFC-0069 (native views and the textures they keep), RFC-0083
  (`Files` and what it allows).

---

## Summary

A native view, `Video`, shows a film or a camera. It comes with the desktop's services, and
plays with the library of mpv, when the system has it.

## Motivation

A shell with a gallery opens each film in another program, and one that takes photos cannot
show what the camera sees.

## Guide-level explanation

```byld
Video #[src: path, playing: going, ended => going = false] as film
```

The chapter on [the desktop](../guide/src/desktop.md#video) says the rest.

## Reference-level explanation

### 1. The player

`libmpv` is opened by name the first time there is something to play, and nothing of it is
linked. Its interface has had one version since 2022 and is a dozen functions, all of them in
`video/mpv.rs`. It is made with options of ours and reads none of a person's: no scripts, no
keys, no playlists that open other files, and 28 MB of a film ahead and behind where its own
window keeps 200.

A player is there while an element has a `src`. Making and ending one wait for threads, so
that is done apart from the pool.

### 2. A frame

mpv says when there is another frame. A task asks it to draw it into memory, as large as the
element shows it and no larger than it was filmed, and the view uploads it. The card scales
what is left.

- **One at a time.** With the last frame not taken, which is how a view out of sight looks
  from here, the next ones go by with no drawing. When the view is back it asks for the one
  that is on.
- **A box that changes size** keeps the picture it has until the next frame, or 80 ms after
  the last change for one that does not move.

### 3. What it may play

`[desktop.files] read` names the files and the cameras. An address is `http` or `https`, and
no other scheme of mpv's, some of which run programs.

## Drawbacks

A frame is decoded by the card, read back from it, and uploaded again. For a film in a panel
that is little. For one on a whole 4K screen it is not.

## Rationale and alternatives

- **Frames that stay in the card.** mpv draws with OpenGL into a buffer that Vulkan takes as
  `external-textures` does for the web view. It is the better way for a large picture, and
  the next step: only what makes a frame changes. It needs trying on the cards it is for.
- **Decoders in Rust.** There are none for most of what people have.
- **GStreamer.** It can do as much, with more to set up: which of its plugins are there
  changes from one system to another, where mpv comes whole.
- **A camera of our own, from V4L2.** Less memory for a camera alone, and a second way to
  show one. The formats cameras speak still need a decoder.

## Unresolved questions

- Subtitles and the choice of a track.
- Cameras behind the portal, for a program in a sandbox.
