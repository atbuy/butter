//! Which of two versions is newer.

use std::cmp::Ordering;

/// A version as Butter's builds are named: `0.3.0`, `0.3.0-rc.1` before it,
/// and `0.3.0-5-gf63cffb` for a build five commits after it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version {
    numbers: [u64; 3],
    /// What follows a pre-release's hyphen, such as `rc.1`.
    pre: Option<String>,
    /// How many commits after that version it was built.
    commits: u64,
}

impl Version {
    /// `None` for what isn't a version, such as `dev`.
    pub fn parse(text: &str) -> Option<Self> {
        let (release, rest) = match text.split_once('-') {
            Some((release, rest)) => (release, Some(rest)),
            None => (text, None),
        };
        let mut parts = release.split('.').map(number);
        let numbers = [parts.next()??, parts.next()??, parts.next()??];
        if parts.next().is_some() {
            return None;
        }
        let (pre, commits) = match rest {
            None => (None, 0),
            Some(rest) => match described(rest) {
                Some((pre, commits)) => (pre.map(str::to_owned), commits),
                None => (Some(rest.to_owned()), 0),
            },
        };
        let usable = |c: char| c.is_ascii_alphanumeric() || c == '.' || c == '-';
        if pre
            .as_ref()
            .is_some_and(|pre| pre.is_empty() || !pre.chars().all(usable))
        {
            return None;
        }
        Some(Self {
            numbers,
            pre,
            commits,
        })
    }

    /// The version in a few characters: `0.2.1`, or `0.2.1+3` for a build
    /// three commits after it.
    pub fn short(&self) -> String {
        let [major, minor, patch] = self.numbers;
        let mut text = format!("{major}.{minor}.{patch}");
        if let Some(pre) = &self.pre {
            text.push('-');
            text.push_str(pre);
        }
        if self.commits > 0 {
            text.push('+');
            text.push_str(&self.commits.to_string());
        }
        text
    }

    /// Whether it was built from commits after a release, by its own user.
    pub fn is_own_build(&self) -> bool {
        self.commits > 0
    }
}

fn number(text: &str) -> Option<u64> {
    (!text.is_empty() && text.bytes().all(|b| b.is_ascii_digit()))
        .then(|| text.parse().ok())
        .flatten()
}

/// The end `git describe` adds: `5-gf63cffb`, after a pre-release or not.
fn described(rest: &str) -> Option<(Option<&str>, u64)> {
    let (before, hash) = rest.rsplit_once("-g")?;
    if hash.is_empty() || !hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    match before.rsplit_once('-') {
        Some((pre, commits)) => Some((Some(pre), number(commits)?)),
        None => Some((None, number(before)?)),
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.numbers
            .cmp(&other.numbers)
            .then_with(|| match (&self.pre, &other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => compare_pre(a, b),
            })
            .then_with(|| self.commits.cmp(&other.commits))
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// As Semantic Versioning orders them: part by part, numbers by value and
/// before words.
fn compare_pre(a: &str, b: &str) -> Ordering {
    let mut a = a.split('.');
    let mut b = b.split('.');
    loop {
        let order = match (a.next(), b.next()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => Ordering::Less,
            (Some(_), None) => Ordering::Greater,
            (Some(a), Some(b)) => match (number(a), number(b)) {
                (Some(a), Some(b)) => a.cmp(&b),
                (Some(_), None) => Ordering::Less,
                (None, Some(_)) => Ordering::Greater,
                (None, None) => a.cmp(b),
            },
        };
        if order.is_ne() {
            return order;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_in_order() {
        let order = [
            "0.2.1",
            "0.2.1-3-gabc1234",
            "0.2.1-12-gf63cffb",
            "0.3.0-alpha",
            "0.3.0-rc.1",
            "0.3.0-rc.1-2-gabc1234",
            "0.3.0-rc.2",
            "0.3.0-rc.10",
            "0.3.0",
            "0.10.0",
            "1.0.0",
        ];
        let versions: Vec<Version> = order.iter().map(|v| Version::parse(v).unwrap()).collect();
        for pair in versions.windows(2) {
            assert!(pair[0] < pair[1], "{pair:?}");
        }
    }

    #[test]
    fn own_builds_are_told_apart() {
        assert!(Version::parse("0.2.1-3-gabc1234").unwrap().is_own_build());
        assert!(!Version::parse("0.3.0-rc.1").unwrap().is_own_build());
    }

    #[test]
    fn a_short_version_counts_the_commits() {
        for (long, short) in [
            ("0.2.1", "0.2.1"),
            ("0.3.0-rc.1", "0.3.0-rc.1"),
            ("0.2.1-3-gabc1234", "0.2.1+3"),
            ("0.3.0-rc.1-12-gabc1234", "0.3.0-rc.1+12"),
        ] {
            assert_eq!(Version::parse(long).unwrap().short(), short);
        }
    }

    #[test]
    fn other_text_is_no_version() {
        for text in [
            "dev",
            "",
            "1.2",
            "1.2.3.4",
            "v1.2.3",
            "1.2.x",
            "1.2.3-",
            "1.2.3-a/b",
            "+1.2.3",
        ] {
            assert_eq!(Version::parse(text), None, "{text}");
        }
    }
}
