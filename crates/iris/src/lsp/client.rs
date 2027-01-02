//! A language server that is spoken to over its standard streams: its process,
//! the questions it has not answered yet, and what it says by itself.
//!
//! Nothing here waits for the server. What goes to it is written by a thread of
//! its own, so one that is busy holds nobody back, and an answer arrives on the
//! thread that reads it.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStderr, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::time::Duration;

use crossbeam_channel::{Receiver, Sender, unbounded};
use lsp_server::{Message, Notification, Request, RequestId, Response};
use lsp_types::{PublishDiagnosticsParams, ServerCapabilities, WorkspaceEdit};
use serde_json::{Value, json};

use crate::words::{self, Arg, Language};

/// How long a server that was told to end has to do it.
const TO_END: Duration = Duration::from_secs(2);
/// How many of the last lines of its errors are kept, to say why it ended.
const KEPT_LINES: usize = 4;

/// What a question is answered with, or why it was not.
pub type Answer = Box<dyn FnOnce(Result<Value, String>) + Send>;

/// What a server says by itself.
#[derive(Debug)]
pub enum Told {
    /// What is wrong in a file.
    Diagnostics(PublishDiagnosticsParams),
    /// It changed the project's files, as what it was asked for needs.
    Edit(WorkspaceEdit),
    /// It knows more of the files now: their colours are others.
    Refresh,
    /// It is ready, it does another thing, or it is gone.
    Status,
}

/// Who hears what a server says, on the thread that reads it.
pub type Hears = Arc<dyn Fn(&Arc<Client>, Told) + Send + Sync>;

/// How a server is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum State {
    /// It was started, and has not said what it can do.
    #[default]
    Starting,
    /// It answers.
    Ready,
    /// It could not be started, and why.
    NotStarted(String),
    /// It ended, and why.
    Gone(String),
}

/// A language server.
pub struct Client {
    name: String,
    out: Sender<Message>,
    next: AtomicI32,
    waiting: Mutex<HashMap<RequestId, Answer>>,
    state: Mutex<State>,
    /// What it says it is doing, by the name it gave to it.
    doing: Mutex<Vec<(String, String)>>,
    can: OnceLock<Box<ServerCapabilities>>,
    /// What it is told when it asks how it is to be.
    options: Arc<Value>,
    child: Mutex<Option<Child>>,
    ending: AtomicBool,
    said: Mutex<VecDeque<String>>,
    lang: Language,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("name", &self.name)
            .field("state", &self.state())
            .finish_non_exhaustive()
    }
}

fn lock<T>(of: &Mutex<T>) -> MutexGuard<'_, T> {
    // Each change is one assignment, so what a panicking holder left is whole.
    of.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Client {
    /// Starts `program` with `words` for the project in `root`, to be as
    /// `options` say. `hears` is told what it says. One that cannot be started
    /// is [`NotStarted`](State::NotStarted) from the beginning.
    #[must_use]
    pub fn start(
        name: &str,
        program: &Path,
        words: &[String],
        root: &Path,
        options: Arc<Value>,
        hears: Hears,
    ) -> Arc<Self> {
        Self::start_in(Language::En, name, program, words, root, options, hears)
    }

    /// As [`start`](Self::start), with user-facing messages spoken in `lang`.
    #[must_use]
    pub fn start_in(
        lang: Language,
        name: &str,
        program: &Path,
        words: &[String],
        root: &Path,
        options: Arc<Value>,
        hears: Hears,
    ) -> Arc<Self> {
        let (out, to_write) = unbounded();
        let client = Arc::new(Self {
            name: name.to_owned(),
            out,
            next: AtomicI32::new(1),
            waiting: Mutex::default(),
            state: Mutex::default(),
            doing: Mutex::default(),
            can: OnceLock::new(),
            options,
            child: Mutex::default(),
            ending: AtomicBool::new(false),
            said: Mutex::default(),
            lang,
        });
        if let Err(why) = client.run(program, words, root, to_write, hears) {
            let error = why.to_string();
            *lock(&client.state) = State::NotStarted(words::say(
                lang,
                "{name} cannot be started: {error}",
                &[
                    ("name", Arg::from(name)),
                    ("error", Arg::from(error.as_str())),
                ],
            ));
        }
        client
    }

    fn run(
        self: &Arc<Self>,
        program: &Path,
        words: &[String],
        root: &Path,
        to_write: Receiver<Message>,
        hears: Hears,
    ) -> std::io::Result<()> {
        let mut command = Command::new(program);
        crate::programs::with_its_own(&mut command);
        let mut child = command
            .args(words)
            .current_dir(root)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        let streams = (child.stdin.take(), child.stdout.take(), child.stderr.take());
        *lock(&self.child) = Some(child);
        let (Some(stdin), Some(stdout), Some(stderr)) = streams else {
            return Err(std::io::Error::other(words::tr(
                self.lang,
                "it has no streams",
            )));
        };
        let thread = |of: &str| std::thread::Builder::new().name(format!("{} {of}", self.name));
        thread("writer").spawn(move || write(stdin, &to_write))?;
        let weak = Arc::downgrade(self);
        let errors = thread("errors").spawn(move || keep(stderr, &weak))?;
        let weak = Arc::downgrade(self);
        thread("reader").spawn(move || {
            read(stdout, &weak, &hears);
            // Its last words are what says why it ended.
            let _ = errors.join();
            if let Some(client) = weak.upgrade() {
                client.gone();
                hears(&client, Told::Status);
            }
        })?;
        self.initialize(root);
        Ok(())
    }

    /// What it is called.
    #[must_use]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// How it is.
    #[must_use]
    pub fn state(&self) -> State {
        State::clone(&lock(&self.state))
    }

    /// Whether it answers.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        *lock(&self.state) == State::Ready
    }

    /// What it says it can do, once it is ready.
    #[must_use]
    pub fn can(&self) -> Option<&ServerCapabilities> {
        self.can.get().map(Box::as_ref)
    }

    /// What it says it is doing, or the empty text.
    #[must_use]
    pub fn doing(&self) -> String {
        let doing = lock(&self.doing);
        doing
            .last()
            .map(|d| d.1.as_str().to_owned())
            .unwrap_or_default()
    }

    /// Asks it `method` with `params`. `answer` is called on the thread that
    /// reads the server, which it must not hold.
    pub fn ask(
        &self,
        method: &str,
        params: Value,
        answer: impl FnOnce(Result<Value, String>) + Send + 'static,
    ) -> RequestId {
        let id = RequestId::from(self.next.fetch_add(1, Ordering::Relaxed));
        if matches!(*lock(&self.state), State::NotStarted(_) | State::Gone(_)) {
            answer(Err(words::say(
                self.lang,
                "{name} is not running",
                &[("name", Arg::from(self.name.as_str()))],
            )));
            return id;
        }
        lock(&self.waiting).insert(RequestId::clone(&id), Box::new(answer));
        let request = Request {
            id: RequestId::clone(&id),
            method: method.to_owned(),
            params,
        };
        let _ = self.out.send(request.into());
        id
    }

    /// Tells it that nobody waits for the answer to `id` any more.
    pub fn cancel(&self, id: &RequestId) {
        if lock(&self.waiting).remove(id).is_some() {
            self.notify("$/cancelRequest", json!({ "id": id }));
        }
    }

    /// Tells it `method` with `params`.
    pub fn notify(&self, method: &str, params: Value) {
        let method = method.to_owned();
        let _ = self.out.send(Notification { method, params }.into());
    }

    fn initialize(self: &Arc<Self>, root: &Path) {
        let uri = byld_channel::text::uri_of(root);
        let uri = uri.as_ref().map(|uri| uri.as_str());
        let name = root.file_name().unwrap_or_default().to_string_lossy();
        let params = json!({
            "processId": std::process::id(),
            "clientInfo": { "name": "Iris", "version": env!("CARGO_PKG_VERSION") },
            "rootUri": uri,
            "workspaceFolders": [{ "uri": uri, "name": name }],
            "initializationOptions": *self.options,
            "capabilities": capabilities(),
        });
        let weak = Arc::downgrade(self);
        self.ask("initialize", params, move |answer| {
            let Some(client) = weak.upgrade() else {
                return;
            };
            let can = answer
                .ok()
                .and_then(|mut v| serde_json::from_value(v.get_mut("capabilities")?.take()).ok());
            let Some(can) = can else {
                *lock(&client.state) = State::Gone(words::say(
                    client.lang,
                    "{name} gave no answer",
                    &[("name", Arg::from(client.name.as_str()))],
                ));
                return;
            };
            let _ = client.can.set(can);
            client.notify("initialized", json!({}));
            *lock(&client.state) = State::Ready;
        });
    }

    /// It ended: nobody gets an answer, and it is said why unless it was told
    /// to.
    fn gone(&self) {
        let child = lock(&self.child).take();
        let code = child.and_then(|mut child| child.wait().ok()?.code());
        let said = lock(&self.said).make_contiguous().join("\n");
        let why = match (said.as_str(), code) {
            _ if self.ending.load(Ordering::Acquire) => String::new(),
            ("", Some(code)) => words::say(
                self.lang,
                "{name} ended with code {code}",
                &[
                    ("name", Arg::from(self.name.as_str())),
                    ("code", Arg::from(code)),
                ],
            ),
            ("", None) => words::say(
                self.lang,
                "{name} was ended",
                &[("name", Arg::from(self.name.as_str()))],
            ),
            (said, _) => words::say(
                self.lang,
                "{name} ended: {said}",
                &[
                    ("name", Arg::from(self.name.as_str())),
                    ("said", Arg::from(said)),
                ],
            ),
        };
        *lock(&self.state) = State::Gone(why);
        lock(&self.doing).clear();
        let waiting = std::mem::take(&mut *lock(&self.waiting));
        for answer in waiting.into_values() {
            answer(Err(words::say(
                self.lang,
                "{name} is not running",
                &[("name", Arg::from(self.name.as_str()))],
            )));
        }
    }

    /// Does what `message` is for, and gives what is to be told of it.
    fn take(&self, message: Message) -> Option<Told> {
        match message {
            Message::Response(response) => {
                let was_ready = self.is_ready();
                let answer = lock(&self.waiting).remove(&response.id)?;
                answer(match response {
                    Response { error: Some(e), .. } => Err(e.message),
                    Response { result, .. } => Ok(result.unwrap_or_default()),
                });
                // The answer to the first question makes it ready.
                (was_ready != self.is_ready()).then_some(Told::Status)
            }
            Message::Notification(told) => match told.method.as_str() {
                "textDocument/publishDiagnostics" => {
                    let params = serde_json::from_value(told.params).ok()?;
                    Some(Told::Diagnostics(params))
                }
                "$/progress" => self.progress(&told.params).then_some(Told::Status),
                "experimental/serverStatus" => {
                    let bad = told.params["health"] == "error";
                    let says = told.params["message"].as_str().filter(|_| bad);
                    self.does("health", says.map(ToOwned::to_owned));
                    Some(Told::Status)
                }
                _ => None,
            },
            Message::Request(asked) => {
                let (answer, told) = self.answer(&asked.method, asked.params);
                let _ = self.out.send(Response::new_ok(asked.id, answer).into());
                told
            }
        }
    }

    /// What the server is answered when it asks `method`.
    fn answer(&self, method: &str, mut params: Value) -> (Value, Option<Told>) {
        match method {
            "workspace/configuration" => {
                let items = params["items"].as_array().map_or(0, Vec::len);
                let options: Vec<&Value> = (0..items).map(|_| &*self.options).collect();
                (json!(options), None)
            }
            "workspace/applyEdit" => {
                let edit = serde_json::from_value(params["edit"].take()).ok();
                (json!({ "applied": edit.is_some() }), edit.map(Told::Edit))
            }
            "workspace/semanticTokens/refresh" => (Value::Null, Some(Told::Refresh)),
            _ => (Value::Null, None),
        }
    }

    /// Something the server does began, went on or ended. Says whether what is
    /// shown of it is another.
    fn progress(&self, params: &Value) -> bool {
        let token = &params["token"];
        let token = token
            .as_str()
            .map_or_else(|| token.to_string(), ToOwned::to_owned);
        let value = &params["value"];
        let text = |name: &str| value[name].as_str().unwrap_or_default();
        let before = self.doing();
        match value["kind"].as_str() {
            Some("begin") => self.does(&token, Some(text("title").to_owned())),
            Some("report") => {
                let mut doing = lock(&self.doing);
                if let Some((_, says)) = doing.iter_mut().find(|d| d.0 == token) {
                    let title = says.split(": ").next().unwrap_or_default();
                    let now = match (text("message"), value["percentage"].as_u64()) {
                        ("", Some(part)) => format!("{title}: {part}%"),
                        ("", None) => return false,
                        (message, _) => format!("{title}: {message}"),
                    };
                    *says = now;
                }
            }
            _ => self.does(&token, None),
        }
        self.doing() != before
    }

    fn does(&self, token: &str, says: Option<String>) {
        let mut doing = lock(&self.doing);
        doing.retain(|d| d.0 != token);
        doing.extend(says.map(|says| (token.to_owned(), says)));
    }

    /// Has it end: it is told to, and made to when it does not.
    pub fn end(self: &Arc<Self>) {
        if self.ending.swap(true, Ordering::AcqRel) {
            return;
        }
        let weak = Arc::downgrade(self);
        self.ask("shutdown", Value::Null, move |_| {
            if let Some(client) = weak.upgrade() {
                client.notify("exit", Value::Null);
            }
        });
        let client = Arc::clone(self);
        let _ = std::thread::Builder::new()
            .name(format!("{} end", self.name))
            .spawn(move || {
                let until = std::time::Instant::now() + TO_END;
                while std::time::Instant::now() < until && lock(&client.child).is_some() {
                    std::thread::sleep(Duration::from_millis(20));
                }
                client.kill();
            });
    }

    fn kill(&self) {
        if let Some(child) = lock(&self.child).as_mut() {
            crate::programs::end(child);
        }
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Writes what goes to the server until there is nobody left to say more.
fn write(stdin: ChildStdin, messages: &Receiver<Message>) {
    let mut stdin = BufWriter::new(stdin);
    while let Ok(message) = messages.recv() {
        let mut done = message.write(&mut stdin);
        while let (Ok(()), Ok(more)) = (&done, messages.try_recv()) {
            done = more.write(&mut stdin);
        }
        if done.and_then(|()| stdin.flush()).is_err() {
            return;
        }
    }
}

/// Reads what the server writes until it ends, or nobody holds `client`.
fn read(stdout: ChildStdout, client: &Weak<Client>, hears: &Hears) {
    let mut stdout = BufReader::new(stdout);
    while let Ok(Some(message)) = Message::read(&mut stdout) {
        let Some(client) = client.upgrade() else {
            return;
        };
        if let Some(told) = client.take(message) {
            hears(&client, told);
        }
    }
}

/// Keeps the last lines of what the server writes as its errors.
fn keep(stderr: ChildStderr, client: &Weak<Client>) {
    let mut stderr = BufReader::new(stderr);
    let mut line = Vec::new();
    // A line with no end is not kept whole.
    while (&mut stderr)
        .take(4096)
        .read_until(b'\n', &mut line)
        .is_ok_and(|read| read > 0)
    {
        let Some(client) = client.upgrade() else {
            return;
        };
        let text = String::from_utf8_lossy(&line);
        let text = text.trim();
        if !text.is_empty() {
            let mut said = lock(&client.said);
            if said.len() == KEPT_LINES {
                said.pop_front();
            }
            said.push_back(text.to_owned());
        }
        line.clear();
    }
}

/// What Iris can do for a server.
fn capabilities() -> Value {
    json!({
        "general": { "positionEncodings": ["utf-16"] },
        "window": { "workDoneProgress": true },
        "workspace": {
            "applyEdit": true,
            "configuration": true,
            "workspaceFolders": true,
            "semanticTokens": { "refreshSupport": true },
            "workspaceEdit": {
                "documentChanges": true,
                "resourceOperations": ["create", "rename"],
                "failureHandling": "abort",
            },
        },
        "textDocument": {
            "synchronization": { "didSave": true },
            "publishDiagnostics": { "versionSupport": true },
            "completion": {
                "completionItem": {
                    "snippetSupport": true,
                    "labelDetailsSupport": true,
                    "documentationFormat": ["plaintext"],
                    "resolveSupport": { "properties": ["additionalTextEdits", "detail"] },
                },
                "contextSupport": true,
            },
            "hover": { "contentFormat": ["plaintext"] },
            "signatureHelp": {
                "signatureInformation": {
                    "documentationFormat": ["plaintext"],
                    "parameterInformation": { "labelOffsetSupport": true },
                    "activeParameterSupport": true,
                },
            },
            "definition": { "linkSupport": true },
            "typeDefinition": { "linkSupport": true },
            "implementation": { "linkSupport": true },
            "references": {},
            "formatting": {},
            "rename": { "prepareSupport": true },
            "documentSymbol": { "hierarchicalDocumentSymbolSupport": true },
            "codeAction": {
                "isPreferredSupport": true,
                "dataSupport": true,
                "resolveSupport": { "properties": ["edit"] },
                "codeActionLiteralSupport": {
                    "codeActionKind": {
                        "valueSet": ["", "quickfix", "refactor", "refactor.extract",
                            "refactor.inline", "refactor.rewrite", "source"],
                    },
                },
            },
            "semanticTokens": {
                "requests": { "full": true },
                "formats": ["relative"],
                "tokenTypes": super::colours::KINDS,
                "tokenModifiers": [],
                "multilineTokenSupport": false,
                "overlappingTokenSupport": false,
            },
        },
        "experimental": { "serverStatusNotification": true },
    })
}
