// `Jail` closures must return `figment::Error`, which is large.
#![allow(clippy::result_large_err)]

use std::path::PathBuf;

use figment::Jail;
use music_library::config::{Config, ConfigError, Tls, origin};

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
secret_key = "test-secret-that-is-long-enough-ok"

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
    let toml = FULL.replace("secret_key = \"test-secret-that-is-long-enough-ok\"", "");
    assert!(err(&toml, &[]).contains("auth.secret_key"));
}

#[test]
fn empty_secret_key_counts_as_missing() {
    let toml = FULL.replace("\"test-secret-that-is-long-enough-ok\"", "\"\"");
    let message = err(&toml, &[]);
    assert!(message.contains("missing setting"), "{message}");
    assert!(message.contains("auth.secret_key"), "{message}");
}

#[test]
fn a_short_secret_key_is_refused_without_being_shown() {
    let short = "k".repeat(31);
    let toml = FULL.replace("test-secret-that-is-long-enough-ok", &short);
    for message in [
        err(&toml, &[]),
        err(FULL, &[("APP__AUTH__SECRET_KEY", &short)]),
    ] {
        assert!(message.contains("auth.secret_key"), "{message}");
        assert!(message.contains("32 characters"), "{message}");
        assert!(message.contains("openssl rand -base64 32"), "{message}");
        assert!(!message.contains(&short), "{message}");
    }
    let key = "k".repeat(32);
    ok(FULL, &[("APP__AUTH__SECRET_KEY", &key)]);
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

/// Loads a bad config and checks that neither error rendering shows `secret`.
fn err_without(secret: &str, toml: &str, env: &[(&str, &str)]) -> String {
    let error = load(toml, env).err().expect("expected a config error");
    let (display, debug) = (error.to_string(), format!("{error:?}"));
    assert!(!display.contains(secret), "Display leaks: {display}");
    assert!(!debug.contains(secret), "Debug leaks: {debug}");
    display
}

#[test]
fn syntax_error_gives_position_without_the_line() {
    let toml = FULL.replace("\"from-file\"", "\"s3cretvalue");
    let line = 1 + toml.lines().position(|l| l.contains("s3cret")).unwrap();
    let message = err_without("s3cret", &toml, &[]);
    assert!(message.contains("config.toml"), "{message}");
    assert!(
        message.contains(&format!("line {line}, column ")),
        "{message}"
    );
}

#[test]
fn wrong_type_names_key_and_type_only() {
    for (line, secret) in [
        ("password = 987654321", "987654321"),
        ("password = [\"s3cretvalue\"]", "s3cretvalue"),
        ("password = { a = \"s3cretvalue\" }", "s3cretvalue"),
    ] {
        let toml = FULL.replace("password = \"from-file\"", line);
        let message = err_without(secret, &toml, &[]);
        assert_eq!(message, "invalid setting email.password: expected a string");
    }
}

#[test]
fn wrong_type_in_google_section_is_not_echoed() {
    let toml = format!("{FULL}[auth.google]\nclient_id = \"id\"\nclient_secret = 987654321\n");
    let message = err_without("987654321", &toml, &[]);
    assert_eq!(
        message,
        "invalid setting auth.google.client_secret: expected a string"
    );
}

#[test]
fn rejected_values_from_the_file_are_not_echoed() {
    for (from, to, secret, key) in [
        ("587", "\"s3cretvalue\"", "s3cretvalue", "email.smtp_port"),
        ("587", "987654321", "987654321", "email.smtp_port"),
        (
            "\"starttls\"",
            "\"s3cretvalue\"",
            "s3cretvalue",
            "email.tls",
        ),
    ] {
        let message = err_without(secret, &FULL.replace(from, to), &[]);
        assert!(message.contains(key), "{message}");
    }
}

#[test]
fn rejected_values_from_env_are_not_echoed() {
    for (name, key) in [
        ("APP__EMAIL__SMTP_PORT", "email.smtp_port"),
        ("APP__EMAIL__TLS", "email.tls"),
        ("APP__STORAGE__MAX_CONNECTIONS", "storage.max_connections"),
        // Replaces the whole section with text.
        ("APP__EMAIL", "email."),
    ] {
        let message = err_without("s3cretvalue", FULL, &[(name, "s3cretvalue")]);
        assert!(message.contains(key), "{message}");
    }
}

#[test]
fn malformed_env_name_does_not_echo_its_value() {
    for name in ["APP__", "APP____X"] {
        // Ignored or rejected are both fine, as long as nothing leaks.
        if let Err(error) = load(FULL, &[(name, "s3cretvalue")]) {
            assert!(!format!("{error} {error:?}").contains("s3cretvalue"));
        }
    }
}

#[test]
fn public_url_must_have_an_origin() {
    for url in [
        "music.example.com",
        "localhost:8080",
        "file:///srv/music",
        "data:,x",
    ] {
        let env = [("APP__SERVER__PUBLIC_URL", url)];
        assert_eq!(
            err(FULL, &env),
            "invalid setting server.public_url: expected an http or https URL",
            "{url}"
        );
    }
}

#[test]
fn origin_is_what_a_browser_sends() {
    for (url, expected) in [
        ("https://Music.Example.com/", "https://music.example.com"),
        (
            "https://music.example.com:443/app",
            "https://music.example.com",
        ),
        ("http://127.0.0.1:8080", "http://127.0.0.1:8080"),
        ("http://[::1]:80/", "http://[::1]"),
    ] {
        assert_eq!(origin(url).as_deref(), Some(expected), "{url}");
    }
}

/// `FULL` with a local folder where the box's settings were.
fn with_local_folder() -> String {
    FULL.replace(
        "host = \"uXXXXXX.your-storagebox.de\"\nuser = \"uXXXXXX\"\nssh_key_path = \"/etc/music/storage_key\"",
        "path = \"/srv/audio\"",
    )
}

#[test]
fn a_local_folder_replaces_the_box_settings() {
    let cfg = ok(&with_local_folder(), &[]);
    assert_eq!(cfg.storage.path, Some(PathBuf::from("/srv/audio")));
}

#[test]
fn the_box_is_used_without_a_local_folder() {
    assert_eq!(ok(FULL, &[]).storage.path, None);
}

#[test]
fn a_blank_local_folder_does_not_replace_the_box() {
    let toml = with_local_folder().replace("\"/srv/audio\"", "\"\"");
    assert!(err(&toml, &[]).contains("storage.path"));
}
