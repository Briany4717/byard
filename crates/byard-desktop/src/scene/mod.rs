//! A desktop that is a file: what every service says, for a program that is
//! drawn, tested or written where there is no such desktop (RFC-0083 §15).
//!
//! ```json
//! {
//!   "Clock": { "minute": "2026-12-22T09:41:00" },
//!   "Files": { "json": { "bar.json": { "value": { "height": 32 } } } },
//!   "Processes": { "run": { "checkupdates": { "stdout": "a\nb\n" } } }
//! }
//! ```
//!
//! Its keys are services and their methods. A method that takes arguments has
//! one value for each first argument, by that argument. A stream that says how
//! something is (`state`) has the one value it says, and any other the list of
//! its items. What is left out of a record is what its type is when nobody
//! says: nothing, none, an empty list.
//!
//! With a scene no service is started. A call whose answer is not written
//! succeeds, with a value made the same way, and every call that acts is
//! written down for a test to ask about.

use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use byard_compiler::interp::eval::{Reader as Stream, Said, StandIn};
use byard_compiler::util::closest_match;
use byard_core::bridge::HostValue;
use byard_core::bridge::contract::{Answer, Descriptor, Interface, Method, MethodRef, Mode};
use byard_core::cap::json::host_to_json;
use serde_json::Value;

mod called;
mod value;

pub use called::{Called, Expected};

/// The scene that comes with this crate: an ordinary working day.
pub const SAMPLE: &str = "sample";

/// How many calls are remembered when nobody asks about them.
const CALLS: usize = 1024;

/// A desktop played from a file.
pub struct Scene(Arc<Mutex<Stage>>);

struct Stage {
    /// The file it is written in, unless it is [`SAMPLE`].
    file: Option<PathBuf>,
    /// The controllers it may play, by name.
    parts: BTreeMap<String, Part>,
    /// The ones it does: every service, and the app's own it has a word for.
    playing: Vec<String>,
    script: Script,
    /// What the streams that are open have not heard yet.
    news: Vec<News>,
    calls: VecDeque<Called>,
    /// Told each call that acts as it is made.
    echo: Option<fn(&Called)>,
}

struct Part {
    interface: Interface,
    descriptor: Option<&'static Descriptor>,
}

/// What each method says, by controller, method and first argument, which is
/// empty for a method that takes none.
type Script = BTreeMap<(String, String, String), Vec<HostValue>>;

struct News {
    controller: String,
    method: String,
    key: String,
    items: Vec<HostValue>,
}

impl Scene {
    /// The scene `name`: [`SAMPLE`], or a file by its path from `from`. `own`
    /// are the controllers of the program itself, which it may play too.
    ///
    /// # Errors
    ///
    /// Each thing in it that is not so, one a line.
    pub fn open(
        name: &str,
        from: &Path,
        own: impl IntoIterator<Item = Interface>,
    ) -> Result<Self, String> {
        #[cfg(feature = "icons")]
        crate::icons::register();
        let services = crate::offered().iter().filter_map(|descriptor| {
            let interface = Interface::of(descriptor).ok()?;
            Some(Part {
                interface,
                descriptor: Some(descriptor),
            })
        });
        let own = own.into_iter().map(|interface| Part {
            interface,
            descriptor: None,
        });
        // A service is what its name says, whatever the program calls its own.
        let parts: BTreeMap<String, Part> = own
            .chain(services)
            .map(|part| (String::from(&*part.interface.name), part))
            .collect();
        // Whole, for a watcher to know it by when it is not there.
        let file = (name != SAMPLE)
            .then(|| std::path::absolute(from.join(name)))
            .transpose()
            .map_err(|e| format!("`{name}` is no file: {e}"))?;
        let mut stage = Stage {
            file,
            parts,
            playing: Vec::new(),
            script: Script::new(),
            news: Vec::new(),
            calls: VecDeque::new(),
            echo: None,
        };
        stage.script = stage.read()?;
        stage.playing = stage.played();
        Ok(Self(Arc::new(Mutex::new(stage))))
    }

    /// [`open`](Self::open) with the controllers the project in `root` describes.
    ///
    /// # Errors
    ///
    /// As `open`, and when one of them cannot be read.
    pub fn of_project(name: &str, from: &Path, root: &Path) -> Result<Self, String> {
        let own = byard_project::controllers::load(root).map_err(|e| e.to_string())?;
        Self::open(name, from, own.into_values())
    }

    /// Has `echo` told each call that acts, as it is made.
    #[must_use]
    pub fn echoing(self, echo: fn(&Called)) -> Self {
        self.stage().echo = Some(echo);
        self
    }

    /// The file it is written in. None for [`SAMPLE`].
    #[must_use]
    pub fn file(&self) -> Option<PathBuf> {
        self.stage().file.as_deref().map(PathBuf::from)
    }

    /// Reads its file again. The streams that are open hear what is new in it
    /// the next time the program is told to listen
    /// ([`hear_stand_in`](byard_compiler::interp::eval::Interpreter::hear_stand_in)).
    ///
    /// # Errors
    ///
    /// What is wrong with it, and it stays as it was.
    pub fn read_again(&self) -> Result<(), String> {
        let mut stage = self.stage();
        let script = stage.read()?;
        let before = std::mem::replace(&mut stage.script, script);
        let Stage {
            parts,
            script,
            news,
            ..
        } = &mut *stage;
        for ((controller, method, key), items) in script.iter() {
            let at = (controller, method, key);
            let same = before
                .iter()
                .any(|((c, m, k), was)| (c, m, k) == at && was == items);
            if !same && says_how_it_is(parts, controller, method) {
                news.push(News {
                    controller: String::from(controller.as_str()),
                    method: String::from(method.as_str()),
                    key: String::from(key.as_str()),
                    items: Vec::from(&**items),
                });
            }
        }
        stage.playing = stage.played();
        Ok(())
    }

    /// Has it say what `more` has, written as a scene is, from now on: how a
    /// `state` is, what a call answers, and the next items of any other stream.
    ///
    /// # Errors
    ///
    /// Each thing in it that is not so, one a line. Nothing changes then.
    pub fn say(&self, more: &Value) -> Result<(), String> {
        let mut stage = self.stage();
        let said = script(&stage.parts, more).map_err(|wrong| wrong.join("\n"))?;
        let Stage {
            parts,
            script,
            news,
            ..
        } = &mut *stage;
        for ((controller, method, key), items) in said {
            let of = parts
                .get(&controller)
                .and_then(|part| part.interface.method(&method));
            if of.is_some_and(|m| matches!(m.answer, Answer::Each(_))) {
                news.push(News {
                    controller: String::from(controller.as_str()),
                    method: String::from(method.as_str()),
                    key: String::from(key.as_str()),
                    items: Vec::from(&*items),
                });
                if !says_how_it_is(parts, &controller, &method) {
                    continue;
                }
            }
            script.insert((controller, method, key), items);
        }
        Ok(())
    }

    /// Takes the calls that were written down up to the last of `expected`,
    /// which have to be among them in their order.
    ///
    /// # Errors
    ///
    /// Which one is missing, and the calls there were.
    pub fn was_called(&self, expected: &[Expected]) -> Result<(), String> {
        let mut stage = self.stage();
        let calls = stage.calls.make_contiguous();
        match called::find(expected, calls) {
            Ok(read) => {
                stage.calls.drain(..read);
                Ok(())
            }
            Err(missing) => {
                let made: Vec<String> = calls.iter().map(|call| format!("\n    {call}")).collect();
                let made = if made.is_empty() {
                    "\n    (none)".into()
                } else {
                    made.concat()
                };
                Err(format!(
                    "expected the call\n    {missing}\n  and these were made:{made}"
                ))
            }
        }
    }

    /// What answers for the services in a program that plays it.
    #[must_use]
    pub fn stand_in(&self) -> Box<dyn StandIn> {
        Box::new(Playing {
            controllers: Vec::from(&*self.stage().playing),
            scene: self.shared(),
        })
    }

    /// The same scene, for another to hold.
    #[must_use]
    pub fn shared(&self) -> Self {
        Self(Arc::clone(&self.0))
    }

    fn stage(&self) -> MutexGuard<'_, Stage> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Stage {
    fn read(&self) -> Result<Script, String> {
        let (text, name) = match &self.file {
            Some(file) => (
                std::fs::read_to_string(file)
                    .map_err(|e| format!("the scene {} could not be read: {e}", file.display()))?,
                file.display().to_string(),
            ),
            None => (include_str!("sample.json").into(), SAMPLE.into()),
        };
        let mut json: Value = serde_json::from_str(&text).map_err(|e| format!("{name}: {e}"))?;
        // A build with a subset of services plays its part of the built-in day.
        if self.file.is_none()
            && let Value::Object(entries) = &mut json
        {
            entries.retain(|service, _| self.parts.contains_key(service));
        }
        script(&self.parts, &json).map_err(|wrong| {
            let lines: Vec<String> = wrong.iter().map(|w| format!("{name}: {w}")).collect();
            lines.join("\n")
        })
    }

    fn played(&self) -> Vec<String> {
        let has_a_word = |name: &String| self.script.keys().any(|(c, ..)| c == name);
        self.parts
            .iter()
            .filter(|(name, part)| part.descriptor.is_some() || has_a_word(name))
            .map(|(name, _)| String::from(name.as_str()))
            .collect()
    }

    fn method(&self, controller: &str, method: &str) -> Option<(&Interface, &Method)> {
        let interface = &self.parts.get(controller)?.interface;
        Some((interface, interface.method(method)?))
    }

    fn answer(&self, controller: &str, method: &str, args: &[HostValue]) -> Said {
        let Some((interface, of)) = self.method(controller, method) else {
            // The checker has told of a method there is not.
            return Said::Once(Ok(HostValue::Unit));
        };
        let at = (controller.into(), method.into(), key(args));
        let written = self.script.get(&at).map(|items| Vec::from(&**items));
        match &of.answer {
            Answer::Each(_) if written.is_none() && method == "status" => {
                Said::Items(ready(interface, of).into_iter().collect())
            }
            Answer::Each(_) => Said::Items(written.unwrap_or_default()),
            Answer::Once(ty) => Said::Once(Ok(written
                .and_then(|items| items.into_iter().next())
                .unwrap_or_else(|| value::Reader { interface }.left_out(ty, 0)))),
        }
    }
}

/// What `status()` says when the scene does not: that the service works.
fn ready(interface: &Interface, status: &Method) -> Option<HostValue> {
    let Answer::Each(ty) = &status.answer else {
        return None;
    };
    let ready = serde_json::json!({ "state": "ready" });
    value::Reader { interface }.read(ty, &ready, "").ok()
}

/// Whether `method` is a stream that says how something is.
fn says_how_it_is(parts: &BTreeMap<String, Part>, controller: &str, method: &str) -> bool {
    parts
        .get(controller)
        .and_then(|part| part.interface.method(method))
        .is_some_and(|m| m.mode == Some(Mode::State))
}

/// Reads a scene, comparing it with what each controller offers.
fn script(parts: &BTreeMap<String, Part>, json: &Value) -> Result<Script, Vec<String>> {
    let mut script = Script::new();
    let mut wrong = Vec::new();
    let Value::Object(services) = json else {
        return Err(vec![
            "a scene is a record of services, as in { \"Clock\": { \"minute\": \"…\" } }".into(),
        ]);
    };
    for (controller, methods) in services {
        let Some(part) = parts.get(controller) else {
            wrong.push(format!(
                "there is no service `{controller}`{}",
                suggested(controller, parts.keys().map(String::as_str))
            ));
            continue;
        };
        let Value::Object(methods) = methods else {
            wrong.push(format!("{controller}: expected a record of its methods"));
            continue;
        };
        for (name, json) in methods {
            let Some(method) = part.interface.method(name) else {
                let names = part.interface.methods.iter().map(|m| &*m.name);
                wrong.push(format!(
                    "{controller}: there is no method `{name}`{}",
                    suggested(name, names)
                ));
                continue;
            };
            let place = format!("{controller}.{name}");
            let mut add =
                |key: &str, json: &Value, place: &str| match items(part, method, json, place) {
                    Ok(items) => {
                        let at = (controller, name, key);
                        let at = (at.0.as_str().into(), at.1.as_str().into(), at.2.into());
                        script.insert(at, items);
                    }
                    Err(e) => wrong.push(format!("{}: {}", e.place, e.what)),
                };
            match (method.params.first(), json) {
                (None, json) => add("", json, &place),
                (Some(_), Value::Object(by)) => {
                    for (key, json) in by {
                        add(key, json, &format!("{place}(\"{key}\")"));
                    }
                }
                (Some(first), _) => wrong.push(format!(
                    "{place}: it takes `{}`, so what it says is written for each: {{ \"…\": … }}",
                    first.name
                )),
            }
        }
    }
    if wrong.is_empty() {
        Ok(script)
    } else {
        Err(wrong)
    }
}

/// What a method says, from the JSON of it.
fn items(
    part: &Part,
    method: &Method,
    json: &Value,
    place: &str,
) -> Result<Vec<HostValue>, value::Problem> {
    let reader = value::Reader {
        interface: &part.interface,
    };
    match (&method.answer, json) {
        (Answer::Each(ty), Value::Array(items)) if method.mode != Some(Mode::State) => items
            .iter()
            .enumerate()
            .map(|(at, item)| reader.read(ty, item, &format!("{place}[{at}]")))
            .collect(),
        (Answer::Each(_), _) if method.mode != Some(Mode::State) => Err(value::Problem {
            place: place.into(),
            what: "expected the list of its items".into(),
        }),
        (Answer::Each(ty) | Answer::Once(ty), json) => Ok(vec![reader.read(ty, json, place)?]),
    }
}

fn suggested<'a>(name: &str, known: impl Iterator<Item = &'a str>) -> String {
    match closest_match(name, known) {
        Some(near) => format!("; did you mean `{near}`?"),
        None => String::new(),
    }
}

/// What a scene calls a call by: its first argument, a text as it is and a
/// list of them with spaces between.
fn key(args: &[HostValue]) -> String {
    match args.first() {
        None => String::new(),
        Some(HostValue::Str(text)) => String::from(text.as_str()),
        Some(HostValue::List(words)) => {
            let words: Vec<String> = words
                .iter()
                .map(|word| key(std::slice::from_ref(word)))
                .collect();
            words.join(" ")
        }
        Some(other) => host_to_json(other).to_string(),
    }
}

/// A [`Scene`] in a program.
struct Playing {
    controllers: Vec<String>,
    scene: Scene,
}

impl StandIn for Playing {
    fn controllers(&self) -> Vec<&str> {
        self.controllers.iter().map(String::as_str).collect()
    }

    fn call(&mut self, controller: &str, method: &str, args: &[HostValue]) -> Said {
        let mut stage = self.scene.stage();
        let said = stage.answer(controller, method, args);
        if matches!(said, Said::Once(_)) {
            let args = args
                .iter()
                .enumerate()
                .map(|(i, arg)| {
                    if stage
                        .method(controller, method)
                        .is_some_and(|(_, m)| m.is_secret(i))
                    {
                        HostValue::Unit
                    } else {
                        HostValue::clone(arg)
                    }
                })
                .collect();
            let call = Called {
                controller: controller.into(),
                method: method.into(),
                args,
            };
            if let Some(echo) = stage.echo {
                echo(&call);
            }
            if stage.calls.len() == CALLS {
                stage.calls.pop_front();
            }
            stage.calls.push_back(call);
        }
        said
    }

    fn described(&self, controller: &str, method: &str) -> Option<&'static MethodRef> {
        let descriptor = self.scene.stage().parts.get(controller)?.descriptor?;
        descriptor.methods.iter().find(|m| m.name == method)
    }

    fn news(&mut self, readers: &[Stream]) -> Vec<(usize, HostValue)> {
        let news = std::mem::take(&mut self.scene.stage().news);
        let mut told = Vec::new();
        for news in news {
            for (at, reader) in readers.iter().enumerate() {
                if reader.controller == news.controller
                    && reader.method == news.method
                    && key(&reader.args) == news.key
                {
                    let items = news.items.iter();
                    told.extend(items.map(|item| (at, HostValue::clone(item))));
                }
            }
        }
        told
    }
}

#[cfg(test)]
mod tests;
