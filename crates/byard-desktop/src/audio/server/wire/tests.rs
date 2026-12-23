//! What `pulseaudio` writes is read, and what nobody should write is refused.

use pulseaudio::protocol::port_info::{PortAvailable, PortDirection, PortInfo, PortType};
use pulseaudio::protocol::{CommandReply, FormatEncoding, FormatInfo, Prop, SinkInfo};

use super::*;
use crate::audio::tests::fake::{monitor, name, recorder, sink, song, source, volume};

/// An answer as it is on the socket, without its header.
fn written(reply: &impl CommandReply, version: u16) -> Vec<u8> {
    let mut bytes = Vec::new();
    protocol::write_reply_message(&mut bytes, 7, reply, version).unwrap();
    bytes.drain(..DESCRIPTOR_SIZE);
    bytes
}

/// Every thing of `kind` in `bytes`, with what it is called.
fn read(bytes: &[u8], kind: Kind, version: u16) -> Read<Vec<(u32, String)>> {
    let Message::Answer(_, mut fields) = message(bytes, version)? else {
        return Ok(Vec::new());
    };
    let mut all = Vec::new();
    while !fields.is_empty() {
        all.push(if kind.is_device() {
            let (index, device) = fields.device(kind)?;
            (index, device.id)
        } else {
            let (index, stream) = fields.stream(kind)?;
            (index, stream.id)
        });
    }
    Ok(all)
}

fn port(called: &str, port_type: PortType) -> PortInfo {
    PortInfo {
        name: name(called),
        port_type,
        description: Some(name("A plug")),
        dir: PortDirection::Output,
        priority: 1,
        available: PortAvailable::Unknown,
        availability_group: None,
    }
}

/// An output with all that one can have.
fn television() -> SinkInfo {
    SinkInfo {
        ports: vec![port("a", PortType::Line), port("b", PortType::Hdmi)],
        active_port: 1,
        formats: vec![
            FormatInfo::new(FormatEncoding::Pcm),
            FormatInfo::new(FormatEncoding::Ac3Iec61937),
        ],
        cvolume: volume(&[0.5, 0.25]),
        muted: true,
        ..sink(3, "hdmi", 0.0)
    }
}

#[test]
fn a_device_is_read_in_every_version_that_is_spoken() {
    for version in OLDEST..=MAX_VERSION {
        let bytes = written(&vec![television(), sink(4, "next", 1.0)], version);
        let Message::Answer(7, mut fields) = message(&bytes, version).unwrap() else {
            panic!("no answer");
        };
        let (index, device) = fields.device(Kind::Output).unwrap();
        assert_eq!((index, &*device.id), (3, "output:hdmi"));
        assert_eq!((&*device.label, device.repeats), ("HDMI", None));
        // The plug says what it is for since version 34.
        let kind = if version < 34 { "speakers" } else { "screen" };
        assert_eq!(device.kind, kind, "version {version}");
        assert_eq!(device.level.loudest, 32_768);
        assert!(device.level.muted);
        assert_eq!(fields.device(Kind::Output).unwrap().0, 4);
        assert!(fields.is_empty());

        let bytes = written(&vec![monitor(3, "hdmi"), source(5, "mic")], version);
        let inputs = read(&bytes, Kind::Input, version).unwrap();
        let [monitor, mic] = &inputs[..] else {
            panic!("two inputs and not {inputs:?}");
        };
        assert_eq!((monitor.0, &*monitor.1), (3, "input:hdmi.monitor"));
        assert_eq!((mic.0, &*mic.1), (5, "input:mic"));
    }
}

#[test]
fn a_stream_is_read_whichever_way_it_goes() {
    let mut playing = song(8, 3);
    playing.corked = true;
    let bytes = written(&vec![playing], MAX_VERSION);
    let Message::Answer(_, mut fields) = message(&bytes, MAX_VERSION).unwrap() else {
        panic!("no answer");
    };
    let (_, stream) = fields.stream(Kind::Playing).unwrap();
    assert_eq!((&*stream.app, &*stream.title), ("Player", "A song"));
    assert_eq!((stream.device, stream.paused), (Some(3), true));
    assert_eq!(stream.level.loudest, 32_768);

    let mut take = recorder(9, 5);
    take.muted = true;
    take.props.set(Prop::ApplicationIconName, c"../../secret");
    let mut meter = recorder(10, 5);
    meter.resample_method = Some(name("peaks"));
    let bytes = written(&vec![take, meter], MAX_VERSION);
    let Message::Answer(_, mut fields) = message(&bytes, MAX_VERSION).unwrap() else {
        panic!("no answer");
    };
    let (_, stream) = fields.stream(Kind::Recording).unwrap();
    // It names no program, so what it records is all there is to say.
    assert_eq!((&*stream.app, &*stream.icon), ("Take 1", ""));
    assert!(stream.level.muted && !stream.paused && !stream.meter);
    assert!(fields.stream(Kind::Recording).unwrap().1.meter);
}

#[test]
fn a_format_nobody_here_knows_is_passed_over() {
    let mut bytes = written(&vec![television(), sink(4, "next", 1.0)], MAX_VERSION);
    let start = [Tag::FormatInfo as u8, Tag::U8 as u8];
    let formats: Vec<usize> = (0..bytes.len() - 2)
        .filter(|at| bytes[*at..].starts_with(&start))
        .collect();
    assert_eq!(formats.len(), 2);
    // Dolby's and the other one's for films, as both servers number them.
    for (at, encoding) in formats.into_iter().zip([7, 8]) {
        bytes[at + 2] = encoding;
    }
    // Why the crate's own reader is not used: it ends here.
    let mut fields = &bytes[10..];
    let mut reader = TagStructReader::new(&mut fields, MAX_VERSION);
    assert!(reader.read::<SinkInfo>().is_err());
    let all = read(&bytes, Kind::Output, MAX_VERSION).unwrap();
    assert_eq!(all.len(), 2);
}

#[test]
fn what_is_cut_or_changed_on_the_way_is_no_crash() {
    let messages = [
        (Kind::Output, written(&vec![television()], MAX_VERSION)),
        (Kind::Input, written(&vec![source(5, "mic")], MAX_VERSION)),
        (Kind::Playing, written(&vec![song(8, 3)], MAX_VERSION)),
        (Kind::Recording, written(&vec![recorder(9, 5)], MAX_VERSION)),
    ];
    for (kind, mut bytes) in messages {
        for end in 0..bytes.len() {
            // Ten bytes are a message with nothing in it.
            let cut = read(&bytes[..end], kind, MAX_VERSION);
            assert_eq!(cut.is_ok(), end == 10, "{kind:?} cut at {end}");
        }
        for at in 0..bytes.len() {
            let was = bytes[at];
            for wrong in [0, 1, was ^ 0x80, 0x7f, 0xff] {
                bytes[at] = wrong;
                let _ = read(&bytes, kind, MAX_VERSION);
                let mut fields = Fields {
                    left: &bytes[10..],
                    version: MAX_VERSION,
                };
                let _ = fields.defaults();
            }
            bytes[at] = was;
        }
    }
}

#[test]
fn messages_come_whole_however_they_were_sent() {
    let mut sent = Vec::new();
    protocol::write_ack_message(&mut sent, 1).unwrap();
    // Sound, which is not a message.
    let sound = protocol::Descriptor {
        length: 3,
        channel: 0,
        offset: 0,
        flags: protocol::DescriptorFlags::empty(),
    };
    protocol::write_descriptor(&mut sent, &sound).unwrap();
    sent.extend([1, 2, 3]);
    protocol::write_ack_message(&mut sent, 2).unwrap();
    for step in 1..=sent.len() {
        let mut incoming = Incoming::default();
        let mut numbers = Vec::new();
        for part in sent.chunks(step) {
            incoming.bytes.extend(part);
            let taken = incoming.each(|bytes| -> Read<()> {
                if let Message::Answer(number, _) = message(bytes, MAX_VERSION)? {
                    numbers.push(number);
                }
                Ok(())
            });
            taken.unwrap();
        }
        assert_eq!(numbers, [1, 2], "{step} at a time");
        assert_eq!(incoming.bytes.len(), 0);
    }
}

#[test]
fn a_message_longer_than_any_is_not_waited_for() {
    let endless = protocol::Descriptor {
        length: u32::MAX,
        channel: u32::MAX,
        offset: 0,
        flags: protocol::DescriptorFlags::empty(),
    };
    let mut incoming = Incoming::default();
    protocol::write_descriptor(&mut incoming.bytes, &endless).unwrap();
    assert!(incoming.each(|_| Read::Ok(())).is_err());
}

#[test]
fn a_device_is_called_what_a_person_would() {
    let is =
        |kind, port, form: &[u8], hardware, flags| what_it_is(kind, port, form, hardware, flags);
    let (output, input) = (Kind::Output, Kind::Input);
    assert_eq!(is(output, 3, b"internal", true, 0), "headphones");
    assert_eq!(is(output, 22, b"internal", true, 0), "speakers");
    assert_eq!(is(output, 0, b"headset", true, 0), "headset");
    assert_eq!(is(input, 0, b"webcam", true, 0), "camera");
    assert_eq!(is(input, 0, b"", true, 0), "microphone");
    assert_eq!(is(output, 0, b"", false, 0x0008), "network");
    assert_eq!(is(output, 0, b"", false, 0), "virtual");
}

#[test]
fn an_icon_is_a_name_and_no_file() {
    assert_eq!(icon_source(b"firefox"), "icon:firefox");
    assert_eq!(icon_source(b""), "");
    assert_eq!(icon_source(b"/etc/passwd"), "");
    assert_eq!(icon_source(b"../x"), "");
}
