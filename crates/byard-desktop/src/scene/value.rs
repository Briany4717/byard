//! A value of a scene, from the JSON it is written in to what the service
//! would have given: compared with the type the service's descriptor says, and
//! with what is left out filled in.

use byard_compiler::util::closest_match;
use byard_core::bridge::HostValue;
use byard_core::bridge::contract::{Case, Field, Interface, Shape, Type};
use serde_json::Value;

/// How deep a value may go before it is not filled in any more. A message
/// between a service and a view goes no deeper.
const DEPTH: u32 = 32;

/// What is wrong with a value, and where in it: `Audio.output.volume`.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Problem {
    pub place: String,
    pub what: String,
}

/// Reads values by the types of one controller.
pub(super) struct Reader<'a> {
    pub interface: &'a Interface,
}

impl Reader<'_> {
    /// `json` as a value of `ty`. `place` is where it is written.
    pub fn read(&self, ty: &Type, json: &Value, place: &str) -> Result<HostValue, Problem> {
        let wrong = || {
            Err(Problem {
                place: place.into(),
                what: format!(
                    "expected {}, and it is {}",
                    self.interface.text(ty),
                    said(json)
                ),
            })
        };
        Ok(match (ty, json) {
            (Type::Any, _) => byard_core::cap::json::json_to_host(json),
            (Type::Nothing | Type::Optional(_), Value::Null) => HostValue::Unit,
            (Type::Optional(inner), _) => self.read(inner, json, place)?,
            (Type::Bool, Value::Bool(b)) => HostValue::Bool(*b),
            (Type::Int(range), Value::Number(n)) => match n.as_i64() {
                Some(n) if (range.min..=range.max).contains(&n) => HostValue::Int(n),
                _ => return wrong(),
            },
            (Type::Float, Value::Number(n)) => HostValue::Float(n.as_f64().unwrap_or_default()),
            (Type::Duration, Value::Number(n)) => match n.as_i64() {
                Some(ms @ 0..) => HostValue::Int(ms),
                _ => return wrong(),
            },
            (Type::Str, Value::String(text)) => HostValue::Str(String::from(text.as_str())),
            (Type::List(of) | Type::Set(of), Value::Array(items)) => HostValue::List(
                items
                    .iter()
                    .enumerate()
                    .map(|(at, item)| self.read(of, item, &format!("{place}[{at}]")))
                    .collect::<Result<_, _>>()?,
            ),
            // As the wire has it: a list of keys with their values.
            (Type::Map(_, of), Value::Object(entries)) => HostValue::List(
                entries
                    .iter()
                    .map(|(key, value)| {
                        let value = self.read(of, value, &format!("{place}.{key}"))?;
                        Ok(record([
                            ("key", HostValue::Str(String::from(key.as_str()))),
                            ("value", value),
                        ]))
                    })
                    .collect::<Result<_, _>>()?,
            ),
            (Type::Named(at), _) => match self.interface.types.get(*at) {
                Some((_, Shape::Record(fields))) => match json {
                    Value::Object(written) => {
                        HostValue::Record(self.fields(fields, written, None, place)?)
                    }
                    _ => return wrong(),
                },
                Some((name, Shape::Enum(cases))) => self.case(name, "case", cases, json, place)?,
                Some((name, Shape::Error(kinds))) => self.case(name, "kind", kinds, json, place)?,
                None => return wrong(),
            },
            _ => return wrong(),
        })
    }

    /// The fields of a record, or of the case that `tag` says.
    fn fields(
        &self,
        fields: &[Field],
        written: &serde_json::Map<String, Value>,
        tag: Option<(&str, &str)>,
        place: &str,
    ) -> Result<Vec<(String, HostValue)>, Problem> {
        let known = |name: &str| {
            fields.iter().any(|f| f.name == name) || tag.is_some_and(|(tag, _)| tag == name)
        };
        if let Some(unknown) = written.keys().find(|name| !known(name)) {
            let near = closest_match(unknown, fields.iter().map(|f| &*f.name));
            return Err(Problem {
                place: place.into(),
                what: match near {
                    Some(near) => {
                        format!("there is no field `{unknown}`; did you mean `{near}`?")
                    }
                    None => format!("there is no field `{unknown}`"),
                },
            });
        }
        let tag = tag.map(|(tag, case)| (tag.into(), HostValue::Str(case.into())));
        let values = fields.iter().map(|field| {
            let value = match written.get(&*field.name) {
                Some(value) => self.read(&field.ty, value, &format!("{place}.{}", field.name))?,
                None => self.left_out(&field.ty, 0),
            };
            Ok((String::from(&*field.name), value))
        });
        tag.into_iter().map(Ok).chain(values).collect()
    }

    /// A case of an enum or a kind of an error: its name when it carries
    /// nothing, or a record with its name under `tag`.
    fn case(
        &self,
        ty: &str,
        tag: &str,
        cases: &[Case],
        json: &Value,
        place: &str,
    ) -> Result<HostValue, Problem> {
        let empty = serde_json::Map::new();
        let (name, written) = match json {
            Value::String(name) => (name.as_str(), &empty),
            Value::Object(written) => match written.get(tag) {
                Some(Value::String(name)) => (name.as_str(), written),
                _ => {
                    return Err(Problem {
                        place: place.into(),
                        what: format!("a `{ty}` says which it is in `{tag}`"),
                    });
                }
            },
            _ => {
                return Err(Problem {
                    place: place.into(),
                    what: format!("expected {ty}, and it is {}", said(json)),
                });
            }
        };
        let Some(case) = cases.iter().find(|case| case.name == name) else {
            let names: Vec<String> = cases.iter().map(|c| format!("`{}`", c.name)).collect();
            return Err(Problem {
                place: place.into(),
                what: format!("`{name}` is no `{ty}`; there are {}", names.join(", ")),
            });
        };
        let fields = self.fields(&case.fields, written, Some((tag, name)), place)?;
        Ok(if case.fields.is_empty() && tag == "case" {
            HostValue::Str(name.into())
        } else {
            HostValue::Record(fields)
        })
    }

    /// What a value of `ty` is when nobody says: nothing, none, an empty list,
    /// and of an enum its first case.
    pub fn left_out(&self, ty: &Type, depth: u32) -> HostValue {
        let filled = |fields: &[Field]| {
            fields
                .iter()
                .map(|field| {
                    let value = self.left_out(&field.ty, depth + 1);
                    (String::from(&*field.name), value)
                })
                .collect::<Vec<_>>()
        };
        match ty {
            _ if depth > DEPTH => HostValue::Unit,
            Type::Nothing | Type::Any | Type::Optional(_) => HostValue::Unit,
            Type::Bool => HostValue::Bool(false),
            Type::Int(range) => HostValue::Int(0.clamp(range.min, range.max)),
            Type::Float => HostValue::Float(0.0),
            Type::Str => HostValue::Str(String::new()),
            Type::Duration => HostValue::Int(0),
            Type::List(_) | Type::Set(_) | Type::Map(..) => HostValue::List(Vec::new()),
            Type::Named(at) => match self.interface.types.get(*at) {
                Some((_, Shape::Record(fields))) => HostValue::Record(filled(fields)),
                Some((_, Shape::Enum(cases))) => match cases.first() {
                    Some(case) if !case.fields.is_empty() => {
                        HostValue::Record(tagged("case", case, filled(&case.fields)))
                    }
                    Some(case) => HostValue::Str(String::from(&*case.name)),
                    None => HostValue::Unit,
                },
                Some((_, Shape::Error(kinds))) => kinds.first().map_or(HostValue::Unit, |kind| {
                    HostValue::Record(tagged("kind", kind, filled(&kind.fields)))
                }),
                None => HostValue::Unit,
            },
        }
    }
}

fn tagged(tag: &str, case: &Case, fields: Vec<(String, HostValue)>) -> Vec<(String, HostValue)> {
    let name = HostValue::Str(String::from(&*case.name));
    std::iter::once((tag.into(), name)).chain(fields).collect()
}

fn record<const N: usize>(fields: [(&str, HostValue); N]) -> HostValue {
    HostValue::Record(fields.map(|(name, value)| (name.into(), value)).into())
}

/// What `json` is, in a sentence about it.
fn said(json: &Value) -> String {
    match json {
        Value::Null => "null".into(),
        Value::Bool(_) | Value::Number(_) => json.to_string(),
        Value::String(text) if text.chars().count() < 40 => format!("{text:?}"),
        Value::String(_) => "a text".into(),
        Value::Array(_) => "a list".into(),
        Value::Object(_) => "a record".into(),
    }
}
