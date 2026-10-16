---
title: Networking and storage
description: Fetch JSON over HTTP, repeat work on a timer, and keep data between runs, all from byld.
---

HTTP, JSON, timers and persistent storage are built in. A view reaches them
with `inject`, and every call returns at once: the answer arrives later, in an
`ok` or an `err` arm.

## Fetching data

```byld
View Main() {
    inject Http as http
    var state = "loading"
    var temp = 0.0

    on mount => {
        http.get("https://api.open-meteo.com/v1/forecast?latitude=52.52&longitude=13.41&current=temperature_2m")
            ok res => {
                temp = res.json.current.temperature_2m
                state = "ok"
            }
            err e => { state = "error" }
    }

    when state == "ok" {
        Text("{temp:.0}°") #[size: 48]
    } else {
        Text(state)
    }
}
```

`res.json` is the body parsed as JSON: objects read as records, arrays as
lists. `res.status` is the status code and `res.body` the raw text. `e.kind`
names what failed (`connect`, `timeout`, `http_status`, `decode`,
`transport`, `unknown_host`) and `e.message` says it in words.

| Method | |
|---|---|
| `http.get(url)` | GET |
| `http.post(url, body)` | POST; a record as the body is sent as JSON |
| `http.request({ method:, url:, headers:, body: })` | anything else |

## Where requests go

Name the host once in `byard.toml`, and write only paths in the views:

```toml
[http]
base_url = "https://api.open-meteo.com"

[http.hosts]
air = "https://air-quality-api.open-meteo.com"
```

`http.get("/v1/forecast?...")` goes to `base_url`; `http.get("air:/v1/...")`
goes to the host named `air`. Switching to a staging server, or pointing a
test at a local one, changes one file and no view.

A value typed by the user goes into a URL through `urlEncoded()`, so a `&` or
a `#` in it stays part of the value:

```byld
View Main() {
    inject Http as http
    var query = "Tom & Jerry"
    Button("Search") => {
        http.get("/v1/search?name={query.urlEncoded()}&count=5")
            ok res => {}
            err e => {}
    }
}
```

## Asking again

A screen that fetches in `on mount` should fetch again when its inputs
change; `on change(lat, lon) => load()` does that (see
[Actions](/reference/language/#running-again-when-something-changes)). A
reply's arms see the arguments their function was called with, so a late
answer to an older question can be told apart:

```byld
View Main() {
    inject Http as http
    var query = ""
    var found = 0
    let search = (asked: Str) => {
        http.get("/v1/search?name={asked.urlEncoded()}")
            ok res => {
                if asked == query {
                    found = (res.json.results ?? []).len
                }
            }
            err e => {}
    }
    on change(query) => search(query)
    TextField #[bind: query, placeholder: "Search"]
}
```

## Timers

```byld
View Main() {
    var seconds = 0
    every 1s => seconds++
    Text("{seconds} s")
}
```

`every` repeats while the view is on screen (the first time after one
period, not at once); `after 2s => ...` runs once. Both stop when the view
goes away.

## Storage

```byld
View Main() {
    inject Store as store
    var notes: List<Str> = []

    on mount => {
        store.get("notes", [])
            ok saved => { notes = saved }
            err e => {}
    }

    Button("Add") => {
        notes = notes.push("note {notes.len + 1}")
        store.set("notes", notes)
    }
}
```

`Store` keeps values between runs, in the app's own data folder (named after
the project). The second argument to `get` is what a missing key returns.
`store.remove(key)` deletes one value and `store.keys()` lists them.

## Your own services

For anything that is not HTTP, JSON, a timer or a key-value store (a
database, a file format, a device), write a
[Rust controller](/guides/controllers/). It is called the same way.
