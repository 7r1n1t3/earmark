use std::{
    collections::{BTreeMap, BTreeSet},
    path::Path,
};

use music_library::i18n::{Locale, t};

type Messages = BTreeMap<String, BTreeMap<String, String>>;

const CODES: [&str; 7] = ["en", "de", "fr", "es", "it", "pt", "nl"];

#[test]
fn negotiates_the_locale() {
    assert_eq!(
        Locale::negotiate(None, Some("de-AT,de;q=0.9,en;q=0.5")),
        Locale::De
    );
    assert_eq!(Locale::negotiate(Some("fr"), Some("de")), Locale::Fr);
    assert_eq!(Locale::negotiate(None, Some("ja")), Locale::En);
    assert_eq!(Locale::negotiate(None, None), Locale::En);
}

#[test]
fn accept_language_is_read_by_weight() {
    let header = |value| Locale::negotiate(None, Some(value));
    assert_eq!(header("en;q=0.2, nl;q=0.8"), Locale::Nl);
    assert_eq!(header("ja, IT-ch;q=0.7"), Locale::It);
    assert_eq!(header("es,pt"), Locale::Es);
    assert_eq!(header("de;q=0, pt;q=0.1"), Locale::Pt);
    assert_eq!(header("de;q=nonsense, fr;q=0.1"), Locale::Fr);
    assert_eq!(header("*"), Locale::En);
    assert_eq!(header(""), Locale::En);
}

#[test]
fn an_unsupported_user_setting_leaves_it_to_the_browser() {
    assert_eq!(Locale::negotiate(Some("ja"), Some("de")), Locale::De);
}

#[test]
fn translates_by_locale() {
    assert_eq!(t(Locale::En, "app_name"), "Music library");
    assert_eq!(t(Locale::De, "app_name"), "Musikbibliothek");
}

#[test]
fn the_locales_are_the_seven_of_the_design() {
    assert_eq!(Locale::ALL.map(Locale::code), CODES);
}

#[test]
fn every_locale_file_has_the_keys_and_placeholders_of_en() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("locales");
    // The loader merges files, so look for each one by name as well.
    for code in CODES {
        assert!(
            dir.join(format!("{code}.yml")).is_file(),
            "{code}.yml missing"
        );
    }
    let messages = rust_i18n::try_load_locales(dir.to_str().unwrap(), |_| false, true).unwrap();
    assert_eq!(problems(&messages), Vec::<String>::new());
}

#[test]
fn the_parity_check_reports_differences() {
    let file = |pairs: &[(&str, &str)]| {
        pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>()
    };
    let mut messages: Messages = CODES
        .iter()
        .map(|code| (code.to_string(), file(&[("a", "Hi %{name}")])))
        .collect();
    assert!(problems(&messages).is_empty());

    messages.insert("de".into(), file(&[("a", "Hallo %{nom}")]));
    messages.insert("fr".into(), file(&[("a", "Salut %{name}"), ("b", "x")]));
    messages.remove("nl");
    assert_eq!(
        problems(&messages),
        ["de: placeholders of a", "fr: keys", "nl: keys"]
    );
}

fn placeholders(text: &str) -> BTreeSet<&str> {
    text.split("%{")
        .skip(1)
        .filter_map(|rest| rest.split_once('}'))
        .map(|(name, _)| name)
        .collect()
}

/// Where the locales differ from `en`.
fn problems(messages: &Messages) -> Vec<String> {
    let en = &messages["en"];
    assert!(!en.is_empty());
    let empty = BTreeMap::new();
    let mut found = Vec::new();
    for code in CODES {
        let other = messages.get(code).unwrap_or(&empty);
        if !other.keys().eq(en.keys()) {
            found.push(format!("{code}: keys"));
        }
        for (key, text) in en {
            if let Some(translated) = other.get(key)
                && placeholders(translated) != placeholders(text)
            {
                found.push(format!("{code}: placeholders of {key}"));
            }
        }
    }
    found.sort();
    found
}
