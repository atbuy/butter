//! cURL commands, as browsers copy them and documentation shows them.
//!
//! The command line is split as its shell would split it (bash, `cmd` or
//! PowerShell, guessed from the text), then curl's options are read the way
//! curl reads them. Each URL of each command becomes a request. Options that
//! only change how curl runs or what it prints are left out, with a note;
//! anything that would change what is sent but has no place in a Butter
//! request is reported as not imported.

use std::path::{Path, PathBuf};

use base64::Engine as _;

use super::shell::{self, Dialect, Word};
use super::{Import, ImportError, Item, Level, Report, Source, request_name};
use crate::model::{
    About, Auth, Body, BodyFile, FormPart, KeyValue, Method, PartValue, Request, RequestKind,
};
use crate::url_params;

/// The start of the first curl command in `text`, past a `$ ` prompt and
/// comment lines, or `None` when the text doesn't start with one.
pub(super) fn find_command(text: &str) -> Option<&str> {
    let line = text
        .lines()
        .map(str::trim_start)
        .find(|l| !l.is_empty() && !l.starts_with('#'))?;
    let line = line.strip_prefix("$ ").unwrap_or(line).trim_start();
    let word = line.split(char::is_whitespace).next()?;
    is_curl(word.trim_matches(['\'', '"', '^'])).then_some(line)
}

fn is_curl(program: &str) -> bool {
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    name.eq_ignore_ascii_case("curl") || name.eq_ignore_ascii_case("curl.exe")
}

/// Reads one or more curl commands.
///
/// # Errors
///
/// Returns an error when a quote is never closed, or there is no curl
/// command with a URL.
pub fn read(text: &str) -> Result<Import, ImportError> {
    let text = text.trim_start_matches('\u{feff}');
    let dialect = Dialect::guess(text);
    let source = Source::Curl(dialect);
    // A copied terminal line may start with the prompt.
    let text: String = text
        .lines()
        .map(|l| {
            let t = l.trim_start();
            t.strip_prefix("$ ")
                .filter(|rest| find_command(rest).is_some())
                .unwrap_or(l)
        })
        .collect::<Vec<_>>()
        .join("\n");
    let commands = shell::split(&text, dialect).map_err(|e| ImportError::Invalid {
        source,
        message: e.to_string(),
    })?;
    let mut report = Report::default();
    let mut items = Vec::new();
    for words in commands {
        let program = words[0].literal();
        if !is_curl(&program) {
            report.add(
                Level::Skipped,
                format!("Commands other than curl were left out: `{program}`."),
                "",
            );
            continue;
        }
        for request in convert(&words[1..], &mut report) {
            items.push(Item::Request(Box::new(request), Vec::new()));
        }
    }
    if items.is_empty() {
        return Err(ImportError::Empty(source));
    }
    Ok(Import::of_items(source, items, report))
}

/// What an option does to the import.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    /// Read into the request.
    Request,
    /// Only changes what curl prints or saves, or how it retries.
    Output,
    /// Set elsewhere in Butter: the message says where.
    Elsewhere(&'static str),
    /// Changes what is sent, but Butter has no equivalent.
    Unsupported,
}

const TLS: &str = "Certificate checks are skipped per server in the collection's certificate settings, or with `butter run -k`.";
const CERTS: &str =
    "Certificates and keys are set per server in the collection's certificate settings.";
const PROXY: &str =
    "Proxies are set for the collection in its proxy settings, or with `butter run --proxy`.";
const TIME: &str = "Time limits are set when sending: `butter run --timeout`.";
const REDIRECTS: &str =
    "Butter follows up to 10 redirects; `butter run --max-redirects` changes it.";
const VERSION: &str = "Butter uses HTTP/2 when the server offers it, else HTTP/1.1; `butter run --http1` keeps to HTTP/1.1.";

/// curl's options: short name, long name, whether it takes a value, and what
/// it does here.
const OPTIONS: &[(Option<char>, &str, bool, Effect)] = {
    use Effect::{Elsewhere as E, Output as O, Request as R, Unsupported as U};
    &[
        // What is sent.
        (Some('X'), "request", true, R),
        (Some('H'), "header", true, R),
        (Some('d'), "data", true, R),
        (None, "data-ascii", true, R),
        (None, "data-binary", true, R),
        (None, "data-raw", true, R),
        (None, "data-urlencode", true, R),
        (None, "json", true, R),
        (Some('F'), "form", true, R),
        (None, "form-string", true, R),
        (None, "form-escape", false, R),
        (Some('u'), "user", true, R),
        (None, "basic", false, R),
        (None, "digest", false, R),
        (None, "ntlm", false, R),
        (None, "anyauth", false, R),
        (None, "oauth2-bearer", true, R),
        (None, "aws-sigv4", true, R),
        (Some('A'), "user-agent", true, R),
        (Some('e'), "referer", true, R),
        (Some('b'), "cookie", true, R),
        (Some('G'), "get", false, R),
        (Some('I'), "head", false, R),
        (Some('T'), "upload-file", true, R),
        (None, "url", true, R),
        (None, "url-query", true, R),
        (None, "compressed", false, R),
        (Some('r'), "range", true, R),
        (Some('L'), "location", false, R),
        (None, "location-trusted", false, R),
        (Some('g'), "globoff", false, R),
        // Set elsewhere in Butter.
        (Some('k'), "insecure", false, E(TLS)),
        (Some('E'), "cert", true, E(CERTS)),
        (None, "key", true, E(CERTS)),
        (None, "cacert", true, E(CERTS)),
        (None, "capath", true, E(CERTS)),
        (None, "pass", true, E(CERTS)),
        (None, "cert-type", true, E(CERTS)),
        (None, "key-type", true, E(CERTS)),
        (None, "crlfile", true, E(CERTS)),
        (None, "pinnedpubkey", true, E(CERTS)),
        (None, "ciphers", true, E(CERTS)),
        (None, "tls-max", true, E(CERTS)),
        (Some('1'), "tlsv1", false, E(CERTS)),
        (None, "tlsv1.0", false, E(CERTS)),
        (None, "tlsv1.1", false, E(CERTS)),
        (None, "tlsv1.2", false, E(CERTS)),
        (None, "tlsv1.3", false, E(CERTS)),
        (None, "ssl", false, E(CERTS)),
        (None, "ssl-reqd", false, E(CERTS)),
        (None, "ssl-no-revoke", false, E(CERTS)),
        (None, "cert-status", false, E(CERTS)),
        (Some('x'), "proxy", true, E(PROXY)),
        (Some('U'), "proxy-user", true, E(PROXY)),
        (None, "noproxy", true, E(PROXY)),
        (None, "preproxy", true, E(PROXY)),
        (None, "proxy-header", true, E(PROXY)),
        (None, "proxy-insecure", false, E(PROXY)),
        (None, "proxy-basic", false, E(PROXY)),
        (None, "proxy-digest", false, E(PROXY)),
        (None, "proxy-ntlm", false, E(PROXY)),
        (None, "proxy-anyauth", false, E(PROXY)),
        (None, "proxy-cacert", true, E(PROXY)),
        (None, "proxy-cert", true, E(PROXY)),
        (None, "proxy-key", true, E(PROXY)),
        (Some('p'), "proxytunnel", false, E(PROXY)),
        (None, "socks4", true, E(PROXY)),
        (None, "socks4a", true, E(PROXY)),
        (None, "socks5", true, E(PROXY)),
        (None, "socks5-hostname", true, E(PROXY)),
        (Some('m'), "max-time", true, E(TIME)),
        (None, "connect-timeout", true, E(TIME)),
        (None, "expect100-timeout", true, E(TIME)),
        (None, "max-redirs", true, E(REDIRECTS)),
        (None, "post301", false, E(REDIRECTS)),
        (None, "post302", false, E(REDIRECTS)),
        (None, "post303", false, E(REDIRECTS)),
        (Some('0'), "http1.0", false, E(VERSION)),
        (None, "http1.1", false, E(VERSION)),
        (None, "http2", false, E(VERSION)),
        (None, "http2-prior-knowledge", false, E(VERSION)),
        (None, "http3", false, E(VERSION)),
        (None, "http3-only", false, E(VERSION)),
        // Only how curl runs or what it prints.
        (Some('s'), "silent", false, O),
        (Some('S'), "show-error", false, O),
        (Some('v'), "verbose", false, O),
        (Some('i'), "include", false, O),
        (Some('o'), "output", true, O),
        (Some('O'), "remote-name", false, O),
        (None, "remote-name-all", false, O),
        (Some('J'), "remote-header-name", false, O),
        (Some('w'), "write-out", true, O),
        (Some('D'), "dump-header", true, O),
        (Some('f'), "fail", false, O),
        (None, "fail-with-body", false, O),
        (None, "fail-early", false, O),
        (Some('#'), "progress-bar", false, O),
        (None, "no-progress-meter", false, O),
        (Some('N'), "no-buffer", false, O),
        (None, "trace", true, O),
        (None, "trace-ascii", true, O),
        (None, "trace-time", false, O),
        (None, "trace-ids", false, O),
        (None, "trace-config", true, O),
        (None, "stderr", true, O),
        (None, "create-dirs", false, O),
        (None, "output-dir", true, O),
        (None, "styled-output", false, O),
        (None, "retry", true, O),
        (None, "retry-delay", true, O),
        (None, "retry-max-time", true, O),
        (None, "retry-connrefused", false, O),
        (None, "retry-all-errors", false, O),
        (None, "tcp-nodelay", false, O),
        (None, "tcp-fastopen", false, O),
        (None, "keepalive-time", true, O),
        (None, "no-keepalive", false, O),
        (None, "xattr", false, O),
        (Some('R'), "remote-time", false, O),
        (None, "limit-rate", true, O),
        (Some('Z'), "parallel", false, O),
        (None, "parallel-max", true, O),
        (None, "parallel-immediate", false, O),
        (None, "rate", true, O),
        (Some('4'), "ipv4", false, O),
        (Some('6'), "ipv6", false, O),
        (None, "path-as-is", false, O),
        (None, "raw", false, O),
        (None, "tr-encoding", false, O),
        (None, "max-filesize", true, O),
        (Some('Y'), "speed-limit", true, O),
        (Some('y'), "speed-time", true, O),
        (None, "happy-eyeballs-timeout-ms", true, O),
        (None, "suppress-connect-headers", false, O),
        (Some('q'), "disable", false, O),
        (None, "etag-save", true, O),
        (None, "hsts", true, O),
        (None, "alt-svc", true, O),
        (Some('c'), "cookie-jar", true, O),
        (Some('j'), "junk-session-cookies", false, O),
        (None, "ignore-content-length", false, O),
        (None, "no-clobber", false, O),
        (None, "remove-on-error", false, O),
        (None, "skip-existing", false, O),
        (None, "no-sessionid", false, O),
        (None, "no-alpn", false, O),
        (None, "no-npn", false, O),
        (Some('M'), "manual", false, O),
        (Some('V'), "version", false, O),
        // Change what is sent, with no equivalent in Butter.
        (Some('K'), "config", true, U),
        (None, "variable", true, U),
        (None, "negotiate", false, U),
        (None, "unix-socket", true, U),
        (None, "abstract-unix-socket", true, U),
        (None, "request-target", true, U),
        (None, "resolve", true, U),
        (None, "connect-to", true, U),
        (Some('z'), "time-cond", true, U),
        (Some('n'), "netrc", false, U),
        (None, "netrc-file", true, U),
        (None, "netrc-optional", false, U),
        (None, "delegation", true, U),
        (None, "service-name", true, U),
        (None, "sasl-authzid", true, U),
        (None, "sasl-ir", false, U),
        (None, "login-options", true, U),
        (None, "interface", true, U),
        (None, "local-port", true, U),
        (None, "dns-servers", true, U),
        (None, "dns-interface", true, U),
        (None, "dns-ipv4-addr", true, U),
        (None, "dns-ipv6-addr", true, U),
        (None, "doh-url", true, U),
        (None, "haproxy-protocol", false, U),
        (None, "haproxy-clientip", true, U),
        (Some('C'), "continue-at", true, U),
        (None, "etag-compare", true, U),
        (Some('B'), "use-ascii", false, U),
        (Some('l'), "list-only", false, U),
        (Some('a'), "append", false, U),
        (Some('P'), "ftp-port", true, U),
        (Some('Q'), "quote", true, U),
        (Some('t'), "telnet-option", true, U),
        (None, "mail-from", true, U),
        (None, "mail-rcpt", true, U),
        (None, "mail-auth", true, U),
        (None, "crlf", false, U),
    ]
};

fn by_long(name: &str) -> Option<&'static (Option<char>, &'static str, bool, Effect)> {
    OPTIONS.iter().find(|o| o.1 == name)
}

fn by_short(c: char) -> Option<&'static (Option<char>, &'static str, bool, Effect)> {
    OPTIONS.iter().find(|o| o.0 == Some(c))
}

/// How the option was written, for messages: `-H` or `--header`.
fn spelled(short: bool, option: &(Option<char>, &str, bool, Effect)) -> String {
    match (short, option.0) {
        (true, Some(c)) => format!("-{c}"),
        _ => format!("--{}", option.1),
    }
}

/// One `-d`-style value, in the order given.
#[derive(Debug)]
enum Data {
    /// `-d`, `--data-ascii`: `@file` reads a file, without its line breaks.
    Plain(String),
    /// `--data-binary`: `@file` reads a file as it is.
    Binary(String),
    /// `--data-raw`: the text as it is, `@` included.
    Raw(String),
    /// `--data-urlencode`.
    Encode(String),
    /// `--json`: like `--data-binary`, joined without `&`.
    Json(String),
}

#[derive(Debug, Default)]
#[allow(
    clippy::struct_excessive_bools,
    reason = "each flag is an independent curl option"
)]
struct Command {
    urls: Vec<String>,
    method: Option<String>,
    headers: Vec<(String, String)>,
    data: Vec<Data>,
    json: bool,
    form: Vec<(String, bool)>,
    get: bool,
    head: bool,
    user: Option<String>,
    auth: AuthKind,
    bearer: Option<String>,
    aws: Option<String>,
    cookies: Vec<String>,
    compressed: bool,
    upload: Option<String>,
    url_query: Vec<String>,
    range: Option<String>,
    user_agent: Option<String>,
    referer: Option<String>,
    /// Notes for every request this command makes.
    notes: Vec<(Level, String)>,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
enum AuthKind {
    #[default]
    Basic,
    Digest,
    Ntlm,
    Any,
}

impl Command {
    fn note(&mut self, level: Level, message: impl Into<String>) {
        let message = message.into();
        if !self.notes.iter().any(|(l, m)| *l == level && *m == message) {
            self.notes.push((level, message));
        }
    }
}

/// Reads a command's options, rendering shell variables as
/// `{{process.env.NAME}}`. Also returns the variables and the shell commands
/// (`$(…)`) the words used.
fn read_options(words: &[Word]) -> (Command, Vec<String>, Vec<String>) {
    let mut cmd = Command::default();
    let mut vars: Vec<String> = Vec::new();
    let mut commands: Vec<String> = Vec::new();
    let mut render = |word: &Word| {
        for name in word.vars() {
            if !vars.iter().any(|v| v == name) {
                vars.push(name.to_owned());
            }
        }
        for command in word.commands() {
            if !commands.iter().any(|c| c == command) {
                commands.push(command.to_owned());
            }
        }
        word.render(|name| format!("{{{{process.env.{name}}}}}"))
    };

    let mut i = 0;
    let mut only_urls = false;
    while i < words.len() {
        let text = render(&words[i]);
        i += 1;
        if only_urls || !text.starts_with('-') || text == "-" {
            cmd.urls.push(text);
            continue;
        }
        if text == "--" {
            only_urls = true;
            continue;
        }
        if let Some(long) = text.strip_prefix("--") {
            let option = by_long(long).or_else(|| {
                // `--no-compressed` and the like turn a switch off.
                long.strip_prefix("no-").and_then(by_long).filter(|o| !o.2)
            });
            let Some(option) = option else {
                // Not knowing whether it takes a value, take the next word
                // as its value unless it looks like a URL or an option.
                if let Some(next) = words.get(i).map(Word::literal)
                    && !next.starts_with('-')
                    && !next.contains("://")
                    && !next.contains('.')
                {
                    i += 1;
                }
                cmd.note(
                    Level::Lost,
                    format!("`{text}` isn't an option Butter knows, so it was left out."),
                );
                continue;
            };
            if long.starts_with("no-") && by_long(long).is_none() {
                continue;
            }
            let value = if option.2 {
                let Some(word) = words.get(i) else {
                    cmd.note(Level::Lost, format!("`{text}` has no value."));
                    continue;
                };
                i += 1;
                Some(render(word))
            } else {
                None
            };
            apply(&mut cmd, option, &spelled(false, option), value);
            continue;
        }
        // Short options, possibly several together (`-sSL`) or with the
        // value attached (`-XPOST`).
        let chars = text[1..].char_indices();
        for (at, c) in chars {
            let Some(option) = by_short(c) else {
                cmd.note(
                    Level::Lost,
                    format!("`-{c}` isn't an option Butter knows, so it was left out."),
                );
                continue;
            };
            let value = if option.2 {
                let rest = &text[1 + at + c.len_utf8()..];
                let value = if rest.is_empty() {
                    let Some(word) = words.get(i) else {
                        cmd.note(Level::Lost, format!("`-{c}` has no value."));
                        break;
                    };
                    i += 1;
                    render(word)
                } else {
                    rest.to_owned()
                };
                Some(value)
            } else {
                None
            };
            apply(&mut cmd, option, &spelled(true, option), value);
            if option.2 {
                break;
            }
        }
    }
    (cmd, vars, commands)
}

/// Reads the options of one command (without the program name) into
/// requests, one per URL.
fn convert(words: &[Word], report: &mut Report) -> Vec<Request> {
    let (mut cmd, vars, commands) = read_options(words);

    if !vars.is_empty() {
        let list = vars
            .iter()
            .map(|v| format!("`{v}`"))
            .collect::<Vec<_>>()
            .join(", ");
        cmd.note(
            Level::Changed,
            format!(
                "Shell variables became {{{{process.env.NAME}}}}, read from the environment or the collection's .env file: {list}."
            ),
        );
    }
    for command in &commands {
        cmd.note(
            Level::Lost,
            format!("`$({command})` runs a command in the shell; it was kept as text."),
        );
    }

    if cmd.urls.is_empty() {
        for (level, message) in &cmd.notes {
            report.add(*level, message.clone(), "");
        }
        report.add(
            Level::Lost,
            "A curl command without a URL was left out.",
            "",
        );
        return Vec::new();
    }

    let urls = std::mem::take(&mut cmd.urls);
    let mut requests = Vec::new();
    for url in urls {
        let mut notes = Vec::new();
        let request = build(&cmd, &url, &mut notes);
        for (level, message) in cmd.notes.iter().chain(&notes) {
            report.add(*level, message.clone(), &request.name);
        }
        requests.push(request);
    }
    requests
}

fn apply(
    cmd: &mut Command,
    option: &(Option<char>, &str, bool, Effect),
    spelled: &str,
    value: Option<String>,
) {
    match option.3 {
        Effect::Output => {
            cmd.note(
                Level::Skipped,
                format!("`{spelled}` only changes how curl runs or what it prints."),
            );
            return;
        }
        Effect::Elsewhere(message) => {
            cmd.note(Level::Skipped, format!("`{spelled}`: {message}"));
            return;
        }
        Effect::Unsupported => {
            cmd.note(
                Level::Lost,
                format!("`{spelled}` has no equivalent in Butter, so it was left out."),
            );
            return;
        }
        Effect::Request => {}
    }
    let value = value.unwrap_or_default();
    match option.1 {
        "request" => cmd.method = Some(value),
        "header" => header(cmd, &value),
        "data" | "data-ascii" => cmd.data.push(Data::Plain(value)),
        "data-binary" => cmd.data.push(Data::Binary(value)),
        "data-raw" => cmd.data.push(Data::Raw(value)),
        "data-urlencode" => cmd.data.push(Data::Encode(value)),
        "json" => {
            cmd.json = true;
            cmd.data.push(Data::Json(value));
        }
        "form" => cmd.form.push((value, false)),
        "form-string" => cmd.form.push((value, true)),
        "user" => cmd.user = Some(value),
        "basic" => cmd.auth = AuthKind::Basic,
        "digest" => cmd.auth = AuthKind::Digest,
        "ntlm" => cmd.auth = AuthKind::Ntlm,
        "anyauth" => cmd.auth = AuthKind::Any,
        "oauth2-bearer" => cmd.bearer = Some(value),
        "aws-sigv4" => cmd.aws = Some(value),
        "user-agent" => cmd.user_agent = Some(value),
        "referer" => cmd.referer = Some(value.trim_end_matches(";auto").to_owned()),
        "cookie" => {
            if value.contains('=') {
                cmd.cookies.push(value);
            } else {
                cmd.note(
                    Level::Lost,
                    format!("Cookies read from a file (`-b {value}`) aren't imported."),
                );
            }
        }
        "get" => cmd.get = true,
        "head" => cmd.head = true,
        "upload-file" => cmd.upload = Some(value),
        "url" => cmd.urls.push(value),
        "url-query" => cmd.url_query.push(value),
        "compressed" => cmd.compressed = true,
        "range" => cmd.range = Some(value),
        // Butter follows redirects and doesn't expand URL patterns, as these
        // ask curl to.
        _ => {}
    }
}

fn header(cmd: &mut Command, value: &str) {
    if let Some(file) = value.strip_prefix('@') {
        cmd.note(
            Level::Lost,
            format!("Headers read from a file (`-H @{file}`) aren't imported."),
        );
        return;
    }
    if let Some(name) = value.strip_suffix(';').filter(|n| !n.contains(':')) {
        // `Name;` sends the header with no value.
        cmd.headers.push((name.trim().to_owned(), String::new()));
        return;
    }
    match value.split_once(':') {
        Some((name, rest)) if rest.trim().is_empty() => {
            cmd.note(
                Level::Skipped,
                format!(
                    "`-H '{}:'` stops curl sending a header it adds itself; Butter doesn't add it either.",
                    name.trim()
                ),
            );
        }
        Some((name, rest)) => {
            cmd.headers
                .push((name.trim().to_owned(), rest.trim_start().to_owned()));
        }
        None => cmd.note(
            Level::Lost,
            format!("`-H '{value}'` isn't a header (no `:`), so it was left out."),
        ),
    }
}

fn has_header(headers: &[KeyValue], name: &str) -> bool {
    headers.iter().any(|h| h.name.eq_ignore_ascii_case(name))
}

/// The command's headers, with those its other options add (`-A`, `-e`,
/// `-b`, `-r`, `--compressed`, `--json`) unless given already.
fn headers(cmd: &Command) -> Vec<KeyValue> {
    let mut headers: Vec<KeyValue> = cmd
        .headers
        .iter()
        .map(|(n, v)| KeyValue::new(n, v))
        .collect();
    let add = |headers: &mut Vec<KeyValue>, name: &str, value: &str| {
        if !has_header(headers, name) {
            headers.push(KeyValue::new(name, value));
        }
    };
    if let Some(agent) = &cmd.user_agent {
        add(&mut headers, "User-Agent", agent);
    }
    if let Some(referer) = &cmd.referer {
        add(&mut headers, "Referer", referer);
    }
    if !cmd.cookies.is_empty() {
        add(&mut headers, "Cookie", &cmd.cookies.join("; "));
    }
    if let Some(range) = &cmd.range {
        add(&mut headers, "Range", &format!("bytes={range}"));
    }
    if cmd.compressed {
        // The encodings Butter decodes.
        add(&mut headers, "Accept-Encoding", "gzip, deflate, br");
    }
    if cmd.json {
        add(&mut headers, "Accept", "application/json");
    }
    headers
}

/// The request for one URL of the command.
fn build(cmd: &Command, url: &str, notes: &mut Vec<(Level, String)>) -> Request {
    let mut url = if url.contains("://") || url.starts_with("{{") {
        url.to_owned()
    } else {
        // curl assumes http:// for a URL without a scheme.
        format!("http://{url}")
    };
    for query in &cmd.url_query {
        let pair = match query.strip_prefix('+') {
            Some(raw) => raw.to_owned(),
            None => url_encode_pair(query, notes),
        };
        append_query(&mut url, &pair);
    }

    let mut headers = headers(cmd);

    let mut body = Body::None;
    let mut sends_body = false;
    if !cmd.form.is_empty() {
        sends_body = true;
        body = multipart(&cmd.form, notes);
        if !cmd.data.is_empty() {
            notes.push((
                Level::Lost,
                "curl can't send -d data and -F parts together; the -d data was left out."
                    .to_owned(),
            ));
        }
    } else if !cmd.data.is_empty() {
        let text = data_text(cmd, notes);
        if cmd.get {
            if let Some(DataBody::Text(text)) = &text {
                if !text.is_empty() {
                    append_query(&mut url, text);
                }
            } else if text.is_some() {
                notes.push((
                    Level::Lost,
                    "Data read from a file can't be added to the URL with -G.".to_owned(),
                ));
            }
        } else {
            sends_body = true;
            body = match text {
                Some(DataBody::Text(text)) => text_body(&text, cmd.json, &mut headers),
                Some(DataBody::File(path)) => file_body(&path, cmd.json, &headers),
                None => Body::None,
            };
        }
    } else if let Some(file) = &cmd.upload {
        sends_body = true;
        if file == "-" || file == "." {
            notes.push((
                Level::Lost,
                "`-T -` uploads what curl reads from its input, which isn't imported.".to_owned(),
            ));
        } else {
            note_relative(Path::new(file), notes);
            body = Body::File(vec![BodyFile {
                path: PathBuf::from(file),
                content_type: None,
                enabled: true,
            }]);
        }
    }

    let fallback = if cmd.head {
        Method::Head
    } else if cmd.upload.is_some() && cmd.form.is_empty() && cmd.data.is_empty() {
        Method::Put
    } else if sends_body {
        Method::Post
    } else {
        Method::Get
    };
    let method = match &cmd.method {
        Some(m) => m.parse().unwrap_or_else(|_| {
            notes.push((
                Level::Lost,
                format!("Butter can't send the method {m}; {fallback} is used instead."),
            ));
            fallback
        }),
        None => fallback,
    };

    let auth = auth(cmd, &mut headers, notes);
    let kind = if matches!(body, Body::GraphQl { .. }) {
        RequestKind::GraphQl
    } else {
        RequestKind::Http
    };
    let query = url_params::query_from_url(&[], &url);
    Request {
        name: request_name(method.as_str(), &url),
        kind,
        method: Some(method),
        url,
        query,
        headers,
        body,
        auth,
        ..Request::default()
    }
}

/// `name=value` from `--data-urlencode` and `--url-query`, encoded as curl
/// encodes it.
fn url_encode_pair(value: &str, notes: &mut Vec<(Level, String)>) -> String {
    let encode = |s: &str| url::form_urlencoded::byte_serialize(s.as_bytes()).collect::<String>();
    if let Some((name, content)) = value.split_once('=') {
        if name.is_empty() {
            return encode(content);
        }
        return format!("{name}={}", encode(content));
    }
    if value.contains('@') {
        notes.push((
            Level::Lost,
            format!("`{value}` encodes a file's contents, which aren't imported."),
        ));
        return String::new();
    }
    encode(value)
}

fn append_query(url: &mut String, pair: &str) {
    if pair.is_empty() {
        return;
    }
    let (base, fragment) = match url.find('#') {
        Some(i) => (url[..i].to_owned(), url[i..].to_owned()),
        None => (url.clone(), String::new()),
    };
    let sep = if base.contains('?') {
        if base.ends_with('?') || base.ends_with('&') {
            ""
        } else {
            "&"
        }
    } else {
        "?"
    };
    *url = format!("{base}{sep}{pair}{fragment}");
}

enum DataBody {
    Text(String),
    File(PathBuf),
}

/// The `-d` values joined as curl joins them, or the file they name.
fn data_text(cmd: &Command, notes: &mut Vec<(Level, String)>) -> Option<DataBody> {
    let file_of = |d: &Data| match d {
        Data::Plain(v) | Data::Binary(v) | Data::Json(v) => v.strip_prefix('@').map(str::to_owned),
        Data::Raw(_) | Data::Encode(_) => None,
    };
    let files: Vec<(usize, String)> = cmd
        .data
        .iter()
        .enumerate()
        .filter_map(|(i, d)| file_of(d).map(|f| (i, f)))
        .collect();
    if files.iter().any(|(_, f)| f == "-") {
        notes.push((
            Level::Lost,
            "`-d @-` sends what curl reads from its input, which isn't imported.".to_owned(),
        ));
        return None;
    }
    if files.len() == 1 && cmd.data.len() == 1 {
        let path = PathBuf::from(&files[0].1);
        if matches!(cmd.data[0], Data::Plain(_)) {
            notes.push((
                Level::Changed,
                "curl removes line breaks from a file sent with `-d @file`; Butter sends the file as it is (as `--data-binary` would).".to_owned(),
            ));
        }
        note_relative(&path, notes);
        return Some(DataBody::File(path));
    }
    if !files.is_empty() {
        notes.push((
            Level::Lost,
            "A body made from a file and other -d values isn't imported; only the text values were kept.".to_owned(),
        ));
    }
    let parts: Vec<String> = cmd
        .data
        .iter()
        .filter(|d| file_of(d).is_none())
        .map(|d| match d {
            Data::Plain(v) | Data::Binary(v) | Data::Raw(v) | Data::Json(v) => v.clone(),
            Data::Encode(v) => url_encode_pair(v, notes),
        })
        .collect();
    let joiner = if cmd.json { "" } else { "&" };
    Some(DataBody::Text(parts.join(joiner)))
}

fn note_relative(path: &Path, notes: &mut Vec<(Level, String)>) {
    if path.is_relative() {
        notes.push((
            Level::Changed,
            format!(
                "The body is read from {}; Butter looks for a relative path in the collection's folder.",
                path.display()
            ),
        ));
    }
}

/// The `Content-Type` header's media type, lower case and without
/// parameters, and whether it had parameters (such as a charset).
pub(super) fn content_type(headers: &[KeyValue]) -> Option<(String, bool)> {
    let value = &headers
        .iter()
        .rev()
        .find(|h| h.name.eq_ignore_ascii_case("content-type"))?
        .value;
    let (media, params) = value.split_once(';').unwrap_or((value, ""));
    Some((media.trim().to_ascii_lowercase(), !params.trim().is_empty()))
}

pub(super) fn remove_header(headers: &mut Vec<KeyValue>, name: &str) {
    headers.retain(|h| !h.name.eq_ignore_ascii_case(name));
}

/// A text body in the most fitting body type. The `Content-Type` header is
/// dropped when Butter would send exactly that for the type, so the request
/// reads cleanly and still sends the same.
pub(super) fn text_body(text: &str, json: bool, headers: &mut Vec<KeyValue>) -> Body {
    let ct = content_type(headers);
    let media = ct.as_ref().map(|(m, _)| m.as_str());
    let plain = ct.as_ref().is_some_and(|(_, params)| !params);
    let is_json = |m: &str| m == "application/json" || m.ends_with("+json");
    let is_xml = |m: &str| m == "application/xml" || m == "text/xml" || m.ends_with("+xml");
    match media {
        _ if json && media.is_none_or(is_json) => {
            if media == Some("application/json") && plain {
                remove_header(headers, "content-type");
            }
            graphql_or_json(text)
        }
        Some(m) if is_json(m) => {
            if m == "application/json" && plain {
                remove_header(headers, "content-type");
            }
            graphql_or_json(text)
        }
        Some(m) if is_xml(m) => {
            if m == "application/xml" && plain {
                remove_header(headers, "content-type");
            }
            Body::Xml(text.to_owned())
        }
        Some("text/plain") => {
            if plain {
                remove_header(headers, "content-type");
            }
            Body::Text(text.to_owned())
        }
        Some("application/x-www-form-urlencoded") | None => {
            if let Some(pairs) = form_pairs(text) {
                if plain {
                    remove_header(headers, "content-type");
                }
                Body::Form(pairs)
            } else {
                // Sent as curl sends it: with the form type it assumes.
                if media.is_none() {
                    headers.push(KeyValue::new(
                        "Content-Type",
                        "application/x-www-form-urlencoded",
                    ));
                }
                Body::Text(text.to_owned())
            }
        }
        Some(_) => Body::Text(text.to_owned()),
    }
}

/// A JSON body, or a GraphQL one when it is just a query and variables.
fn graphql_or_json(text: &str) -> Body {
    if let Ok(serde_json::Value::Object(map)) = serde_json::from_str::<serde_json::Value>(text) {
        let only_query = map.keys().all(|k| k == "query" || k == "variables");
        if only_query && let Some(serde_json::Value::String(query)) = map.get("query") {
            let variables = match map.get("variables") {
                None | Some(serde_json::Value::Null) => String::new(),
                Some(v) => serde_json::to_string_pretty(v).unwrap_or_default(),
            };
            return Body::GraphQl {
                query: query.clone(),
                variables,
            };
        }
    }
    Body::Json(text.to_owned())
}

/// The pairs of a form body, decoded, when it is one. Text that isn't made
/// of `name=value` pairs, or that looks like JSON, is not.
pub(super) fn form_pairs(text: &str) -> Option<Vec<KeyValue>> {
    let trimmed = text.trim_start();
    if text.is_empty() || trimmed.starts_with('{') || trimmed.starts_with('[') {
        return None;
    }
    if !text
        .split('&')
        .all(|p| p.contains('=') && !p.starts_with('='))
    {
        return None;
    }
    if text.contains(['\n', '\r']) {
        return None;
    }
    Some(
        url::form_urlencoded::parse(text.as_bytes())
            .map(|(n, v)| KeyValue::new(n, v))
            .collect(),
    )
}

fn file_body(path: &Path, json: bool, headers: &[KeyValue]) -> Body {
    let content_type = match content_type(headers) {
        Some(_) => None,
        None if json => Some("application/json".to_owned()),
        None => Some("application/x-www-form-urlencoded".to_owned()),
    };
    Body::File(vec![BodyFile {
        path: path.to_path_buf(),
        content_type,
        enabled: true,
    }])
}

/// `-F` parts: `name=value`, `name=@file;type=…`, `name=<file`.
fn multipart(form: &[(String, bool)], notes: &mut Vec<(Level, String)>) -> Body {
    let mut parts = Vec::new();
    for (spec, literal) in form {
        let Some((name, value)) = spec.split_once('=') else {
            notes.push((
                Level::Lost,
                format!("`-F {spec}` has no `=`, so it was left out."),
            ));
            continue;
        };
        if *literal {
            parts.push(FormPart {
                name: name.to_owned(),
                value: PartValue::Text(value.to_owned()),
                content_type: None,
                enabled: true,
                about: About::default(),
            });
            continue;
        }
        let (value, params) = split_part_params(value);
        let mut content_type = None;
        for (key, v) in params {
            match key.as_str() {
                "type" => content_type = Some(v),
                "filename" => notes.push((
                    Level::Changed,
                    format!("Part `{name}`: Butter sends the file's own name, not `{v}`."),
                )),
                "headers" => notes.push((
                    Level::Lost,
                    format!("Part `{name}`: extra part headers aren't imported."),
                )),
                _ => {}
            }
        }
        let value = if let Some(file) = value.strip_prefix('@') {
            note_relative(Path::new(file), notes);
            PartValue::Files(vec![PathBuf::from(file)])
        } else if let Some(file) = value.strip_prefix('<') {
            notes.push((
                Level::Changed,
                format!("Part `{name}`: `<{file}` sends the file's contents as a field; Butter sends it as a file."),
            ));
            PartValue::Files(vec![PathBuf::from(file)])
        } else {
            PartValue::Text(value)
        };
        parts.push(FormPart {
            name: name.to_owned(),
            value,
            content_type,
            enabled: true,
            about: About::default(),
        });
    }
    Body::Multipart(parts)
}

/// Splits `@file;type=text/plain;filename=a.txt` into the value and its
/// parameters. A value in quotes keeps its `;`.
fn split_part_params(value: &str) -> (String, Vec<(String, String)>) {
    let (head, rest) = if let Some(quoted) = value.strip_prefix('"') {
        match quoted.find('"') {
            Some(end) => (quoted[..end].to_owned(), &quoted[end + 1..]),
            None => (value.to_owned(), ""),
        }
    } else if value.starts_with('@') || value.starts_with('<') {
        match value.find(';') {
            Some(i) => (value[..i].to_owned(), &value[i..]),
            None => (value.to_owned(), ""),
        }
    } else {
        // Only `;type=` is read after a plain value.
        match value.rfind(";type=") {
            Some(i) => (value[..i].to_owned(), &value[i..]),
            None => (value.to_owned(), ""),
        }
    };
    let params = rest
        .split(';')
        .filter_map(|p| p.split_once('='))
        .map(|(k, v)| {
            (
                k.trim().to_ascii_lowercase(),
                v.trim().trim_matches('"').to_owned(),
            )
        })
        .collect();
    (head, params)
}

/// The request's auth, from `-u` and friends, or from an `Authorization`
/// header when it is plain Basic or Bearer (the header is then dropped,
/// since the auth sends it).
fn auth(cmd: &Command, headers: &mut Vec<KeyValue>, notes: &mut Vec<(Level, String)>) -> Auth {
    if let Some(token) = &cmd.bearer {
        return Auth::Bearer {
            token: token.clone(),
        };
    }
    if let Some(user) = &cmd.user {
        let (username, password) = if let Some((u, p)) = user.split_once(':') {
            (u.to_owned(), p.to_owned())
        } else {
            notes.push((
                Level::Changed,
                "curl would ask for the password, which wasn't given; it was left empty."
                    .to_owned(),
            ));
            (user.clone(), String::new())
        };
        if let Some(spec) = &cmd.aws {
            let parts: Vec<&str> = spec.split(':').collect();
            return Auth::AwsV4 {
                access_key_id: username,
                secret_access_key: password,
                session_token: String::new(),
                service: parts.get(3).copied().unwrap_or_default().to_owned(),
                region: parts.get(2).copied().unwrap_or_default().to_owned(),
                profile_name: String::new(),
            };
        }
        return match cmd.auth {
            AuthKind::Basic => Auth::Basic { username, password },
            AuthKind::Any => {
                notes.push((
                    Level::Changed,
                    "`--anyauth` lets the server choose how to sign in; Basic is used.".to_owned(),
                ));
                Auth::Basic { username, password }
            }
            AuthKind::Digest => Auth::Digest { username, password },
            AuthKind::Ntlm => {
                let (domain, username) = match username.split_once(['\\', '/']) {
                    Some((d, u)) => (d.to_owned(), u.to_owned()),
                    None => (String::new(), username),
                };
                Auth::Ntlm {
                    username,
                    password,
                    domain,
                }
            }
        };
    }
    if cmd.aws.is_some() {
        notes.push((
            Level::Lost,
            "`--aws-sigv4` without `-u` has no credentials; sign-in was left out.".to_owned(),
        ));
    }
    auth_from_header(headers)
}

/// Basic and Bearer `Authorization` headers as auth, removing the header.
/// Anything else stays a header, and the request inherits its auth.
pub(super) fn auth_from_header(headers: &mut Vec<KeyValue>) -> Auth {
    let found: Vec<&KeyValue> = headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("authorization"))
        .collect();
    let [header] = found.as_slice() else {
        return Auth::Inherit;
    };
    let value = header.value.trim();
    let (scheme, credentials) = value.split_once(' ').unwrap_or((value, ""));
    let credentials = credentials.trim();
    let auth = if scheme.eq_ignore_ascii_case("bearer") && !credentials.is_empty() {
        Some(Auth::Bearer {
            token: credentials.to_owned(),
        })
    } else if scheme.eq_ignore_ascii_case("basic") {
        base64::engine::general_purpose::STANDARD
            .decode(credentials)
            .ok()
            .and_then(|b| String::from_utf8(b).ok())
            .and_then(|pair| {
                let (u, p) = pair.split_once(':')?;
                Some(Auth::Basic {
                    username: u.to_owned(),
                    password: p.to_owned(),
                })
            })
    } else {
        None
    };
    match auth {
        Some(auth) => {
            remove_header(headers, "authorization");
            auth
        }
        None => Auth::Inherit,
    }
}
