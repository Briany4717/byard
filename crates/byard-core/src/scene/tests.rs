use std::sync::Arc;

use super::talk::{ToGuest, ToHost, length};
use super::*;
use crate::encoder::SolidBoxPipeline;
use crate::frame::{
    AtlasUpload, BoxInstance, CanvasShape, DecoratedBox, FontFace, FontTable, Rect, RenderFrame,
    TextLine, TextureSampler, VectorInstance,
};
use crate::platform::{
    CursorIcon, EventKind, GesturePhase, InputEvent, InputPayload, KeyModifiers, PhysicalKey,
    PointerButton,
};
use crate::render::{
    Layout, NativeProps, NativeView, NativeViewId, OwnedTextureSource, RenderCtx, TextureDesc,
    TextureFormat, TextureKey,
};

const ROOM: Rect = Rect {
    x: 100.0,
    y: 50.0,
    width: 300.0,
    height: 200.0,
};

/// A view with a box, and a picture that it keeps.
struct Kept(bool);

impl NativeProps for Kept {}

impl NativeView for Kept {
    fn render(&mut self, layout: Layout, cx: &mut RenderCtx<'_>) {
        let pipeline = cx.pipeline::<SolidBoxPipeline>();
        let shape = BoxInstance {
            rect: layout.rect,
            color: [0.5; 4],
            ..BoxInstance::default()
        };
        cx.emit(pipeline, &[shape]);
        let key = TextureKey::new(7);
        let picture = cx.texture(key, TextureDesc::new((2, 2), TextureFormat::Rgba8Srgb));
        if std::mem::take(&mut self.0) {
            cx.write_texture(key, (0, 0, 2, 2), vec![9; 16]);
        }
        cx.draw_texture(picture, layout, crate::frame::ImageFit::Fill);
    }
}

fn square(x: f32, color: [f32; 4]) -> BoxInstance {
    BoxInstance {
        rect: [x, 0.0, 10.0, 10.0],
        color,
        ..BoxInstance::default()
    }
}

/// The picture of an icon that no other test shows: guests share the squares of
/// those that look the same.
fn picture() -> Vec<u8> {
    static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let next = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    next.to_le_bytes().repeat(32 * 32)
}

/// A frame with one of each, or nearly.
fn full(view: &mut Kept) -> RenderFrame {
    let mut frame = RenderFrame::new();
    frame.set_ground([0.1, 0.2, 0.3]);
    let mut fonts = FontTable::default();
    fonts.push(FontFace {
        declared: "display".into(),
        resolved: "Display".into(),
        bytes: [1, 2, 3].as_slice().into(),
    });
    frame.set_fonts(Arc::new(fonts));
    frame.push_atlas_upload(AtlasUpload {
        layer: 0,
        x: 32,
        y: 64,
        width: 32,
        height: 32,
        bytes: picture(),
        id: 5,
    });
    frame.push_instance(square(1.0, [1.0, 0.0, 0.0, 1.0]));
    frame.begin_clip_rounded(Rect::new(0.0, 0.0, 50.0, 50.0), [4.0; 4]);
    frame.push_decorated(DecoratedBox {
        base: square(2.0, [0.0, 1.0, 0.0, 1.0]),
        border_width: 2.0,
        opacity: 1.0,
        ..DecoratedBox::default()
    });
    let text = frame.copy_text("hello");
    frame.push_text_wrapped(
        TextLine {
            x: 3.0,
            y: 4.0,
            text,
            font_size: 15.0,
            weight: 700,
            family: Some("Display".into()),
            variations: None,
            spacing: crate::text::TypeSpacing::default(),
            color: [1.0; 4],
            align: crate::frame::TextAlign::Center,
            max_lines: 2,
            ellipsis: true,
            dirty: true,
        },
        Some(40.0),
    );
    frame.end_clip();
    frame.begin_group(0.5);
    frame.push_canvas_shape(CanvasShape {
        kind: 1,
        params: [5.0; 8],
        opacity: 1.0,
        ..CanvasShape::default()
    });
    frame.end_group();
    let side = 2048.0;
    frame.push_vector(VectorInstance {
        atlas_uv_rect: [32.0 / side, 64.0 / side, 64.0 / side, 96.0 / side],
        screen_rect: [6.0, 7.0, 24.0, 24.0],
        color: [1.0; 4],
        px_range: 4.0,
        atlas_layer: 0,
        depth: 0.0,
    });
    frame.begin_layer();
    frame.push_texture(TextureSampler {
        rect: [8.0, 9.0, 20.0, 20.0],
        src: "/pictures/one.png".into(),
        fit: crate::frame::ImageFit::Cover,
        radii: [1.0; 4],
        smooth: 0.5,
        opacity: 1.0,
        dirty: false,
    });
    frame.render_native(
        NativeViewId::new(3),
        view,
        Layout::new([10.0, 11.0, 30.0, 30.0]),
    );
    frame
}

fn same(a: &[f32], b: &[f32]) {
    assert!(
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3),
        "{a:?} {b:?}"
    );
}

#[test]
fn a_frame_is_drawn_in_its_room_as_it_was() {
    let mut view = Kept(true);
    let there = full(&mut view);
    let mut writer = Writer::new();
    let mut guest = Guest::new();
    guest.take(writer.write(&there).to_vec()).unwrap();
    assert!(!writer.is_only_a_drawing());
    assert_eq!(writer.take_missed(), [""; 0]);

    let mut here = RenderFrame::new();
    here.push_instance(square(0.0, [1.0; 4]));
    guest.draw(NativeViewId::new(40), ROOM, &mut here).unwrap();

    // The ground is a box of its own, and then each is as far as the room.
    assert_eq!(here.instances().len(), 3);
    same(&here.instances()[1].rect, &[100.0, 50.0, 300.0, 200.0]);
    same(&here.instances()[2].transform.translate, &[100.0, 50.0]);
    let text = &here.texts()[0];
    same(&[text.x, text.y], &[103.0, 54.0]);
    assert_eq!((text.text.as_str(), text.weight), ("hello", 700));
    assert_eq!(text.family.as_deref(), Some("Display"));
    assert_eq!(here.text_wraps(), [Some(40.0)]);
    let clip = here.text_clips()[0].unwrap();
    let clip = here.clips()[usize::from(clip)].rect;
    assert_eq!(clip, Rect::new(100.0, 50.0, 50.0, 50.0));
    assert_eq!(here.groups().len(), 1);
    same(&[here.groups()[0].opacity], &[0.5]);
    assert_eq!(here.layer_marks().len(), 1);
    assert_eq!(here.textures()[0].src, "/pictures/one.png");
    same(&here.textures()[0].rect, &[108.0, 59.0, 20.0, 20.0]);
    assert_eq!(here.fonts().faces()[0].declared, "display");

    // Its icon has a square of this atlas, where no generator puts one.
    let [upload] = here.atlas_uploads() else {
        panic!("one icon");
    };
    assert!(upload.layer == 1 && upload.y >= 2048 - 8 * 32);
    let icon = here.vector_instances()[0];
    #[allow(clippy::cast_precision_loss)]
    let corner = [upload.x as f32 / 2048.0, upload.y as f32 / 2048.0];
    same(&icon.atlas_uv_rect[..2], &corner);
    same(&icon.screen_rect, &[106.0, 57.0, 24.0, 24.0]);

    // What its view keeps is kept by the view that shows it.
    let [boxes, quad] = here.native_batches() else {
        panic!("two batches");
    };
    assert_eq!((boxes.count, quad.count), (1, 1));
    assert_eq!(quad.texture.unwrap().view, NativeViewId::new(40));
    let written = here.native_textures().iter().any(|request| {
        matches!(&request.source, OwnedTextureSource::Write { view, pixels, .. }
            if *view == NativeViewId::new(40) && pixels.len() == 16)
    });
    assert!(written);
    let key = quad.texture.unwrap().key;
    assert_eq!(guest.lost(key), Some([3, 7]));

    // What was told once is not told again, and the order is the same.
    let again = full(&mut view);
    writer.write(&again);
    let depth = |frame: &RenderFrame| {
        let (solid, text) = (frame.solid_depths().to_vec(), frame.text_depths()[0]);
        solid.last().unwrap() > &text && text > frame.texture_depths()[0]
    };
    assert!(depth(&there) && depth(&here));
}

#[test]
fn what_was_told_once_is_not_told_again() {
    let mut view = Kept(false);
    let mut writer = Writer::new();
    let first = full(&mut view);
    let whole = writer.write(&first).len();
    let fonts = Arc::clone(first.shared_fonts());
    let mut second = full(&mut view);
    second.set_fonts(fonts);
    writer.write(&second);
    let less = writer.write(&second).len();
    assert!(writer.is_only_a_drawing());
    assert!(less + 4096 < whole, "{less} of {whole}");
}

#[test]
fn a_frame_that_was_not_drawn_leaves_its_icons_to_the_next() {
    let mut view = Kept(true);
    let mut guest = Guest::new();
    let mut writer = Writer::new();
    guest.take(writer.write(&full(&mut view)).to_vec()).unwrap();
    let (mut lost, mut next) = (RenderFrame::new(), RenderFrame::new());
    guest.draw(NativeViewId::new(0), ROOM, &mut lost).unwrap();
    guest.draw(NativeViewId::new(0), ROOM, &mut next).unwrap();
    assert_eq!(next.atlas_uploads().len(), 0);
    next.merge_dirty_from(&lost, 0);
    assert_eq!(next.atlas_uploads().len(), 1);
}

#[test]
fn a_group_inside_a_group_fades_what_it_has() {
    let mut view = Kept(false);
    let mut guest = Guest::new();
    guest
        .take(Writer::new().write(&full(&mut view)).to_vec())
        .unwrap();
    let mut here = RenderFrame::new();
    here.begin_group(0.8);
    guest.draw(NativeViewId::new(0), ROOM, &mut here).unwrap();
    here.end_group();
    assert_eq!(here.groups().len(), 1);
    same(&[here.canvas_shapes()[0].opacity], &[0.5]);
    same(&[here.decorated()[0].opacity], &[1.0]);
}

#[test]
fn bytes_that_no_writer_wrote_are_refused() {
    let mut view = Kept(true);
    let whole = Writer::new().write(&full(&mut view)).to_vec();
    let show = |bytes: Vec<u8>| {
        let mut guest = Guest::new();
        guest.take(bytes)?;
        let mut frame = RenderFrame::new();
        let drawn = guest.draw(NativeViewId::new(0), ROOM, &mut frame);
        // Whatever it was, the frame around it is left as it should be.
        assert!(frame.current_clip().is_none());
        for clip in frame.clips() {
            assert!(clip.rect.x >= 100.0 && clip.rect.x + clip.rect.width <= 400.0);
        }
        drawn
    };
    show(whole.clone()).unwrap();
    for end in (0..whole.len()).step_by(7) {
        assert!(show(whole[..end].to_vec()).is_err(), "cut at {end}");
    }
    // One wrong byte may leave another drawing, and never more than that.
    let mut seed = 7_u32;
    for _ in 0..4000 {
        let mut bytes = whole.clone();
        for _ in 0..3 {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let at = (seed >> 8) as usize % bytes.len();
            bytes[at] = seed.to_le_bytes()[0];
        }
        let _ = show(bytes);
    }
}

#[test]
fn an_event_arrives_as_it_was() {
    let event = InputEvent {
        kind: EventKind::KeyDown,
        pos: (1.5, -2.0),
        delta: (0.0, 3.0),
        payload: Some(InputPayload::Key("é".into())),
        time_ms: 123_456_789,
        mods: KeyModifiers {
            ctrl: true,
            meta: true,
            ..KeyModifiers::default()
        },
        button: Some(PointerButton::Other(300)),
        clicks: 2,
        physical: PhysicalKey::Named("KeyE"),
        repeat: true,
        ..InputEvent::default()
    };
    let mut others = Vec::new();
    for payload in [
        InputPayload::Preedit {
            text: "ñandú".into(),
            cursor: Some((2, 3)),
        },
        InputPayload::Preedit {
            text: "a".into(),
            cursor: None,
        },
        InputPayload::Wheel {
            phase: GesturePhase::Momentum,
            precise: true,
        },
    ] {
        others.push(InputEvent {
            payload: Some(payload),
            ..event.clone()
        });
    }
    others.push(event);
    for event in others {
        let mut bytes = Vec::new();
        ToGuest::Input(event.clone()).write(&mut bytes);
        let (head, message) = bytes.split_at(4);
        assert_eq!(length(head.try_into().unwrap()), Ok(message.len()));
        let ToGuest::Input(read) = ToGuest::read(message).unwrap() else {
            panic!("an event");
        };
        assert_eq!(format!("{read:?}"), format!("{event:?}"));
    }
    let mut none = Vec::new();
    ToGuest::Input(InputEvent {
        kind: EventKind::CloseRequest,
        ..InputEvent::default()
    })
    .write(&mut none);
    assert!(none.is_empty(), "one that is not for it writes nothing");
}

#[test]
fn what_a_guest_says_arrives_as_it_was() {
    let caret = Rect::new(1.0, 2.0, 3.0, 4.0);
    let all = [
        ToHost::Hello(VERSION),
        ToHost::Scene(vec![1, 2, 3]),
        ToHost::State {
            cursor: CursorIcon::Text,
            typing: Some((caret, true)),
        },
        ToHost::State {
            cursor: CursorIcon::ResizeRow,
            typing: None,
        },
        ToHost::Title("Notas".into()),
        ToHost::Copy("texto".into()),
        ToHost::Paste,
    ];
    let mut bytes = Vec::new();
    for said in &all {
        said.write(&mut bytes);
    }
    let mut rest = bytes.as_slice();
    for said in all {
        let (head, after) = rest.split_at(4);
        let (message, after) = after.split_at(length(head.try_into().unwrap()).unwrap());
        assert_eq!(ToHost::read(message.to_vec()), Ok(said));
        rest = after;
    }
    assert_eq!(rest.len(), 0);
    assert!(length([0; 4]).is_err() && length([0xff; 4]).is_err());
}
