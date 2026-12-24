//! Whatever is written reads back the same, and whatever is read does not
//! break the reader.

use byard_dbus::{Error, Kind, Limits, Malformed, Message, Order, Value};

/// Numbers that look like chance and are the same in every run.
pub struct Chance(u64);

impl Chance {
    pub fn new(seed: u64) -> Self {
        Self(seed)
    }

    pub fn byte(&mut self) -> u8 {
        self.next().to_le_bytes()[0]
    }

    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, end: usize) -> usize {
        usize::try_from(self.next() % u64::try_from(end).unwrap()).unwrap()
    }

    fn pick<'a>(&mut self, from: &[&'a str]) -> &'a str {
        from[self.below(from.len())]
    }

    /// One complete type, of no more than `depth` containers in each other.
    fn signature(&mut self, depth: usize) -> String {
        let basic = [
            "y", "b", "n", "q", "i", "u", "x", "t", "d", "s", "o", "g", "h",
        ];
        match self.below(if depth == 0 { 13 } else { 18 }) {
            13 => "v".into(),
            14 | 15 => format!("a{}", self.signature(depth - 1)),
            16 => format!("a{{{}{}}}", self.pick(&basic), self.signature(depth - 1)),
            17 => {
                let fields: String = (0..=self.below(3))
                    .map(|_| self.signature(depth - 1))
                    .collect();
                format!("({fields})")
            }
            _ => self.pick(&basic).into(),
        }
    }

    /// A value of the type `signature`.
    fn value(&mut self, signature: &str, depth: usize) -> Value {
        let bits = self.next();
        let [b0, b1, b2, b3, ..] = bits.to_le_bytes();
        let half = u16::from_le_bytes([b0, b1]);
        let word = u32::from_le_bytes([b0, b1, b2, b3]);
        match signature.as_bytes()[0] {
            b'y' => Value::Byte(b0),
            b'b' => Value::Bool(b0 & 1 == 1),
            b'n' => Value::Int16(i16::from_le_bytes([b0, b1])),
            b'q' => Value::Uint16(half),
            b'i' => Value::Int32(i32::from_le_bytes([b0, b1, b2, b3])),
            b'u' => Value::Uint32(word),
            b'x' => Value::Int64(i64::from_le_bytes(bits.to_le_bytes())),
            b't' => Value::Uint64(bits),
            // Any bits, but not a number that is not equal to itself.
            b'd' => Value::Double(
                Some(f64::from_bits(bits))
                    .filter(|d| !d.is_nan())
                    .unwrap_or(0.5),
            ),
            b's' => Value::Str(
                self.pick(&["", "a", "áéí", "日本語", "seven b", "😀"])
                    .into(),
            ),
            b'o' => Value::Path(self.pick(&["/", "/a", "/org/example/_1"]).into()),
            b'g' => Value::Signature(self.pick(&["", "s", "a{sv}", "(ii)as"]).into()),
            b'h' => Value::Descriptor(word),
            b'v' => {
                let inner = self.signature(depth.saturating_sub(1));
                self.value(&inner, depth.saturating_sub(1)).into_variant()
            }
            b'(' => Value::Struct(
                types(&signature[1..signature.len() - 1])
                    .into_iter()
                    .map(|field| self.value(field, depth.saturating_sub(1)))
                    .collect(),
            ),
            _ if signature == "ay" => {
                let count = self.below(20);
                Value::Bytes((0..count).map(|_| self.byte()).collect())
            }
            _ => {
                let count = self.below(4);
                if let Some(entry) = signature.strip_prefix("a{") {
                    let (key, value) = entry[..entry.len() - 1].split_at(1);
                    let entries = (0..count)
                        .map(|_| {
                            (
                                self.value(key, 0),
                                self.value(value, depth.saturating_sub(1)),
                            )
                        })
                        .collect();
                    return Value::dict(key, value, entries);
                }
                let element = &signature[1..];
                let items = (0..count)
                    .map(|_| self.value(element, depth.saturating_sub(1)))
                    .collect();
                Value::array(element, items)
            }
        }
    }

    fn message(&mut self) -> Message {
        let name = |chance: &mut Self| -> Option<String> {
            (chance.below(3) > 0).then(|| chance.pick(&["org.example", ":1.42", "a.b.C-d"]).into())
        };
        let mut message = match self.below(4) {
            0 => Message::call("org.example", "/a/b", "org.example.Thing", "Do"),
            1 => Message::signal("/", "a.b", "C"),
            _ => Message::default(),
        };
        message.serial = 1 + u32::from(self.byte());
        if message.kind == Kind::Unknown {
            message.kind = Kind::Return;
            message.reply_to = Some(9);
            if self.below(2) == 0 {
                message.kind = Kind::Error;
                message.error = Some("org.example.Error.Broken".into());
            }
        }
        message.destination = name(self);
        message.sender = name(self);
        message.no_reply = self.below(2) == 0;
        message.no_start = self.below(2) == 0;
        message.interactive = self.below(2) == 0;
        message.body = (0..self.below(5))
            .map(|_| {
                let signature = self.signature(4);
                self.value(&signature, 4)
            })
            .collect();
        message
    }
}

/// The complete types `signature` is made of.
fn types(signature: &str) -> Vec<&str> {
    let mut found = Vec::new();
    let mut start = 0;
    let mut depth = 0;
    for (at, byte) in signature.bytes().enumerate() {
        match byte {
            b'(' | b'{' => depth += 1,
            b')' | b'}' => depth -= 1,
            b'a' => continue,
            _ => {}
        }
        if depth == 0 {
            found.push(&signature[start..=at]);
            start = at + 1;
        }
    }
    found
}

const ORDERS: [Order; 2] = [Order::Little, Order::Big];

#[test]
fn what_is_written_reads_back_the_same() {
    let mut chance = Chance::new(0x2545_f491_4f6c_dd1d);
    let mut bytes = Vec::new();
    for _ in 0..4000 {
        let message = chance.message();
        for order in ORDERS {
            bytes.clear();
            message.write(order, &mut bytes).unwrap();
            let read = Message::read(&bytes, Limits::SPECIFICATION);
            let (read, size) = read.unwrap().unwrap();
            assert_eq!(size, bytes.len());
            assert_eq!(read, message);
        }
    }
}

/// The start of a message is one that has not come yet, and never something
/// else.
#[test]
fn every_part_of_a_message_waits_for_the_rest() {
    let mut chance = Chance::new(7);
    let mut bytes = Vec::new();
    for _ in 0..200 {
        let message = chance.message();
        for order in ORDERS {
            bytes.clear();
            message.write(order, &mut bytes).unwrap();
            for end in 0..bytes.len() {
                let read = Message::read(&bytes[..end], Limits::SPECIFICATION);
                assert!(matches!(read, Ok(None)), "{end} of {}", bytes.len());
            }
        }
    }
}

/// One byte changed is another message, or none, and what is still one can be
/// written and read again.
#[test]
fn a_changed_byte_breaks_nothing() {
    let mut chance = Chance::new(11);
    let mut bytes = Vec::new();
    let mut again = Vec::new();
    for _ in 0..3000 {
        let message = chance.message();
        bytes.clear();
        message.write(ORDERS[chance.below(2)], &mut bytes).unwrap();
        for _ in 0..8 {
            let at = chance.below(bytes.len());
            let was = bytes[at];
            bytes[at] = chance.byte();
            match Message::read(&bytes, Limits::SPECIFICATION) {
                Ok(Some((read, _))) if read.kind != Kind::Unknown => {
                    again.clear();
                    read.write(Order::NATIVE, &mut again).unwrap();
                    Message::read(&again, Limits::SPECIFICATION).unwrap();
                }
                _ => {}
            }
            bytes[at] = was;
        }
    }
}

/// The example of the specification's own marshalling, byte by byte, so that
/// reader and writer cannot be wrong together.
#[test]
fn a_call_is_the_bytes_the_specification_says() {
    let hello = Message {
        serial: 1,
        ..Message::call("a.b", "/", "c.d", "E").arg(7_u32).arg("hi")
    };
    let mut bytes = Vec::new();
    hello.write(Order::Little, &mut bytes).unwrap();
    let fields: &[u8] = b"\
        \x01\x01o\0\x01\0\0\0/\0\0\0\0\0\0\0\
        \x02\x01s\0\x03\0\0\0c.d\0\0\0\0\0\
        \x03\x01s\0\x01\0\0\0E\0\0\0\0\0\0\0\
        \x06\x01s\0\x03\0\0\0a.b\0\0\0\0\0\
        \x08\x01g\0\x02us\0";
    let mut expected = Vec::from(*b"l\x01\0\x01\x0b\0\0\0\x01\0\0\0");
    expected.extend(u32::try_from(fields.len()).unwrap().to_le_bytes());
    expected.extend(fields);
    expected.extend(b"\x07\0\0\0\x02\0\0\0hi\0");
    assert_eq!(bytes, expected);
}

fn reads(bytes: &[u8]) -> Result<Option<(Message, usize)>, Malformed> {
    Message::read(bytes, Limits::SPECIFICATION)
}

/// The limits are looked at in the first sixteen bytes, before anything is
/// waited for or made room for.
#[test]
fn a_size_no_message_has_is_refused_from_its_first_bytes() {
    let prefix = |body: u32, fields: u32| {
        let mut bytes = Vec::from(*b"l\x01\0\x01");
        bytes.extend(body.to_le_bytes());
        bytes.extend(1_u32.to_le_bytes());
        bytes.extend(fields.to_le_bytes());
        bytes
    };
    assert!(matches!(reads(&prefix(0, 1 << 26)), Ok(None)));
    assert!(matches!(
        reads(&prefix(0, (1 << 26) + 1)),
        Err(Malformed::Broken(_))
    ));
    assert!(matches!(reads(&prefix((1 << 27) - 16, 0)), Ok(None)));
    assert!(matches!(
        reads(&prefix((1 << 27) - 15, 0)),
        Err(Malformed::Broken(_))
    ));
    assert!(matches!(
        reads(&prefix(u32::MAX, u32::MAX)),
        Err(Malformed::Broken(_))
    ));
}

/// `levels` arrays in each other, or structures.
fn nested(levels: usize, array: bool) -> Message {
    let mut value = Value::Byte(1);
    let mut signature = String::from("y");
    for _ in 0..levels {
        value = if array {
            let outer = Value::array(&signature, vec![value]);
            signature.insert(0, 'a');
            outer
        } else {
            Value::Struct(vec![value])
        };
    }
    Message {
        serial: 1,
        ..Message::signal("/", "a.b", "C").arg(value)
    }
}

#[test]
fn values_are_as_deep_as_the_specification_allows() {
    let mut bytes = Vec::new();
    for array in [true, false] {
        // The innermost array of bytes is one of the 32.
        nested(32, array).write(Order::Little, &mut bytes).unwrap();
        assert!(reads(&bytes).unwrap().is_some());
        bytes.clear();
        let deeper = nested(33, array).write(Order::Little, &mut bytes);
        assert!(matches!(deeper, Err(Error::Invalid(_))));
        assert!(bytes.is_empty(), "what cannot be written leaves nothing");
    }
    // Variants have no level of their own in a signature: 64 in all.
    let variants = |count: usize| {
        let value = (0..count).fold(Value::Byte(1), |value, _| value.into_variant());
        Message {
            serial: 1,
            ..Message::signal("/", "a.b", "C").arg(value)
        }
    };
    variants(64).write(Order::Little, &mut bytes).unwrap();
    assert!(reads(&bytes).unwrap().is_some());
    let deeper = variants(65).write(Order::Little, &mut Vec::new());
    assert!(matches!(deeper, Err(Error::Invalid(_))));
}

#[test]
fn what_breaks_the_specification_is_not_written() {
    let signal = || Message {
        serial: 1,
        ..Message::signal("/", "a.b", "C")
    };
    for wrong in [
        signal().arg("a\0b"),
        signal().arg(Value::Path("a/b".into())),
        signal().arg(Value::Signature("a".into())),
        signal().arg(Value::Struct(Vec::new())),
        signal().arg(Value::array("s", vec![Value::Byte(1)])),
        signal().arg(Value::array("", Vec::new())),
        signal().arg(Value::dict("v", "s", Vec::new())),
        signal().arg(Value::dict("s", "i", vec![("a".into(), "b".into())])),
        Message {
            serial: 0,
            ..signal()
        },
        Message {
            interface: None,
            ..signal()
        },
        Message {
            member: Some("C.D".into()),
            ..signal()
        },
        Message {
            path: Some("/a/".into()),
            ..signal()
        },
        Message {
            destination: Some("a".into()),
            ..signal()
        },
        Message {
            kind: Kind::Error,
            ..signal()
        },
        Message::default(),
    ] {
        let mut bytes = Vec::new();
        let written = wrong.write(Order::Big, &mut bytes);
        assert!(matches!(written, Err(Error::Invalid(_))), "{wrong:?}");
        assert_eq!(bytes, [0; 0]);
    }
}

/// Eight bytes that say how long an array of nothing is cannot make the reader
/// keep more than it was asked to.
#[test]
fn values_are_counted_while_they_are_read() {
    let many = Message {
        serial: 1,
        ..Message::signal("/", "a.b", "C").arg(Value::array("q", vec![Value::Uint16(1); 1000]))
    };
    let mut bytes = Vec::new();
    many.write(Order::Little, &mut bytes).unwrap();
    let few = Limits {
        values: 900,
        ..Limits::CONNECTION
    };
    assert!(matches!(
        Message::read(&bytes, few),
        Err(Malformed::TooLarge)
    ));
    let small = Limits {
        body: 900,
        ..Limits::CONNECTION
    };
    assert!(matches!(
        Message::read(&bytes, small),
        Err(Malformed::TooLarge)
    ));
    assert!(Message::read(&bytes, Limits::CONNECTION).unwrap().is_some());
}
