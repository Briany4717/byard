//! Trace pictures laid under the sheet: relative paths, missing file messages,
//! export exclusion, commands + undo, hit-testing immunity, and texture size caps.

use std::path::Path;
use std::sync::Arc;

use estela::controller::Estela;
use estela::files::{self, How, Kind};
use estela::panel;
use estela::trace::{self, TraceCache, UploadedTrace};
use estela_core::doc::{Board, Document, Trace};
use estela_core::eval::Evaluator;
use estela_core::format;
use estela_core::motion::{Pose, REST, Step};
use image::{Rgba, RgbaImage};

use crate::common;
use crate::hand::Hand;

fn write_png(path: &Path, w: u32, h: u32, color: [u8; 4]) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let img = RgbaImage::from_pixel(w, h, Rgba(color));
    img.save(path).unwrap();
}

fn controller(parts: &estela::Parts) -> Estela {
    Estela::new(
        Arc::clone(&parts.studio),
        Arc::clone(&parts.workshop),
        Arc::clone(&parts.shelf),
        Box::new(byard_core::clipboard::MemoryClipboard::new()),
    )
}

#[test]
fn relative_path_round_trip_and_identity_without_trace() {
    let dir = common::scratch("trace-relative");
    let img_path = dir.join("refs").join("sketch.png");
    let doc_path = dir.join("drawing.estela");
    write_png(&img_path, 400, 200, [255, 0, 0, 255]);

    let parts = estela::Parts::new(dir.join("data"));
    let mut doc = Document::default();
    let mut board = Board::new(doc.fresh(), "main", 512.0, 512.0);
    board.trace = None;
    doc.boards.push(Arc::new(board));
    let baseline = format::write(&doc);
    assert!(!baseline.contains("trace"));

    // Start unsaved, attach trace via absolute path, then save into `dir`.
    parts.studio.change(|i| i.show(doc, None));
    parts.studio.change(|i| i.set_trace(&img_path).unwrap());
    let stored_before_save = parts
        .studio
        .lock()
        .session
        .board()
        .unwrap()
        .trace
        .as_ref()
        .unwrap()
        .path
        .as_str()
        .to_string();
    assert!(Path::new(&stored_before_save).is_absolute());

    // Saving relativizes any absolute trace path against the saved file's parent.
    let saved_doc = {
        let mut i = parts.studio.lock();
        let mut ev = Evaluator::new(estela::letters());
        if trace::has_absolute_path(i.session.document()) {
            i.session.edit("Relativize trace paths", "", |d, _, _| {
                trace::relativize_document(d, &doc_path);
            });
        }
        let d = Arc::clone(i.session.document());
        files::save(&doc_path, &d, &mut ev).unwrap();
        i.file = Some(doc_path.as_path().into());
        i.session.saved();
        d
    };
    let on_disk = std::fs::read_to_string(&doc_path).unwrap();
    assert!(on_disk.contains("refs/sketch.png"), "{on_disk}");
    assert_eq!(
        saved_doc.boards[0].trace.as_ref().unwrap().path,
        "refs/sketch.png"
    );

    // Re-open and verify the relative path resolves cleanly.
    let parts2 = estela::Parts::new(dir.join("data2"));
    let estela2 = controller(&parts2);
    estela2.open_path(&doc_path).unwrap();
    let i2 = parts2.studio.lock();
    let trace = i2.session.board().unwrap().trace.as_ref().unwrap();
    assert_eq!(trace.path, "refs/sketch.png");
    assert!(i2.trace_missing(trace).is_none());
    drop(i2);

    // Removing trace returns the written TOML to byte-for-byte identity.
    parts2.studio.change(|i| assert!(i.run("trace.remove")));
    let cleared = format::write(parts2.studio.lock().session.document());
    assert_eq!(cleared, baseline);
}

#[test]
fn missing_image_shows_clear_message_without_crashing() {
    let dir = common::scratch("trace-missing");
    let doc_path = dir.join("missing.estela");

    let mut doc = Document::default();
    let mut board = Board::new(doc.fresh(), "main", 256.0, 256.0);
    board.trace = Some(Trace::new("refs/gone.png", 120.0, 80.0));
    doc.boards.push(Arc::new(board));
    std::fs::write(&doc_path, format::write(&doc)).unwrap();

    let parts = estela::Parts::new(dir.join("data"));
    let estela = controller(&parts);
    estela.open_path(&doc_path).unwrap();

    let mut inner = parts.studio.lock();
    assert!(inner.notice.wrong);
    assert!(
        inner.notice.says.contains("gone.png"),
        "expected missing trace notice, got: {}",
        inner.notice.says
    );
    let panel = panel::read(&mut inner);
    let trace_group = panel.groups.iter().find(|g| g.id == "trace").unwrap();
    let note = trace_group
        .rows
        .iter()
        .find(|r| r.key == "trace.missing")
        .unwrap();
    assert!(note.value.contains("gone.png"), "{}", note.value);
}

#[test]
fn trace_is_excluded_from_byld_svg_png_and_apng_exports() {
    let dir = common::scratch("trace-exports");
    let img_path = dir.join("bright.png");
    write_png(&img_path, 200, 200, [255, 0, 255, 255]);

    let mut doc = Document::default();
    let mut board = Board::new(doc.fresh(), "art", 128.0, 128.0);
    let p_id = doc.fresh();
    board.motion.poses.push(Pose {
        id: p_id,
        name: String::from("End"),
        nodes: std::collections::BTreeMap::new(),
    });
    board.motion.steps.push(Step::to(REST));
    board.motion.steps.push(Step::to(p_id));
    let mut with_trace = board.duplicate_for_test();
    with_trace.trace = Some(Trace::new(img_path.display().to_string(), 128.0, 128.0));

    let b_without = Arc::new(board);
    let b_with = Arc::new(with_trace);

    let mut ev = Evaluator::new(estela::letters());
    for kind in [Kind::Byld, Kind::Svg, Kind::Png, Kind::Moving] {
        let how = How {
            kind,
            scale: 1.0,
            dark: true,
            ground: true,
            weight: 400.0,
            lit: false,
            names: false,
            drop: false,
        };
        let a = files::board(&doc, &b_without, how, &mut ev).unwrap();
        let b = files::board(&doc, &b_with, how, &mut ev).unwrap();
        assert_eq!(a, b, "export {kind:?} must ignore board.trace");
    }
}

trait BoardDup {
    fn duplicate_for_test(&self) -> Board;
}

impl BoardDup for Board {
    fn duplicate_for_test(&self) -> Board {
        let mut copy = Board::new(self.id, &self.name, self.width, self.height);
        copy.group = self.group.as_str().into();
        copy.icon = self.icon;
        copy.motion = self.motion.duplicate_for_test();
        copy
    }
}

trait MotionDup {
    fn duplicate_for_test(&self) -> estela_core::motion::Motion;
}

impl MotionDup for estela_core::motion::Motion {
    fn duplicate_for_test(&self) -> estela_core::motion::Motion {
        estela_core::motion::Motion {
            poses: self
                .poses
                .iter()
                .map(|p| Pose {
                    id: p.id,
                    name: p.name.as_str().into(),
                    nodes: p.nodes.iter().map(|(k, v)| (*k, Arc::clone(v))).collect(),
                })
                .collect(),
            steps: Vec::from(self.steps.as_slice()),
            loops: self.loops,
        }
    }
}

#[test]
fn commands_and_panel_set_mutate_trace_with_undo() {
    let dir = common::scratch("trace-commands");
    let img_path = dir.join("ref.png");
    write_png(&img_path, 300, 150, [0, 128, 255, 255]);

    let parts = common::open("trace-commands-doc", "blank");
    parts.studio.change(|i| i.set_trace(&img_path).unwrap());

    // Toggle hide + undo.
    parts.studio.change(|i| assert!(i.run("trace.toggle")));
    assert!(
        parts
            .studio
            .lock()
            .session
            .board()
            .unwrap()
            .trace
            .as_ref()
            .unwrap()
            .hidden
    );
    parts.studio.change(|i| assert!(i.run("undo")));
    assert!(
        !parts
            .studio
            .lock()
            .session
            .board()
            .unwrap()
            .trace
            .as_ref()
            .unwrap()
            .hidden
    );

    // Toggle lock + undo.
    parts.studio.change(|i| assert!(i.run("trace.lock")));
    assert!(
        parts
            .studio
            .lock()
            .session
            .board()
            .unwrap()
            .trace
            .as_ref()
            .unwrap()
            .locked
    );
    parts.studio.change(|i| assert!(i.run("undo")));
    assert!(
        !parts
            .studio
            .lock()
            .session
            .board()
            .unwrap()
            .trace
            .as_ref()
            .unwrap()
            .locked
    );

    // Panel writes for x/y/width/height/opacity + undo.
    parts.studio.change(|i| {
        assert!(panel::write(i, "trace.x", "25", 0));
        assert!(panel::write(i, "trace.y", "-10", 0));
        assert!(panel::write(i, "trace.width", "400", 0));
        assert!(panel::write(i, "trace.height", "200", 0));
        assert!(panel::write(i, "trace.opacity", "75", 0));
    });
    {
        let i = parts.studio.lock();
        let t = i.session.board().unwrap().trace.as_ref().unwrap();
        assert!((t.x - 25.0).abs() < 1e-6);
        assert!((t.y - (-10.0)).abs() < 1e-6);
        assert!((t.width - 400.0).abs() < 1e-6);
        assert!((t.height - 200.0).abs() < 1e-6);
        assert!((t.opacity - 0.75).abs() < 1e-6);
    }
    parts.studio.change(|i| assert!(i.run("undo")));
    {
        let i = parts.studio.lock();
        let t = i.session.board().unwrap().trace.as_ref().unwrap();
        assert!((t.opacity - 0.5).abs() < 1e-6);
    }

    // Remove + undo.
    parts.studio.change(|i| assert!(i.run("trace.remove")));
    assert!(parts.studio.lock().session.board().unwrap().trace.is_none());
    parts.studio.change(|i| assert!(i.run("undo")));
    assert!(parts.studio.lock().session.board().unwrap().trace.is_some());
}

#[test]
fn press_on_sheet_over_trace_never_picks_trace() {
    let dir = common::scratch("trace-hit");
    let img_path = dir.join("underlay.png");
    write_png(&img_path, 512, 512, [40, 200, 120, 255]);

    let parts = common::open("trace-hit-doc", "blank");
    parts.studio.change(|i| i.set_trace(&img_path).unwrap());

    let mut hand = Hand::on(parts);
    let (w, h) = hand.look(|i| {
        let b = i.session.board().unwrap();
        (b.width, b.height)
    });
    hand.press_on(w / 2.0, h / 2.0, "");
    assert!(hand.look(|i| i.session.view.chosen.is_empty()));
}

#[test]
fn texture_size_is_capped_and_opacity_baked_into_alpha() {
    // Huge 4000x3000 image viewed on a 640x480 sheet must cap to <= sheet size.
    let (tw, th) = trace::texture_size((4000, 3000), 1200.0, 900.0, 640.0, 480.0);
    assert!(tw <= 640 && th <= 480, "got ({tw}, {th})");

    // Small 32x24 image must never upscale.
    let (tw2, th2) = trace::texture_size((32, 24), 500.0, 500.0, 1440.0, 860.0);
    assert_eq!((tw2, th2), (32, 24));

    // Opacity baking scales straight sRGB alpha while leaving RGB untouched.
    let src = RgbaImage::from_pixel(16, 16, Rgba([100, 150, 200, 200]));
    let pixels = trace::resize_with_opacity(&src, 8, 8, 0.5);
    assert_eq!(pixels.len(), 8 * 8 * 4);
    assert_eq!(&pixels[0..4], &[100, 150, 200, 100]);

    // TraceCache drops GPU texture state when invalidated.
    let mut cache = TraceCache {
        decoded_path: Some("a.png".into()),
        decoded: Some(src),
        error: None,
        uploaded: Some(UploadedTrace {
            path: "a.png".into(),
            tex_w: 8,
            tex_h: 8,
            opacity_bits: 0.5_f64.to_bits(),
        }),
        has_gpu_texture: true,
    };
    cache.invalidate_gpu();
    assert!(!cache.has_gpu_texture);
    assert!(cache.uploaded.is_none());
    assert!(cache.decoded.is_some());
}
