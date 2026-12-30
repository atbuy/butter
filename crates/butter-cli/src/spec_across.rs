//! `butter spec compare`: the API descriptions of two environments beside
//! each other.

use std::path::Path;

use anstream::println;
use butter_core::collection::Collection;
use butter_core::specification::across::{Across, Apart, Named, Pair, Part};
use butter_core::specification::{Address, Link, Specification, links};
use serde_json::{Value, json};

use crate::report::usage_error;
use crate::spec::{NONE, operation, widest};
use crate::spec_sync::folder;
use crate::style::{BOLD, DIM, PASS, TITLE, WARN};
use crate::{CompareArgs, Format, Outcome};

const BREAKS: &str = "breaks callers";

/// The specification of one address, in both environments.
struct Compared {
    /// The address, as it is written.
    name: String,
    /// The version each has.
    versions: [Option<String>; 2],
    across: Across,
}

pub fn compare(args: &CompareArgs) -> Outcome {
    let (path, from, to) = match args.given.as_slice() {
        [path, from, to] => (path.as_path(), from, to),
        [from, to] => (Path::new("."), from, to),
        _ => unreachable!("clap takes two or three"),
    };
    let names = [from, to].map(|name| name.to_string_lossy());
    let (collection, names, compared) = match compared(path, [&names[0], &names[1]]) {
        Ok(compared) => compared,
        Err(why) => {
            usage_error(&why);
            return Outcome::Usage;
        }
    };
    let breaking: usize = compared.iter().map(|one| one.across.breaking()).sum();
    if args.output == Format::Json {
        let operations: Vec<Value> = compared.iter().flat_map(as_json).collect();
        let document = json!({
            "from": names[0],
            "to": names[1],
            "same": compared.iter().map(|one| one.across.same).sum::<usize>(),
            "breaking": breaking,
            "operations": operations,
        });
        println!("{document:#}");
    } else {
        for (i, one) in compared.iter().enumerate() {
            if i > 0 {
                println!();
            }
            print(&collection, &names, one, compared.len() > 1);
        }
    }
    if breaking > 0 {
        Outcome::Failed
    } else {
        Outcome::Passed
    }
}

/// The two environments, as they are called, and how their specifications
/// differ.
fn compared(
    path: &Path,
    given: [&str; 2],
) -> Result<(Collection, [String; 2], Vec<Compared>), String> {
    let (collection, start) = folder(path)?;
    let known = |name: &str| {
        let found = collection.environment(name).map(|e| e.name.clone());
        found.ok_or_else(|| {
            let all = collection.environments.iter().map(|e| e.name.as_str());
            let all: Vec<&str> = all.collect();
            format!(
                "there is no environment `{name}`; there are: {}",
                all.join(", ")
            )
        })
    };
    let names = [known(given[0])?, known(given[1])?];
    if names[0] == names[1] {
        return Err("give two different environments to compare".to_owned());
    }
    let all = links(&collection);
    let here: Vec<&Link> = all
        .iter()
        .filter(|(dir, _)| dir.starts_with(&start))
        .map(|(_, link)| link)
        .collect();
    if here.is_empty() {
        let above = all.iter().rfind(|(dir, _)| start.starts_with(dir));
        return Err(match above {
            Some((dir, _)) => format!(
                "the specification is for all of `{}`: give that folder",
                collection.root.join(dir).display()
            ),
            None => NONE.to_owned(),
        });
    }
    let addresses: Vec<&Address> = here
        .iter()
        .filter_map(|link| match link {
            Link::Address(address) if address.per_environment() => Some(address),
            _ => None,
        })
        .collect();
    if addresses.is_empty() {
        return Err("the specification is the same for every environment: only one from an address with a variable, such as {{baseUrl}}/openapi.json, can differ".to_owned());
    }
    let mut out = Vec::new();
    for address in addresses {
        let read = |name: &String| -> Result<Specification, String> {
            address.read_copy(name)?.ok_or_else(|| {
                let quoted = if name.contains(char::is_whitespace) {
                    format!("\"{name}\"")
                } else {
                    name.clone()
                };
                format!(
                    "{name} has no copy of {} yet: get it with `butter spec sync {} --fetch --env {quoted}`",
                    address.text,
                    path.display()
                )
            })
        };
        let (from, to) = (read(&names[0])?, read(&names[1])?);
        out.push(Compared {
            name: address.text.clone(),
            versions: [from.version(), to.version()],
            across: Across::of(&from, &to),
        });
    }
    Ok((collection, names, out))
}

fn print(collection: &Collection, names: &[String; 2], compared: &Compared, several: bool) {
    let across = &compared.across;
    let [from, to] = [0, 1].map(|ix| match &compared.versions[ix] {
        Some(version) => format!("{} {version}", names[ix]),
        None => names[ix].clone(),
    });
    let address = if several {
        format!(" · {}", compared.name)
    } else {
        String::new()
    };
    println!(
        "{TITLE}{}{TITLE:#} {DIM}· {from} → {to}{address}{DIM:#}",
        collection.name
    );
    println!();
    if across.count() == 0 {
        println!("{PASS}✓{PASS:#} Both describe the same API.");
        return;
    }
    let shown = across.different.iter().map(|pair| pair.operation.as_str());
    let single = across.only_from.iter().chain(&across.only_to);
    let width = widest(shown.chain(single.map(|one| one.operation.as_str())));
    let head = |name: &str, title: &str, breaks: bool| {
        let mark = if breaks {
            format!("  {WARN}{BREAKS}{WARN:#}")
        } else {
            String::new()
        };
        println!("    {}  {DIM}{title}{DIM:#}{mark}", operation(name, width));
    };
    if !across.different.is_empty() {
        println!("  {BOLD}Different{BOLD:#}");
        for pair in &across.different {
            head(&pair.operation, &pair.title, false);
            print_differences(pair);
        }
        println!();
    }
    for (list, whose, breaks) in [
        (&across.only_from, &names[0], true),
        (&across.only_to, &names[1], false),
    ] {
        if list.is_empty() {
            continue;
        }
        println!("  {BOLD}Only in {whose}{BOLD:#}");
        for one in list {
            head(&one.operation, &one.title, breaks);
        }
        println!();
    }
    let differ = match across.count() {
        1 => "1 operation differs".to_owned(),
        count => format!("{count} operations differ"),
    };
    let break_them = match across.breaking() {
        0 => "none breaks".to_owned(),
        1 => "1 breaks".to_owned(),
        count => format!("{count} break"),
    };
    println!(
        "{BOLD}{differ}{BOLD:#}, {break_them} callers of {}",
        names[0]
    );
}

fn print_differences(pair: &Pair) {
    let rows: Vec<[String; 3]> = pair
        .differences
        .iter()
        .map(|one| {
            let place = one.place.to_string();
            let (name, place) = if one.name.is_empty() {
                (place, String::new())
            } else {
                (one.name.clone(), place)
            };
            [name, place, said(pair, one)]
        })
        .collect();
    let width = |ix: usize| rows.iter().map(|row| row[ix].chars().count()).max();
    let widths = [0, 1, 2].map(|ix| width(ix).unwrap_or(0));
    let pad = |row: &[String; 3], ix: usize| " ".repeat(widths[ix] - row[ix].chars().count());
    for (row, one) in rows.iter().zip(&pair.differences) {
        let [name, place, what] = row;
        let place = if widths[1] == 0 {
            String::new()
        } else {
            format!("  {DIM}{place}{DIM:#}{}", pad(row, 1))
        };
        let mark = if one.breaks {
            format!("{}  {WARN}{BREAKS}{WARN:#}", pad(row, 2))
        } else {
            String::new()
        };
        println!("        {name}{}{place}  {what}{mark}", pad(row, 0));
    }
}

/// What differs, on one line.
fn said(pair: &Pair, one: &Apart) -> String {
    let text = match (&one.from, &one.to) {
        _ if one.place == Part::Path && pair.moved_from.is_some() => {
            format!("moved from {}", one.from.as_deref().unwrap_or_default())
        }
        (Some(from), Some(to)) => format!("{from} → {to}"),
        (None, Some(to)) => format!("added: {to}"),
        (Some(_), None) => "removed".to_owned(),
        (None, None) => String::new(),
    };
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn as_json(compared: &Compared) -> Vec<Value> {
    let across = &compared.across;
    let only = |one: &Named, change: &str, breaks: bool| {
        json!({
            "specification": compared.name,
            "operation": one.operation,
            "name": one.title,
            "change": change,
            "breaks": breaks,
            "movedFrom": null,
            "differences": [],
        })
    };
    let different = across.different.iter().map(|pair| {
        json!({
            "specification": compared.name,
            "operation": pair.operation,
            "name": pair.title,
            "change": "changed",
            "breaks": pair.breaks(),
            "movedFrom": pair.moved_from,
            "differences": pair.differences.iter().map(|one| json!({
                "in": one.place.to_string(),
                "name": one.name,
                "from": one.from,
                "to": one.to,
                "breaks": one.breaks,
            })).collect::<Vec<_>>(),
        })
    });
    let gone = across
        .only_from
        .iter()
        .map(|one| only(one, "removed", true));
    let new = across.only_to.iter().map(|one| only(one, "added", false));
    different.chain(gone).chain(new).collect()
}
