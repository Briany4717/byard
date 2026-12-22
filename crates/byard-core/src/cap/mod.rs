//! The framework's own capabilities (RFC-0029).
//!
//! A capability is an ordinary [`Controller`](crate::bridge::Controller) that
//! Byard happens to ship, so `inject Http as http` inside a view resolves
//! exactly the way `inject WeatherApi as api` resolves in an app that wrote
//! its own. Nothing here holds a privileged position: the engine `provide`s
//! them by default, and an app that wants a different HTTP client simply never
//! injects this one.
//!
//! Each is behind its own Cargo feature, the `telemetry`/`image` precedent, so
//! an app pays for exactly what it uses. Everything degrades cleanly: no
//! feature, no capability, no dependency.
//!
//! | Feature | Default | Gives |
//! |---|---|---|
//! | `json` | on | [`Json`], and the `.json` field on an HTTP response |
//! | `net` | on | [`Http`] (reqwest + rustls) |
//! | `storage` | on | [`Store`], durable key/value in the OS data dir |
//! | `dialogs` | off | the open and save panels of [`System`] (`rfd`) |
//! | `notifications` | off | the XDG notification portal client behind `System.notify` (Linux) |

#[cfg(feature = "net")]
pub mod http;
#[cfg(feature = "json")]
pub mod json;
#[cfg(any(
    all(unix, not(target_os = "macos"), feature = "notifications"),
    all(test, unix, feature = "notifications")
))]
mod linux_portal;
#[cfg(feature = "storage")]
pub mod store;
pub mod system;

#[cfg(feature = "net")]
pub use http::Http;
#[cfg(feature = "json")]
pub use json::Json;

/// The shape every capability's `err` arm receives (RFC-0029 §2): a record
/// with a machine-readable `kind` and a human-readable `message`, so a view
/// can branch on the first and show the second.
///
/// Lives here, not in one capability, because every capability answers with
/// it, including the ones that do not need JSON.
#[must_use]
pub fn error(kind: &str, message: &str) -> crate::bridge::HostValue {
    crate::bridge::HostValue::Record(vec![
        (
            "kind".to_string(),
            crate::bridge::HostValue::Str(kind.to_string()),
        ),
        (
            "message".to_string(),
            crate::bridge::HostValue::Str(message.to_string()),
        ),
    ])
}
#[cfg(feature = "storage")]
pub use store::{Store, data_dir};
pub use system::System;

/// The type names the framework reserves for its own capabilities
/// (RFC-0029 §7).
///
/// Listed unconditionally, not per feature. A name has to mean the same thing
/// in every build, otherwise an app that compiles with `--no-default-features`
/// and defines its own `Http` would break the moment someone turned the
/// feature back on, and the failure would look like a dependency problem
/// rather than a name collision.
pub const RESERVED_NAMES: &[&str] = &["Http", "Json", "Store", "Timer", "System"];

/// The capability names this build actually **provides**, as opposed to those
/// it merely reserves (RFC-0029 §7, §8).
///
/// The two lists differ, and the difference matters to anything that reasons
/// about a name without wanting to instantiate the thing behind it. `Timer` is
/// reserved but has no controller (a timer is a language effect, not an
/// injectable service), and a build with `--no-default-features` reserves every
/// name while providing none.
///
/// Exists so a caller can tell "this is checkable" from "this is merely spoken
/// for" without building a registry.
#[must_use]
pub fn provided_names() -> Vec<&'static str> {
    // Written as a filter over the reserved list rather than as a list of its
    // own, so a name can never appear here without being reserved.
    RESERVED_NAMES
        .iter()
        .copied()
        .filter(|name| match *name {
            "Json" => cfg!(feature = "json"),
            "Http" => cfg!(feature = "net"),
            "Store" => cfg!(feature = "storage"),
            "System" => true,
            // `Timer` is reserved because `every`/`after` own the word; there
            // is no controller behind it and never will be.
            _ => false,
        })
        .collect()
}

/// Whether `name` is reserved for a built-in capability.
#[must_use]
pub fn is_reserved(name: &str) -> bool {
    RESERVED_NAMES.contains(&name)
}

/// One method of a built-in capability, as `byard check` holds a call to it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CapabilityMethod {
    /// The name a view calls it by.
    pub name: &'static str,
    /// How many arguments a call has to give.
    pub least: usize,
    /// How many it may give.
    pub most: usize,
}

const fn method(name: &'static str, least: usize, most: usize) -> CapabilityMethod {
    CapabilityMethod { name, least, most }
}

/// The methods of the built-in capability `name`, so a call to one can be
/// checked without instantiating the capability. Empty for any other name.
///
/// Listed whatever the features of the build, like [`RESERVED_NAMES`]: a name
/// means the same thing in every build.
#[must_use]
pub fn methods_of(name: &str) -> &'static [CapabilityMethod] {
    const HTTP: &[CapabilityMethod] = &[
        method("get", 1, 1),
        method("post", 1, 2),
        method("request", 1, 1),
    ];
    const JSON: &[CapabilityMethod] = &[method("parse", 1, 1), method("stringify", 1, 1)];
    const STORE: &[CapabilityMethod] = &[
        method("get", 1, 2),
        method("set", 2, 2),
        method("remove", 1, 1),
        method("keys", 0, 0),
    ];
    const SYSTEM: &[CapabilityMethod] = &[
        method("openUrl", 1, 1),
        method("reveal", 1, 1),
        method("openFile", 0, 1),
        method("saveFile", 0, 1),
        method("pickFolder", 0, 1),
        method("notify", 1, 1),
        method("badge", 0, 1),
        method("progress", 0, 1),
    ];
    match name {
        "Http" => HTTP,
        "Json" => JSON,
        "Store" => STORE,
        "System" => SYSTEM,
        _ => &[],
    }
}

/// The stream method names exposed by the built-in capability `name`, so
/// `byard check` can validate `each`/`done`/`ok` arms without instantiating the
/// capability.
#[must_use]
pub fn stream_methods_of(name: &str) -> &'static [&'static str] {
    let _ = name;
    &[]
}

/// The methods the built-in capability `name` answers, or `None` for a name
/// that is no capability.
///
/// For a check that wants to know whether a method exists without building
/// the capability: an `answer` in a preview (RFC-0077 §7) for a method the
/// capability does not have is an error where it is written. Listed for every
/// reserved name that has a controller, whatever this build provides, for the
/// reason [`RESERVED_NAMES`] is: a name means the same in every build.
#[must_use]
pub fn methods_of(name: &str) -> Option<&'static [&'static str]> {
    match name {
        "Http" => Some(&["get", "post", "request"]),
        "Json" => Some(&["parse", "stringify"]),
        "Store" => Some(&["get", "set", "remove", "keys"]),
        "System" => Some(&[
            "openUrl",
            "reveal",
            "openFile",
            "saveFile",
            "pickFolder",
            "notify",
            "badge",
            "progress",
        ]),
        _ => None,
    }
}

/// The capabilities enabled in this build, ready to register (RFC-0029 §7).
///
/// `app` names the application, which is what decides where [`Store`] writes:
/// two apps must not share a settings file, and a store keyed by anything less
/// stable than the project name would move when the binary did.
///
/// Built here rather than at each host so `byard dev` and a shipped `App`
/// cannot end up offering different sets, which would make an app behave one
/// way under the dev runner and another way when shipped, the single most
/// expensive kind of difference a framework can have.
#[must_use]
pub fn default_registry(app: &str) -> crate::bridge::ControllerRegistry {
    #[allow(unused_mut, unused_variables)]
    let mut registry = crate::bridge::ControllerRegistry::new();
    #[cfg(feature = "json")]
    registry.insert(std::sync::Arc::new(Json));
    #[cfg(feature = "net")]
    registry.insert(std::sync::Arc::new(Http::new()));
    #[cfg(feature = "storage")]
    registry.insert(std::sync::Arc::new(Store::for_app(app)));
    registry.insert(std::sync::Arc::new(System::new()));
    registry
}

/// Points the registry's `System` at the project's `[system] open_schemes`:
/// the schemes `system.openUrl` may open besides `http` and `https`.
///
/// A registry without `System` (an app that opted out of the defaults) is left
/// alone, like [`configure_http`].
pub fn configure_system(registry: &mut crate::bridge::ControllerRegistry, open_schemes: &[String]) {
    configure_system_with(registry, open_schemes, None);
}

/// Points the registry's `System` at `[system] open_schemes` and attaches
/// `bridge` for notifications, dock/taskbar badges, progress and native panels
/// (RFC-0073 §5).
///
/// A registry without `System` is left alone.
pub fn configure_system_with(
    registry: &mut crate::bridge::ControllerRegistry,
    open_schemes: &[String],
    bridge: Option<std::sync::Arc<dyn system::SystemBridge>>,
) {
    if registry.contains("System") {
        let mut sys = System::new().with_open_schemes_slice(open_schemes);
        if let Some(bridge) = bridge {
            sys = sys.with_bridge(bridge);
        }
        registry.insert(std::sync::Arc::new(sys));
    }
}

/// Points the registry's built-in `Http` at the project's `[http]` origins:
/// `base_url` for `http.get("/path")`, and each named host for
/// `http.get("name:/path")`.
///
/// A registry without `Http` (an app that opted out of the defaults) is left
/// alone: configuring origins must never bring back a capability the app
/// removed.
pub fn configure_http(
    registry: &mut crate::bridge::ControllerRegistry,
    base_url: Option<&str>,
    hosts: &[(String, String)],
) {
    #[cfg(feature = "net")]
    if registry.contains("Http") {
        let http = hosts.iter().fold(
            Http::with_base_url(base_url.unwrap_or_default()),
            |http, (name, origin)| http.with_host(name, origin),
        );
        registry.insert(std::sync::Arc::new(http));
    }
    #[cfg(not(feature = "net"))]
    let _ = (registry, base_url, hosts);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_provided_capability_lists_its_methods_and_answers_each() {
        // A method listed and not answered would let a preview answer a call
        // the app can never make; one answered and not listed would refuse an
        // answer the app needs. Each listed method must get past the
        // capability's own "no method" reply.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("runtime");
        let registry = default_registry("dev.byard.methods-test");
        for name in provided_names() {
            let methods = methods_of(name).unwrap_or_else(|| panic!("{name} lists no methods"));
            let controller = registry
                .id_of(name)
                .and_then(|id| registry.get(id))
                .unwrap_or_else(|| panic!("{name} is not registered"));
            for method in methods {
                // Called with no arguments: every method refuses that with a
                // `bad_argument`, or does something harmless, and none says it
                // does not exist. Panels and notifications are not shown: a
                // headless test has no host for them.
                if matches!(
                    *method,
                    "openFile" | "saveFile" | "pickFolder" | "notify" | "openUrl" | "reveal"
                ) {
                    continue;
                }
                let reply = runtime.block_on(controller.invoke(method, Vec::new()));
                if let Err(crate::bridge::HostValue::Record(fields)) = &reply {
                    let kind = fields.iter().find(|(k, _)| k == "kind").map(|(_, v)| v);
                    assert_ne!(
                        kind,
                        Some(&crate::bridge::HostValue::Str("unknown_method".to_string())),
                        "{name}.{method} is listed and not answered"
                    );
                }
            }
            let unknown = runtime.block_on(controller.invoke("noSuchMethod", Vec::new()));
            assert!(
                unknown.is_err(),
                "{name} answered a method it does not have"
            );
        }
        assert_eq!(methods_of("Timer"), None);
        assert_eq!(methods_of("Stockroom"), None);
    }

    #[test]
    fn the_provided_names_are_exactly_what_the_registry_holds() {
        // Two lists that must describe the same set, maintained separately
        // because one of them has to be answerable without instantiating a
        // controller. As *sets*: the registry's order is its `ControllerId`
        // assignment and is nobody else's business.
        let mut registered: Vec<&str> = default_registry("test").names().collect();
        let mut provided = provided_names();
        registered.sort_unstable();
        provided.sort_unstable();
        assert_eq!(registered, provided);
    }

    #[test]
    fn every_method_listed_for_a_capability_is_one_it_answers() {
        // A list is no URL, key, path or record, so every method that would do
        // something refuses it, and `keys` and `stringify` only read.
        let Ok(runtime) = tokio::runtime::Runtime::new() else {
            panic!("a runtime starts");
        };
        let registry = default_registry("test");
        for name in provided_names() {
            assert!(!methods_of(name).is_empty(), "`{name}` lists its methods");
            let Some(capability) = registry.id_of(name).and_then(|id| registry.get(id)) else {
                panic!("`{name}` is provided");
            };
            for method in methods_of(name) {
                let args = vec![crate::bridge::HostValue::List(Vec::new()); method.most];
                let reply = runtime.block_on(capability.invoke(method.name, args));
                let kind = reply.as_ref().err().and_then(|e| e.field("kind"));
                assert_ne!(
                    kind,
                    Some(&crate::bridge::HostValue::Str("unknown_method".into())),
                    "`{name}` has no method `{}`",
                    method.name
                );
            }
        }
    }

    #[test]
    fn a_reserved_name_is_not_automatically_a_provided_one() {
        // `Timer` is reserved because `every`/`after` own the word, and it has
        // no controller behind it. Anything that treats reserved as provided
        // would call `inject Timer as t` checkable and let a runtime failure
        // through.
        assert!(is_reserved("Timer"));
        assert!(!provided_names().contains(&"Timer"));
    }

    #[test]
    fn every_shipped_capability_uses_a_reserved_name() {
        // The two lists are maintained by hand and describe the same set, so
        // this is the assertion that keeps them describing it. A capability
        // registered under an unreserved name could be shadowed by an app's
        // controller and silently stop being the one the docs describe.
        for name in default_registry("test").names() {
            assert!(is_reserved(name), "`{name}` is registered but not reserved");
        }
    }

    #[test]
    fn the_default_set_matches_the_features_this_build_enabled() {
        let names: Vec<&str> = default_registry("test").names().collect();
        #[cfg(feature = "json")]
        assert!(names.contains(&"Json"), "{names:?}");
        #[cfg(feature = "net")]
        assert!(names.contains(&"Http"), "{names:?}");
        #[cfg(not(feature = "json"))]
        assert!(!names.contains(&"Json"), "{names:?}");
    }
}
