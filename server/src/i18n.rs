//! The languages of the interface and of emails. Messages are in `locales/`.

use serde::{Deserialize, Serialize};

/// One of the supported languages. `En` also fills any missing text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Locale {
    En,
    De,
    Fr,
    Es,
    It,
    Pt,
    Nl,
}

impl Locale {
    pub const ALL: [Locale; 7] = [
        Locale::En,
        Locale::De,
        Locale::Fr,
        Locale::Es,
        Locale::It,
        Locale::Pt,
        Locale::Nl,
    ];

    /// The language subtag, which is also the name of the message file.
    pub fn code(self) -> &'static str {
        match self {
            Locale::En => "en",
            Locale::De => "de",
            Locale::Fr => "fr",
            Locale::Es => "es",
            Locale::It => "it",
            Locale::Pt => "pt",
            Locale::Nl => "nl",
        }
    }

    /// The user's setting, else what the browser asks for, else English.
    pub fn negotiate(user: Option<&str>, accept_language: Option<&str>) -> Locale {
        user.and_then(Locale::from_tag)
            .or_else(|| accept_language.and_then(Locale::from_accept_language))
            .unwrap_or(Locale::En)
    }

    /// Matches on the language alone, so `de-AT` is German.
    fn from_tag(tag: &str) -> Option<Locale> {
        let language = tag.split('-').next()?.trim();
        Locale::ALL
            .into_iter()
            .find(|locale| locale.code().eq_ignore_ascii_case(language))
    }

    /// The supported language with the highest weight, the first one on a tie.
    fn from_accept_language(header: &str) -> Option<Locale> {
        let mut best: Option<(f32, Locale)> = None;
        for range in header.split(',') {
            let (tag, weight) = match range.split_once(';') {
                Some((tag, parameter)) => {
                    let weight = parameter.trim().strip_prefix("q=");
                    (tag, weight.and_then(|q| q.parse().ok()).unwrap_or(0.0))
                }
                None => (range, 1.0),
            };
            // A weight of zero means "not this one".
            if let Some(locale) = Locale::from_tag(tag)
                && weight > best.map_or(0.0, |(w, _)| w)
            {
                best = Some((weight, locale));
            }
        }
        best.map(|(_, locale)| locale)
    }
}

/// The message `key` in `locale`. Placeholders (`%{name}`) are left in place.
pub fn t(locale: Locale, key: &str) -> String {
    rust_i18n::t!(key, locale = locale.code()).into_owned()
}
