//! Proxies: which one a request goes through, and getting to the server
//! through it.
//!
//! HTTP proxies get plain `http://` requests in full (`GET http://host/…`)
//! and carry everything else through a `CONNECT` tunnel; SOCKS5 proxies
//! carry every connection. A proxy may want a username and password, sent
//! as Basic sign-in (HTTP) or the SOCKS5 username and password method.
//!
//! The rules come from the collection's settings, the command line, or the
//! usual environment variables (`HTTPS_PROXY`, `NO_PROXY` and the rest).

use std::fmt;
use std::io;
use std::net::{IpAddr, SocketAddr};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpStream;
use url::{Host, Url};

use super::{ErrorKind, SendError};

/// How a proxy is spoken to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProxyKind {
    /// An HTTP proxy (`http://`).
    Http,
    /// A SOCKS5 proxy that is given addresses Butter looks up
    /// (`socks5://`).
    Socks5,
    /// A SOCKS5 proxy that looks up host names itself (`socks5h://`).
    Socks5h,
}

impl ProxyKind {
    fn scheme(self) -> &'static str {
        match self {
            ProxyKind::Http => "http",
            ProxyKind::Socks5 => "socks5",
            ProxyKind::Socks5h => "socks5h",
        }
    }
}

/// A proxy, and the username and password it wants, if any.
#[derive(Clone, PartialEq, Eq)]
pub struct Proxy {
    kind: ProxyKind,
    host: String,
    port: u16,
    username: Option<String>,
    password: Option<String>,
}

impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Never the password.
        f.write_str(&self.to_string())
    }
}

/// The proxy's address, with its username but never its password, such as
/// `http://ada@proxy.example.com:3128`.
impl fmt::Display for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}://", self.kind.scheme())?;
        if let Some(username) = &self.username {
            write!(f, "{username}@")?;
        }
        write!(f, "{}", self.authority())
    }
}

impl Proxy {
    /// Reads a proxy's address, such as `http://proxy.example.com:3128`,
    /// `socks5h://127.0.0.1:1080` or `proxy.example.com:3128` (HTTP). A
    /// username and password may be given in it
    /// (`http://ada:secret@proxy:3128`). The port defaults to 80 for HTTP
    /// and 1080 for SOCKS.
    ///
    /// # Errors
    ///
    /// Returns why `text` isn't a proxy Butter can use.
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if text.is_empty() {
            return Err("no proxy address is given".to_owned());
        }
        let with_scheme = if text.contains("://") {
            text.to_owned()
        } else {
            format!("http://{text}")
        };
        let url = Url::parse(&with_scheme).map_err(|_| format!("`{text}` isn't an address"))?;
        let kind = match url.scheme() {
            "http" => ProxyKind::Http,
            "socks5" => ProxyKind::Socks5,
            "socks5h" => ProxyKind::Socks5h,
            "https" => {
                return Err(
                    "proxies reached over HTTPS aren't supported yet; use `http://`".to_owned(),
                );
            }
            "socks4" | "socks4a" => {
                return Err("SOCKS4 proxies aren't supported; use `socks5://`".to_owned());
            }
            other => return Err(format!("`{other}://` isn't a kind of proxy")),
        };
        let host = match url.host() {
            Some(Host::Domain(domain)) => domain.to_owned(),
            Some(Host::Ipv4(ip)) => ip.to_string(),
            Some(Host::Ipv6(ip)) => ip.to_string(),
            None => return Err(format!("`{text}` has no host")),
        };
        if !matches!(url.path(), "" | "/") || url.query().is_some() {
            return Err(format!(
                "`{text}` has a path; a proxy is only a host and a port"
            ));
        }
        let port = url.port().unwrap_or(match kind {
            ProxyKind::Http => 80,
            ProxyKind::Socks5 | ProxyKind::Socks5h => 1080,
        });
        let decode = |s: &str| {
            percent_encoding::percent_decode_str(s)
                .decode_utf8_lossy()
                .into_owned()
        };
        let username = Some(decode(url.username())).filter(|u| !u.is_empty());
        let password = url.password().map(decode);
        Ok(Self {
            kind,
            host,
            port,
            username,
            password,
        })
    }

    /// The same proxy, signed in to as `username` with `password`. An
    /// empty username signs in as no one.
    #[must_use]
    pub fn with_credentials(mut self, username: &str, password: Option<&str>) -> Self {
        self.username = Some(username.to_owned()).filter(|u| !u.is_empty());
        self.password = self.username.as_ref().and(password.map(str::to_owned));
        self
    }

    pub(super) fn host(&self) -> &str {
        &self.host
    }

    pub(super) fn port(&self) -> u16 {
        self.port
    }

    pub fn kind(&self) -> ProxyKind {
        self.kind
    }

    pub fn username(&self) -> Option<&str> {
        self.username.as_deref()
    }

    pub fn has_password(&self) -> bool {
        self.password.is_some()
    }

    /// `host:port`, with brackets around an IPv6 address.
    pub fn authority(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// The `Proxy-Authorization` value, when a username is set.
    pub(crate) fn authorization(&self) -> Option<String> {
        let username = self.username.as_ref()?;
        let password = self.password.as_deref().unwrap_or("");
        Some(format!(
            "Basic {}",
            BASE64.encode(format!("{username}:{password}"))
        ))
    }

    /// What must never be shown or kept: the password and the sign-in made
    /// from it.
    pub fn secrets(&self) -> Vec<String> {
        let mut secrets = Vec::new();
        if let Some(password) = self.password.clone().filter(|p| !p.is_empty()) {
            secrets.push(password);
        }
        if self.password.is_some() {
            if let Some(authorization) = self.authorization() {
                secrets.push(authorization["Basic ".len()..].to_owned());
            }
        }
        secrets
    }
}

/// Which requests go through which proxy.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ProxyRules {
    /// For `http://` requests.
    http: Option<Proxy>,
    /// For `https://` requests.
    https: Option<Proxy>,
    /// Hosts reached directly.
    bypass: Vec<Bypass>,
    /// The list they were read from.
    bypass_text: String,
    /// Loopback addresses and `localhost` reached directly too.
    bypass_loopback: bool,
}

/// One entry of a list of hosts reached directly.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Bypass {
    All,
    /// A host and its subdomains, on any port or on one.
    Domain(String, Option<u16>),
    /// An address, on any port or on one.
    Address(IpAddr, Option<u16>),
    /// A range of addresses, such as `10.0.0.0/8`.
    Network(IpAddr, u8),
}

/// Where a variable of the environment came from, and its value.
type Found = Option<(&'static str, String)>;

impl ProxyRules {
    /// No proxy at all.
    pub fn none() -> Self {
        Self::default()
    }

    /// Every request through `proxy`.
    pub fn all(proxy: Proxy) -> Self {
        Self {
            http: Some(proxy.clone()),
            https: Some(proxy),
            ..Self::default()
        }
    }

    /// The rules the environment sets, as most tools read them:
    /// `http_proxy` for `http://` requests, `HTTPS_PROXY` for `https://`
    /// ones, `ALL_PROXY` for both when they aren't set, and `NO_PROXY` for
    /// the hosts reached directly. The lowercase name wins over the
    /// uppercase one; `HTTP_PROXY` isn't read, since some servers set it
    /// from what a request says. `localhost` and loopback addresses are
    /// never sent to these proxies. `var` looks a variable up.
    ///
    /// # Errors
    ///
    /// Returns the variable and why its value isn't usable.
    pub fn from_env(var: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let get = |names: &[&'static str]| -> Found {
            names.iter().find_map(|name| {
                var(name)
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
                    .map(|v| (*name, v))
            })
        };
        let read = |found: Found| -> Result<Option<Proxy>, String> {
            found
                .map(|(name, value)| {
                    Proxy::parse(&value).map_err(|why| format!("`{name}` isn't used: {why}"))
                })
                .transpose()
        };
        let all = read(get(&["all_proxy", "ALL_PROXY"]))?;
        let http = read(get(&["http_proxy"]))?.or_else(|| all.clone());
        let https = read(get(&["https_proxy", "HTTPS_PROXY"]))?.or(all);
        let mut rules = Self {
            http,
            https,
            bypass: Vec::new(),
            bypass_text: String::new(),
            bypass_loopback: true,
        };
        if let Some((_, list)) = get(&["no_proxy", "NO_PROXY"]) {
            rules.set_bypass(&list);
        }
        Ok(rules)
    }

    /// Reaches the hosts in `list` directly: names separated by commas or
    /// spaces, each a host and its subdomains (`example.com`,
    /// `.example.com` or `*.example.com`), an address (`10.1.2.3`,
    /// `::1`), a range (`10.0.0.0/8`), any of these with `:port`, or `*`
    /// for every host. It replaces the list set before.
    pub fn set_bypass(&mut self, list: &str) {
        list.trim().clone_into(&mut self.bypass_text);
        self.bypass = list
            .split(|c: char| c == ',' || c.is_whitespace())
            .filter_map(Bypass::parse)
            .collect();
    }

    /// The hosts reached directly, as listed.
    pub fn bypass(&self) -> &str {
        &self.bypass_text
    }

    /// Whether any request goes through a proxy.
    pub fn is_empty(&self) -> bool {
        self.http.is_none() && self.https.is_none()
    }

    /// The proxies, for `http://` and for `https://` requests.
    pub fn proxies(&self) -> (Option<&Proxy>, Option<&Proxy>) {
        (self.http.as_ref(), self.https.as_ref())
    }

    /// The proxy a request to `url` goes through, if any.
    pub fn for_url(&self, url: &Url) -> Option<&Proxy> {
        let proxy = match url.scheme() {
            "http" => self.http.as_ref(),
            "https" => self.https.as_ref(),
            _ => None,
        }?;
        let host = url.host()?;
        let port = url.port_or_known_default();
        if self.bypass_loopback && is_loopback(&host) {
            return None;
        }
        if self.bypass.iter().any(|b| b.matches(&host, port)) {
            return None;
        }
        Some(proxy)
    }

    /// What must never be shown or kept: the proxies' passwords and the
    /// sign-ins made from them.
    pub fn secrets(&self) -> Vec<String> {
        let mut secrets: Vec<String> = self
            .http
            .iter()
            .chain(self.https.iter())
            .flat_map(Proxy::secrets)
            .collect();
        secrets.sort();
        secrets.dedup();
        secrets
    }
}

fn is_loopback(host: &Host<&str>) -> bool {
    match host {
        Host::Domain(domain) => {
            let domain = domain.trim_end_matches('.').to_ascii_lowercase();
            domain == "localhost" || domain.ends_with(".localhost")
        }
        Host::Ipv4(ip) => ip.is_loopback(),
        Host::Ipv6(ip) => ip.is_loopback(),
    }
}

impl Bypass {
    fn parse(entry: &str) -> Option<Self> {
        let entry = entry.trim().to_ascii_lowercase();
        if entry.is_empty() {
            return None;
        }
        if entry == "*" {
            return Some(Bypass::All);
        }
        if let Some((address, bits)) = entry.split_once('/') {
            let address: IpAddr = address.trim_matches(['[', ']']).parse().ok()?;
            let bits: u8 = bits.parse().ok()?;
            let most = if address.is_ipv4() { 32 } else { 128 };
            return (bits <= most).then_some(Bypass::Network(address, bits));
        }
        if let Ok(address) = entry.trim_matches(['[', ']']).parse::<IpAddr>() {
            return Some(Bypass::Address(address, None));
        }
        let (host, port) = match entry.rsplit_once(':') {
            Some((host, port)) if !host.contains(':') || host.ends_with(']') => {
                (host, Some(port.parse::<u16>().ok()?))
            }
            _ => (entry.as_str(), None),
        };
        if let Ok(address) = host.trim_matches(['[', ']']).parse::<IpAddr>() {
            return Some(Bypass::Address(address, port));
        }
        let domain = host
            .trim_start_matches('*')
            .trim_start_matches('.')
            .trim_end_matches('.');
        (!domain.is_empty()).then(|| Bypass::Domain(domain.to_owned(), port))
    }

    fn matches(&self, host: &Host<&str>, port: Option<u16>) -> bool {
        let port_matches = |wanted: &Option<u16>| wanted.is_none() || *wanted == port;
        match (self, host) {
            (Bypass::All, _) => true,
            (Bypass::Domain(domain, wanted), Host::Domain(name)) => {
                let name = name.trim_end_matches('.').to_ascii_lowercase();
                port_matches(wanted)
                    && (name == *domain
                        || name
                            .strip_suffix(domain.as_str())
                            .is_some_and(|rest| rest.ends_with('.')))
            }
            (Bypass::Address(address, wanted), Host::Ipv4(ip)) => {
                port_matches(wanted) && *address == IpAddr::V4(*ip)
            }
            (Bypass::Address(address, wanted), Host::Ipv6(ip)) => {
                port_matches(wanted) && *address == IpAddr::V6(*ip)
            }
            (Bypass::Network(network, bits), Host::Ipv4(ip)) => {
                in_network(IpAddr::V4(*ip), *network, *bits)
            }
            (Bypass::Network(network, bits), Host::Ipv6(ip)) => {
                in_network(IpAddr::V6(*ip), *network, *bits)
            }
            _ => false,
        }
    }
}

fn in_network(address: IpAddr, network: IpAddr, bits: u8) -> bool {
    match (address, network) {
        (IpAddr::V4(a), IpAddr::V4(n)) => {
            let mask = u32::MAX.checked_shl(32 - u32::from(bits)).unwrap_or(0);
            u32::from(a) & mask == u32::from(n) & mask
        }
        (IpAddr::V6(a), IpAddr::V6(n)) => {
            let mask = u128::MAX.checked_shl(128 - u32::from(bits)).unwrap_or(0);
            u128::from(a) & mask == u128::from(n) & mask
        }
        _ => false,
    }
}

/// The largest answer to `CONNECT` read.
const MAX_CONNECT_ANSWER: usize = 64 * 1024;

/// Asks the HTTP proxy on `tcp` for a tunnel to `authority` (`host:port`).
pub(super) async fn connect_tunnel(
    tcp: &mut TcpStream,
    proxy: &Proxy,
    authority: &str,
) -> Result<(), SendError> {
    let mut request = format!(
        "CONNECT {authority} HTTP/1.1\r\nHost: {authority}\r\nUser-Agent: {}\r\n",
        super::USER_AGENT
    );
    if let Some(authorization) = proxy.authorization() {
        request.push_str("Proxy-Authorization: ");
        request.push_str(&authorization);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    tcp.write_all(request.as_bytes())
        .await
        .map_err(|e| lost(proxy, &e))?;

    // Read up to the end of the head, a byte at a time once close, so that
    // nothing meant for the tunnel is taken.
    let mut head = Vec::new();
    loop {
        let mut byte = [0u8; 1];
        let read = match tcp.read(&mut byte).await {
            Ok(read) => read,
            Err(e) if e.kind() == io::ErrorKind::ConnectionReset => 0,
            Err(e) => return Err(lost(proxy, &e)),
        };
        if read == 0 {
            return Err(proxy_error(
                proxy,
                ErrorKind::Connect,
                format!(
                    "the proxy `{}` closed the connection instead of opening a tunnel to `{authority}`; if it's a SOCKS proxy, use `socks5://`",
                    proxy.authority()
                ),
            ));
        }
        head.push(byte[0]);
        if head.ends_with(b"\r\n\r\n") {
            break;
        }
        if head.len() > MAX_CONNECT_ANSWER {
            return Err(proxy_error(
                proxy,
                ErrorKind::Protocol,
                format!("the proxy `{}` sent an answer too long", proxy.authority()),
            ));
        }
    }
    let mut headers = [httparse::EMPTY_HEADER; 64];
    let mut response = httparse::Response::new(&mut headers);
    let parsed = response.parse(&head);
    let (Ok(httparse::Status::Complete(_)), Some(status)) = (parsed, response.code) else {
        return Err(proxy_error(
            proxy,
            ErrorKind::Protocol,
            format!(
                "the proxy `{}` didn't answer in HTTP; is it a SOCKS proxy? Then use `socks5://`",
                proxy.authority()
            ),
        ));
    };
    if (200..300).contains(&status) {
        return Ok(());
    }
    let reason = response.reason.unwrap_or_default();
    let status_text = format!("{status} {reason}").trim().to_owned();
    let challenges: Vec<String> = response
        .headers
        .iter()
        .filter(|h| h.name.eq_ignore_ascii_case("proxy-authenticate"))
        .map(|h| String::from_utf8_lossy(h.value).into_owned())
        .collect();
    let at = proxy.authority();
    let message = match status {
        407 => {
            let offers_basic = challenges.is_empty()
                || challenges
                    .iter()
                    .any(|c| c.trim_start().to_ascii_lowercase().starts_with("basic"));
            if !offers_basic {
                let schemes: Vec<&str> = challenges
                    .iter()
                    .filter_map(|c| c.split_whitespace().next())
                    .collect();
                format!(
                    "the proxy `{at}` wants to sign in with {}, which Butter doesn't do for proxies; only a username and password (Basic) is sent",
                    schemes.join(" or ")
                )
            } else if proxy.username.is_some() {
                format!("the proxy `{at}` refused the username and password ({status_text})")
            } else {
                format!("the proxy `{at}` wants a username and password ({status_text})")
            }
        }
        502..=504 => {
            format!("the proxy `{at}` couldn't reach `{authority}` ({status_text})")
        }
        _ => format!("the proxy `{at}` refused to connect to `{authority}` ({status_text})"),
    };
    Err(proxy_error(proxy, ErrorKind::Connect, message))
}

/// Asks the SOCKS5 proxy on `tcp` for a connection to `host` on `port`.
/// `address` is used in place of the host's name when given.
pub(super) async fn socks5_connect(
    tcp: &mut TcpStream,
    proxy: &Proxy,
    host: &str,
    address: Option<SocketAddr>,
    port: u16,
) -> Result<(), SendError> {
    let at = proxy.authority();
    let lost = |e: io::Error| lost(proxy, &e);
    socks5_sign_in(tcp, proxy).await?;

    // The request: connect to an address or a name.
    let mut request = vec![0x05, 0x01, 0x00];
    match address.map(|a| a.ip()) {
        Some(IpAddr::V4(ip)) => {
            request.push(0x01);
            request.extend_from_slice(&ip.octets());
        }
        Some(IpAddr::V6(ip)) => {
            request.push(0x04);
            request.extend_from_slice(&ip.octets());
        }
        None => {
            let Ok(len) = u8::try_from(host.len()) else {
                return Err(proxy_error(
                    proxy,
                    ErrorKind::InvalidRequest,
                    format!("`{host}` is too long a name for a SOCKS5 proxy"),
                ));
            };
            request.push(0x03);
            request.push(len);
            request.extend_from_slice(host.as_bytes());
        }
    }
    request.extend_from_slice(&port.to_be_bytes());
    tcp.write_all(&request).await.map_err(lost)?;

    let mut answer = [0u8; 4];
    tcp.read_exact(&mut answer).await.map_err(lost)?;
    if answer[1] != 0x00 {
        let target = format!("`{host}` on port {port}");
        let message = match answer[1] {
            0x02 => format!("the proxy `{at}` isn't allowed to connect to {target}"),
            0x03 => format!("the proxy `{at}` can't reach the network of {target}"),
            0x04 => format!("the proxy `{at}` can't reach {target}"),
            0x05 => format!("{target} refused the proxy `{at}`'s connection"),
            0x06 => format!("{target} didn't answer the proxy `{at}` in time"),
            0x08 => format!("the proxy `{at}` doesn't take this kind of address"),
            _ => format!("the proxy `{at}` couldn't connect to {target}"),
        };
        return Err(proxy_error(proxy, ErrorKind::Connect, message));
    }
    // The address the proxy connected from, which isn't needed.
    let rest = match answer[3] {
        0x01 => 4,
        0x04 => 16,
        0x03 => {
            let mut len = [0u8; 1];
            tcp.read_exact(&mut len).await.map_err(lost)?;
            usize::from(len[0])
        }
        _ => {
            return Err(proxy_error(
                proxy,
                ErrorKind::Protocol,
                format!("the proxy `{at}` sent an answer Butter can't read"),
            ));
        }
    };
    let mut skip = vec![0u8; rest + 2];
    tcp.read_exact(&mut skip).await.map_err(lost)?;
    Ok(())
}

/// The SOCKS5 greeting, and the sign-in when the proxy wants one.
async fn socks5_sign_in(tcp: &mut TcpStream, proxy: &Proxy) -> Result<(), SendError> {
    let at = proxy.authority();
    let lost = |e: io::Error| lost(proxy, &e);
    // Greeting: the sign-in methods offered.
    let methods: &[u8] = if proxy.username.is_some() {
        &[0x00, 0x02]
    } else {
        &[0x00]
    };
    let mut greeting = vec![0x05, u8::try_from(methods.len()).unwrap_or(1)];
    greeting.extend_from_slice(methods);
    tcp.write_all(&greeting).await.map_err(lost)?;
    let mut chosen = [0u8; 2];
    tcp.read_exact(&mut chosen).await.map_err(lost)?;
    if chosen[0] != 0x05 {
        return Err(proxy_error(
            proxy,
            ErrorKind::Protocol,
            format!("`{at}` isn't a SOCKS5 proxy; is it an HTTP proxy? Then use `http://`"),
        ));
    }
    match chosen[1] {
        0x00 => {}
        0x02 => {
            let username = proxy.username.as_deref().unwrap_or("").as_bytes();
            let password = proxy.password.as_deref().unwrap_or("").as_bytes();
            let (Ok(user_len), Ok(pass_len)) =
                (u8::try_from(username.len()), u8::try_from(password.len()))
            else {
                return Err(proxy_error(
                    proxy,
                    ErrorKind::InvalidRequest,
                    "a SOCKS5 username and password are at most 255 bytes each".to_owned(),
                ));
            };
            let mut sign_in = vec![0x01, user_len];
            sign_in.extend_from_slice(username);
            sign_in.push(pass_len);
            sign_in.extend_from_slice(password);
            tcp.write_all(&sign_in).await.map_err(lost)?;
            let mut answer = [0u8; 2];
            tcp.read_exact(&mut answer).await.map_err(lost)?;
            if answer[1] != 0x00 {
                return Err(proxy_error(
                    proxy,
                    ErrorKind::Connect,
                    format!("the proxy `{at}` refused the username and password"),
                ));
            }
        }
        _ => {
            let message = if proxy.username.is_some() {
                format!("the proxy `{at}` accepts none of the ways Butter signs in")
            } else {
                format!("the proxy `{at}` wants a username and password")
            };
            return Err(proxy_error(proxy, ErrorKind::Connect, message));
        }
    }
    Ok(())
}

fn lost(proxy: &Proxy, err: &io::Error) -> SendError {
    proxy_error(
        proxy,
        ErrorKind::Connect,
        format!(
            "the connection to the proxy `{}` failed: {}",
            proxy.authority(),
            match err.kind() {
                io::ErrorKind::UnexpectedEof => "it closed the connection".to_owned(),
                io::ErrorKind::ConnectionReset => "it reset the connection".to_owned(),
                _ => err.to_string(),
            }
        ),
    )
}

/// An error of the proxy's making, marked as such.
pub(super) fn proxy_error(proxy: &Proxy, kind: ErrorKind, message: String) -> SendError {
    let mut error = SendError::new(kind, message);
    error.proxy = Some(proxy.to_string());
    error
}

#[cfg(test)]
mod tests {
    use super::*;

    fn listed(proxy: &str, bypass: &str) -> ProxyRules {
        let mut rules = ProxyRules::all(Proxy::parse(proxy).unwrap());
        rules.set_bypass(bypass);
        rules
    }

    fn goes_through(rules: &ProxyRules, url: &str) -> bool {
        rules.for_url(&Url::parse(url).unwrap()).is_some()
    }

    #[test]
    fn proxies_are_read_from_their_address() {
        let proxy = Proxy::parse("proxy.example.com:3128").unwrap();
        assert_eq!(proxy.kind(), ProxyKind::Http);
        assert_eq!(proxy.authority(), "proxy.example.com:3128");
        assert_eq!(
            Proxy::parse("http://proxy").unwrap().authority(),
            "proxy:80"
        );
        assert_eq!(
            Proxy::parse("socks5h://[::1]").unwrap().authority(),
            "[::1]:1080"
        );
        let signed = Proxy::parse("http://ada%40corp:p%3Ass@proxy:8080/").unwrap();
        assert_eq!(signed.username(), Some("ada@corp"));
        assert_eq!(signed.to_string(), "http://ada@corp@proxy:8080");
        assert_eq!(
            signed.authorization().unwrap(),
            format!("Basic {}", BASE64.encode("ada@corp:p:ss"))
        );
        assert!(!format!("{signed:?}").contains("p:ss"));
        assert_eq!(signed.secrets().len(), 2);

        for (text, why) in [
            ("https://proxy:443", "over HTTPS"),
            ("socks4://proxy", "SOCKS4"),
            ("ftp://proxy", "isn't a kind of proxy"),
            ("http://proxy:3128/path", "has a path"),
            ("", "no proxy address"),
        ] {
            let err = Proxy::parse(text).unwrap_err();
            assert!(err.contains(why), "{text}: {err}");
        }
    }

    #[test]
    fn hosts_listed_are_reached_directly() {
        let rules = listed(
            "http://proxy:3128",
            "internal.example, .corp.example,*.lan 10.0.0.0/8, 192.168.1.5:8080, [::2], api.test:8443",
        );
        assert!(goes_through(&rules, "https://example.com/"));
        assert!(!goes_through(&rules, "https://internal.example/"));
        assert!(!goes_through(&rules, "https://a.b.internal.example/"));
        assert!(goes_through(&rules, "https://notinternal.example/"));
        assert!(!goes_through(&rules, "http://corp.example/"));
        assert!(!goes_through(&rules, "http://x.corp.example/"));
        assert!(!goes_through(&rules, "http://printer.lan/"));
        assert!(!goes_through(&rules, "http://10.20.30.40/"));
        assert!(goes_through(&rules, "http://11.0.0.1/"));
        assert!(!goes_through(&rules, "http://192.168.1.5:8080/"));
        assert!(goes_through(&rules, "http://192.168.1.5/"));
        assert!(!goes_through(&rules, "http://[::2]/"));
        assert!(!goes_through(&rules, "https://api.test:8443/"));
        assert!(goes_through(&rules, "https://api.test/"));
        // An explicit proxy takes local servers too, unless listed.
        assert!(goes_through(&rules, "http://localhost:8080/"));
        let everything = listed("http://proxy:3128", "*");
        assert!(!goes_through(&everything, "https://example.com/"));
        // Only HTTP and HTTPS go through proxies.
        assert!(!goes_through(&rules, "ftp://example.com/"));
    }

    #[test]
    fn the_environment_is_read_as_usual() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |name: &str| {
                pairs
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        let rules = ProxyRules::from_env(env(&[
            ("HTTPS_PROXY", "http://upper:1"),
            ("https_proxy", "http://lower:2"),
            ("HTTP_PROXY", "http://ignored:3"),
            ("NO_PROXY", "skip.example"),
        ]))
        .unwrap();
        let (http, https) = rules.proxies();
        assert!(http.is_none(), "HTTP_PROXY isn't read");
        assert_eq!(https.unwrap().authority(), "lower:2");
        assert!(!goes_through(&rules, "https://skip.example/"));
        assert!(goes_through(&rules, "https://example.com/"));
        assert!(!goes_through(&rules, "https://localhost/"));
        assert!(!goes_through(&rules, "https://127.0.0.1:8443/"));
        assert!(!goes_through(&rules, "https://[::1]/"));
        assert!(!goes_through(&rules, "https://app.localhost/"));

        let rules = ProxyRules::from_env(env(&[
            ("ALL_PROXY", "socks5h://tunnel:1080"),
            ("http_proxy", "http://web:3128"),
        ]))
        .unwrap();
        let (http, https) = rules.proxies();
        assert_eq!(http.unwrap().authority(), "web:3128");
        assert_eq!(https.unwrap().kind(), ProxyKind::Socks5h);

        assert!(ProxyRules::from_env(env(&[])).unwrap().is_empty());
        let err = ProxyRules::from_env(env(&[("https_proxy", "https://p:1")])).unwrap_err();
        assert!(err.starts_with("`https_proxy` isn't used"), "{err}");
    }
}
