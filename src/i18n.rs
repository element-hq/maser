//! The interface in other languages. The English is the source and the key: `tr("Close")` is that
//! string in the language in use, and `tf!("{who} left the room", who)` is one with its
//! `{placeholders}` filled in. The translations are `i18n/<language>.json` (flat: English to
//! translation; `en.json` is the list of what there is to translate, for the tools that sync them).
//!
//! ponytail: a count has one string for 1 and one for the rest (enough for English, French and
//! German); a language with more plural forms wants ICU plurals in `fill`.

use std::{
    collections::HashMap,
    fmt::Display,
    sync::{
        OnceLock,
        atomic::{AtomicU8, Ordering::Relaxed},
    },
};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Lang {
    En,
    Fr,
    De,
}

static LANG: AtomicU8 = AtomicU8::new(0);

pub(crate) fn lang() -> Lang {
    match LANG.load(Relaxed) {
        1 => Lang::Fr,
        2 => Lang::De,
        _ => Lang::En,
    }
}

/// Use the language of `code` ("fr", "de-AT", "en_GB"), or with none the system's; English where
/// it is not one we have.
pub(crate) fn set_lang(code: &str) {
    let system = || sys_locale::get_locale().unwrap_or_default();
    let code = Some(code.to_owned())
        .filter(|c| !c.is_empty())
        .unwrap_or_else(system);
    let lang = match code.get(..2) {
        Some("fr") => Lang::Fr,
        Some("de") => Lang::De,
        _ => Lang::En,
    };
    LANG.store(lang as u8, Relaxed);
}

type Table = HashMap<String, String>;

fn table(json: &str) -> Table {
    serde_json::from_str(json).expect("a translation file is not a flat JSON object")
}

/// `en` in the language in use (itself, where there is no translation).
pub(crate) fn tr(en: &str) -> &str {
    static TABLES: OnceLock<[Table; 2]> = OnceLock::new();
    let column = match lang() {
        Lang::En => return en,
        Lang::Fr => 0,
        Lang::De => 1,
    };
    let tables = TABLES.get_or_init(|| {
        [
            table(include_str!("../i18n/fr.json")),
            table(include_str!("../i18n/de.json")),
        ]
    });
    tables[column].get(en).map_or(en, String::as_str)
}

/// `text` with each `{name}` that is one of `args` replaced by its value.
pub(crate) fn fill(text: &str, args: &[(&str, &dyn Display)]) -> String {
    let (mut out, mut rest) = (String::new(), text);
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        rest = &rest[open..];
        let name = rest.find('}').map(|close| &rest[1..close]);
        match name.and_then(|n| args.iter().find(|(a, _)| *a == n)) {
            Some((name, value)) => {
                out.push_str(&value.to_string());
                rest = &rest[name.len() + 2..];
            }
            None => {
                out.push('{');
                rest = &rest[1..];
            }
        }
    }
    out + rest
}

/// A translated string with values in it: `tf!("{n} replies", n)`,
/// `tf!("{0} is calling", 0 = name)`.
#[macro_export]
macro_rules! tf {
    (@value $name:tt) => { $name };
    (@value $name:tt $value:expr) => { $value };
    ($en:literal $(, $name:tt $(= $value:expr)?)* $(,)?) => {
        $crate::i18n::fill(
            $crate::i18n::tr($en),
            &[$((
                stringify!($name),
                &$crate::tf!(@value $name $($value)?) as &dyn std::fmt::Display,
            )),*],
        )
    };
}

/// chrono's names for the days and months.
pub(crate) fn locale() -> chrono::Locale {
    match lang() {
        Lang::En => chrono::Locale::en_GB,
        Lang::Fr => chrono::Locale::fr_FR,
        Lang::De => chrono::Locale::de_DE,
    }
}

/// "1 unverified device", "3 verified devices".
pub(crate) fn devices(n: usize, verified: bool) -> String {
    match (n, verified) {
        (1, false) => tr("1 unverified device").to_owned(),
        (1, true) => tr("1 verified device").to_owned(),
        (_, false) => tf!("{n} unverified devices", n),
        (_, true) => tf!("{n} verified devices", n),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The `{names}` in a string, sorted.
    fn placeholders(text: &str) -> Vec<&str> {
        let mut found: Vec<&str> = text
            .split('{')
            .skip(1)
            .filter_map(|after| after.split_once('}').map(|(name, _)| name))
            .collect();
        found.sort();
        found
    }

    #[test]
    fn fills() {
        let filled = fill("{a} and {b}, {c}", &[("a", &"{b}"), ("b", &2)]);
        assert_eq!(filled, "{b} and 2, {c}");
    }

    /// Every string the source gives `tr` and `tf!` is in `en.json`, and each translation is of
    /// something in it, with the same placeholders.
    #[test]
    fn translations_match_the_source() {
        let en = table(include_str!("../i18n/en.json"));
        for file in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/src")).unwrap() {
            let source = std::fs::read_to_string(file.unwrap().path()).unwrap_or_default();
            let calls = ["tr(", "tf!("].map(|call| {
                let after = |(at, _)| (&source[..at], source[at + call.len()..].trim_start());
                source.match_indices(call).map(after).collect::<Vec<_>>()
            });
            for (before, rest) in calls.into_iter().flatten() {
                let named = |c: char| c.is_alphanumeric() || c == '_' || c == '"';
                if before.ends_with(named) || !rest.starts_with('"') {
                    continue;
                }
                // The literal, to its closing quote, as the compiler reads it.
                let (mut key, mut chars) = (String::new(), rest[1..].chars());
                while let Some(c) = chars.next().filter(|c| *c != '"') {
                    match (c == '\\').then(|| chars.next()).flatten() {
                        None => key.push(c),
                        Some('\n') => chars = chars.as_str().trim_start().chars(),
                        Some('n') => key.push('\n'),
                        Some('u') => {
                            key.push('\u{a0}');
                            chars = chars.as_str().trim_start_matches("{a0}").chars();
                        }
                        Some(other) => key.push(other),
                    }
                }
                assert!(en.contains_key(&key), "not in en.json: {key:?}");
            }
        }
        for (key, value) in &en {
            assert_eq!(key, value, "en.json is the English itself");
        }
        for json in [
            include_str!("../i18n/fr.json"),
            include_str!("../i18n/de.json"),
        ] {
            for (key, value) in table(json) {
                assert!(en.contains_key(&key), "not in en.json: {key:?}");
                assert_eq!(placeholders(&key), placeholders(&value), "{key:?}");
            }
        }
    }
}
