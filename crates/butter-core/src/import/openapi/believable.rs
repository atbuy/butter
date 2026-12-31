//! Values for a schema that gives none, by what its fields are called: an
//! answer made from it then looks like one the API could give.
//!
//! The same schema always gets the same values.

use regex_syntax::hir::{Class, Hir, HirKind};

/// How long a text made from a pattern may get.
const LONGEST: usize = 500;

/// What is known of a value besides its schema.
#[derive(Debug, Clone, Default)]
pub(super) struct Place {
    /// The field it is in, or that its list is in.
    pub name: String,
    /// The schema it came from by a `$ref`, or the one of the list it is in.
    pub schema: String,
    /// The words for what the field belongs to, such as `product`.
    pub owner: Vec<String>,
    /// Which item of a list it is, or is in.
    pub nth: usize,
    /// Whether it is in a list.
    pub listed: bool,
    /// The status of the response, and its words.
    pub status: Option<(u16, String)>,
}

impl Place {
    /// The words for the value itself, which its fields then belong to.
    pub(super) fn own_words(&self) -> Vec<String> {
        let mut words = words(&self.name);
        words.extend(words_of_schema(&self.schema));
        words
    }

    fn failed(&self) -> Option<&(u16, String)> {
        self.status.as_ref().filter(|(status, _)| *status >= 400)
    }

    fn pick<'t>(&self, from: &[&'t str]) -> &'t str {
        from[self.nth % from.len()]
    }

    fn number(&self) -> usize {
        self.nth + 1
    }
}

/// `createdAt`, `created_at` and `Created-At` are `created at`. The last
/// word is put in the singular.
pub(super) fn words(name: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut word = String::new();
    let chars: Vec<char> = name.replace("IDs", "Ids").chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        let before = i.checked_sub(1).map(|i| chars[i]);
        // `userID` is `user id`, and `URLPath` is `url path`.
        let starts = c.is_uppercase()
            && (before.is_some_and(|b| b.is_lowercase() || b.is_numeric())
                || (before.is_some_and(char::is_uppercase)
                    && chars.get(i + 1).is_some_and(|n| n.is_lowercase())));
        if (starts || !c.is_alphanumeric()) && !word.is_empty() {
            out.push(std::mem::take(&mut word));
        }
        if c.is_alphanumeric() {
            word.extend(c.to_lowercase());
        }
    }
    if !word.is_empty() {
        out.push(word);
    }
    if let Some(last) = out.last_mut() {
        *last = singular(last);
    }
    out
}

/// Those of a schema's name, without what says what kind of schema it is.
fn words_of_schema(name: &str) -> Vec<String> {
    const KINDS: [&str; 13] = [
        "response", "request", "dto", "schema", "model", "out", "output", "read", "view", "detail",
        "summary", "base", "item",
    ];
    let mut words = words(name);
    while words.len() > 1 && words.last().is_some_and(|w| KINDS.contains(&w.as_str())) {
        words.pop();
    }
    words
}

fn singular(word: &str) -> String {
    if let Some(start) = word.strip_suffix("ies").filter(|s| s.len() > 1) {
        return format!("{start}y");
    }
    for end in ["sses", "xes", "ches", "shes"] {
        if word.ends_with(end) {
            return word[..word.len() - 2].to_owned();
        }
    }
    let stays = ["ss", "us", "is", "as"]
        .iter()
        .any(|end| word.ends_with(end));
    match word.strip_suffix('s') {
        Some(start) if !stays && start.len() > 1 => start.to_owned(),
        _ => word.to_owned(),
    }
}

/// What something with a name is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Person,
    Company,
    Product,
    Category,
    City,
    Country,
    File,
}

/// The last word that says it: a `product owner` is a person.
fn kind(words: &[String]) -> Option<Kind> {
    words.iter().rev().find_map(|word| {
        Some(match word.as_str() {
            "user" | "person" | "customer" | "owner" | "author" | "member" | "employee"
            | "contact" | "assignee" | "creator" | "reviewer" | "patient" | "student"
            | "teacher" | "driver" | "guest" | "recipient" | "sender" | "profile" | "account"
            | "admin" | "manager" | "client" | "buyer" | "seller" => Kind::Person,
            "company" | "organization" | "organisation" | "org" | "vendor" | "supplier"
            | "brand" | "manufacturer" | "store" | "shop" | "merchant" | "employer" => {
                Kind::Company
            }
            "product" | "item" | "article" | "good" | "variant" | "merchandise" => Kind::Product,
            "category" | "tag" | "label" | "topic" | "genre" | "department" => Kind::Category,
            "city" | "town" => Kind::City,
            "country" | "nation" => Kind::Country,
            "file" | "document" | "attachment" | "upload" => Kind::File,
            _ => return None,
        })
    })
}

const FIRST: [&str; 4] = ["Maya", "Omar", "June", "Leo"];
const LAST: [&str; 4] = ["Lind", "Reyes", "Park", "Novak"];
const PRODUCTS: [&str; 4] = ["Desk lamp", "Oak chair", "Wall clock", "Tea set"];
const CATEGORIES: [&str; 4] = ["home", "office", "garden", "kitchen"];
const DAY: &str = "2026-01-15";

/// What a text could be, the best first. A shorter one after it is for a
/// schema that only takes that.
pub(super) fn texts(place: &Place, format: &str) -> Vec<String> {
    let words = words(&place.name);
    let (last, before) = match words.split_last() {
        Some((last, before)) => (last.as_str(), before.last().map_or("", String::as_str)),
        None => ("", ""),
    };
    let one = |text: &str| vec![text.to_owned()];
    match format {
        "date-time" => return vec![moment(place, &words)],
        "date" => return vec![day(place, &words)],
        "time" => return one("09:30:00Z"),
        "email" | "idn-email" => return vec![email(place)],
        "uuid" => return vec![uuid(place)],
        "uri" | "url" | "iri" | "uri-reference" => return vec![address(place, &words)],
        "hostname" | "idn-hostname" => return one("example.com"),
        "ipv4" => return one("192.0.2.1"),
        "ipv6" => return one("2001:db8::1"),
        "binary" | "byte" | "base64" | "password" => return one(""),
        _ => {}
    }
    if let Some(told) = of_failure(place, last) {
        return told;
    }
    if let Some(name) = named(place, last, before) {
        return name;
    }
    if let Some(text) = of_place(last, before, &place.owner) {
        return text.iter().map(|t| (*t).to_owned()).collect();
    }
    let n = place.nth;
    match last {
        "id" | "identifier" | "uid" | "reference" | "ref" | "number" | "no" => {
            vec![(1001 + n).to_string(), uuid(place)]
        }
        "uuid" | "guid" => vec![uuid(place)],
        "sku" | "code" | "barcode" => vec![format!("A{}", 1001 + n), (1001 + n).to_string()],
        "slug" | "handle" => vec![PRODUCTS[n % 4].to_lowercase().replace(' ', "-")],
        "email" | "mail" => vec![email(place)],
        "phone" | "mobile" | "telephone" | "tel" | "fax" => {
            vec![format!("+1202555{:04}", 143 + n % 50)]
        }
        "at" | "timestamp" | "datetime" | "created" | "updated" | "modified" => {
            vec![moment(place, &words)]
        }
        "date" | "day" | "birthday" => vec![day(place, &words)],
        "time" => one("09:30"),
        "url" | "uri" | "link" | "href" | "website" | "homepage" | "image" | "avatar" | "photo"
        | "picture" | "thumbnail" | "logo" | "icon" => vec![address(place, &words)],
        "host" | "hostname" | "domain" => one("example.com"),
        "ip" => one("192.0.2.1"),
        "price" | "amount" | "cost" | "total" | "subtotal" | "balance" | "fee" | "tax" => {
            vec![money(n)]
        }
        "quantity" | "qty" | "count" => vec![place.number().to_string()],
        "status" | "state" => one("active"),
        "type" | "kind" => one("standard"),
        "role" => one("member"),
        "priority" | "level" => one("normal"),
        "size" => one("medium"),
        "color" | "colour" => vec![place.pick(&["green", "blue", "white", "red"]).to_owned()],
        "currency" => one("USD"),
        "version" => one("1.0.0"),
        "category" | "tag" | "label" | "topic" | "keyword" | "genre" | "department" => {
            vec![place.pick(&CATEGORIES).to_owned()]
        }
        "locale" => one("en-US"),
        "language" | "lang" => vec!["English".to_owned(), "en".to_owned()],
        "timezone" | "tz" => one("America/New_York"),
        "description" | "summary" | "about" | "bio" | "excerpt" => match kind(&place.owner) {
            Some(Kind::Product) => one("Made of oak, by hand."),
            _ => vec![format!("A short {last}.")],
        },
        "note" | "comment" | "remark" | "instruction" => one("Leave it at the front door."),
        "message" | "text" | "body" | "content" => one("Hello there."),
        "" => one("Example"),
        _ => vec![format!("Example {}", words.join(" "))],
    }
}

/// What an answer that isn't a success says about it.
fn of_failure(place: &Place, last: &str) -> Option<Vec<String>> {
    let (status, reason) = place.failed()?;
    let reason = if reason.is_empty() {
        "Something went wrong"
    } else {
        reason
    };
    Some(match last {
        "error" | "message" | "msg" | "detail" | "title" | "reason" | "description" => {
            vec![reason.to_owned()]
        }
        "code" => vec![
            reason
                .to_lowercase()
                .replace([' ', '-'], "_")
                .replace('\'', ""),
            status.to_string(),
        ],
        "status" => vec![status.to_string()],
        "field" | "property" | "param" | "parameter" => vec!["name".to_owned()],
        // Of a problem document, for one with nothing more to say.
        "type" => vec!["about:blank".to_owned()],
        _ => return None,
    })
}

/// The names of people and things.
fn named(place: &Place, last: &str, before: &str) -> Option<Vec<String>> {
    let first = place.pick(&FIRST);
    let family = place.pick(&LAST);
    let whole = format!("{first} {family}");
    let of_kind = |kind| match kind {
        Kind::Person => whole.clone(),
        Kind::Company => place.pick(&["Harbor Supply", "Cedar Works"]).to_owned(),
        Kind::Product => place.pick(&PRODUCTS).to_owned(),
        Kind::Category => place.pick(&CATEGORIES).to_owned(),
        Kind::City => place.pick(&["Portland", "Boston"]).to_owned(),
        Kind::Country => place.pick(&["United States", "Canada"]).to_owned(),
        Kind::File => place.pick(&["report.pdf", "invoice.pdf"]).to_owned(),
    };
    let one = |text: &str| Some(vec![text.to_owned()]);
    match (before, last) {
        ("first" | "given", "name") | (_, "firstname" | "forename") => one(first),
        ("middle", "name") => one("Ana"),
        ("last" | "family", "name") | (_, "lastname" | "surname") => one(family),
        ("user" | "screen" | "nick", "name") | (_, "username" | "login" | "nickname") => {
            Some(vec![first.to_lowercase()])
        }
        ("full" | "display", "name") | (_, "fullname") => Some(vec![whole]),
        ("host" | "domain", "name") => one("example.com"),
        (_, "filename") => Some(vec![of_kind(Kind::File)]),
        (_, "name" | "title" | "subject" | "headline") => {
            // `companyName` says it before what it belongs to does.
            let own = kind(&[before.to_owned()]).or_else(|| kind(&place.owner));
            Some(match (own, place.owner.last()) {
                (Some(Kind::Person), _) if last != "name" => vec!["First steps".to_owned()],
                (Some(kind), _) => vec![of_kind(kind)],
                (None, Some(owner)) => vec![format!("{} {}", capital(owner), place.number())],
                (None, None) => vec![format!("Example {last}")],
            })
        }
        (_, "country" | "city" | "category" | "tag") => None,
        // Such as `author`, when it is only a text.
        _ => kind(&[last.to_owned()]).map(|kind| vec![of_kind(kind)]),
    }
}

/// The parts of an address.
fn of_place(last: &str, before: &str, owner: &[String]) -> Option<&'static [&'static str]> {
    let in_address = owner
        .iter()
        .any(|w| matches!(w.as_str(), "address" | "location" | "place"));
    Some(match (before, last) {
        ("ip", "address") => &["192.0.2.1"],
        ("email" | "mail", "address") => &["maya@example.com"],
        (_, "address" | "street" | "line" | "line1" | "address1") => &["12 Harbor Street"],
        (_, "line2" | "address2") => &["Floor 2"],
        (_, "city" | "town") => &["Portland"],
        (_, "country" | "nation") | ("country", "code") => &["United States", "US", "USA"],
        ("zip" | "postal" | "post", "code") | (_, "zip" | "postcode" | "postalcode") => &["97201"],
        (_, "region" | "province" | "county") => &["Oregon", "OR"],
        (_, "state") if in_address => &["Oregon", "OR"],
        _ => return None,
    })
}

/// What a number could be, the best first.
pub(super) fn numbers(place: &Place, whole: bool) -> Vec<String> {
    let words = words(&place.name);
    let last = words.last().map_or("", String::as_str);
    let n = place.nth;
    let of = |number: &str| vec![number.to_owned()];
    if let Some((status, _)) = place.failed()
        && (last == "status" || last == "code")
    {
        return vec![status.to_string()];
    }
    match last {
        "price" | "amount" | "cost" | "total" | "subtotal" | "balance" | "fee" | "tax"
        | "salary" | "revenue" => {
            let money = money(n);
            // In cents.
            vec![if whole {
                money.replace('.', "")
            } else {
                money.trim_end_matches('0').trim_end_matches('.').to_owned()
            }]
        }
        "stock" | "inventory" => vec![(40 - n % 40).to_string()],
        "age" => vec![(34 + n % 20).to_string()],
        "year" => of("2026"),
        "month" | "day" => of("1"),
        "at" | "timestamp" | "created" | "updated" | "modified" | "date" => {
            // 09:30 on the day the texts have.
            vec![(1_768_469_400 + n * 86_400).to_string()]
        }
        "limit" | "size" => of("20"),
        "offset" | "skip" => of("0"),
        "in" | "ttl" | "expiry" => of("3600"),
        "duration" | "second" | "minute" | "timeout" => of("60"),
        "percent" | "percentage" | "discount" | "progress" => of("10"),
        "rating" | "score" => of(if whole { "4" } else { "4.5" }),
        "lat" | "latitude" => of(if whole { "45" } else { "45.52" }),
        "lon" | "lng" | "long" | "longitude" => of(if whole { "-122" } else { "-122.68" }),
        "width" => of("120"),
        "height" | "length" | "depth" => of("80"),
        "port" => of("8080"),
        "temperature" => of(if whole { "21" } else { "21.5" }),
        _ => vec![place.number().to_string()],
    }
}

pub(super) fn is_true(place: &Place) -> bool {
    let words = words(&place.name);
    let last = words.last().map_or("", String::as_str);
    let good = matches!(
        last,
        "ok" | "success" | "succeeded" | "successful" | "valid"
    );
    match last {
        _ if good => place.failed().is_none(),
        "active" | "enabled" | "available" | "verified" | "stock" | "confirmed" | "visible"
        | "published" => true,
        _ => false,
    }
}

/// Whether a field called `name` says how many `items` there are.
pub(super) fn counts(name: &str, items: &str) -> bool {
    let (name, items) = (words(name), words(items));
    let name: Vec<&str> = name.iter().map(String::as_str).collect();
    match name.as_slice() {
        ["total" | "count"] | ["total", "count" | "item" | "result" | "element" | "record"] => true,
        [start @ .., "count"] | ["total" | "num", start @ ..] => {
            start.iter().copied().eq(items.iter().map(String::as_str))
        }
        _ => false,
    }
}

fn money(n: usize) -> String {
    ["24.50", "89.00", "31.25", "18.75"][n % 4].to_owned()
}

fn moment(place: &Place, words: &[String]) -> String {
    format!("{}T09:30:00Z", day(place, words))
}

fn day(place: &Place, words: &[String]) -> String {
    let has = |any: &[&str]| words.iter().any(|w| any.contains(&w.as_str()));
    let n = place.nth;
    if has(&["birth", "birthday", "born", "dob"]) {
        return format!("199{}-05-12", n % 10);
    }
    let (year_month, first) = if has(&["updated", "modified", "changed", "shipped", "paid"]) {
        ("2026-01", 16)
    } else if has(&[
        "expires", "expiry", "expire", "due", "end", "delivery", "until",
    ]) {
        ("2026-02", 1)
    } else {
        (&DAY[..7], 15)
    };
    format!("{year_month}-{:02}", first + n % 12)
}

fn email(place: &Place) -> String {
    format!("{}@example.com", place.pick(&FIRST).to_lowercase())
}

fn uuid(place: &Place) -> String {
    format!(
        "3f2a6c1e-8d47-4b5a-9c10-{:012x}",
        0x7b9e_4d21_5a00 + place.number()
    )
}

fn address(place: &Place, words: &[String]) -> String {
    const PICTURES: [&str; 8] = [
        "image",
        "avatar",
        "photo",
        "picture",
        "thumbnail",
        "logo",
        "icon",
        "cover",
    ];
    let n = place.number();
    if words.iter().any(|w| PICTURES.contains(&w.as_str())) {
        return format!("https://example.com/images/{n}.png");
    }
    match place.owner.last() {
        Some(owner) if owner.is_ascii() => format!("https://example.com/{owner}/{n}"),
        _ => format!("https://example.com/{n}"),
    }
}

fn capital(word: &str) -> String {
    let mut chars = word.chars();
    chars
        .next()
        .map_or_default(|first| first.to_uppercase().chain(chars).collect())
}

/// Texts that match `pattern`, with as many repeats as make up `least`
/// characters or few.
pub(super) fn matching(pattern: &str, least: usize, nth: usize) -> Vec<String> {
    let Ok(pattern) = regex_syntax::parse(pattern) else {
        return Vec::new();
    };
    let repeats = [4, least.min(LONGEST), 1, 0];
    let texts = repeats.into_iter().filter_map(|repeats| {
        let mut out = String::new();
        write_match(&pattern, repeats, nth, &mut out).then_some(out)
    });
    texts.collect()
}

/// Whether it could be written.
fn write_match(pattern: &Hir, repeats: usize, nth: usize, out: &mut String) -> bool {
    if out.len() > LONGEST {
        return false;
    }
    match pattern.kind() {
        HirKind::Empty | HirKind::Look(_) => true,
        HirKind::Literal(text) => std::str::from_utf8(&text.0)
            .map(|text| out.push_str(text))
            .is_ok(),
        HirKind::Class(class) => {
            let place = out.chars().count() + nth;
            one_of(class, place).map(|c| out.push(c)).is_some()
        }
        HirKind::Repetition(repetition) => {
            let count = |n: u32| usize::try_from(n).unwrap_or(usize::MAX);
            let (min, max) = (count(repetition.min), repetition.max.map(count));
            // Something that may be there once is left out.
            let times = match max {
                Some(max) if min == 0 && max == 1 => 0,
                Some(max) => repeats.clamp(min, max),
                None => repeats.max(min),
            };
            (0..times).all(|_| write_match(&repetition.sub, repeats, nth, out))
        }
        HirKind::Capture(group) => write_match(&group.sub, repeats, nth, out),
        HirKind::Concat(parts) => parts.iter().all(|p| write_match(p, repeats, nth, out)),
        HirKind::Alternation(choices) => {
            write_match(&choices[nth % choices.len()], repeats, nth, out)
        }
    }
}

/// A letter or digit of the class, or else its first character.
fn one_of(class: &Class, place: usize) -> Option<char> {
    let ranges: Vec<(char, char)> = match class {
        Class::Unicode(class) => class
            .ranges()
            .iter()
            .map(|r| (r.start(), r.end()))
            .collect(),
        Class::Bytes(class) => class
            .ranges()
            .iter()
            .map(|r| (char::from(r.start()), char::from(r.end())))
            .collect(),
    };
    let has = |c: char| ranges.iter().any(|&(from, to)| (from..=to).contains(&c));
    for alphabet in ["ABCDEFGHJK", "abcdefghjk", "1234567890"] {
        let fit: Vec<char> = alphabet.chars().filter(|&c| has(c)).collect();
        if !fit.is_empty() {
            return Some(fit[place % fit.len()]);
        }
    }
    let first = ranges.first()?.0;
    Some(if has(' ') { ' ' } else { first })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(name: &str, owner: &str) -> String {
        let place = Place {
            name: name.to_owned(),
            owner: words(owner),
            ..Place::default()
        };
        texts(&place, "").remove(0)
    }

    #[test]
    fn names_are_read_as_words() {
        for (name, read) in [
            ("createdAt", "created at"),
            ("created_at", "created at"),
            ("userIDs", "user id"),
            ("URLPath", "url path"),
            ("line2", "line2"),
            ("categories", "category"),
            ("addresses", "address"),
            ("status", "status"),
            ("boxes", "box"),
            ("", ""),
        ] {
            assert_eq!(words(name).join(" "), read, "{name}");
        }
    }

    #[test]
    fn a_name_is_of_what_it_belongs_to() {
        assert_eq!(text("name", "Product"), "Desk lamp");
        assert_eq!(text("name", "ProductOwner"), "Maya Lind");
        assert_eq!(text("companyName", "Customer"), "Harbor Supply");
        assert_eq!(text("name", "Project"), "Project 1");
        assert_eq!(text("name", ""), "Example name");
        assert_eq!(text("first_name", "Order"), "Maya");
        assert_eq!(text("state", "Address"), "Oregon");
        assert_eq!(text("state", "Order"), "active");
        assert_eq!(text("material", "Product"), "Example material");
    }

    #[test]
    fn texts_match_their_pattern() {
        for (pattern, least) in [
            ("^[A-Z]{3}-[0-9]{4}$", 0),
            ("^[a-z][a-z0-9_-]*$", 12),
            ("^(ord|inv)_[A-Za-z0-9]{8,}$", 0),
            (r"^\+?[1-9]\d{6,14}$", 0),
            ("^#[0-9a-fA-F]{6}$", 0),
            ("^[^/]+/[^/]+$", 0),
            ("abc", 0),
        ] {
            let regex = regex::Regex::new(pattern).unwrap();
            for nth in 0..3 {
                let fits = |t: &String| regex.is_match(t) && t.chars().count() >= least;
                let made = matching(pattern, least, nth);
                assert!(made.iter().any(fits), "{pattern}: {made:?}");
            }
        }
        assert_eq!(matching("^[A-Z]{3}-[0-9]{4}$", 0, 0)[0], "ABC-5678");
        // Not a thousand thousand letters.
        assert_eq!(matching("^((a{1000}){1000})$", 0, 0).len(), 0);
        assert_eq!(matching("^(?=a)", 0, 0).len(), 0);
    }

    #[test]
    fn a_count_is_of_its_list() {
        assert!(counts("total", "orders") && counts("totalCount", "orders"));
        assert!(counts("orderCount", "orders") && counts("total_orders", "orders"));
        assert!(!counts("userCount", "orders") && !counts("id", "orders"));
    }
}
