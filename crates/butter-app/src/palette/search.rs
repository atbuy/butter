//! Finding requests and commands by the words typed.
//!
//! Every word must be somewhere: in the name, the method, the folders or the
//! URL. The best matches come first: names that start with a word, then names
//! with a word that starts with it, then the rest. Text is folded to lower
//! case once, when the index is made, so a key pressed only compares.

use std::ops::Range;

/// What can be found, in the order equal matches are listed.
#[derive(Default)]
pub struct Index {
    items: Vec<Item>,
}

/// One thing to find, folded to lower case.
struct Item {
    name: String,
    /// How long the name is: of two equal matches, the shorter is closer to
    /// what was typed.
    length: usize,
    /// The request's method, as it is written and as lists shorten it.
    method: [String; 2],
    folder: String,
    url: String,
}

/// A request's text besides its name.
#[derive(Default, Clone, Copy)]
pub struct Details<'a> {
    pub method: [&'a str; 2],
    pub folder: &'a str,
    pub url: &'a str,
}

/// The parts of an item's text that matched, to mark them.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Marks {
    pub name: Vec<Range<usize>>,
    pub folder: Vec<Range<usize>>,
    pub url: Vec<Range<usize>>,
}

/// The words of a search, folded to lower case.
pub fn words(query: &str) -> Vec<String> {
    query.split_whitespace().map(str::to_lowercase).collect()
}

/// Where `word` is in `text`, and how good a match that is: 0 at the start,
/// 1 at the start of a word, 2 inside one.
fn place(text: &str, word: &str) -> Option<(u32, usize)> {
    let first = text.find(word)?;
    if first == 0 {
        return Some((0, 0));
    }
    text.match_indices(word)
        .find(|(at, _)| {
            text[..*at]
                .chars()
                .next_back()
                .is_some_and(|c| !c.is_alphanumeric())
        })
        .map(|(at, _)| (1, at))
        .or(Some((2, first)))
}

/// Which text of an item a word was found in.
#[derive(Clone, Copy)]
enum Field {
    Name,
    Method,
    Folder,
    Url,
}

impl Item {
    fn new(name: &str, details: Details) -> Self {
        Self {
            name: name.to_lowercase(),
            length: name.chars().count(),
            method: details.method.map(str::to_lowercase),
            folder: details.folder.to_lowercase(),
            url: details.url.to_lowercase(),
        }
    }

    /// The best place for `word`, how good it is, and where it starts.
    fn find(&self, word: &str) -> Option<(u32, Field, usize)> {
        if let Some((rank, at)) = place(&self.name, word) {
            return Some((rank, Field::Name, at));
        }
        if self.method.iter().any(|m| m == word) {
            return Some((1, Field::Method, 0));
        }
        if let Some((_, at)) = place(&self.folder, word) {
            return Some((3, Field::Folder, at));
        }
        place(&self.url, word).map(|(_, at)| (4, Field::Url, at))
    }

    fn rank(&self, words: &[String]) -> Option<u32> {
        words
            .iter()
            .try_fold(0, |sum, word| Some(sum + self.find(word)?.0))
    }
}

impl Index {
    pub fn add(&mut self, name: &str, details: Details) {
        self.items.push(Item::new(name, details));
    }

    /// The items that hold every word, best first.
    pub fn search(&self, words: &[String]) -> Vec<usize> {
        let mut found: Vec<(u32, usize, usize)> = self
            .items
            .iter()
            .enumerate()
            .filter_map(|(ix, item)| Some((item.rank(words)?, item.length, ix)))
            .collect();
        found.sort_unstable();
        found.into_iter().map(|(_, _, ix)| ix).collect()
    }
}

/// The parts of an item to mark for `words`.
pub fn marks(name: &str, details: Details, words: &[String]) -> Marks {
    let item = Item::new(name, details);
    let mut marks = Marks::default();
    for word in words {
        let Some((_, field, at)) = item.find(word) else {
            continue;
        };
        let (text, ranges) = match field {
            Field::Name => (name, &mut marks.name),
            Field::Folder => (details.folder, &mut marks.folder),
            Field::Url => (details.url, &mut marks.url),
            Field::Method => continue,
        };
        ranges.extend(unfold(text, at..at + word.len()));
    }
    for ranges in [&mut marks.name, &mut marks.folder, &mut marks.url] {
        merge(ranges);
    }
    marks
}

/// The range of `text` whose lower case is `folded`: some letters take more
/// or fewer bytes in lower case.
fn unfold(text: &str, folded: Range<usize>) -> Option<Range<usize>> {
    let mut at = 0;
    let mut start = None;
    let mut end = 0;
    for (ix, c) in text.char_indices() {
        let next = at + c.to_lowercase().map(char::len_utf8).sum::<usize>();
        if next > folded.start && at < folded.end {
            start.get_or_insert(ix);
            end = ix + c.len_utf8();
        }
        at = next;
    }
    start.map(|start| start..end)
}

/// Sorts ranges and joins those that touch.
fn merge(ranges: &mut Vec<Range<usize>>) {
    ranges.sort_unstable_by_key(|r| r.start);
    let mut joined: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges.drain(..) {
        match joined.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => joined.push(range),
        }
    }
    *ranges = joined;
}

#[cfg(test)]
mod tests {
    use super::*;

    const REQUESTS: [(&str, [&str; 2], &str, &str); 7] = [
        ("Get order", ["GET", "GET"], "Orders", "/orders/:id"),
        ("List orders", ["GET", "GET"], "Orders", "/orders"),
        ("Reorder", ["POST", "POST"], "Orders", "/orders/:id/again"),
        ("Cancel order", ["DELETE", "DEL"], "Orders", "/orders/:id"),
        (
            "Mark as shipped",
            ["PATCH", "PATCH"],
            "Orders / Fulfillment",
            "/orders/:id/shipment",
        ),
        (
            "Refund payment",
            ["POST", "POST"],
            "Billing",
            "/payments/:id/refunds",
        ),
        ("Order statistics", ["GET", "GET"], "", "/stats"),
    ];

    fn details(ix: usize) -> (&'static str, Details<'static>) {
        let (name, method, folder, url) = REQUESTS[ix];
        (
            name,
            Details {
                method,
                folder,
                url,
            },
        )
    }

    fn found(query: &str) -> Vec<&'static str> {
        let mut index = Index::default();
        for ix in 0..REQUESTS.len() {
            let (name, details) = details(ix);
            index.add(name, details);
        }
        index
            .search(&words(query))
            .into_iter()
            .map(|ix| REQUESTS[ix].0)
            .collect()
    }

    #[test]
    fn the_best_matches_come_first() {
        assert_eq!(
            found("order"),
            [
                "Order statistics",
                "Get order",
                "List orders",
                "Cancel order",
                "Reorder",
                "Mark as shipped",
            ]
        );
    }

    #[test]
    fn every_word_must_be_somewhere_in_any_order() {
        assert_eq!(
            found("order get"),
            ["Get order", "Order statistics", "List orders"]
        );
        assert_eq!(found("ship patch"), ["Mark as shipped"]);
        assert_eq!(found("billing refund"), ["Refund payment"]);
        assert_eq!(found("order invoice"), [""; 0]);
    }

    #[test]
    fn methods_are_found_whole_long_or_short() {
        assert_eq!(found("del"), ["Cancel order"]);
        assert_eq!(found("delete"), ["Cancel order"]);
        assert_eq!(found("dele"), [""; 0]);
    }

    #[test]
    fn urls_and_folders_are_searched() {
        assert_eq!(found("refunds"), ["Refund payment"]);
        assert_eq!(found("fulfillment"), ["Mark as shipped"]);
        assert_eq!(found("/stats"), ["Order statistics"]);
    }

    #[test]
    fn what_matched_is_marked_where_it_was_found() {
        let marked = |ix: usize, query: &str| {
            let (name, details) = details(ix);
            marks(name, details, &words(query))
        };
        assert_eq!(marked(1, "ord list").name, [0..4, 5..8]);
        assert_eq!(marked(5, "refunds").url, vec![14..21]);
        assert_eq!(marked(4, "orders").folder, vec![0..6]);
        // The method is a badge: nothing to mark.
        assert_eq!(marked(3, "del"), Marks::default());
        // Words that overlap are one mark.
        assert_eq!(marked(0, "get ge").name, vec![0..3]);
    }

    #[test]
    fn marks_fit_letters_that_change_length() {
        // "İ" is two bytes, and three in lower case.
        let name = "İade Sipariş";
        let marks = marks(name, Details::default(), &words("sipariş"));
        assert_eq!(&name[marks.name[0].clone()], "Sipariş");
    }

    /// Run in a release build: `cargo test --release -p butter-app
    /// ten_thousand -- --ignored --nocapture`.
    #[test]
    #[ignore = "measures time"]
    fn ten_thousand_requests_are_searched_within_a_frame() {
        let start = std::time::Instant::now();
        let mut index = Index::default();
        for ix in 0..10_000 {
            let (name, details) = details(ix % REQUESTS.len());
            index.add(&format!("{name} {ix}"), details);
        }
        println!("index: {:?}", start.elapsed());
        for query in ["o", "order", "get order 99", "/orders/:id", "nothing"] {
            let words = words(query);
            let mut times: Vec<_> = (0..200)
                .map(|_| {
                    let start = std::time::Instant::now();
                    std::hint::black_box(index.search(&words));
                    start.elapsed()
                })
                .collect();
            times.sort_unstable();
            println!(
                "{query:?}: median {:?}, slowest {:?}",
                times[100], times[199]
            );
            assert!(times[100] < std::time::Duration::from_millis(5), "{query}");
        }
    }
}
