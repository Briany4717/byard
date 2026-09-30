---
title: Rust controllers
description: Call your own Rust from a view, asynchronously, with typed results and no serialization layer to write.
---

A controller is a Rust type whose methods a view can call. Use one for
anything the built-in capabilities do not cover: a database, a file format,
an algorithm, a device.

## The Rust half

```rust
use byard::bridge::HostValue;

#[byard::byard_controller]
#[derive(Clone)]
struct Greeter {
    prefix: String,
}

#[byard::byard_controller]
impl Greeter {
    async fn greet(&self, name: String) -> Result<HostValue, HostValue> {
        if name.trim().is_empty() {
            return Err(HostValue::Record(vec![
                ("kind".into(), HostValue::Str("empty_name".into())),
                ("message".into(), HostValue::Str("type a name first".into())),
            ]));
        }
        Ok(HostValue::Record(vec![(
            "text".into(),
            HostValue::Str(format!("{}, {name}!", self.prefix)),
        )]))
    }
}

fn main() -> Result<(), byard::ByardError> {
    byard::App::new(env!("CARGO_MANIFEST_DIR"))
        .title("Greeter")
        .provide(Greeter { prefix: "Hello".into() })
        .run()
}
```

`#[byard::byard_controller]` generates the dispatch: arguments arrive
converted to Rust types, and the method returns a `HostValue` (a record, a
list, a string, a number) that the view reads like any other value.
`App::provide` registers an instance.

## The view half

```byld
View Main() {
    inject Greeter as greeter
    var name = "world"
    var answer = ""

    Column #[gap: 12, p: 24] {
        TextField #[bind: name]
        Button("Greet") => {
            greeter.greet(name)
                ok reply => { answer = reply.text }
                err e => { answer = e.message }
        }
        Text(answer)
    }
}
```

## Threads

A controller's methods are `async` and run on a thread pool, never on the
thread that runs your views, and never on the one that draws. The window
stays responsive however long a method takes; its result is applied at the
start of the next frame, so a frame never sees half an update.

Only `Send` data crosses threads: the controller and the `HostValue`s. A view's
state never leaves its thread.

## Names

The built-in capabilities reserve their names (`Http`, `Json`, `Store`). A
controller cannot take one; `App::without_default_capabilities()` removes
the built-ins entirely, for an app that audits exactly what its views can
reach.
