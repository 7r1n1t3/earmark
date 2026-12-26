//! Settings from a TOML file, overridden by `APP__SECTION__KEY` variables.

use std::{
    fmt::Display,
    io,
    path::{Path, PathBuf},
    str::FromStr,
};

use figment::{
    Figment,
    providers::{Format, Serialized, Toml},
    value::Value,
};
use serde::{Deserialize, Deserializer, de::Error as _};
use url::Url;

const TEXT: &str = "a string";
const NUMBER: &str = "a whole number in range";

/// Every setting that must be present and non-empty, with what it must hold.
const REQUIRED: &[(&str, &str)] = &[
    ("server.public_url", TEXT),
    ("database.url", TEXT),
    ("email.smtp_host", TEXT),
    ("email.smtp_port", NUMBER),
    ("email.tls", "\"starttls\" or \"tls\""),
    ("email.username", TEXT),
    ("email.password", TEXT),
    ("email.from", TEXT),
    ("auth.invite_expiry_hours", NUMBER),
    ("auth.reset_expiry_minutes", NUMBER),
    ("auth.secret_key", TEXT),
    ("storage.max_connections", NUMBER),
    ("storage.cache_dir", TEXT),
    ("storage.cache_max_gb", NUMBER),
    ("storage.max_upload_mb", NUMBER),
    ("catalogue.contact", TEXT),
];

/// Required unless `storage.path` names a local folder.
const REQUIRED_BOX: &[(&str, &str)] = &[
    ("storage.host", TEXT),
    ("storage.user", TEXT),
    ("storage.ssh_key_path", TEXT),
];

/// Required only when the `[auth.google]` section is present.
const REQUIRED_GOOGLE: &[(&str, &str)] = &[
    ("auth.google.client_id", TEXT),
    ("auth.google.client_secret", TEXT),
];

/// The Storage Box allows 10 connections; the design uses at most 6 of them.
const MAX_SFTP_CONNECTIONS: u32 = 6;

/// Shorter than this, `auth.secret_key` could be guessed.
const MIN_SECRET_KEY_CHARS: usize = 32;

/// No variant holds a setting's value or a line of the file: these errors are
/// printed at startup, and either could be a secret.
#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("config file not found: {}", .0.display())]
    NotFound(PathBuf),
    #[error("cannot read {}: {}", .0.display(), .1)]
    Unreadable(PathBuf, io::ErrorKind),
    #[error("syntax error in {} at line {line}, column {column}", .path.display())]
    Syntax {
        path: PathBuf,
        line: usize,
        column: usize,
    },
    #[error("missing setting: {0}")]
    Missing(&'static str),
    #[error("invalid setting {key}: expected {expected}")]
    Invalid { key: String, expected: &'static str },
}

// No `Debug` on the settings themselves, so secrets cannot end up in logs.
#[derive(Deserialize)]
pub struct Config {
    pub server: Server,
    pub database: Database,
    pub email: Email,
    pub auth: Auth,
    pub storage: Storage,
    pub catalogue: Catalogue,
}

#[derive(Deserialize)]
pub struct Server {
    pub public_url: String,
}

#[derive(Deserialize)]
pub struct Database {
    pub url: String,
}

#[derive(Deserialize)]
pub struct Email {
    pub smtp_host: String,
    #[serde(deserialize_with = "number")]
    pub smtp_port: u16,
    pub tls: Tls,
    pub username: String,
    pub password: String,
    pub from: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tls {
    Starttls,
    Tls,
}

#[derive(Deserialize)]
pub struct Auth {
    #[serde(deserialize_with = "number")]
    pub invite_expiry_hours: u32,
    #[serde(deserialize_with = "number")]
    pub reset_expiry_minutes: u32,
    pub secret_key: String,
    /// Absent disables Google sign-in.
    pub google: Option<Google>,
}

#[derive(Deserialize)]
pub struct Google {
    pub client_id: String,
    pub client_secret: String,
}

#[derive(Deserialize)]
pub struct Storage {
    /// A local folder to keep the audio in, instead of the box over SFTP, for
    /// a machine that has the box mounted. The next three are then unused.
    pub path: Option<PathBuf>,
    #[serde(default)]
    pub host: String,
    #[serde(default)]
    pub user: String,
    #[serde(default)]
    pub ssh_key_path: PathBuf,
    #[serde(deserialize_with = "number")]
    pub max_connections: u32,
    pub cache_dir: PathBuf,
    #[serde(deserialize_with = "number")]
    pub cache_max_gb: u64,
    #[serde(deserialize_with = "number")]
    pub max_upload_mb: u64,
}

#[derive(Deserialize)]
pub struct Catalogue {
    pub contact: String,
}

impl Config {
    pub fn load(path: &Path) -> Result<Config, ConfigError> {
        if !path.is_file() {
            return Err(ConfigError::NotFound(path.to_owned()));
        }
        let text = std::fs::read_to_string(path)
            .map_err(|e| ConfigError::Unreadable(path.to_owned(), e.kind()))?;
        // Parsed here first: figment's syntax errors quote the offending line.
        if let Err(e) = toml::from_str::<toml::Table>(&text) {
            let (line, column) = position(&text, e.span().map_or(0, |span| span.start));
            return Err(ConfigError::Syntax {
                path: path.to_owned(),
                line,
                column,
            });
        }
        let mut figment = Figment::from(Toml::string(&text));
        // Environment values are merged as text, so that a secret such as
        // "00123" is not reinterpreted as a number.
        for (name, value) in std::env::vars_os() {
            let (Some(name), Ok(value)) = (name.to_str(), value.into_string()) else {
                continue;
            };
            if let Some(key) = name.strip_prefix("APP__") {
                let key = key.to_ascii_lowercase().replace("__", ".");
                figment = figment.merge(Serialized::global(&key, value));
            }
        }

        // Surfaces merge errors before they look like missing settings.
        figment.extract::<Value>().map_err(invalid)?;

        require(&figment, REQUIRED)?;
        if figment.find_value("storage.path").is_ok() {
            require(&figment, &[("storage.path", TEXT)])?;
        } else {
            require(&figment, REQUIRED_BOX)?;
        }
        if figment.find_value("auth.google").is_ok() {
            require(&figment, REQUIRED_GOOGLE)?;
        }

        let config: Config = figment.extract().map_err(invalid)?;

        if config.auth.secret_key.trim().chars().count() < MIN_SECRET_KEY_CHARS {
            return Err(ConfigError::Invalid {
                key: "auth.secret_key".into(),
                expected: "at least 32 characters, as `openssl rand -base64 32` makes",
            });
        }
        if !(1..=MAX_SFTP_CONNECTIONS).contains(&config.storage.max_connections) {
            return Err(ConfigError::Invalid {
                key: "storage.max_connections".into(),
                expected: "a number from 1 to 6",
            });
        }
        if origin(&config.server.public_url).is_none() {
            return Err(ConfigError::Invalid {
                key: "server.public_url".into(),
                expected: "an http or https URL",
            });
        }
        Ok(config)
    }
}

/// The `Origin` a browser sends from a page at `url`, if it is a web address.
pub fn origin(url: &str) -> Option<String> {
    let url = Url::parse(url).ok()?;
    matches!(url.scheme(), "http" | "https").then(|| url.origin().ascii_serialization())
}

/// An absent setting and a blank one are both reported as missing.
fn require(figment: &Figment, keys: &[(&'static str, &str)]) -> Result<(), ConfigError> {
    for &(key, _) in keys {
        match figment.find_value(key) {
            Ok(value) if value.as_str().is_none_or(|s| !s.trim().is_empty()) => {}
            _ => return Err(ConfigError::Missing(key)),
        }
    }
    Ok(())
}

/// Keeps only the key from a figment error, whose message can quote the value.
fn invalid(error: figment::Error) -> ConfigError {
    let key = error.path.join(".");
    let expected = REQUIRED
        .iter()
        .chain(REQUIRED_BOX)
        .chain(REQUIRED_GOOGLE)
        .find(|(known, _)| *known == key)
        .map_or("a valid value", |&(_, expected)| expected);
    ConfigError::Invalid { key, expected }
}

/// The 1-based line and column of byte `offset` in `text`.
fn position(text: &str, offset: usize) -> (usize, usize) {
    let before = String::from_utf8_lossy(&text.as_bytes()[..offset.min(text.len())]);
    let line = before.matches('\n').count() + 1;
    let column = before.rsplit('\n').next().unwrap_or("").chars().count() + 1;
    (line, column)
}

/// Accepts a TOML number, or the text an environment variable provides.
fn number<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: FromStr + TryFrom<u64>,
    <T as FromStr>::Err: Display,
    <T as TryFrom<u64>>::Error: Display,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Raw {
        Number(u64),
        Text(String),
    }

    match Raw::deserialize(deserializer)? {
        Raw::Number(n) => T::try_from(n).map_err(D::Error::custom),
        Raw::Text(s) => s.trim().parse().map_err(D::Error::custom),
    }
}
