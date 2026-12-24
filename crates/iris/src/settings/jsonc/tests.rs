use serde_json::json;

use super::*;

#[test]
fn comments_and_the_last_comma_are_read_over() {
    let text = "// mine\n{\n  \"a\": 1, // one\n  /* two\n     lines */ \"b\": [1, 2, ],\n  \"c\": \"// no, a text\",\n}\n";
    assert_eq!(
        read(text).unwrap(),
        json!({ "a": 1, "b": [1, 2], "c": "// no, a text" })
    );
    assert_eq!(read("  \n").unwrap(), json!({}));
    assert_eq!(
        read("{\n  \"a\": 1\n  \"b\": 2\n}").unwrap_err(),
        "line 3: expected `,` or `}`"
    );
}

/// Each change is one place of the text, and the rest is as it was.
#[test]
fn a_member_is_changed_where_it_is() {
    let text = "{\n  // how it blinks\n  \"cursor_blink\": true, // always\n  \"gutter\": {\n    \"folds\": false\n  }\n}\n";
    let on = |path: &[&str], value: Option<Value>| with(text, path, value.as_ref()).unwrap();
    assert_eq!(
        on(&["cursor_blink"], Some(json!(false))),
        text.replace("true,", "false,")
    );
    assert_eq!(
        on(&["gutter", "line_numbers"], Some(json!(true))),
        text.replace("false\n", "false,\n    \"line_numbers\": true\n")
    );
    assert_eq!(
        on(&["theme", "dark"], Some(json!("Nord"))),
        text.replace(
            "  }\n}",
            "  },\n  \"theme\": {\n    \"dark\": \"Nord\"\n  }\n}"
        )
    );
    assert_eq!(
        on(&["cursor_blink"], None),
        text.replace("\n  \"cursor_blink\": true, // always", "\n   // always")
    );
    assert_eq!(
        on(&["gutter", "folds"], None),
        text.replace("    \"folds\": false\n", "")
    );
    assert_eq!(on(&["none", "such"], None), text);
}

#[test]
fn what_is_written_reads_back_wherever_it_goes() {
    let texts = [
        "",
        "{}",
        "{ }",
        "{\n  // nothing yet\n}",
        "{\"a\": 1}",
        "{ \"a\": 1 }",
        "{\n  \"a\": 1,\n}",
        "{\n  \"a\": 1, // one\n}",
        "{\n  \"a\": 1 // one\n}",
        "{\n\t\"a\": { \"b\": 2, },\n\t\"g\": 3\n}",
        "// top\n{ \"g\": \"a text\" } // end\n",
    ];
    let paths: [&[&str]; 3] = [&["a"], &["g", "h"], &["x", "y", "z"]];
    for text in texts {
        for path in paths {
            for value in [json!(true), json!(["a", "b"]), json!({ "k": [1] })] {
                let new = with(text, path, Some(&value)).unwrap();
                let read_back = read(&new).unwrap_or_else(|e| panic!("{e}\n{new}"));
                let at = path.iter().fold(&read_back, |v, name| &v[*name]);
                assert_eq!(at, &value, "{new}");
                for comment in ["// nothing yet", "// one", "// top", "// end"] {
                    assert_eq!(new.contains(comment), text.contains(comment), "{new}");
                }
                let without = with(&new, path, None).unwrap();
                let gone = read(&without).unwrap_or_else(|e| panic!("{e}\n{without}"));
                assert!(path.iter().fold(&gone, |v, name| &v[*name]).is_null());
            }
        }
    }
    assert_eq!(with("[1]", &["a"], Some(&json!(1))), None);
}
