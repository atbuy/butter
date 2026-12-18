//! Generated inputs: whatever parses must be written back unchanged, and
//! re-parsing the output must give the same document.

use butter_core::bru::Document;
use proptest::prelude::*;

/// Lines that exercise every path in the parser, including broken ones.
fn line() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("meta {".to_owned()),
        Just("headers {".to_owned()),
        Just("body:json {".to_owned()),
        Just("docs {".to_owned()),
        Just("vars:secret [".to_owned()),
        Just("}".to_owned()),
        Just("]".to_owned()),
        Just(String::new()),
        Just("  '''".to_owned()),
        Just("  value: '''".to_owned()),
        Just("  ~disabled: x".to_owned()),
        Just("  \"quoted: key\": v".to_owned()),
        Just("  \"broken".to_owned()),
        Just("  item,".to_owned()),
        "[ a-z~:{}\\[\\]\",'\t-]{0,16}",
        "  [a-zA-Z]{1,6}: [ -~]{0,12}",
    ]
}

fn newline() -> impl Strategy<Value = &'static str> {
    prop_oneof![Just("\n"), Just("\r\n")]
}

fn text() -> impl Strategy<Value = String> {
    (
        prop::collection::vec((line(), newline()), 0..30),
        any::<bool>(),
    )
        .prop_map(|(lines, final_newline)| {
            let mut text = String::new();
            for (l, nl) in &lines {
                text.push_str(l);
                text.push_str(nl);
            }
            if !final_newline {
                if text.ends_with("\r\n") {
                    text.truncate(text.len() - 2);
                } else if text.ends_with('\n') {
                    text.pop();
                }
            }
            text
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(4000))]

    #[test]
    fn parsed_text_round_trips(text in text()) {
        if let Ok(doc) = Document::parse(&text) {
            let written = doc.to_string();
            prop_assert_eq!(&written, &text);
            prop_assert_eq!(Document::parse(&written).unwrap(), doc);
        }
    }

    #[test]
    fn errors_point_at_a_real_line(text in text()) {
        if let Err(err) = Document::parse(&text) {
            let lines = text.split_inclusive('\n').count();
            prop_assert!(err.line() >= 1 && err.line() <= lines, "line {} of {}", err.line(), lines);
        }
    }
}
