//! A branch a `when` is not taking and a row past the end of a `for` list are
//! not computed. What is on its way out is drawn with what it last showed, and
//! what comes back shows the state there is now.

use byard_compiler::interp::env::Value;
use byard_compiler::interp::eval::{Interpreter, RenderNode};
use byard_compiler::parser::parse;
use byard_compiler::symbol::Symbol;
use byard_core::frame::RenderFrame;

struct App {
    interp: Interpreter,
    tree: Vec<RenderNode>,
    texts: Vec<String>,
    t: u32,
}

impl App {
    fn new(src: &str) -> Self {
        let parsed = parse(src);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let mut interp = Interpreter::new();
        interp.load_views(&parsed.views);
        let tree = interp.lower_view(&parsed.views[0], &["Main"]);
        assert!(interp.errors().is_empty(), "{:?}", interp.errors());
        let mut app = Self {
            interp,
            tree,
            texts: Vec::new(),
            t: 0,
        };
        app.wait(16);
        app
    }

    fn frame(&mut self) {
        self.interp.set_now_ms(self.t);
        self.interp.tick();
        let mut frame = RenderFrame::new();
        self.interp.render(&self.tree, &mut frame, 400.0, 400.0);
        self.texts = frame.texts().iter().map(|t| t.text.clone()).collect();
    }

    fn wait(&mut self, ms: u32) {
        let end = self.t + ms;
        while self.t < end {
            self.t += 16;
            self.frame();
        }
    }

    fn set(&mut self, name: &str, value: Value) {
        let sig = self.interp.var_signal(&Symbol::intern(name)).unwrap();
        self.interp.write_var(sig, value);
    }
}

fn strs(items: &[&str]) -> Value {
    Value::List(items.iter().map(|s| Value::Str((*s).to_string())).collect())
}

#[test]
fn a_branch_on_its_way_out_keeps_what_it_showed() {
    let mut app = App::new(
        r#"
View Main() {
    var open = true
    var name = "Ada"
    Column #[width: 200, height: 200] {
        when open {
            Box #[width: 100, height: 30, bg: 0xFF0000, opacity: 1.0 with anim.linear(200ms)] {
                on leave { opacity: 0.0 }
                Text("{name}")
            }
        }
    }
}
"#,
    );
    app.wait(300);
    assert_eq!(app.texts, ["Ada"]);
    app.set("open", Value::Bool(false));
    app.set("name", Value::Str(String::new()));
    app.wait(64);
    assert_eq!(app.texts, ["Ada"]);
    app.wait(500);
    assert!(app.texts.is_empty(), "{:?}", app.texts);

    app.set("name", Value::Str("Grace".to_string()));
    app.set("open", Value::Bool(true));
    app.wait(32);
    assert_eq!(app.texts, ["Grace"]);
}

#[test]
fn a_branch_inside_a_hidden_one_comes_back_up_to_date() {
    let mut app = App::new(
        r#"
View Main() {
    var outer = true
    var inner = true
    var n = 1
    Column #[width: 200, height: 200] {
        when outer {
            when inner { Text("n={n}") } else { Text("off") }
        }
    }
}
"#,
    );
    assert_eq!(app.texts, ["n=1"]);
    app.set("outer", Value::Bool(false));
    app.wait(32);
    app.set("n", Value::Int(2));
    app.wait(32);
    app.set("outer", Value::Bool(true));
    app.wait(32);
    assert_eq!(app.texts, ["n=2"]);
    app.set("outer", Value::Bool(false));
    app.set("inner", Value::Bool(false));
    app.wait(32);
    app.set("outer", Value::Bool(true));
    app.wait(32);
    assert_eq!(app.texts, ["off"]);
}

#[test]
fn rows_come_back_up_to_date_after_the_list_grows_again() {
    let mut app = App::new(
        r#"
View Main() {
    var items = ["a", "b", "c"]
    var n = 1
    Column #[width: 200, height: 200] {
        for s in items { Text("{s}{n}") }
    }
}
"#,
    );
    assert_eq!(app.texts, ["a1", "b1", "c1"]);
    app.set("items", strs(&["a"]));
    app.wait(32);
    app.set("n", Value::Int(2));
    app.wait(32);
    assert_eq!(app.texts, ["a2"]);
    app.set("items", strs(&["a", "b", "c"]));
    app.wait(32);
    assert_eq!(app.texts, ["a2", "b2", "c2"]);
}

#[test]
fn a_keyed_row_that_moves_up_as_the_list_shrinks_is_computed() {
    let mut app = App::new(
        r#"
View Main() {
    var items = ["a", "b", "c"]
    var n = 1
    Column #[width: 200, height: 200] {
        for i, s in items key s { Text("{i}{s}{n}") }
    }
}
"#,
    );
    app.set("items", strs(&["c"]));
    app.set("n", Value::Int(2));
    app.wait(32);
    assert_eq!(app.texts, ["0c2"]);
    app.set("items", strs(&["b", "c"]));
    app.wait(32);
    app.set("n", Value::Int(3));
    app.wait(32);
    assert_eq!(app.texts, ["0b3", "1c3"]);
}
