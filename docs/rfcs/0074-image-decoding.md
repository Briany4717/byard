# RFC-0074: Image decoding

- **Status:** Draft
- **Author(s):** Briany4717
- **Created:** 2026-12-13
- **Last updated:** 2026-12-13
- **Depends on:** RFC-0001 (the `TextureSampler` pipeline), RFC-0028 (the controller
  boundary and the IO pool), RFC-0039 (native views and `write_layer`), RFC-0046
  (resource budgets), RFC-0072 (memory pressure and budgets).
- **Issues:** #583.

> **Placement:** `docs/rfcs/0074-image-decoding.md`

---

## Summary

Byard decodes images in one place, on threads of its own, into buffers it reuses. An
`Image` element, a controller and a native view all go through it:

```rust
let image = byard::image::decode(body).await?; // on the decode threads, not the IO pool
Ok(HostValue::Bytes(image.pixels))             // RGBA8, shared, back in the pool when dropped
```

Decoding stops running on the IO pool, stops allocating a new buffer per image, and
stops spreading large blocks over every thread the process has.

## Motivation

Aura Weather's critical-pressure test (#583) measures how much of the memory a tour of
the app grew is given back. Taking its memory apart, after the copies across the bridge
were removed (#637), what is left of the growth comes from one place: PNG tiles decoded
for the map.

- **Decoding runs on the IO pool.** The map's controller decodes with
  `image::load_from_memory` inside its async method, and Byard's own `Image` element does
  the same (`spawn_decode` runs `decode_rgba` inside `io_handle.spawn`). A decode is
  blocking CPU work: while it runs, that worker serves no network request, and a page of
  thumbnails can hold every worker at once.
- **Every decode allocates.** The PNG reader's buffer, the decoded image, and, when the
  file is not RGBA, a converted copy: two or three blocks of the image's full size per
  image, freed a moment later.
- **The blocks land in every allocator arena.** The IO pool has a thread per core (12 on
  the machine measured), and glibc gives each thread its own arena. A 256 KiB block freed
  in a thread's arena raises glibc's trim threshold and stays resident in that arena
  until the process exits; `malloc_trim` only cuts the top of the main arena. Eight
  arenas held 700 to 950 KiB each with nothing live in them.

Together that is most of the 7.4 to 8.0 MB the tour still grows, and none of it is data
anyone keeps. It is not specific to maps: any app that shows thumbnails, avatars or a
photo grid decodes the same way.

## Guide-level explanation

### In a controller

```rust
#[byard::byard_controller]
impl Tiles {
    async fn tile(&self, z: i64, x: i64, y: i64) -> Result<HostValue, HostValue> {
        let body = self.client.get(url(z, x, y)).send().await?.bytes().await?;
        let image = byard::image::decode(body).await.map_err(failed)?;
        Ok(HostValue::Bytes(image.pixels))
    }
}
```

`decode` takes the encoded bytes (a `Bytes`, a `Vec<u8>` or a path through
`byard::image::decode_file`), runs on Byard's decode threads and resolves to a
`DecodedImage { width, height, pixels }`, with `pixels` tightly packed 8-bit sRGB RGBA.
The network part stays on the IO pool; only the decode moves.

The pixels are a `Bytes`: handing them to a view and on to `cx.write_layer` shares them
(#637), and when the last copy is dropped, after the GPU upload, the buffer goes back to
the pool for the next image of that size.

### In a view

Nothing changes for `Image`. It decodes through the same threads, so a screen of images
and a map share one pool and one budget.

## Reference-level explanation

### 1. The decode threads

A pool of its own, started with the engine: `max(1, min(2, cores / 4))` threads. Two
are enough to keep a GPU upload fed on any machine Byard targets, and a small, fixed
number bounds how many allocator arenas ever see an image-sized block. They are named
`byard-decode`, run at normal priority, and never block on IO: a file is read on the IO
pool (`decode_file` reads, then hands over) and only decoding happens here.

Work arrives on a bounded queue (64 entries). `decode` awaits a slot rather than
failing when it is full, so a burst of a thousand thumbnails is paced, not buffered.
Each request carries the waker of the future that awaits it, and dropping the future
(the view unmounted, a `latest` call replaced it, RFC-0070) removes a request that has
not started.

### 2. Decoding into a reused buffer

For each request the thread reads the header (`ImageDecoder::dimensions`,
`color_type`), checks it against the limits in §4, takes a buffer of the RGBA8 size from
the pool, and decodes into it with `ImageDecoder::read_image`. A format that is not
RGBA8 is decoded into the front of the buffer and expanded to RGBA8 in place, from the
last pixel to the first, so there is never a second image-sized block. A format whose
decoded form is larger than RGBA8 (a 16-bit PNG) takes a buffer of its own decoded size
instead and is narrowed to RGBA8 in place, from the first pixel to the last, which is
safe for the same reason in the other direction; the `Bytes` handed out is the RGBA8
prefix of that buffer. The reader's own
scratch (`png`'s row buffers, the JPEG decoder's MCU buffers) belongs to the thread and
is kept between images.

The buffer is returned to the caller as `Bytes::from_owner(Pooled(vec))`: `Pooled`'s
`Drop` gives the `Vec` back to the pool. Nothing is copied on the way out or on the way
back.

### 3. The pool

Buffers are kept by size class (powers of two from 64 KiB, and exact size above
16 MiB), at most `pool_bytes` in total, 8 MiB by default and set with the other
budgets (RFC-0046). A buffer returned to a full pool is freed. On `moderate` memory
pressure the pool drops what it holds beyond the last 60 frames' high-water mark; on
`critical` it drops everything idle (RFC-0072 §4). The pool's bytes are counted in the
accounting RFC-0072 §1 reads, under a `decode_pool` kind.

### 4. Limits

A decode is refused, with `DecodeError::TooLarge`, when the image would be wider or
taller than 16384 pixels or larger than 256 MiB decoded, the same bounds the `image`
crate's `Limits` apply and the largest texture `wgpu` guarantees. A compressed file
that claims a huge size is refused from its header, before anything is allocated.
`DecodeError` also has `Unsupported` (a format Byard was not built with) and
`Corrupt(String)`.

### 5. Byard's own images

`TextureCache::request` sends its decode here instead of to the IO pool, and
`DecodedRgba.bytes` becomes the pooled `Bytes`. After `upload_rgba` writes the texture,
the `DecodedRgba` is dropped and its buffer returns to the pool. `decode_rgba`'s
synchronous fallback (no relay) decodes on the calling thread with the same function.

### 6. Formats

PNG and JPEG, as today, behind `image`'s features. A format added later is added here
once and every caller has it.

## Cost

- Binary: no new crate. `bytes` and `image` are already linked.
- Two threads, mostly asleep, and up to 8 MiB of pooled buffers, given back under
  pressure.
- One extra hop per decode (a channel to the decode thread), small next to decoding
  an image.

## Drawbacks

- An app with a decoder of its own (a format `image` does not read, a video frame) does
  not get the pool. It can still hand its pixels over as `Bytes`.
- Two decode threads are slower than twelve for a burst of large images on a machine
  with many cores. Decoding is rarely what limits a screen of images (the network is),
  and the bound is what keeps memory down; the count is a budget, so it can be raised.

## Rationale and alternatives

- **Set glibc's thresholds (`mallopt`).** Fixing `M_TRIM_THRESHOLD` and
  `M_MMAP_THRESHOLD` returned the arenas' slack in our measurements, but makes every
  large allocation a pair of system calls, it is Linux-only, and it treats the symptom:
  the blocks would still be allocated and freed per image. Kept in reserve for what
  remains on the C side (drivers) once Byard's own churn is gone.
- **A different global allocator (mimalloc, jemalloc).** Returns memory more eagerly,
  but an app chooses its global allocator, not a framework, and C libraries keep using
  the system's. It is still worth measuring as a recommendation.
- **`spawn_blocking` on the IO runtime.** Moves the decode off the async workers, but
  tokio's blocking pool grows to 512 threads, each with its own arena, and reuses nothing.
- **Leave it to apps.** Byard's own `Image` has the same problem, and every app would
  write the same pool.

## Prior art

- Chromium decodes images on dedicated raster/decode threads with a discardable,
  budgeted cache, and never on its IO thread.
- Android's Glide and Fresco keep a `BitmapPool` of decoded buffers by size and decode
  into them (`inBitmap`), for the same reason.
- Flutter decodes on its IO runner but bounds the image cache by bytes and releases it
  under memory pressure.

## Unresolved questions

### Q1, are pooled buffers shared between `Image` and controllers

One pool is simpler and is what bounds memory; one per user would let a map not evict a
screen's images. Proposed: one pool, one budget.

### Q2, should `decode` accept a target size

Decoding a 4000x3000 photo to show it at 200x150 wastes most of the buffer. JPEG can
decode at 1/2, 1/4 and 1/8 scale for almost nothing. Proposed for a follow-up:
`decode_scaled(bytes, max_width, max_height)`.

## Future possibilities

- Decoding at a scale (Q2), and mipmaps generated on the decode thread.
- Animated images, with frames decoded into the same pool.
- Hardware decoders where the platform offers them (`ImageIO` on macOS, WIC on Windows).
