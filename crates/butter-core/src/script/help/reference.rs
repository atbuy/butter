//! The script API pages, `docs/javascript.md` and `python.md`.

use std::fmt::Write as _;

use super::{Kind, Language, Member, SAME_AS, Ty, WORD_DOC, members};
use crate::docs_page;

/// The headings of a page: what an object is, and its members.
fn sections(language: Language) -> Vec<(&'static str, Ty)> {
    let mut all = vec![
        ("The request: `req`", Ty::Req),
        ("The response: `res`", Ty::Res),
        ("Variables: `vars`", Ty::Vars),
        ("The environment: `env`", Ty::Env),
    ];
    if language == Language::Python {
        all.extend([
            ("The collection run: `runner`", Ty::Runner),
            ("The collection: `collection`", Ty::Collection),
        ]);
    }
    all.push(("Logs: `console`", Ty::Console));
    all
}

/// An entry with a heading of its own; `also` are other names for it.
fn entry(out: &mut String, path: &str, member: &Member, also: &[&str]) {
    let _ = write!(
        out,
        "### `{path}{}{}`\n\n{}\n\n",
        member.name, member.args, member.doc
    );
    if !also.is_empty() {
        let names: Vec<String> = also.iter().map(|name| format!("`{name}`")).collect();
        let _ = write!(out, "Also written {}.\n\n", names.join(", "));
    }
}

fn page(language: Language) -> String {
    let mut out = String::new();
    let mut described = vec![Ty::Global, Ty::Assertion];
    let globals = members(language, Ty::Global);
    let object = |out: &mut String, ty: Ty, of: &[Member]| {
        if let Some(object) = of.iter().find(|m| m.value == ty) {
            let _ = write!(out, "{}", object.doc);
            if object.after_response {
                out.push_str(" There is none before the request is sent.");
            }
            out.push_str("\n\n");
        }
        for member in members(language, ty) {
            if member.kind != Kind::Object {
                entry(out, ty.path(), member, &[]);
            }
        }
    };

    out.push_str("## Tests and other functions\n\n");
    for member in globals.iter().filter(|m| m.kind == Kind::Function) {
        entry(&mut out, "", member, &[]);
    }

    out.push_str("## Checks: `expect`\n\n");
    let checks = members(language, Ty::Assertion);
    let filler: Vec<String> = checks
        .iter()
        .filter(|m| m.doc == WORD_DOC)
        .map(|m| format!("`{}`", m.name))
        .collect();
    let _ = write!(
        out,
        "Checks follow `expect(value)`, joined with dots. These words only make a check read better: {}.\n\n",
        filler.join(", ")
    );
    let mut rest = checks.iter().filter(|m| m.doc != WORD_DOC).peekable();
    while let Some(member) = rest.next() {
        assert_ne!(member.doc, SAME_AS, "{} follows no other", member.name);
        let mut also = Vec::new();
        while let Some(same) = rest.next_if(|m| m.doc == SAME_AS) {
            also.push(same.name);
        }
        entry(&mut out, ".", member, &also);
    }

    for (title, ty) in sections(language) {
        let _ = write!(out, "## {title}\n\n");
        object(&mut out, ty, globals);
        described.push(ty);
    }
    if language == Language::JavaScript {
        out.push_str("## Scripts from `.bru` collections: `bru`\n\n");
        object(&mut out, Ty::Bru, globals);
        object(&mut out, Ty::BruRunner, members(language, Ty::Bru));
        described.extend([Ty::Bru, Ty::BruRunner]);
    }

    // An object added to the API needs a place on the page.
    for ty in [Ty::Global, Ty::Bru] {
        for member in members(language, ty)
            .iter()
            .filter(|m| m.kind == Kind::Object)
        {
            assert!(
                described.contains(&member.value),
                "{} is missing",
                member.name
            );
        }
    }
    out
}

#[test]
fn docs_describe_the_javascript_api() {
    docs_page::check("javascript.md", &page(Language::JavaScript));
}

#[test]
fn docs_describe_the_python_api() {
    docs_page::check("python.md", &page(Language::Python));
}
