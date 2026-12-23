# Desktop applications and images

Declare `services = ["Apps"]` under `[desktop]` in `byard.toml` and use `inject Apps as apps`.
The controller provides these methods.

| Expression | Answer |
| --- | --- |
| `apps.status()` | state stream of `ServiceStatus` |
| `apps.list()` | state stream of `List<App>` |
| `apps.search(query, limit)` | `List<App>` with an optional integer limit |
| `apps.find(app_id)` | `App?` |
| `apps.launch(id, action)` | unit, with an optional action id |

An application has text fields `id`, `name`, `generic`, `comment` and `icon`, a list of
category strings in `categories` and a list of records in `actions`. Each action has text
fields `id`, `name` and `icon`. Only an installed id can be launched. The service is
available on Linux and can be played from a scene on any system.

`Image(app.icon)` accepts desktop image sources when the desktop extension is present.
A themed source starts with `icon:`. The `color` property supplies the tint for a name ending
in `-symbolic`. A `picture:` source identifies pixels owned by the service. Treat these
sources as temporary and save the application id instead.
