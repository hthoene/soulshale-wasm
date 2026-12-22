//! The shapes guests are built against. A component links only when every record, callback and
//! function it uses has the exact shape it was built with, and packed events come by the number
//! of their record, so what is in `released.txt` never changes. The plugin ABI does grow its
//! records: a field it adds to a record listed there stays out of the WIT (guests see it empty,
//! zero or nil), and new event records get the numbers after the listed ones. Data guests need
//! goes into a new function or a new record. `soulshale-wasm-gen` adds the lines of what is new
//! and fails when a listed shape changed.

use std::collections::{BTreeMap, BTreeSet};

/// One line for each shape: `event <record>` in the order of the numbers,
/// `record <package>/<name> <field>: <type>, …` and `func <package>/<interface>/<name> <type>`.
const RELEASED: &str = include_str!("released.txt");

/// The comment at the top of the file.
const HEADER: &str = "\
# Shapes and event numbers of the WIT that plugins were built against (released.rs).
# Written by `cargo run -p soulshale-wasm-gen`. Never edit or remove a line: plugins built
# against it would no longer load.
";

/// The numbered event records, by WIT name.
pub fn events() -> Vec<&'static str> {
    RELEASED
        .lines()
        .filter_map(|l| l.strip_prefix("event "))
        .collect()
}

/// The WIT fields of the listed records, by `<package>/<name>`.
pub fn records() -> BTreeMap<&'static str, Vec<&'static str>> {
    RELEASED
        .lines()
        .filter_map(|l| l.strip_prefix("record ")?.split_once(' '))
        .map(|(name, fields)| {
            let fields = fields.split(", ").filter_map(|f| f.split_once(": "));
            (name, fields.map(|(name, _)| name).collect())
        })
        .collect()
}

/// The lines of WIT files (path and content) and of the event records in their order.
pub fn lines(files: &[(String, String)], events: &[String]) -> Vec<String> {
    let mut out: Vec<String> = events.iter().map(|e| format!("event {e}")).collect();
    for (_, text) in files {
        let mut package = String::new();
        let mut interface = String::new();
        let mut record: Option<(String, Vec<String>)> = None;
        for line in text.lines().map(str::trim) {
            if let Some(name) = line.strip_prefix("package ") {
                package = plain(name.trim_end_matches(';'));
            } else if let Some(name) = line.strip_prefix("interface ") {
                name.trim_end_matches(" {").clone_into(&mut interface);
            } else if let Some(name) = line.strip_prefix("record ") {
                record = Some((name.trim_end_matches(" {").replace('%', ""), Vec::new()));
            } else if line == "}" {
                if let Some((name, fields)) = record.take() {
                    out.push(format!("record {package}/{name} {}", fields.join(", ")));
                }
            } else if line.starts_with("//") {
            } else if let Some((_, fields)) = &mut record {
                fields.push(plain(&line.trim_end_matches(',').replace('%', "")));
            } else if let Some((name, ty)) = line.trim_end_matches(';').split_once(": func") {
                let name = name.trim_start_matches("export ").replace('%', "");
                let ty = plain(&ty.replace('%', ""));
                out.push(format!("func {package}/{interface}/{name} func{ty}"));
            } else if let Some(ty) = line.strip_prefix("type ") {
                let ty = plain(ty.trim_end_matches(';'));
                out.push(format!("type {package}/{interface}/{ty}"));
            }
        }
    }
    out
}

/// Without versions (`soulshale:core@2.3.0`).
fn plain(text: &str) -> String {
    let mut out = String::new();
    let mut parts = text.split('@');
    out.push_str(parts.next().unwrap_or_default());
    for p in parts {
        out.push_str(p.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.'));
    }
    out
}

/// The content of `released.txt` for `now`: its lines and those of what is new.
///
/// # Errors
/// A listed shape that changed or is gone.
pub fn merged(now: &[String]) -> Result<String, String> {
    merge(RELEASED, now)
}

fn merge(released: &str, now: &[String]) -> Result<String, String> {
    let have: BTreeSet<&str> = now.iter().map(String::as_str).collect();
    let listed: Vec<&str> = released.lines().filter(|l| !l.starts_with('#')).collect();
    let gone: Vec<&str> = listed
        .iter()
        .filter(|l| !have.contains(*l))
        .copied()
        .collect();
    let kept: Vec<&str> = now
        .iter()
        .map(String::as_str)
        .filter(|l| listed.contains(l))
        .collect();
    let order = |lines: &[&str]| -> Vec<String> {
        let events = lines.iter().filter(|l| l.starts_with("event "));
        events.map(|l| (*l).to_owned()).collect()
    };
    if !gone.is_empty() || order(&listed) != order(&kept) {
        return Err(format!(
            "plugins built against a released layer would no longer load: keep the shape and the \
order of these, and put new data into a new function or record: {}",
            if gone.is_empty() {
                "the event records".to_owned()
            } else {
                gone.join("; ")
            }
        ));
    }
    let listed: BTreeSet<&str> = listed.into_iter().collect();
    let mut out = if released.is_empty() {
        HEADER.to_owned()
    } else {
        released.to_owned()
    };
    for line in now.iter().filter(|l| !listed.contains(l.as_str())) {
        out.push_str(line);
        out.push('\n');
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::merge;

    fn now(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|l| (*l).to_owned()).collect()
    }

    #[test]
    fn released_shapes_never_change() {
        let released = "event a\nevent b\nrecord p/r x: u32\n";
        let grown = merge(
            released,
            &now(&["event a", "event b", "event c", "record p/r x: u32"]),
        );
        assert_eq!(grown, Ok(format!("{released}event c\n")));
        for changed in [
            &["event a", "event b", "record p/r x: u32, y: u32"][..],
            &["event a", "event b"],
            &["event b", "event a", "record p/r x: u32"],
        ] {
            assert!(merge(released, &now(changed)).is_err(), "{changed:?}");
        }
    }
}
