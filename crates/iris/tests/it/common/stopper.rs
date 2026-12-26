//! A debugger for the tests: it goes over the lines of one small program as if
//! it ran it, and says what the program would know at each. It is built by the
//! test that needs it, with nothing but the standard library.

mod spoken;

use spoken::{number_of, read, text_of, write};

/// The lines the program goes over, each with what `draw` was given, or 0 in
/// `main`.
const LINES: &[(i64, i64)] = &[
    (7, 0),
    (2, 1),
    (3, 1),
    (8, 0),
    (9, 0),
    (2, 2),
    (3, 2),
    (10, 0),
];

#[derive(Default)]
struct Program {
    seq: i64,
    launch: i64,
    /// Which of the lines it is at.
    at: usize,
    /// Where it stops, and what has to be so.
    stops: Vec<(i64, String)>,
}

fn main() {
    let mut from = std::io::stdin().lock();
    let mut program = Program::default();
    while let Some(message) = read(&mut from) {
        let seq = number_of(&message, "seq").unwrap_or(0);
        let command = text_of(&message, "command");
        let (line, times) = LINES[program.at.min(LINES.len() - 1)];
        let in_main = number_of(&message, "frameId") == Some(2) || times == 0;
        let body = match command {
            "initialize" => {
                program.answer(seq, command, "{}");
                program.tell("initialized", "{}");
                continue;
            }
            // It is answered when the program runs.
            "launch" => {
                assert!(text_of(&message, "program").contains("debug-"));
                program.launch = seq;
                continue;
            }
            "setBreakpoints" => program.stop_at(&message),
            "configurationDone" => {
                program.answer(seq, command, "{}");
                let launch = program.launch;
                program.answer(launch, "launch", "{}");
                let said = r#"{"category":"stdout","output":"drew a card\n"}"#;
                program.tell("output", said);
                program.go(false);
                continue;
            }
            "threads" => r#"{"threads":[{"id":4,"name":"main"}]}"#.to_owned(),
            "stackTrace" => frames(&message, line, times),
            "scopes" => {
                let frame = number_of(&message, "frameId").unwrap_or(1);
                format!(
                    r#"{{"scopes":[{{"name":"Locals","variablesReference":{frame}}},
                    {{"name":"Registers","variablesReference":9}}]}}"#
                )
            }
            "variables" => match number_of(&message, "variablesReference") {
                Some(1) if times > 0 => format!(
                    r#"{{"variables":[{{"name":"times","value":"{times}","type":"i32","variablesReference":0}},
                    {{"name":"deck","value":"Deck","type":"app::Deck","variablesReference":5}}]}}"#
                ),
                Some(5) => format!(
                    r#"{{"variables":[{{"name":"cards","value":"{}","type":"usize","variablesReference":0}}]}}"#,
                    40 - times
                ),
                _ => r#"{"variables":[{"name":"sum","value":"3","type":"i32","variablesReference":0}]}"#
                    .to_owned(),
            },
            "evaluate" => match text_of(&message, "expression") {
                "times * 10" if !in_main => {
                    format!(r#"{{"result":"{}","type":"i32","variablesReference":0}}"#, times * 10)
                }
                "times" if !in_main => {
                    format!(r#"{{"result":"{times}","type":"i32","variablesReference":0}}"#)
                }
                other => {
                    program.refuse(seq, command, &format!("no {other} here"));
                    continue;
                }
            },
            "continue" | "next" | "stepIn" | "stepOut" => {
                program.answer(seq, command, "{}");
                match command {
                    "continue" => {
                        program.at += 1;
                        program.go(false);
                    }
                    "next" | "stepOut" => {
                        // The lines of a call are gone over in it, and not
                        // from the one that calls.
                        let inside = i64::from(command == "next") * times;
                        program.at += 1;
                        while LINES
                            .get(program.at)
                            .is_some_and(|l| l.1 != 0 && l.1 != inside)
                        {
                            program.at += 1;
                        }
                        program.go(true);
                    }
                    _ => {
                        program.at += 1;
                        program.go(true);
                    }
                }
                continue;
            }
            "disconnect" => {
                program.answer(seq, command, "{}");
                return;
            }
            _ => "{}".to_owned(),
        };
        program.answer(seq, command, &body);
    }
}

fn frames(message: &str, line: i64, times: i64) -> String {
    assert_eq!(number_of(message, "threadId"), Some(4));
    let main = std::env::current_dir().unwrap().join("src/main.rs");
    let main = main.display().to_string().replace('\\', "\\\\");
    let source = format!(r#""source":{{"path":"{main}"}}"#);
    let called = if times == 1 { 7 } else { 9 };
    let own = if times == 0 {
        format!(r#"{{"id":2,"name":"app::main","line":{line},{source}}}"#)
    } else {
        format!(
            r#"{{"id":1,"name":"app::draw::h0123456789abcdef","line":{line},{source}}},
            {{"id":2,"name":"app::main","line":{called},{source}}}"#
        )
    };
    format!(r#"{{"stackFrames":[{own},{{"id":3,"name":"std::rt::lang_start","line":0}}]}}"#)
}

impl Program {
    fn answer(&mut self, to: i64, command: &str, body: &str) {
        self.say(&format!(
            r#""type":"response","request_seq":{to},"command":"{command}","success":true,"body":{body}"#
        ));
    }

    fn refuse(&mut self, to: i64, command: &str, why: &str) {
        self.say(&format!(
            r#""type":"response","request_seq":{to},"command":"{command}","success":false,"message":"{why}""#
        ));
    }

    fn tell(&mut self, event: &str, body: &str) {
        self.say(&format!(r#""type":"event","event":"{event}","body":{body}"#));
    }

    fn say(&mut self, what: &str) {
        self.seq += 1;
        write(&format!(r#"{{"seq":{},{what}}}"#, self.seq));
    }

    /// Stops where `message` says. There is no code on the first line.
    fn stop_at(&mut self, message: &str) -> String {
        let asked = message.split(r#""breakpoints":["#).nth(1).unwrap_or("");
        let asked = asked.split(']').next().unwrap_or("");
        self.stops.clear();
        let mut said = Vec::new();
        for one in asked.split('{').skip(1) {
            let line = number_of(one, "line").unwrap_or(0);
            let there = line != 1;
            if there {
                self.stops
                    .push((line, text_of(one, "condition").to_owned()));
            }
            said.push(format!(r#"{{"id":{line},"verified":{there},"line":{line}}}"#));
        }
        format!(r#"{{"breakpoints":[{}]}}"#, said.join(","))
    }

    /// Goes on until the next stop, or stops at once for a `step`.
    fn go(&mut self, step: bool) {
        while let Some((line, times)) = LINES.get(self.at) {
            let stops = self.stops.iter().any(|(at, only)| {
                at == line && (only.is_empty() || *only == format!("times == {times}"))
            });
            if step || stops {
                let why = if step { "step" } else { "breakpoint" };
                let body = format!(r#"{{"reason":"{why}","threadId":4}}"#);
                self.tell("stopped", &body);
                return;
            }
            self.at += 1;
        }
        self.tell("exited", r#"{"exitCode":0}"#);
        self.tell("terminated", "{}");
    }
}
