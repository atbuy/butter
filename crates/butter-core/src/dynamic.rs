//! Dynamic values: `{{$uuid}}`, `{{$timestamp}}`, `{{$randomEmail}}` and
//! the rest, made new each time a placeholder is filled in, so each send
//! (and each place in one request) gets its own.
//!
//! The names are those `.bru` collections use, with a few spellings of the
//! same value (`$guid`, `$uuid`, `$randomUUID`). Random values come from the
//! system's secure source; names, words and places from small built-in
//! lists, so nothing is fetched.

use std::fmt::Write as _;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use crate::auth::{Utc, random_bytes};

/// One dynamic value: its name (with the `$`) and what it gives.
#[derive(Debug, Clone, Copy)]
pub struct Dynamic {
    pub name: &'static str,
    pub description: &'static str,
    generate: fn() -> String,
}

impl Dynamic {
    /// A new value.
    pub fn generate(&self) -> String {
        (self.generate)()
    }
}

macro_rules! dynamic {
    ($name:literal, $description:literal, $generate:expr) => {
        Dynamic {
            name: $name,
            description: $description,
            generate: $generate,
        }
    };
}

/// Every dynamic value, in the order completion lists them.
pub const ALL: &[Dynamic] = &[
    dynamic!("$uuid", "A random UUID (version 4)", uuid),
    dynamic!("$guid", "A random UUID (version 4)", uuid),
    dynamic!("$randomUUID", "A random UUID (version 4)", uuid),
    dynamic!("$timestamp", "The Unix time now, in seconds", timestamp),
    dynamic!(
        "$isoTimestamp",
        "The time now in ISO 8601, in UTC with milliseconds",
        iso_timestamp
    ),
    dynamic!("$randomInt", "A whole number from 0 to 1000", || {
        below(1001).to_string()
    }),
    dynamic!("$randomBoolean", "true or false", || {
        (below(2) == 1).to_string()
    }),
    dynamic!("$randomAlphaNumeric", "One letter or digit", || {
        alphanumeric(1)
    }),
    dynamic!("$randomNanoId", "A random 21-character ID", || {
        pick_chars(
            b"_-0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ",
            21,
        )
    }),
    dynamic!("$randomPassword", "15 random letters and digits", || {
        alphanumeric(15)
    }),
    dynamic!("$randomHexColor", "A color such as #3fa2c4", || {
        format!("#{}", hex(3))
    }),
    dynamic!("$randomColor", "A color name", || pick(COLORS).to_owned()),
    dynamic!("$randomIP", "An IPv4 address", || {
        let mut b = [0u8; 4];
        random_bytes(&mut b);
        format!("{}.{}.{}.{}", b[0], b[1], b[2], b[3])
    }),
    dynamic!("$randomIPV6", "An IPv6 address", || {
        let h = hex(16);
        (0..8)
            .map(|i| &h[i * 4..i * 4 + 4])
            .collect::<Vec<_>>()
            .join(":")
    }),
    dynamic!("$randomMACAddress", "A MAC address", || {
        let h = hex(6);
        (0..6)
            .map(|i| &h[i * 2..i * 2 + 2])
            .collect::<Vec<_>>()
            .join(":")
    }),
    dynamic!("$randomSemver", "A version such as 4.12.3", || {
        format!("{}.{}.{}", below(10), below(20), below(20))
    }),
    dynamic!("$randomFirstName", "A first name", || {
        pick(FIRST_NAMES).to_owned()
    }),
    dynamic!("$randomLastName", "A last name", || {
        pick(LAST_NAMES).to_owned()
    }),
    dynamic!("$randomFullName", "A first and last name", || {
        format!("{} {}", pick(FIRST_NAMES), pick(LAST_NAMES))
    }),
    dynamic!(
        "$randomUserName",
        "A user name such as ada.lovelace42",
        || { user_name() }
    ),
    dynamic!("$randomEmail", "An email address", || {
        format!("{}@{}", user_name(), domain())
    }),
    dynamic!(
        "$randomExampleEmail",
        "An email address at example.com, .net or .org",
        || format!(
            "{}@{}",
            user_name(),
            pick(&["example.com", "example.net", "example.org"])
        )
    ),
    dynamic!(
        "$randomPhoneNumber",
        "A phone number such as 555-301-4482",
        || { format!("555-{:03}-{:04}", 100 + below(900), below(10_000)) }
    ),
    dynamic!("$randomCity", "A city", || pick(CITIES).to_owned()),
    dynamic!("$randomStreetName", "A street name", || street_name()),
    dynamic!("$randomStreetAddress", "A street address", || {
        format!("{} {}", 1 + below(9999), street_name())
    }),
    dynamic!("$randomCountry", "A country", || pick(COUNTRIES)
        .0
        .to_owned()),
    dynamic!("$randomCountryCode", "A two-letter country code", || {
        pick(COUNTRIES).1.to_owned()
    }),
    dynamic!("$randomLatitude", "A latitude", || coordinate(90)),
    dynamic!("$randomLongitude", "A longitude", || coordinate(180)),
    dynamic!("$randomCompanyName", "A company name", || {
        format!("{} {}", capitalized(pick(WORDS)), pick(COMPANY_KINDS))
    }),
    dynamic!("$randomDomainName", "A domain name", domain),
    dynamic!("$randomDomainWord", "A word for a domain name", || {
        pick(WORDS).to_owned()
    }),
    dynamic!("$randomDomainSuffix", "A domain suffix such as com", || {
        pick(SUFFIXES).to_owned()
    }),
    dynamic!("$randomUrl", "An https URL", || format!(
        "https://{}",
        domain()
    )),
    dynamic!("$randomProtocol", "http or https", || {
        pick(&["http", "https"]).to_owned()
    }),
    dynamic!("$randomWord", "A word", || pick(WORDS).to_owned()),
    dynamic!("$randomWords", "A few words", || words(WORDS, 2 + below(3))),
    dynamic!("$randomLoremWord", "A lorem ipsum word", || pick(LOREM)
        .to_owned()),
    dynamic!("$randomLoremWords", "Three lorem ipsum words", || words(
        LOREM, 3
    )),
    dynamic!("$randomLoremSentence", "A lorem ipsum sentence", sentence),
    dynamic!(
        "$randomLoremParagraph",
        "A few lorem ipsum sentences",
        || {
            (0..3 + below(3))
                .map(|_| sentence())
                .collect::<Vec<_>>()
                .join(" ")
        }
    ),
    dynamic!("$randomPrice", "A price such as 42.99", || {
        format!("{}.{:02}", below(1000), below(100))
    }),
    dynamic!("$randomCurrencyCode", "A currency code such as EUR", || {
        pick(CURRENCIES).to_owned()
    }),
    dynamic!(
        "$randomDatePast",
        "A time in the past year, in ISO 8601",
        || { date(false) }
    ),
    dynamic!(
        "$randomDateFuture",
        "A time in the next year, in ISO 8601",
        || { date(true) }
    ),
    dynamic!("$randomWeekday", "A day of the week", || {
        pick(&[
            "Monday",
            "Tuesday",
            "Wednesday",
            "Thursday",
            "Friday",
            "Saturday",
            "Sunday",
        ])
        .to_owned()
    }),
    dynamic!("$randomMonth", "A month", || {
        pick(&[
            "January",
            "February",
            "March",
            "April",
            "May",
            "June",
            "July",
            "August",
            "September",
            "October",
            "November",
            "December",
        ])
        .to_owned()
    }),
    dynamic!("$randomFileName", "A file name such as report.pdf", || {
        let (ext, _) = pick(FILE_TYPES);
        format!("{}.{ext}", pick(WORDS))
    }),
    dynamic!("$randomFileExt", "A file extension such as pdf", || {
        pick(FILE_TYPES).0.to_owned()
    }),
    dynamic!(
        "$randomMimeType",
        "A media type such as application/pdf",
        || { pick(FILE_TYPES).1.to_owned() }
    ),
    dynamic!("$randomUserAgent", "A browser user agent", || {
        format!(
            "Mozilla/5.0 (X11; Linux x86_64; rv:{0}.0) Gecko/20100101 Firefox/{0}.0",
            120 + below(30)
        )
    }),
];

/// The dynamic value called `name` (with its `$`).
pub fn find(name: &str) -> Option<&'static Dynamic> {
    ALL.iter().find(|d| d.name == name)
}

/// A new value for `name`, if it is a dynamic value.
pub fn generate(name: &str) -> Option<String> {
    find(name).map(Dynamic::generate)
}

// ----- Generators -----

/// A random number below `n`.
fn below(n: u64) -> u64 {
    let mut bytes = [0u8; 8];
    random_bytes(&mut bytes);
    // The bias for the small `n` used here is far below one in a billion.
    u64::from_le_bytes(bytes) % n.max(1)
}

fn pick<T: Copy>(list: &[T]) -> T {
    list[usize::try_from(below(list.len() as u64)).unwrap_or(0)]
}

fn pick_chars(alphabet: &[u8], len: usize) -> String {
    (0..len).map(|_| char::from(pick(alphabet))).collect()
}

fn alphanumeric(len: usize) -> String {
    pick_chars(
        b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ",
        len,
    )
}

/// `bytes` random bytes as lowercase hex.
fn hex(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    random_bytes(&mut buf);
    buf.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn uuid() -> String {
    let mut b = [0u8; 16];
    random_bytes(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().fold(String::new(), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    });
    format!(
        "{}-{}-{}-{}-{}",
        &h[0..8],
        &h[8..12],
        &h[12..16],
        &h[16..20],
        &h[20..32]
    )
}

fn timestamp() -> String {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
        .to_string()
}

fn iso_timestamp() -> String {
    Utc::of(SystemTime::now()).iso_millis()
}

/// A time up to a year from now, ahead or back.
fn date(future: bool) -> String {
    let offset = Duration::from_secs(1 + below(365 * 24 * 3600));
    let now = SystemTime::now();
    let at = if future {
        now + offset
    } else {
        now.checked_sub(offset).unwrap_or(now)
    };
    Utc::of(at).iso_millis()
}

fn user_name() -> String {
    let first = pick(FIRST_NAMES).to_lowercase();
    let last = pick(LAST_NAMES).to_lowercase();
    match below(3) {
        0 => format!("{first}.{last}"),
        1 => format!("{first}_{last}{}", below(100)),
        _ => format!("{first}{}", below(1000)),
    }
}

fn domain() -> String {
    format!("{}.{}", pick(WORDS), pick(SUFFIXES))
}

fn street_name() -> String {
    format!("{} {}", pick(LAST_NAMES), pick(STREET_KINDS))
}

/// Degrees from `-max` to `max`, with four decimals.
fn coordinate(max: u64) -> String {
    let tenths = below(max * 2 * 10_000 + 1);
    let value = i64::try_from(tenths).unwrap_or(0) - i64::try_from(max * 10_000).unwrap_or(0);
    let sign = if value < 0 { "-" } else { "" };
    let value = value.unsigned_abs();
    format!("{sign}{}.{:04}", value / 10_000, value % 10_000)
}

fn words(list: &[&str], count: u64) -> String {
    (0..count).map(|_| pick(list)).collect::<Vec<_>>().join(" ")
}

fn sentence() -> String {
    format!("{}.", capitalized(&words(LOREM, 5 + below(6))))
}

fn capitalized(text: &str) -> String {
    let mut chars = text.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

// ----- Lists -----

const FIRST_NAMES: &[&str] = &[
    "Ada", "Alan", "Amara", "Anika", "Ben", "Carla", "Chen", "Dara", "Diego", "Elif", "Emil",
    "Farah", "Grace", "Hana", "Ivan", "Jonas", "Kai", "Lena", "Leo", "Lina", "Malik", "Maya",
    "Mira", "Noah", "Nora", "Omar", "Priya", "Quinn", "Rosa", "Sam", "Sara", "Tariq", "Theo",
    "Uma", "Vera", "Wei", "Yara", "Yusuf", "Zoe", "Zain",
];

const LAST_NAMES: &[&str] = &[
    "Abara", "Berg", "Castillo", "Dubois", "Eriksen", "Fischer", "Garcia", "Haddad", "Ito",
    "Jensen", "Kowalski", "Larsen", "Mendes", "Nakamura", "Novak", "Okafor", "Park", "Quint",
    "Rossi", "Santos", "Schmidt", "Silva", "Tanaka", "Torres", "Ueda", "Varga", "Walsh", "Weber",
    "Xu", "Yilmaz", "Zhang", "Lovelace", "Hopper", "Turing", "Noether", "Curie",
];

const CITIES: &[&str] = &[
    "Amsterdam",
    "Athens",
    "Auckland",
    "Barcelona",
    "Berlin",
    "Bogotá",
    "Buenos Aires",
    "Cairo",
    "Cape Town",
    "Chicago",
    "Copenhagen",
    "Dublin",
    "Helsinki",
    "Istanbul",
    "Kyoto",
    "Lagos",
    "Lima",
    "Lisbon",
    "London",
    "Melbourne",
    "Mexico City",
    "Montreal",
    "Mumbai",
    "Nairobi",
    "Oslo",
    "Paris",
    "Prague",
    "Seoul",
    "Singapore",
    "Stockholm",
    "Toronto",
    "Vienna",
];

const COUNTRIES: &[(&str, &str)] = &[
    ("Argentina", "AR"),
    ("Australia", "AU"),
    ("Austria", "AT"),
    ("Brazil", "BR"),
    ("Canada", "CA"),
    ("Chile", "CL"),
    ("Denmark", "DK"),
    ("Egypt", "EG"),
    ("Finland", "FI"),
    ("France", "FR"),
    ("Germany", "DE"),
    ("Greece", "GR"),
    ("India", "IN"),
    ("Ireland", "IE"),
    ("Italy", "IT"),
    ("Japan", "JP"),
    ("Kenya", "KE"),
    ("Mexico", "MX"),
    ("Netherlands", "NL"),
    ("New Zealand", "NZ"),
    ("Nigeria", "NG"),
    ("Norway", "NO"),
    ("Peru", "PE"),
    ("Poland", "PL"),
    ("Portugal", "PT"),
    ("Singapore", "SG"),
    ("South Africa", "ZA"),
    ("South Korea", "KR"),
    ("Spain", "ES"),
    ("Sweden", "SE"),
    ("Turkey", "TR"),
    ("United Kingdom", "GB"),
    ("United States", "US"),
];

const STREET_KINDS: &[&str] = &["Street", "Avenue", "Road", "Lane", "Way", "Square", "Drive"];

const COMPANY_KINDS: &[&str] = &["Labs", "Systems", "Group", "Works", "Studio", "Co", "Inc"];

const WORDS: &[&str] = &[
    "amber", "anchor", "aspen", "atlas", "beacon", "birch", "breeze", "canyon", "cedar", "comet",
    "coral", "crest", "delta", "drift", "ember", "falcon", "fern", "fjord", "harbor", "hazel",
    "horizon", "island", "jade", "juniper", "lagoon", "lantern", "maple", "meadow", "mesa", "nova",
    "oak", "orbit", "pebble", "pine", "prairie", "quartz", "raven", "ridge", "river", "saffron",
    "sierra", "spruce", "summit", "tide", "timber", "tundra", "valley", "willow",
];

const SUFFIXES: &[&str] = &["com", "net", "org", "io", "dev", "app", "info", "biz"];

const COLORS: &[&str] = &[
    "red", "orange", "yellow", "green", "teal", "blue", "indigo", "violet", "purple", "pink",
    "brown", "black", "white", "grey", "gold", "silver", "cyan", "magenta", "olive", "navy",
];

const CURRENCIES: &[&str] = &[
    "USD", "EUR", "GBP", "JPY", "CHF", "CAD", "AUD", "NZD", "SEK", "NOK", "DKK", "PLN", "CZK",
    "INR", "BRL", "MXN", "ZAR", "SGD", "KRW", "TRY",
];

const FILE_TYPES: &[(&str, &str)] = &[
    ("pdf", "application/pdf"),
    ("json", "application/json"),
    ("xml", "application/xml"),
    ("zip", "application/zip"),
    ("csv", "text/csv"),
    ("txt", "text/plain"),
    ("html", "text/html"),
    ("png", "image/png"),
    ("jpg", "image/jpeg"),
    ("gif", "image/gif"),
    ("svg", "image/svg+xml"),
    ("mp3", "audio/mpeg"),
    ("mp4", "video/mp4"),
];

const LOREM: &[&str] = &[
    "lorem",
    "ipsum",
    "dolor",
    "sit",
    "amet",
    "consectetur",
    "adipiscing",
    "elit",
    "sed",
    "do",
    "eiusmod",
    "tempor",
    "incididunt",
    "ut",
    "labore",
    "et",
    "dolore",
    "magna",
    "aliqua",
    "enim",
    "ad",
    "minim",
    "veniam",
    "quis",
    "nostrud",
    "exercitation",
    "ullamco",
    "laboris",
    "nisi",
    "aliquip",
    "ex",
    "ea",
    "commodo",
    "consequat",
    "duis",
    "aute",
    "irure",
    "in",
    "voluptate",
    "velit",
    "esse",
    "cillum",
    "fugiat",
    "nulla",
    "pariatur",
];

#[cfg(test)]
mod reference;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_unique_and_start_with_a_dollar() {
        for (i, d) in ALL.iter().enumerate() {
            assert!(d.name.starts_with('$'), "{}", d.name);
            assert!(
                ALL[..i].iter().all(|e| e.name != d.name),
                "{} twice",
                d.name
            );
            assert!(!d.generate().is_empty(), "{}", d.name);
        }
    }

    #[test]
    fn uuids_are_version_4() {
        let id = uuid();
        assert_eq!(id.len(), 36);
        assert_eq!(&id[14..15], "4");
        assert!(matches!(&id[19..20], "8" | "9" | "a" | "b"), "{id}");
        assert_ne!(uuid(), uuid());
    }

    #[test]
    fn values_have_their_shapes() {
        for _ in 0..200 {
            let n: u64 = generate("$randomInt").unwrap().parse().unwrap();
            assert!(n <= 1000);
            let lat: f64 = generate("$randomLatitude").unwrap().parse().unwrap();
            assert!((-90.0..=90.0).contains(&lat));
            let ip = generate("$randomIP").unwrap();
            assert!(ip.parse::<std::net::Ipv4Addr>().is_ok(), "{ip}");
            let ip = generate("$randomIPV6").unwrap();
            assert!(ip.parse::<std::net::Ipv6Addr>().is_ok(), "{ip}");
            let email = generate("$randomEmail").unwrap();
            assert_eq!(email.matches('@').count(), 1, "{email}");
            assert_eq!(generate("$randomHexColor").unwrap().len(), 7);
        }
        assert_eq!(generate("$randomNanoId").unwrap().len(), 21);
        assert!(generate("$isoTimestamp").unwrap().ends_with('Z'));
        let ts: u64 = generate("$timestamp").unwrap().parse().unwrap();
        assert!(ts > 1_700_000_000);
        assert_eq!(generate("$nope"), None);
    }
}
