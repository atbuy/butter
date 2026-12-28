//! Reindents XML for reading. Only whitespace between elements changes: an
//! element that holds text keeps everything in it as it came, since spaces
//! there can matter.

use std::ops::Range;

const INDENT: &str = "  ";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Kind {
    Open,
    Close,
    /// `<a/>`, a comment, a declaration or a doctype.
    Alone,
    /// Text or CDATA that isn't only whitespace.
    Text,
    Space,
}

struct Token {
    kind: Kind,
    range: Range<usize>,
    /// For `Open`: holds text of its own, so its content stays as it came.
    keeps: bool,
    /// For `Open`: the token that closes it.
    closed_by: usize,
}

/// `text` with each element on its own line, or `None` when it isn't well
/// formed: tags that don't match, or no single element around it all.
pub fn format(text: &str) -> Option<String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut tokens = tokens(text)?;
    match_tags(text, &mut tokens)?;

    let mut out = String::with_capacity(text.len() + text.len() / 4);
    let mut depth = 0usize;
    let mut line = |depth: usize, piece: &str| {
        if !out.is_empty() {
            out.push('\n');
        }
        for _ in 0..depth {
            out.push_str(INDENT);
        }
        out.push_str(piece);
    };
    let mut ix = 0;
    while let Some(token) = tokens.get(ix) {
        match token.kind {
            Kind::Open => {
                let end = token.closed_by;
                let empty = tokens[ix + 1..end].iter().all(|t| t.kind == Kind::Space);
                if token.keeps || empty {
                    let whole = token.range.start..tokens[end].range.end;
                    line(depth, &text[whole]);
                    ix = end;
                } else {
                    line(depth, &text[token.range.clone()]);
                    depth += 1;
                }
            }
            Kind::Close => {
                depth -= 1;
                line(depth, &text[token.range.clone()]);
            }
            Kind::Alone => line(depth, &text[token.range.clone()]),
            Kind::Text | Kind::Space => {}
        }
        ix += 1;
    }
    Some(out)
}

fn tokens(text: &str) -> Option<Vec<Token>> {
    let mut tokens = Vec::new();
    let mut at = 0;
    while at < text.len() {
        let rest = &text[at..];
        let (kind, len) = if rest.starts_with("<!--") {
            (Kind::Alone, rest.find("-->")? + 3)
        } else if rest.starts_with("<![CDATA[") {
            (Kind::Text, rest.find("]]>")? + 3)
        } else if rest.starts_with("<?") {
            (Kind::Alone, rest.find("?>")? + 2)
        } else if rest.starts_with("<!") {
            (Kind::Alone, doctype_len(rest)?)
        } else if rest.starts_with('<') {
            let len = tag_len(rest)?;
            let kind = if rest.starts_with("</") {
                Kind::Close
            } else if rest[..len].ends_with("/>") {
                Kind::Alone
            } else {
                Kind::Open
            };
            name(&rest[..len])?;
            (kind, len)
        } else {
            let len = rest.find('<').unwrap_or(rest.len());
            let blank = rest[..len].trim().is_empty();
            (if blank { Kind::Space } else { Kind::Text }, len)
        };
        tokens.push(Token {
            kind,
            range: at..at + len,
            keeps: false,
            closed_by: 0,
        });
        at += len;
    }
    Some(tokens)
}

/// The length of the tag `text` starts with; `>` in a quoted value is part
/// of it.
fn tag_len(text: &str) -> Option<usize> {
    let mut quote = None;
    for (at, byte) in text.bytes().enumerate() {
        match (quote, byte) {
            (None, b'"' | b'\'') => quote = Some(byte),
            (Some(open), _) if byte == open => quote = None,
            (None, b'>') => return Some(at + 1),
            _ => {}
        }
    }
    None
}

/// The length of a doctype, with the declarations in its brackets.
fn doctype_len(text: &str) -> Option<usize> {
    let end = text.find('>')?;
    match text.find('[') {
        Some(open) if open < end => {
            let close = open + text[open..].find(']')?;
            Some(close + text[close..].find('>')? + 1)
        }
        _ => Some(end + 1),
    }
}

/// The name in a tag; `None` when what follows `<` can't be one.
fn name(tag: &str) -> Option<&str> {
    let inside = tag.trim_start_matches(['<', '/']);
    let end = inside
        .find(|c: char| c.is_whitespace() || matches!(c, '>' | '/'))
        .unwrap_or(inside.len());
    let name = &inside[..end];
    name.starts_with(|c: char| c.is_alphabetic() || c == '_' || c == ':')
        .then_some(name)
}

fn match_tags(text: &str, tokens: &mut [Token]) -> Option<()> {
    let mut open: Vec<usize> = Vec::new();
    let mut roots = 0;
    for ix in 0..tokens.len() {
        let range = tokens[ix].range.clone();
        match tokens[ix].kind {
            Kind::Open => {
                roots += usize::from(open.is_empty());
                if text[range].contains("xml:space=\"preserve\"") {
                    tokens[ix].keeps = true;
                }
                open.push(ix);
            }
            Kind::Close => {
                let start = open.pop()?;
                if name(&text[tokens[start].range.clone()]) != name(&text[range]) {
                    return None;
                }
                tokens[start].closed_by = ix;
            }
            Kind::Alone => {
                let element =
                    !text[range.clone()].starts_with("<!") && !text[range].starts_with("<?");
                roots += usize::from(open.is_empty() && element);
            }
            Kind::Text => tokens[*open.last()?].keeps = true,
            Kind::Space => {}
        }
    }
    (open.is_empty() && roots == 1).then_some(())
}

#[cfg(test)]
mod tests {
    use super::format;

    #[test]
    fn elements_go_on_lines_of_their_own() {
        assert_eq!(
            format("<?xml version=\"1.0\"?><orders><order id=\"1\"><sku>TPS-001</sku><gift/></order><!-- no more --></orders>").unwrap(),
            "<?xml version=\"1.0\"?>\n<orders>\n  <order id=\"1\">\n    <sku>TPS-001</sku>\n    <gift/>\n  </order>\n  <!-- no more -->\n</orders>"
        );
    }

    #[test]
    fn formatting_twice_changes_nothing() {
        let once = format("<a> <b>x</b>\n\n<c d='>'><e/></c></a>").unwrap();
        assert_eq!(once, "<a>\n  <b>x</b>\n  <c d='>'>\n    <e/>\n  </c>\n</a>");
        assert_eq!(format(&once).unwrap(), once);
    }

    #[test]
    fn text_keeps_its_spaces() {
        assert_eq!(
            format("<a><p>one <b>two</b> three\n four</p><t><![CDATA[ x < y ]]></t></a>").unwrap(),
            "<a>\n  <p>one <b>two</b> three\n four</p>\n  <t><![CDATA[ x < y ]]></t>\n</a>"
        );
        let kept = "<a xml:space=\"preserve\"> <b/> </a>";
        assert_eq!(format(kept).unwrap(), kept);
    }

    #[test]
    fn empty_elements_stay_on_one_line() {
        assert_eq!(
            format("<a><b></b><c> </c></a>").unwrap(),
            "<a>\n  <b></b>\n  <c> </c>\n</a>"
        );
        assert_eq!(format("<a/>").unwrap(), "<a/>");
    }

    #[test]
    fn a_doctype_with_declarations_is_kept() {
        let text = "<!DOCTYPE a [ <!ENTITY x \"y\"> ]><a><b/></a>";
        assert_eq!(
            format(text).unwrap(),
            "<!DOCTYPE a [ <!ENTITY x \"y\"> ]>\n<a>\n  <b/>\n</a>"
        );
    }

    #[test]
    fn what_is_not_well_formed_is_left_alone() {
        for text in [
            "",
            "plain",
            "<a>",
            "</a>",
            "<a></b>",
            "<a><b></a></b>",
            "<a/><b/>",
            "<a",
            "< a></ a>",
            "<a/> text",
            "<!-- only -->",
            "<p>one<br>two</p>",
        ] {
            assert_eq!(format(text), None, "{text}");
        }
    }

    #[test]
    fn deep_nesting_is_no_problem() {
        let text = "<a>".repeat(2_000) + &"</a>".repeat(2_000);
        assert_eq!(format(&text).unwrap().lines().count(), 3_999);
    }
}
