# Erratum to RFC-0072: what an app that does little keeps

- **Status:** Active erratum (amends, does not replace, RFC-0072)
- **Author(s):** Briany4717
- **Created:** 2026-12-24
- **Applies to:** RFC-0072 §3 (what a surface gives back) and §2 (what is counted),
  RFC-0001 §8 (when a pipeline is compiled), RFC-0013 P1 (the ring of samples), and
  RFC-0077 (the inspection channel).
- **Authority:** the implementation, and the tests named against each correction below.

---

RFC-0072 counts what the engine asks the GPU for, and says what a window nobody sees gives
back. Measuring the smallest app there is, a window with a word and a button, against the
same one in other toolkits showed what neither covers: memory that was never the app's
picture, or that was only waiting.

## 1. The driver is asked for small blocks

`wgpu` takes the GPU's memory in blocks and gives out pieces of them. The device was made
with the hint for games, so the first texture took a block of 128 MB and the first buffer
one of 64. None of it is in the engine's own count, which adds up what it asked for and not
what was taken for it.

**Correction.** The device takes blocks that begin at 4 MB and double with what the app draws
(`engine::device_memory`). What a small app keeps between frames, under 1 MB, fits in the
first. Its redraw target does not, so it has a block of its own that goes when the target
does (§2). `wgpu`'s own hint for little memory begins at 8 MB, where the target shared the
first block and held a second one of 16 MB open for 64 KB.

## 2. A window at rest gives its redraw target back (§3)

§3 releases the redraw target of a surface that is hidden. One that can be seen kept it for
as long as it was open, though an app spends most of its life with nothing to redraw, and
what is on the screen is the compositor's copy.

**Correction.** A surface that has drawn nothing for five seconds (`REST_GRACE`) releases its
redraw target, as a hidden one does after two. The next frame makes it again and is drawn
whole. A caret that blinks, a clock with seconds or anything that moves keeps it.

Covered by `a_surface_at_rest_gives_its_target_back_once`, `a_frame_starts_the_wait_again`
and `a_hidden_surface_waits_from_when_it_was_hidden`.

## 3. What is released is freed (§3)

`wgpu` frees a texture when the device next looks at what the GPU has finished with, and it
looks when a frame is submitted. A hidden program submits none, so its targets left the
engine's count and stayed in the GPU's memory until the window was shown.

**Correction.** The engine polls the device once after it releases a target.

## 4. A compiled app does it too (§3, §4)

The host of an app built ahead of time told the engine nothing of visibility nor of memory
pressure, so none of §3 and §4 happened there.

**Correction.** It passes on both, and the end of a grace, as the other hosts do.

## 5. A pipeline is compiled by the first frame that draws with it (RFC-0001 §8)

The dozen core pipelines were compiled at the start of every app: about 14 ms, and for each
the shader and the driver's own code, kept for as long as the app runs. Most apps draw with
four or five.

**Correction.** Core pipelines are registered at start and compiled on first use, which takes
from one to three milliseconds of that frame. A pipeline the GPU refuses is still a
`PipelineCompilation` error, returned by the frame that asked for it. The pipelines a package
registers are compiled at start, as before: their shaders are the package's, and a mistake in
one should be told when the app opens. So is the text's, which nearly every app draws with.

Covered by `a_frame_compiles_only_the_pipelines_it_draws_with` and
`a_pipeline_the_gpu_refuses_is_said_when_the_frame_ends`.

## 6. OpenGL is opened when nothing else answers

`wgpu` opened every backend it was built with and then chose one. On Linux that is Vulkan
and OpenGL, and the driver kept a context of the second that nothing drew with.

**Correction.** A program opens Vulkan, Metal and Direct3D. When none of them has a GPU that
can show its first window, it opens OpenGL too and chooses among all of them, as before.
`WGPU_BACKEND` still says which to use.

## 7. Buffers for what may never come (RFC-0013 P1, RFC-0077)

Each thread that recorded a sample had a ring of 4096 of them from the first, 112 KB, and the
channel an inspection tool speaks through took the memory of its 4096 answers, 240 KB, in
apps no tool ever looks at.

**Correction.** The ring grows with what a tick records, up to the same 4096, and allocates
nothing for a tick no busier than those before it. The channel takes memory for what is sent,
with the same limits.

Covered by `a_ring_allocates_only_for_a_tick_busier_than_any_before_it` and
`a_full_answer_queue_drops_its_oldest`.
