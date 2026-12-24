use super::*;
use crate::paths::tests::Scratch;

const SVG: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="16" height="16" fill="red" opacity=".5"/></svg>"#;

#[test]
fn inheritance_sizes_scale_and_cached_misses() {
    let dir = Scratch::new("themes");
    dir.file("current/index.theme","[Icon Theme]\nInherits=parent\nDirectories=16,48\nScaledDirectories=16x2\n[16]\nSize=16\nType=Fixed\n[48]\nSize=48\nType=Fixed\n[16x2]\nSize=16\nScale=2\nType=Fixed");
    dir.file("parent/index.theme","[Icon Theme]\nInherits=current\nDirectories=any\n[any]\nSize=32\nType=Scalable\nMinSize=8\nMaxSize=256");
    for path in [
        "current/16/a.svg",
        "current/16x2/a.svg",
        "current/48/a.svg",
        "parent/any/a.svg",
        "parent/any/b.svg",
    ] {
        dir.file(path, SVG);
    }
    let build = || theme::Theme::new(vec![dir.0.join(".")], "current");
    let theme = build();
    for (side, scale, path) in [
        (16, 1, "16"),
        (32, 2, "16x2"),
        (33, 1, "48"),
        (128, 1, "48"),
    ] {
        assert!(
            theme
                .lookup("a", side, scale)
                .unwrap()
                .ends_with(format!("current/{path}/a.svg"))
        );
    }
    assert!(
        theme
            .lookup("b", 24, 1)
            .unwrap()
            .ends_with("parent/any/b.svg")
    );
    assert!(theme.lookup("c", 24, 1).is_none());
    dir.file("current/48/c.svg", SVG);
    assert!(theme.lookup("c", 24, 1).is_none());
    assert!(build().lookup("c", 24, 1).is_some());
    let key = DesktopPictures.key("icon:a", 16., 2.);
    assert!(key.contains(":32:2:"));
    clear_icons();
    assert_ne!(key, DesktopPictures.key("icon:a", 16., 2.));
}

#[test]
fn a_file_requires_its_service_key_and_svg_is_local_only() {
    let dir = Scratch::new("raster");
    let path = dir.file("image.svg", SVG);
    let source = file(&path, 0);
    let key = DesktopPictures.key(&source, 24., 2.);
    let image = DesktopPictures.load(&key).unwrap();
    assert_eq!(image.width, 48);
    assert_eq!(&image.pixels[..3], &[255, 0, 0]);
    assert!(
        DesktopPictures
            .load(&key.replace("image.svg", "other.svg"))
            .is_err()
    );
    let png = dir.0.join("image.png");
    image::RgbaImage::from_pixel(16, 16, image::Rgba([0, 1, 2, 255]))
        .save(&png)
        .unwrap();
    let tinted = raster(&png, 32, Some(0x00ab_cdef)).unwrap();
    assert_eq!(&tinted.pixels[..4], &[171, 205, 239, 255]);
    for bad in [
        "<image href='file:///etc/passwd'/>",
        "<script/>",
        "<text>bad</text>",
        "<use href='https://example.org/x'/>",
    ] {
        assert!(
            svg(
                SVG.replace("</svg>", &format!("{bad}</svg>")).as_bytes(),
                16
            )
            .is_none()
        );
    }
}

#[test]
fn rectangular_pngs_keep_their_proportions_and_are_centred() {
    let dir = Scratch::new("rectangular");
    let png = dir.0.join("image.png");
    for (w, h) in [(8, 4), (4, 8), (32, 16), (16, 32)] {
        image::RgbaImage::from_pixel(w, h, image::Rgba([0, 1, 2, 255]))
            .save(&png)
            .unwrap();
        let icon = raster(&png, 8, None).unwrap();
        assert_eq!(icon.pixels.len(), 8 * 8 * 4);
        for (i, pixel) in icon.pixels.chunks_exact(4).enumerate() {
            let short_axis = if w > h { i / 8 } else { i % 8 };
            assert_eq!(pixel[3], if (2..6).contains(&short_axis) { 255 } else { 0 });
        }
    }
}

#[test]
fn messages_are_bounded_and_live_with_the_last_record() {
    // It fills what every picture of the process shares.
    #[cfg(unix)]
    if !crate::testing::alone("icons::tests::messages_are_bounded_and_live_with_the_last_record") {
        return;
    }
    for (w, h, stride) in [
        (0, 1, 4),
        (1, u32::MAX, 4),
        (1, 1, usize::MAX),
        (1025, 1, 4100),
        (1, 2, 4),
        (2, 1, 4),
    ] {
        assert!(Picture::new(w, h, stride, Channels::Argb, &[0; 4]).is_none());
    }
    let argb = || Picture::new(1, 1, 4, Channels::Argb, &[128, 1, 2, 3]).unwrap();
    let a = argb();
    let b = argb();
    assert_eq!(a.source(), b.source());
    drop(a);
    let name = Box::<str>::from(b.source());
    assert_eq!(
        picture::lookup(&name).unwrap().pixels.as_ref(),
        &[1, 2, 3, 128]
    );
    drop(b);
    assert!(picture::lookup(&name).is_none());
    let rgb = Picture::new(1, 2, 4, Channels::Rgb, &[1, 2, 3, 0, 4, 5, 6]).unwrap();
    assert_eq!(
        picture::lookup(rgb.source()).unwrap().pixels.as_ref(),
        &[1, 2, 3, 255, 4, 5, 6, 255]
    );
    drop(rgb);
    let mut held = Vec::new();
    for i in 0..5 {
        let p = Picture::new(1024, 1024, 4096, Channels::Rgba, &vec![i; 4_194_304]);
        assert_eq!(p.is_some(), i < 4);
        held.push(p);
    }
}

#[test]
fn two_hundred_icons() {
    let dir = Scratch::new("two-hundred");
    let path = dir.file("image.svg", SVG);
    #[cfg(target_os = "linux")]
    let before = crate::testing::private_memory();
    let images: Vec<_> = (0..200)
        .map(|c| raster(&path, 48, Some(c)).unwrap())
        .collect();
    let bytes: usize = images.iter().map(|i| i.pixels.len()).sum();
    #[cfg(target_os = "linux")]
    eprintln!(
        "private memory delta {} bytes",
        crate::testing::private_memory().saturating_sub(before)
    );
    eprintln!("200 icons: {bytes} RGBA bytes");
    assert_eq!(bytes as u64, crate::testing::ceiling("icons_rgba_bytes"));
}

#[path = "../../../../fuzz/src/picture.rs"]
mod check;

#[test]
fn malformed_picture_headers_agree_with_the_wide_length() {
    let mut seed = *include_bytes!("../../../../fuzz/seeds/picture/padded");
    check::picture(&seed);
    for i in 0..seed.len() {
        for byte in 0..=u8::MAX {
            let original = std::mem::replace(&mut seed[i], byte);
            check::picture(&seed);
            seed[i] = original;
        }
    }
}
