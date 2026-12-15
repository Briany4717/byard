//! Convert `WebKit`'s native premultiplied ARGB icons to cached PNGs.
use super::{Api, HostValue, Ptr, emit, web_string};
use image::ImageEncoder;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_TMP: AtomicU64 = AtomicU64::new(1);

pub(super) unsafe extern "C" fn changed(web: Ptr, _spec: Ptr, _data: Ptr) {
    emit(web, "favicon", |api| {
        icon(api, web).map(|path| HostValue::Str(path.to_string_lossy().into_owned()))
    });
}

fn icon(api: &Api, web: Ptr) -> Option<PathBuf> {
    // SAFETY: list, image and GBytes are borrowed from the live view until
    // the notification returns. Check dimensions before reading the pixels.
    unsafe {
        let list = (api.webkit_web_view_get_page_icons)(web);
        if list.is_null() || (api.webkit_image_list_get_length)(list) == 0 {
            return None;
        }
        let image = (api.webkit_image_list_get)(list, 0);
        if image.is_null() {
            return None;
        }
        let width = u32::try_from((api.webkit_image_get_width)(image)).ok()?;
        let height = u32::try_from((api.webkit_image_get_height)(image)).ok()?;
        let stride = (api.webkit_image_get_stride)(image) as usize;
        if !(1..=1024).contains(&width)
            || !(1..=1024).contains(&height)
            || stride < width as usize * 4
        {
            return None;
        }
        let gbytes = (api.webkit_image_as_bytes)(image);
        if gbytes.is_null() {
            return None;
        }
        let mut size = 0;
        let bytes = (api.g_bytes_get_data)(gbytes, &raw mut size);
        let len = stride.checked_mul(height as usize)?;
        if bytes.is_null() || size < len || len > isize::MAX as usize {
            return None;
        }
        let pixels = std::slice::from_raw_parts(bytes.cast::<u8>(), len);
        let HostValue::Str(root) = web_string((api.g_get_user_cache_dir)())? else {
            return None;
        };
        let app = std::env::current_exe().ok()?;
        let dir = PathBuf::from(root).join(app.file_name()?).join("favicons");
        let mut hash = DefaultHasher::new();
        (width, height, pixels).hash(&mut hash);
        let digest = hash.finish();
        let path = dir.join(format!("{digest:016x}.png"));
        if !path.is_file() {
            let mut rgba = Vec::new();
            for row in pixels.chunks_exact(stride) {
                for pixel in row[..width as usize * 4].chunks_exact(4) {
                    let [a, r, g, b] = u32::from_ne_bytes(pixel.try_into().ok()?).to_be_bytes();
                    let straight = |c: u8| {
                        u8::try_from(u16::from(c) * 255 / u16::from(a.max(1))).unwrap_or(255)
                    };
                    rgba.extend([straight(r), straight(g), straight(b), a]);
                }
            }
            let mut png = Vec::new();
            image::codecs::png::PngEncoder::new(&mut png)
                .write_image(&rgba, width, height, image::ExtendedColorType::Rgba8)
                .ok()?;
            std::fs::create_dir_all(&dir).ok()?;
            let seq = NEXT_TMP.fetch_add(1, Ordering::Relaxed);
            let tmp = dir.join(format!(".{digest:016x}-{}-{seq}.tmp", std::process::id()));
            let mut file = std::fs::File::create_new(&tmp).ok()?;
            if file.write_all(&png).is_err() || std::fs::rename(&tmp, &path).is_err() {
                let _ = std::fs::remove_file(&tmp);
                return None;
            }
        }
        Some(path)
    }
}
