// `Jail` closures must return `figment::Error`, which is large.
#![allow(clippy::result_large_err)]

use std::path::PathBuf;

use figment::Jail;
use music_library::config::{Config, ConfigError, Tls};

const FULL: &str = r#"
[server]
public_url = "https://music.example.com"

[database]
url = "postgres://app@localhost/music"

[email]
smtp_host = "mail.example.com"
smtp_port = 587
tls = "starttls"
username = "noreply@example.com"
password = "from-file"
from = "Music Library <noreply@example.com>"

[auth]
invite_expiry_hours = 72
reset_expiry_minutes = 30
secret_key = "test-secret"

[storage]
host = "uXXXXXX.your-storagebox.de"
user = "uXXXXXX"
ssh_key_path = "/etc/music/storage_key"
max_connections = 6
cache_dir = "/var/cache/music"
cache_max_gb = 10
max_upload_mb = 500

[catalogue]
contact = "you@example.com"
"#;

const GOOGLE: &str = r#"
[auth.google]
client_id = "file-id"
client_secret = "file-secret"
"#;

/// Loads `toml` with the given environment, isolated from the real one.
fn load(toml: &str, env: &[(&str, &str)]) -> Result<Config, ConfigError> {
    let mut result = None;
    Jail::expect_with(|jail| {
        jail.clear_env();
        jail.create_file("config.toml", toml)?;
        for (key, value) in env {
            jail.set_env(key, value);
        }
        result = Some(Config::load(&PathBuf::from("config.toml")));
        Ok(())
    });
    result.unwrap()
}

fn ok(toml: &str, env: &[(&str, &str)]) -> Config {
    load(toml, env).unwrap_or_else(|e| panic!("expected a valid config: {e}"))
}

fn err(toml: &str, env: &[(&str, &str)]) -> String {
    load(toml, env)
        .err()
        .expect("expected a config error")
        .to_string()
}

#[test]
fn full_file_loads() {
    let cfg = ok(FULL, &[]);
    assert_eq!(cfg.server.public_url, "https://music.example.com");
    assert_eq!(cfg.database.url, "postgres://app@localhost/music");
    assert_eq!(cfg.email.smtp_port, 587);
    assert_eq!(cfg.email.tls, Tls::Starttls);
    assert_eq!(cfg.auth.invite_expiry_hours, 72);
    assert_eq!(cfg.auth.reset_expiry_minutes, 30);
    assert_eq!(cfg.storage.max_connections, 6);
    assert_eq!(cfg.storage.cache_max_gb, 10);
    assert_eq!(cfg.storage.max_upload_mb, 500);
    assert_eq!(cfg.catalogue.contact, "you@example.com");
}

#[test]
fn env_overrides_file() {
    let cfg = ok(FULL, &[("APP__EMAIL__PASSWORD", "s3")]);
    assert_eq!(cfg.email.password, "s3");
}

#[test]
fn numeric_looking_env_secret_stays_text() {
    let cfg = ok(FULL, &[("APP__EMAIL__PASSWORD", "00123")]);
    assert_eq!(cfg.email.password, "00123");
}

#[test]
fn env_sets_numbers() {
    let cfg = ok(FULL, &[("APP__EMAIL__SMTP_PORT", "465")]);
    assert_eq!(cfg.email.smtp_port, 465);
}

#[test]
fn env_overrides_nested_section() {
    let cfg = ok(
        &format!("{FULL}{GOOGLE}"),
        &[("APP__AUTH__GOOGLE__CLIENT_ID", "env-id")],
    );
    let google = cfg.auth.google.expect("google section");
    assert_eq!(google.client_id, "env-id");
    assert_eq!(google.client_secret, "file-secret");
}

#[test]
fn missing_secret_key_is_named() {
    let toml = FULL.replace("secret_key = \"test-secret\"", "");
    assert!(err(&toml, &[]).contains("auth.secret_key"));
}

#[test]
fn empty_secret_key_counts_as_missing() {
    let toml = FULL.replace("\"test-secret\"", "\"\"");
    let message = err(&toml, &[]);
    assert!(message.contains("missing setting"), "{message}");
    assert!(message.contains("auth.secret_key"), "{message}");
}

#[test]
fn empty_password_can_come_from_env() {
    let toml = FULL.replace("\"from-file\"", "\"\"");
    let cfg = ok(&toml, &[("APP__EMAIL__PASSWORD", "s3")]);
    assert_eq!(cfg.email.password, "s3");
}

#[test]
fn google_section_is_optional() {
    assert!(ok(FULL, &[]).auth.google.is_none());
}

#[test]
fn incomplete_google_section_is_named() {
    let toml = format!("{FULL}[auth.google]\nclient_id = \"id\"\n");
    assert!(err(&toml, &[]).contains("auth.google.client_secret"));
}

#[test]
fn invalid_number_is_named() {
    let message = err(FULL, &[("APP__EMAIL__SMTP_PORT", "lots")]);
    assert!(message.contains("smtp_port"), "{message}");
}

#[test]
fn unknown_tls_mode_is_rejected() {
    let message = err(FULL, &[("APP__EMAIL__TLS", "none")]);
    assert!(message.contains("tls"), "{message}");
}

#[test]
fn more_than_six_connections_is_rejected() {
    let message = err(FULL, &[("APP__STORAGE__MAX_CONNECTIONS", "7")]);
    assert!(message.contains("storage.max_connections"), "{message}");
}

#[test]
fn missing_file_is_named() {
    let message = Config::load(&PathBuf::from("/nonexistent/config.toml"))
        .err()
        .expect("expected a config error")
        .to_string();
    assert!(message.contains("/nonexistent/config.toml"), "{message}");
}
