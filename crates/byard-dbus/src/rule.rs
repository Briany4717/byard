//! Which signals are wanted.

use crate::error::Error;
use crate::message::{Kind, Message};
use crate::names;
use crate::value::Value;

/// The bus's own name, and its interface's.
pub(crate) const BUS: &str = "org.freedesktop.DBus";

/// The bus's own object.
pub(crate) const BUS_PATH: &str = "/org/freedesktop/DBus";

#[derive(Debug, Default, PartialEq)]
enum Where {
    #[default]
    Anywhere,
    At(String),
    Under(String),
}

#[derive(Debug, Default, PartialEq)]
enum First {
    #[default]
    Any,
    Is(String),
    Under(String),
}

/// Which signals a [`Subscription`](crate::Subscription) is for.
///
/// It can ask for signals sent to everybody and for nothing else. What two
/// programs say to each other (`eavesdrop='true'`, `BecomeMonitor`) is not
/// something this crate can ask for: there is no way to write it here, and
/// [`Connection::call`](crate::Connection::call) refuses the bus's own methods
/// that would.
#[derive(Debug, Default, PartialEq)]
pub struct Rule {
    interface: String,
    member: String,
    pub(crate) sender: Option<String>,
    path: Where,
    first: First,
}

impl Rule {
    /// The signals called `member` of `interface`, whoever sends them.
    #[must_use]
    pub fn new(interface: &str, member: &str) -> Self {
        Self {
            interface: interface.into(),
            member: member.into(),
            ..Self::default()
        }
    }

    /// Only those of the program that has the name `sender` when it sends
    /// them, so that no other program can pass for it. The subscription then
    /// also says who has the name (see [`Event::Owner`](crate::Event::Owner)).
    #[must_use]
    pub fn sender(mut self, sender: &str) -> Self {
        self.sender = Some(sender.into());
        self
    }

    /// Only those of the object at `path`.
    #[must_use]
    pub fn path(mut self, path: &str) -> Self {
        self.path = Where::At(path.into());
        self
    }

    /// Only those of the object at `path` and of the ones below it.
    #[must_use]
    pub fn under(mut self, path: &str) -> Self {
        self.path = Where::Under(path.into());
        self
    }

    /// Only those whose first argument is the text `text`.
    #[must_use]
    pub fn first(mut self, text: &str) -> Self {
        self.first = First::Is(text.into());
        self
    }

    /// Only those whose first argument is the name `group` or one that starts
    /// with it and a dot: `org.mpris.MediaPlayer2` for every player.
    #[must_use]
    pub fn first_in(mut self, group: &str) -> Self {
        self.first = First::Under(group.into());
        self
    }

    /// The changes of who owns the name `name`.
    pub(crate) fn owner_of(name: &str) -> Self {
        Self::new(BUS, "NameOwnerChanged")
            .sender(BUS)
            .path(BUS_PATH)
            .first(name)
    }

    /// The name whose owner has to be known to tell whether a signal is of
    /// this rule's sender. The bus's own name never changes hands.
    pub(crate) fn owned_sender(&self) -> Option<&str> {
        self.sender.as_deref().filter(|&sender| sender != BUS)
    }

    /// The rule as the bus reads it.
    ///
    /// # Errors
    ///
    /// [`Error::Invalid`] when a name in it is not one.
    pub(crate) fn text(&self) -> Result<String, Error> {
        let path = match &self.path {
            Where::Anywhere => "/",
            Where::At(path) | Where::Under(path) => path,
        };
        let group = match &self.first {
            First::Under(group) => group,
            _ => "x",
        };
        if !names::is_interface(&self.interface)
            || !names::is_member(&self.member)
            || !self.sender.as_deref().is_none_or(names::is_bus)
            || !names::is_path(path)
            || !names::is_namespace(group)
        {
            return Err(Error::Invalid("a match rule has a name that is not one"));
        }

        let mut text = String::from("type='signal'");
        let mut add = |key: &str, value: &str| {
            text.push(',');
            text.push_str(key);
            text.push_str("='");
            // Inside quotes only a quote means something: it ends them, and
            // `\'` outside them is one.
            for (nth, part) in value.split('\'').enumerate() {
                if nth > 0 {
                    text.push_str("'\\''");
                }
                text.push_str(part);
            }
            text.push('\'');
        };
        if let Some(sender) = &self.sender {
            add("sender", sender);
        }
        add("interface", &self.interface);
        add("member", &self.member);
        match &self.path {
            Where::Anywhere => {}
            Where::At(path) => add("path", path),
            Where::Under(path) => add("path_namespace", path),
        }
        match &self.first {
            First::Any => {}
            First::Is(first) => add("arg0", first),
            First::Under(group) => add("arg0namespace", group),
        }
        Ok(text)
    }

    /// Whether the header of `message` is of a signal this asks for. `owner`
    /// is the unique name of who has the sender's name.
    pub(crate) fn wants(&self, message: &Message, owner: Option<&str>) -> bool {
        let path = message.path.as_deref().unwrap_or_default();
        let from = match self.owned_sender() {
            Some(name) if !name.starts_with(':') => owner,
            _ => self.sender.as_deref(),
        };
        message.kind == Kind::Signal
            && message.member.as_deref() == Some(&self.member)
            && message.interface.as_deref() == Some(&self.interface)
            && (self.sender.is_none() || (from.is_some() && message.sender.as_deref() == from))
            && match &self.path {
                Where::Anywhere => true,
                Where::At(at) => path == at,
                Where::Under(above) => {
                    above == "/"
                        || path
                            .strip_prefix(above.as_str())
                            .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
                }
            }
    }

    /// Whether the arguments of a signal whose header it wants are right too.
    pub(crate) fn accepts(&self, body: &[Value]) -> bool {
        let first = match body.first() {
            Some(Value::Str(text)) => Some(text.as_str()),
            _ => None,
        };
        match &self.first {
            First::Any => true,
            First::Is(text) => first == Some(text),
            First::Under(group) => first
                .and_then(|first| first.strip_prefix(group.as_str()))
                .is_some_and(|rest| rest.is_empty() || rest.starts_with('.')),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn signal(path: &str, sender: &str, first: &str) -> Message {
        Message {
            sender: Some(sender.into()),
            ..Message::signal(path, "org.example.Thing", "Changed").arg(first)
        }
    }

    fn matches(rule: &Rule, message: &Message, owner: Option<&str>) -> bool {
        rule.wants(message, owner) && rule.accepts(&message.body)
    }

    #[test]
    fn a_rule_is_written_as_the_bus_reads_it() {
        let rule = Rule::new("org.example.Thing", "Changed")
            .sender("org.example")
            .path("/a")
            .first("it's");
        assert_eq!(
            rule.text().unwrap(),
            "type='signal',sender='org.example',interface='org.example.Thing',\
             member='Changed',path='/a',arg0='it'\\''s'"
        );
        let group = Rule::new("a.b", "C").under("/x").first_in("org.mpris");
        assert_eq!(
            group.text().unwrap(),
            "type='signal',interface='a.b',member='C',path_namespace='/x',\
             arg0namespace='org.mpris'"
        );
    }

    /// RFC-0083 §3: whatever a rule is made from, it asks for signals and
    /// never to hear what others say to each other.
    #[test]
    fn no_text_makes_a_rule_eavesdrop() {
        let sly = "x',eavesdrop='true";
        for rule in [
            Rule::new(sly, "C"),
            Rule::new("a.b", sly),
            Rule::new("a.b", "C").sender(sly),
            Rule::new("a.b", "C").path(sly),
            Rule::new("a.b", "C").under(sly),
            Rule::new("a.b", "C").first_in(sly),
        ] {
            assert!(matches!(rule.text(), Err(Error::Invalid(_))), "{rule:?}");
        }
        // A first argument may be any text, and stays one.
        assert_eq!(
            Rule::new("a.b", "C").first(sly).text().unwrap(),
            "type='signal',interface='a.b',member='C',arg0='x'\\'',eavesdrop='\\''true'"
        );
    }

    #[test]
    fn a_rule_matches_what_the_bus_would_send() {
        let any = Rule::new("org.example.Thing", "Changed");
        assert!(matches(&any, &signal("/a", ":1.1", "x"), None));
        let other = Rule::new("org.example.Thing", "Gone");
        assert!(!matches(&other, &signal("/a", ":1.1", "x"), None));

        let at = Rule::new("org.example.Thing", "Changed").path("/a");
        assert!(matches(&at, &signal("/a", ":1.1", "x"), None));
        assert!(!matches(&at, &signal("/a/b", ":1.1", "x"), None));
        let under = Rule::new("org.example.Thing", "Changed").under("/a");
        assert!(matches(&under, &signal("/a", ":1.1", "x"), None));
        assert!(matches(&under, &signal("/a/b", ":1.1", "x"), None));
        assert!(!matches(&under, &signal("/ab", ":1.1", "x"), None));

        let first = Rule::new("org.example.Thing", "Changed").first("x");
        assert!(matches(&first, &signal("/a", ":1.1", "x"), None));
        assert!(!matches(&first, &signal("/a", ":1.1", "xy"), None));
        let group = Rule::new("org.example.Thing", "Changed").first_in("a.b");
        assert!(matches(&group, &signal("/a", ":1.1", "a.b"), None));
        assert!(matches(&group, &signal("/a", ":1.1", "a.b.c"), None));
        assert!(!matches(&group, &signal("/a", ":1.1", "a.bc"), None));
    }

    /// Any program can send a signal straight to another, whatever rules that
    /// one has, so who sent it is checked here too.
    #[test]
    fn a_name_is_only_its_owners() {
        let named = Rule::new("org.example.Thing", "Changed").sender("org.example");
        assert!(matches(&named, &signal("/a", ":1.1", "x"), Some(":1.1")));
        assert!(!matches(&named, &signal("/a", ":1.2", "x"), Some(":1.1")));
        assert!(!matches(&named, &signal("/a", ":1.2", "x"), None));
        let unique = Rule::new("org.example.Thing", "Changed").sender(":1.1");
        assert!(matches(&unique, &signal("/a", ":1.1", "x"), None));
        assert!(!matches(&unique, &signal("/a", ":1.2", "x"), None));
    }
}
