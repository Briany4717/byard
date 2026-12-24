//! Images in a page (RFC-0082 §4): the browser reads and decodes them, on
//! threads of its own, and hands them to the GPU.
//!
//! Decoding in the module would hold up the one thread the page has, for a
//! tenth of a second with a large photo, and a page would download decoders the
//! browser already has. A picture never enters the module's memory either,
//! which only grows.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;

use tokio::sync::oneshot;
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{ColorSpaceConversion, ImageBitmap, ImageBitmapOptions, PremultiplyAlpha, Response};

use crate::fetch::text_of;

/// A decoded image.
#[derive(Debug)]
pub struct DecodedImage {
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// The picture, which the browser holds.
    pub(crate) pixels: Pixels,
}

thread_local! {
    /// The pictures decoded and not uploaded yet. They are the browser's
    /// objects and cannot be sent to another thread, while what carries them to
    /// the encoder is `Send` on every target: so that carries a number.
    static WAITING: RefCell<HashMap<u32, ImageBitmap>> = RefCell::default();
    static NEXT: Cell<u32> = const { Cell::new(0) };
}

/// The pixels of an image on their way to a texture.
#[derive(Debug)]
pub struct Pixels(u32);

impl Pixels {
    fn hold(bitmap: ImageBitmap) -> Self {
        let number = NEXT.get();
        NEXT.set(number.wrapping_add(1));
        WAITING.with_borrow_mut(|waiting| waiting.insert(number, bitmap));
        Self(number)
    }
}

impl Drop for Pixels {
    fn drop(&mut self) {
        // Closed now: the garbage collector does not know what one weighs.
        if let Some(bitmap) = WAITING.with_borrow_mut(|waiting| waiting.remove(&self.0)) {
            bitmap.close();
        }
    }
}

/// What an `Image` draws: the picture at the URL `src`, or why it cannot be
/// drawn.
pub(crate) async fn load(src: String) -> Result<DecodedImage, String> {
    let (done, image) = oneshot::channel();
    wasm_bindgen_futures::spawn_local(async move {
        let _ = done.send(fetch(&src).await);
    });
    image
        .await
        .unwrap_or_else(|_| Err("the page is closing".to_string()))
}

async fn fetch(src: &str) -> Result<DecodedImage, String> {
    let said = |e: JsValue| text_of(&e);
    let window = web_sys::window().ok_or("no window")?;
    let response: Response = JsFuture::from(window.fetch_with_str(src))
        .await
        .and_then(JsCast::dyn_into)
        .map_err(said)?;
    if !response.ok() {
        return Err(format!("the server answered {}", response.status()));
    }
    let file: web_sys::Blob = JsFuture::from(response.blob().map_err(said)?)
        .await
        .and_then(JsCast::dyn_into)
        .map_err(said)?;
    // The pixels as they are stored, which is what a native target draws.
    let options = ImageBitmapOptions::new();
    options.set_premultiply_alpha(PremultiplyAlpha::None);
    options.set_color_space_conversion(ColorSpaceConversion::None);
    let bitmap: ImageBitmap = JsFuture::from(
        window
            .create_image_bitmap_with_blob_and_image_bitmap_options(&file, &options)
            .map_err(said)?,
    )
    .await
    .and_then(JsCast::dyn_into)
    .map_err(said)?;
    Ok(DecodedImage {
        width: bitmap.width(),
        height: bitmap.height(),
        pixels: Pixels::hold(bitmap),
    })
}

/// The sources a program's host may add (`imaging/source.rs`). A page has none.
pub mod source {
    use std::borrow::Cow;

    /// Whether a source of the host's owns `uri`: no.
    #[must_use]
    pub fn handles(_uri: &str) -> bool {
        false
    }

    pub(crate) fn custom(_key: &str) -> bool {
        false
    }

    pub(crate) fn key(src: &str, _rect: [f32; 4], _scale: f32) -> Cow<'_, str> {
        Cow::Borrowed(src)
    }
}

/// The picture `key` of a source of the host's: see [`source`].
#[allow(clippy::unused_async)] // A native target waits for its decoder.
pub(crate) async fn picture(key: String) -> (String, Result<DecodedImage, String>) {
    (key, Err("a page has no picture sources".to_string()))
}

/// Says there is none: a page waits for nothing.
pub(crate) fn load_blocking(_: &str) -> Result<DecodedImage, String> {
    Err("a page has to be asked to load it".to_string())
}

/// What a texture an image is written to has to allow. The browser draws the
/// picture into it.
pub(crate) const TEXTURE_USAGE: wgpu::TextureUsages = wgpu::TextureUsages::TEXTURE_BINDING
    .union(wgpu::TextureUsages::COPY_DST)
    .union(wgpu::TextureUsages::RENDER_ATTACHMENT);

/// Writes `pixels` to the whole of `texture`.
pub(crate) fn write(queue: &wgpu::Queue, texture: &wgpu::Texture, pixels: &Pixels) {
    WAITING.with_borrow_mut(|waiting| {
        let Some(bitmap) = waiting.remove(&pixels.0) else {
            return;
        };
        let source = wgpu::CopyExternalImageSourceInfo {
            source: wgpu::ExternalImageSource::ImageBitmap(bitmap),
            origin: wgpu::Origin2d::ZERO,
            flip_y: false,
        };
        let to = wgpu::CopyExternalImageDestInfo {
            texture,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
            color_space: wgpu::PredefinedColorSpace::Srgb,
            premultiplied_alpha: false,
        };
        queue.copy_external_image_to_texture(&source, to, texture.size());
        // WebGL2 copies when the queue is submitted, not when it is asked, and
        // a closed picture has nothing to copy.
        queue.submit([]);
        if let wgpu::ExternalImageSource::ImageBitmap(bitmap) = source.source {
            bitmap.close();
        }
    });
}

/// The bytes the engine holds in idle buffers: none, there are no buffers.
#[must_use]
pub fn pool_idle_bytes() -> usize {
    0
}

/// Nothing to free: see [`pool_idle_bytes`].
pub fn trim_pool_to_recent() {}

/// Nothing to free: see [`pool_idle_bytes`].
pub fn trim_pool() {}
