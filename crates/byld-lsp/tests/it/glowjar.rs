//! Glowjar's channel (RFC-0077 §8), end to end: the server is started as an
//! editor starts it, a test plays the editor over its standard streams and
//! plays Glowjar over the channel's socket, and each path of the relay is
//! followed from one side to the other.

#![cfg(unix)]

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::client::{Client, uri};

const PATIENCE: Duration = Duration::from_secs(60);

/// A project folder of the test's own.
struct Project(PathBuf);

impl Project {
    fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("byld-lsp-jar-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("src")).unwrap();
        std::fs::write(
            dir.join("byard.toml"),
            "[project]\nname = \"jar\"\nentry = \"src/main.byd\"\n",
        )
        .unwrap();
        std::fs::write(dir.join("src/main.byd"), MAIN).unwrap();
        Self(dir.canonicalize().unwrap())
    }

    fn file(&self) -> PathBuf {
        self.0.join("src/main.byd")
    }
}

impl Drop for Project {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

const MAIN: &str = "View Main() {\n    Column #[p: 8] {\n        Text(\"rows\")\n    }\n}\n\npreview \"plain\" { Main() }\n";

/// An editor with everything a VS Code with the Byard extension has.
fn editor(project: &Project) -> Client {
    editor_with(
        project,
        json!({ "applyEdit": true }),
        json!({ "showDocument": { "support": true } }),
        json!({ "cursor": true, "reveal": true }),
    )
}

#[allow(clippy::needless_pass_by_value)]
fn editor_with(project: &Project, workspace: Value, window: Value, glowjar: Value) -> Client {
    Client::start_with(json!({
        "capabilities": { "workspace": workspace, "window": window },
        "clientInfo": { "name": "Test Editor", "version": "1.0" },
        "rootUri": uri(&project.0),
        "initializationOptions": { "glowjar": glowjar }
    }))
}

/// The test playing Glowjar on the channel.
struct Jar {
    stream: UnixStream,
    messages: Receiver<Value>,
    pending: Vec<Value>,
    next_id: i64,
}

impl Jar {
    /// Connects to the server whose file is in `dir`, and says hello for
    /// `project`. Answers the server's welcome.
    fn connect(dir: &Path, project: &Path) -> (Self, Value) {
        let mut jar = Self::open(dir);
        let welcome = jar.request(
            "byld/hello",
            json!({ "channel": [1, 1], "client": "glowjar", "version": "test", "project": project }),
        );
        (jar, welcome)
    }

    fn open(dir: &Path) -> Self {
        let file = wait_for_file(dir);
        let server: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        let endpoint = server["endpoint"].as_str().unwrap();
        let stream = UnixStream::connect(endpoint).unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let (tx, messages) = channel();
        std::thread::spawn(move || {
            while let Some(message) = read_message(&mut reader) {
                if tx.send(message).is_err() {
                    break;
                }
            }
        });
        Self {
            stream,
            messages,
            pending: Vec::new(),
            next_id: 1,
        }
    }

    fn send(&mut self, message: &Value) {
        let body = message.to_string();
        write!(self.stream, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
        self.stream.flush().unwrap();
    }

    /// Sends a request; its id.
    #[allow(clippy::needless_pass_by_value)]
    fn ask(&mut self, method: &str, params: Value) -> i64 {
        let id = self.next_id;
        self.next_id += 1;
        self.send(&json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params }));
        id
    }

    /// The answer to request `id`: its `result`, or its `error`.
    fn answer(&mut self, id: i64) -> Result<Value, Value> {
        let message = self.wait(|m| m.get("method").is_none() && m["id"] == json!(id));
        match message.get("error") {
            Some(error) => Err(error.clone()),
            None => Ok(message["result"].clone()),
        }
    }

    fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.ask(method, params);
        self.answer(id)
            .unwrap_or_else(|e| panic!("{method} was refused: {e}"))
    }

    /// The next notification of `method`.
    fn notification(&mut self, method: &str) -> Value {
        self.wait(|m| m["method"] == method && m.get("id").is_none())["params"].clone()
    }

    fn wait(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + PATIENCE;
        loop {
            if let Some(at) = self.pending.iter().position(&wanted) {
                return self.pending.remove(at);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let message = self
                .messages
                .recv_timeout(left)
                .expect("the server said nothing to Glowjar in time");
            self.pending.push(message);
        }
    }
}

fn wait_for_file(dir: &Path) -> PathBuf {
    let deadline = Instant::now() + PATIENCE;
    loop {
        if let Some(file) = std::fs::read_dir(dir).ok().and_then(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|e| e.path())
                .find(|p| p.extension().is_some_and(|x| x == "json"))
        }) {
            return file;
        }
        assert!(
            Instant::now() < deadline,
            "the server wrote no channel file in {}",
            dir.display()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn read_message(from: &mut impl BufRead) -> Option<Value> {
    let mut length = None;
    loop {
        let mut line = String::new();
        if from.read_line(&mut line).ok()? == 0 {
            return None;
        }
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some(n) = line.strip_prefix("Content-Length:") {
            length = n.trim().parse::<usize>().ok();
        }
    }
    let mut body = vec![0; length?];
    from.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

fn at(line: u32, character: u32) -> Value {
    json!({ "line": line, "character": character })
}

/// The edit Glowjar sends: `p: 8` to `p: 16` in version `version`.
fn padding_edit(file: &Path, version: i64) -> Value {
    json!({
        "label": "Set p",
        "edit": { "documentChanges": [{
            "textDocument": { "uri": uri(file), "version": version },
            "edits": [{ "range": { "start": at(1, 16), "end": at(1, 17) }, "newText": "16" }]
        }] }
    })
}

#[test]
fn glowjar_sees_the_editors_buffers_and_edits_land_in_them() {
    let project = Project::new("buffers");
    let file = project.file();
    let mut editor = editor(&project);
    editor.open(&file, MAIN);
    let (mut jar, welcome) = Jar::connect(&editor.channel_dir(), &project.0);
    assert_eq!(welcome["channel"], json!([1, 1]));
    assert_eq!(welcome["server"], "byld-lsp");
    assert_eq!(welcome["editor"]["name"], "Test Editor");
    assert_eq!(welcome["editor"]["applyEdit"], true);
    assert_eq!(welcome["roots"], json!([project.0]));
    assert_eq!(welcome["documents"][0]["text"], MAIN);
    assert_eq!(welcome["documents"][0]["version"], 1);

    // Typing in the editor reaches Glowjar as the same ranges, in order.
    editor.edit(
        &file,
        2,
        &[json!({ "range": { "start": at(2, 14), "end": at(2, 18) }, "text": "items" })],
    );
    let changed = jar.notification("byld/didChange");
    assert_eq!(changed["version"], 2);
    assert_eq!(changed["contentChanges"][0]["text"], "items");

    // Glowjar's edit goes to the editor as `workspace/applyEdit`, made in its
    // buffer (one undo step there), and the editor's answer comes back.
    let id = jar.ask("byld/applyEdit", padding_edit(&file, 2));
    let request = editor.server_request("workspace/applyEdit");
    assert_eq!(request["params"], padding_edit(&file, 2));
    editor.edit(
        &file,
        3,
        &[json!({ "range": { "start": at(1, 16), "end": at(1, 17) }, "text": "16" })],
    );
    editor.answer(&request, json!({ "applied": true }));
    assert_eq!(jar.answer(id).unwrap(), json!({ "applied": true }));
    let changed = jar.notification("byld/didChange");
    assert_eq!(changed["version"], 3);

    // An edit computed on a text the user has typed into since is the
    // editor's to refuse, and Glowjar hears why.
    let id = jar.ask("byld/applyEdit", padding_edit(&file, 2));
    let request = editor.server_request("workspace/applyEdit");
    editor.answer(
        &request,
        json!({ "applied": false, "failureReason": "version 2 is not 3" }),
    );
    assert_eq!(
        jar.answer(id).unwrap(),
        json!({ "applied": false, "failureReason": "version 2 is not 3" })
    );

    // A document whose change was missed is asked for whole.
    let text = jar.request("byld/documentText", json!({ "uri": uri(&file) }));
    assert_eq!(text["version"], 3);
    assert!(text["text"].as_str().unwrap().contains("p: 16"));
    assert!(text["text"].as_str().unwrap().contains("Text(\"items\")"));

    // Closing it in the editor hands the file back to the disk.
    editor.close(&file);
    assert_eq!(jar.notification("byld/didClose")["uri"], uri(&file));
    let none = jar.request("byld/documentText", json!({ "uri": uri(&file) }));
    assert_eq!(none, Value::Null);
}

#[test]
fn the_cursor_and_the_selection_follow_each_other() {
    let project = Project::new("cursor");
    let file = project.file();
    let mut editor = editor(&project);
    editor.open(&file, MAIN);
    let (mut jar, _) = Jar::connect(&editor.channel_dir(), &project.0);

    // The plugin's cursor reaches Glowjar as it was sent.
    let cursor = json!({ "textDocument": { "uri": uri(&file) }, "position": at(2, 15) });
    editor.notify("byld/cursor", cursor.clone());
    assert_eq!(jar.notification("byld/cursor"), cursor);

    // A selection in Glowjar is shown by the editor, without the focus.
    let range = json!({ "start": at(2, 8), "end": at(2, 20) });
    let id = jar.ask(
        "byld/reveal",
        json!({ "uri": uri(&file), "range": range, "takeFocus": false }),
    );
    let request = editor.server_request("window/showDocument");
    assert_eq!(request["params"]["uri"], uri(&file));
    assert_eq!(request["params"]["selection"], range);
    assert_eq!(request["params"]["takeFocus"], false);
    assert_eq!(request["params"]["external"], false);
    editor.answer(&request, json!({ "success": true }));
    assert_eq!(jar.answer(id).unwrap(), "showDocument");

    // An editor that shows nothing falls back to the plugin's notification.
    let id = jar.ask(
        "byld/reveal",
        json!({ "uri": uri(&file), "range": range, "takeFocus": true }),
    );
    let request = editor.server_request("window/showDocument");
    editor.answer(&request, json!({ "success": false }));
    assert_eq!(jar.answer(id).unwrap(), "notification");
    let reveal = editor.server_notification("byld/reveal");
    assert_eq!(reveal["range"], range);
    assert_eq!(reveal["takeFocus"], true);
}

#[test]
fn an_editor_without_the_plugin_loses_only_the_cursor() {
    let project = Project::new("plain");
    let file = project.file();
    // A plain editor: standard capabilities, no `initializationOptions`.
    let mut editor = Client::start_with(json!({
        "capabilities": {
            "workspace": { "applyEdit": true },
            "window": { "showDocument": { "support": true } }
        },
        "rootUri": uri(&project.0)
    }));
    editor.open(&file, MAIN);
    let (mut jar, welcome) = Jar::connect(&editor.channel_dir(), &project.0);
    assert_eq!(welcome["editor"]["cursor"], false);
    assert_eq!(welcome["editor"]["reveal"], false);
    assert_eq!(welcome["documents"][0]["text"], MAIN);

    // Edits and showing a place are standard, and work.
    let id = jar.ask("byld/applyEdit", padding_edit(&file, 1));
    let request = editor.server_request("workspace/applyEdit");
    editor.answer(&request, json!({ "applied": true }));
    assert_eq!(jar.answer(id).unwrap()["applied"], true);
    let range = json!({ "start": at(0, 0), "end": at(0, 4) });
    let id = jar.ask(
        "byld/reveal",
        json!({ "uri": uri(&file), "range": range, "takeFocus": true }),
    );
    let request = editor.server_request("window/showDocument");
    editor.answer(&request, json!({ "success": true }));
    assert_eq!(jar.answer(id).unwrap(), "showDocument");
    // So does the lens, which the server serves itself.
    let lenses = editor.request(
        "textDocument/codeLens",
        json!({ "textDocument": { "uri": uri(&file) } }),
    );
    assert_eq!(lenses.as_array().unwrap().len(), 2);
}

#[test]
fn an_editor_that_takes_no_edits_or_reveals_says_so() {
    let project = Project::new("bare");
    let file = project.file();
    let mut editor = editor_with(&project, json!({}), json!({}), json!({}));
    editor.open(&file, MAIN);
    let (mut jar, _) = Jar::connect(&editor.channel_dir(), &project.0);
    let id = jar.ask("byld/applyEdit", padding_edit(&file, 1));
    let refused = jar.answer(id).unwrap_err();
    assert!(
        refused["message"]
            .as_str()
            .unwrap()
            .contains("workspace/applyEdit"),
        "{refused}"
    );
    let range = json!({ "start": at(0, 0), "end": at(0, 4) });
    let shown = jar.request(
        "byld/reveal",
        json!({ "uri": uri(&file), "range": range, "takeFocus": true }),
    );
    assert_eq!(shown, "unsupported");
}

#[test]
fn a_glowjar_of_another_major_version_is_refused_naming_both() {
    let project = Project::new("major");
    let editor = editor(&project);
    let mut jar = Jar::open(&editor.channel_dir());
    let id = jar.ask(
        "byld/hello",
        json!({ "channel": [2, 0], "client": "glowjar", "version": "9.0.0", "project": project.0 }),
    );
    let refused = jar.answer(id).unwrap_err();
    assert_eq!(refused["code"], -32100);
    assert_eq!(
        refused["message"],
        "byld-lsp speaks channel 1.1 and Glowjar speaks 2.0"
    );
    assert_eq!(
        refused["data"],
        json!({ "server": [1, 1], "client": [2, 0] })
    );
    // Before a hello, nothing else is answered.
    let mut early = Jar::open(&editor.channel_dir());
    let id = early.ask("byld/documentText", json!({ "uri": "file:///x.byd" }));
    assert_eq!(early.answer(id).unwrap_err()["code"], -32101);
}

#[test]
fn open_in_glowjar_shows_in_the_connected_one_or_starts_one() {
    let project = Project::new("show");
    let file = project.file();
    // A stand-in for Glowjar that writes down how it was started.
    let started = project.0.join("started.txt");
    let fake = project.0.join("fake-glowjar.sh");
    std::fs::write(
        &fake,
        format!("#!/bin/sh\necho \"$@\" > '{}'\n", started.display()),
    )
    .unwrap();
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut editor = editor_with(
        &project,
        json!({ "applyEdit": true }),
        json!({}),
        json!({ "path": fake }),
    );
    editor.open(&file, MAIN);
    assert_eq!(
        editor.capabilities["executeCommandProvider"]["commands"],
        json!(["byld.glowjar.show"])
    );

    // The lens above the preview carries what the command needs.
    let lenses = editor.request(
        "textDocument/codeLens",
        json!({ "textDocument": { "uri": uri(&file) } }),
    );
    let lens = &lenses[1];
    assert_eq!(lens["command"]["title"], "Open in Glowjar");
    let argument = lens["command"]["arguments"][0].clone();
    assert_eq!(argument["preview"], "Main/plain");
    assert_eq!(argument["line"], 6);

    // No Glowjar connected: one is started on the file, at the line.
    let shown = editor.request(
        "workspace/executeCommand",
        json!({ "command": "byld.glowjar.show", "arguments": [argument] }),
    );
    assert_eq!(shown, "started");
    let deadline = Instant::now() + PATIENCE;
    while !started.exists() {
        assert!(Instant::now() < deadline, "the stand-in was not started");
        std::thread::sleep(Duration::from_millis(10));
    }
    let deadline = Instant::now() + PATIENCE;
    let args = loop {
        let text = std::fs::read_to_string(&started).unwrap();
        if text.ends_with('\n') || Instant::now() > deadline {
            break text;
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(args.trim(), file.display().to_string());

    // The Glowjar it started is told where to look once it says hello.
    let (mut jar, _) = Jar::connect(&editor.channel_dir(), &project.0);
    let show = jar.notification("byld/show");
    assert_eq!(
        (show["preview"].as_str(), show["line"].as_u64()),
        (Some("Main/plain"), Some(6))
    );

    // A connected Glowjar whose project holds the file is asked instead.
    let shown = editor.request(
        "workspace/executeCommand",
        json!({ "command": "byld.glowjar.show", "arguments": [argument] }),
    );
    assert_eq!(shown, "connected");
    let show = jar.notification("byld/show");
    assert_eq!(show["preview"], "Main/plain");
    assert_eq!(show["uri"], uri(&file));

    // A setting that names no file finds nothing, and says what installs it.
    editor.notify(
        "workspace/didChangeConfiguration",
        json!({ "settings": { "byld": { "glowjar": { "path": project.0.join("none") } } } }),
    );
    let other = Project::new("show-other");
    let elsewhere = json!({ "uri": uri(&other.file()), "line": 0 });
    let id_answer = editor.request_error(
        "workspace/executeCommand",
        json!({ "command": "byld.glowjar.show", "arguments": [elsewhere] }),
    );
    assert_eq!(id_answer["code"], -32102);
    let message = id_answer["message"].as_str().unwrap();
    assert!(
        message.contains("cargo install glowjar --version"),
        "{message}"
    );
}

#[test]
fn the_channels_files_go_when_the_server_exits() {
    let project = Project::new("exit");
    let editor = editor(&project);
    let dir = editor.channel_dir();
    let file = wait_for_file(&dir);
    let server: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    let endpoint = PathBuf::from(server["endpoint"].as_str().unwrap());
    assert!(endpoint.exists());
    assert_eq!(endpoint.parent(), Some(dir.as_path()));
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
    editor.exit();
    assert!(!file.exists(), "{} is still there", file.display());
    assert!(!endpoint.exists(), "{} is still there", endpoint.display());
}

#[test]
fn an_editor_can_keep_the_channel_closed() {
    let project = Project::new("closed");
    let mut editor = editor_with(&project, json!({}), json!({}), json!({ "channel": false }));
    // A round trip, so the server is past `initialized`.
    let _ = editor.request(
        "textDocument/codeLens",
        json!({ "textDocument": { "uri": uri(&project.file()) } }),
    );
    let dir = editor.channel_dir();
    let listed = std::fs::read_dir(&dir).map_or(0, Iterator::count);
    assert_eq!(listed, 0);
    // With no channel to listen to, the server still answers the editor
    // after its first request.
    for _ in 0..3 {
        let lenses = editor.request(
            "textDocument/codeLens",
            json!({ "textDocument": { "uri": uri(&project.file()) } }),
        );
        assert!(lenses.is_null() || lenses.is_array(), "{lenses}");
    }
}

#[test]
fn glowjar_asks_the_language_features_of_the_files_it_edits_itself() {
    let project = Project::new("language");
    let file = project.file();
    let other = project.0.join("src/parts.byd");
    std::fs::write(&other, "View Part() { Text(\"part\") }\n").unwrap();
    let mut editor = editor(&project);
    let (mut jar, welcome) = Jar::connect(&editor.channel_dir(), &project.0);
    assert_eq!(welcome["channel"], json!([1, 1]));

    // A file the editor does not have open: Glowjar hands it its text, and
    // the diagnostics come back to Glowjar, not to the editor.
    let broken = "View Main() {\n    Txt(\"rows\")\n}\n";
    jar.send(&json!({ "jsonrpc": "2.0", "method": "byld/glowjarOpen",
        "params": { "uri": uri(&file), "version": 1, "text": broken } }));
    let diagnostics = jar.notification("byld/diagnostics");
    assert_eq!(diagnostics["uri"], uri(&file));
    let found = diagnostics["diagnostics"].as_array().unwrap();
    assert!(
        found.iter().any(|d| d["range"]["start"]["line"] == 1),
        "{found:?}"
    );

    // Its text is Glowjar's: a second Glowjar is not told it is open.
    let (mut second, welcome) = Jar::connect(&editor.channel_dir(), &project.0);
    assert_eq!(welcome["documents"], json!([]));
    assert_eq!(
        second.request("byld/documentText", json!({ "uri": uri(&file) })),
        Value::Null
    );

    // A change is read again.
    jar.send(&json!({ "jsonrpc": "2.0", "method": "byld/glowjarChange",
        "params": { "uri": uri(&file), "version": 2, "text": MAIN } }));
    let clean = jar.wait(|m| {
        m["method"] == "byld/diagnostics"
            && m["params"]["uri"] == uri(&file)
            && m["params"]["diagnostics"]
                .as_array()
                .is_some_and(|d| d.iter().all(|d| !crate::client::is_error(d)))
    });
    assert_eq!(clean["params"]["uri"], uri(&file));

    // The protocol's own requests answer from that text.
    let doc = json!({ "uri": uri(&file) });
    let hover = jar.request(
        "textDocument/hover",
        json!({ "textDocument": doc, "position": at(1, 5) }),
    );
    assert!(hover.to_string().contains("Column"), "{hover}");
    let completion = jar.request(
        "textDocument/completion",
        json!({ "textDocument": doc, "position": at(2, 8) }),
    );
    assert!(completion.to_string().contains("\"Text\""), "{completion}");
    let help = jar.request(
        "textDocument/signatureHelp",
        json!({ "textDocument": doc, "position": at(2, 13) }),
    );
    assert!(help.is_object(), "{help}");
    // A view's name goes to the view.
    let calls = "View Main() {\n    Part()\n}\n\nView Part() {\n    Text(\"part\")\n}\n";
    jar.send(&json!({ "jsonrpc": "2.0", "method": "byld/glowjarChange",
        "params": { "uri": uri(&file), "version": 3, "text": calls } }));
    let definition = jar.request(
        "textDocument/definition",
        json!({ "textDocument": doc, "position": at(1, 6) }),
    );
    assert_eq!(definition["range"]["start"]["line"], 4, "{definition}");
    let format = jar.request(
        "textDocument/formatting",
        json!({ "textDocument": doc, "options": { "tabSize": 4, "insertSpaces": true } }),
    );
    assert!(format.is_array() || format.is_null(), "{format}");

    // The editor opening it makes its text the editor's again, and closing
    // it in Glowjar then changes nothing.
    editor.open(&file, MAIN);
    assert_eq!(jar.notification("byld/didOpen")["uri"], uri(&file));
    jar.send(&json!({ "jsonrpc": "2.0", "method": "byld/glowjarChange",
        "params": { "uri": uri(&file), "version": 4, "text": broken } }));
    let text = jar.request("byld/documentText", json!({ "uri": uri(&file) }));
    assert_eq!(text["text"], MAIN);
    let _ = (other, &mut second);
}
