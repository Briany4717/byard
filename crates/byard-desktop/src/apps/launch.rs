//! Start only the argv of a visible entry, never command text from a view.
use super::entry::{Entry, executable};
use crate::ServiceError;
use byard_dbus::{Message, Value};
use std::collections::BTreeMap;
use std::sync::Arc;
use tokio::task::spawn_blocking;

fn activation(id: &str, action: Option<&str>, token: Option<&str>) -> Message {
    let path = format!("/{}", id.replace('.', "/").replace('-', "_"));
    let method = if action.is_some() {
        "ActivateAction"
    } else {
        "Activate"
    };
    let mut message = Message::call(id, &path, "org.freedesktop.Application", method);
    if let Some(action) = action {
        message = message.arg(action).arg(Value::array("v", Vec::new()));
    }
    message.arg(Value::record(
        token.map(|t| ("activation-token", Value::from(t))),
    ))
}

pub async fn start(entry: Arc<Entry>, action: Option<String>) -> Result<(), ServiceError> {
    if let Some(id) = &action
        && !entry.actions.contains_key(id)
    {
        return Err(ServiceError::Gone {
            id: action.unwrap_or_default(),
        });
    }
    let token = spawn_blocking(byard_core::activation::take)
        .await
        .ok()
        .flatten();
    if entry.dbus
        && let Some(name) = entry.app.id.strip_suffix(".desktop")
        && let Ok(bus) = byard_dbus::session().await
    {
        let message = activation(name, action.as_deref(), token.as_deref());
        match bus.call(message).await {
            Ok(_) => return Ok(()),
            Err(e)
                if matches!(
                    e.name(),
                    Some(
                        "org.freedesktop.DBus.Error.ServiceUnknown"
                            | "org.freedesktop.DBus.Error.UnknownMethod"
                    )
                ) => {}
            Err(e) => return Err(ServiceError::refused(e.to_string())),
        }
    }
    spawn_blocking(move || {
        let words = action
            .as_ref()
            .and_then(|a| entry.actions.get(a))
            .unwrap_or(&entry.words);
        let Some(name) = words.first() else {
            return Err(ServiceError::Unavailable {
                service: entry.app.id.trim_end_matches(".desktop").into(),
            });
        };
        if !executable(name) {
            return Err(ServiceError::refused(format!("cannot start {name}")));
        }
        let mut prefix = Vec::<String>::new();
        if std::env::var_os("SYSTEMD_EXEC_PID").is_some()
            || std::env::var_os("XDG_RUNTIME_DIR")
                .is_some_and(|p| std::path::Path::new(&p).join("systemd/private").exists())
        {
            if !executable("systemd-run") {
                return Err(ServiceError::unsupported("systemd-run"));
            }
            let app: String = entry
                .app
                .id
                .trim_end_matches(".desktop")
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '.')
                .take(100)
                .collect();
            let unit = format!(
                "--unit=app-{app}-{:016x}.scope",
                std::hash::BuildHasher::hash_one(&std::hash::RandomState::new(), &entry.app.id)
            );
            prefix.extend(
                [
                    "systemd-run",
                    "--user",
                    "--quiet",
                    "--scope",
                    "--collect",
                    &unit,
                    "--",
                ]
                .map(String::from),
            );
        }
        if entry.terminal {
            if !executable("xdg-terminal-exec") {
                return Err(ServiceError::unsupported("xdg-terminal-exec"));
            }
            prefix.push("xdg-terminal-exec".into());
        }
        let mut env = BTreeMap::new();
        if let Some(token) = token {
            env.insert("XDG_ACTIVATION_TOKEN".into(), token);
        }
        let cwd = (!entry.cwd.is_empty()).then(|| entry.cwd.as_str().into());
        if prefix.is_empty() {
            crate::processes::detached(words, cwd, env)
        } else {
            prefix.extend_from_slice(words);
            crate::processes::detached(&prefix, cwd, env)
        }
    })
    .await
    .map_err(|e| ServiceError::refused(e.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activate_an_action_with_the_token_of_its_press() {
        byard_core::activation::press(|| Some("press".into()));
        let token = byard_core::activation::take();
        assert!(byard_core::activation::take().is_none());
        let call = activation("org.example.my-app", Some("New"), token.as_deref());
        assert_eq!(call.member.as_deref(), Some("ActivateAction"));
        assert_eq!(call.path.as_deref(), Some("/org/example/my_app"));
        assert_eq!(call.body[0].as_str(), Some("New"));
        assert_eq!(call.body[1].signature(), "av");
        assert_eq!(
            call.body[2].get("activation-token").and_then(Value::as_str),
            Some("press")
        );
        let plain = activation("org.example.App", None, None);
        assert_eq!(plain.member.as_deref(), Some("Activate"));
        assert_eq!(plain.body[0].signature(), "a{sv}");
    }
}

#[cfg(test)]
#[tokio::test]
async fn a_private_application_receives_its_action() {
    use byard_dbus::{Ask, Connection, Fault, testing::PrivateBus};
    let scratch = crate::paths::tests::Scratch::new("activation-bus");
    if let Err(e) = std::os::unix::net::UnixListener::bind(scratch.0.join("probe")) {
        eprintln!("skipped: cannot start a private bus here: {e}");
        return;
    }
    let Some(private) = PrivateBus::start() else {
        return;
    };
    let application = Connection::open(&private.address()).await.unwrap();
    let client = Connection::open(&private.address()).await.unwrap();
    let id = "org.example.Editor";
    let _served = application
        .serve(
            "/org/example/Editor",
            "org.freedesktop.Application",
            "",
            |request| match request.ask {
                Ask::Method("ActivateAction", args)
                    if args.len() == 3
                        && args[0].as_str() == Some("New")
                        && args[2].get("activation-token").and_then(Value::as_str)
                            == Some("fresh") =>
                {
                    Ok(vec![])
                }
                _ => Err(Fault::unknown()),
            },
        )
        .unwrap();
    let mut name = application.own(id).unwrap();
    crate::testing::soon("the application's bus name", name.next())
        .await
        .unwrap();
    client
        .call(activation(id, Some("New"), Some("fresh")))
        .await
        .unwrap();
}
