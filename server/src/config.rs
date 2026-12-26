//! Settings from a TOML file, overridden by `APP__SECTION__KEY` variables.

use std::{
    fmt::Display,
    path::{Path, PathBuf},
    str::FromStr,
};

use figment::{
    Figment,
    providers::{Format, Serialized, Toml},
    value::Value,
};
use serde::{Deserialize, Deserializer, de::Error as _};

/// Every setting that must be present and non-empty.
const REQUIRED: &[&str] = &[
    "server.public_url",
    "database.url",
    "email.smtp_host",
    "email.smtp_port",
    "email.tls",
    "email.username",
    "email.password",
    "email.from",
    "auth.invite_expiry_hours",
    "auth.reset_expiry_minutes",
    "auth.secret_key",
    "storage.host",
    "storage.user",
    "storage.ssh_key_path",
    "storage.max_connections",
    "storage.cache_dir",
    "storage.cache_max_gb",
    "storage.max_upload_mb",
    "catalogue.contact",
];

/// Required only when the `[auth.google]` section is present.
const REQUIRED_GOOGLE: &[&str] = &["auth.google.client_id", "auth.google.client_secret"];

/// The Storage Box allows 10 connections; the design uses at most 6 of them.
const MAX_SFTP_CONNECTIONS: u32 = 6;

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("config file not found: {}", .0.display())]
    NotFound(PathBuf),
    #[error("missing setting: {0}")]
    Missing(&'static str),
    #[error("invalid setting {0}: {1}")]
    Invalid(&'static str, String),
    #[error("invalid config: {0}")]
    Parse(Box<figment::Error>),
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
    pub host: String,
    pub user: String,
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
        let mut figment = Figment::from(Toml::file_exact(path));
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

        // Surfaces syntax errors before they look like missing settings.
        figment
            .extract::<Value>()
            .map_err(|e| ConfigError::Parse(Box::new(e)))?;

        require(&figment, REQUIRED)?;
        if figment.find_value("auth.google").is_ok() {
            require(&figment, REQUIRED_GOOGLE)?;
        }

        let config: Config = figment
            .extract()
            .map_err(|e| ConfigError::Parse(Box::new(e)))?;

        if !(1..=MAX_SFTP_CONNECTIONS).contains(&config.storage.max_connections) {
            return Err(ConfigError::Invalid(
                "storage.max_connections",
                format!("must be between 1 and {MAX_SFTP_CONNECTIONS}"),
            ));
        }
        Ok(config)
    }
}

/// An absent setting and a blank one are both reported as missing.
fn require(figment: &Figment, keys: &[&'static str]) -> Result<(), ConfigError> {
    for &key in keys {
        match figment.find_value(key) {
            Ok(value) if value.as_str().is_none_or(|s| !s.trim().is_empty()) => {}
            _ => return Err(ConfigError::Missing(key)),
        }
    }
    Ok(())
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
