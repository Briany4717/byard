# Desktop applications, images and notifications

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

## Notifications

Declare `services = ["Notifications"]` and use `inject Notifications as server`. The program is then the
one that shows the notifications of the session, on Linux.

| Expression | Answer |
| --- | --- |
| `server.status()` | state stream of `ServiceStatus`, `taken` with an `owner` while another program shows them |
| `server.list()` | state stream of `List<Notification>`, the newest first |
| `server.dismiss(id)` | unit |
| `server.dismissAll()` | unit |
| `server.invoke(id, action)` | unit, with `"default"` for a click on the card |
| `server.reply(id, text)` | unit |
| `server.hold(id, on)` | unit |

A notification has text fields `id`, `app`, `icon`, `summary`, `body`, `category` and `at`, optional texts
`app_id`, `image` and `reply`, a `fresh` boolean, an optional float `progress` from 0 to 1, an `urgency`
that is `low`, `normal` or `critical`, and a list of records in `actions` with `id`, `label` and an
optional `icon`. `icon` and `image` are sources for `Image`, as temporary as those above.
`System.notify` sends a notification and does not need this service.
