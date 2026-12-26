//! The server binary against a real database.

use std::{
    io::{BufRead, BufReader, Read},
    path::PathBuf,
    process::{Child, Command, Stdio},
};

use sqlx::PgPool;

/// The server with a complete configuration and `database_url`.
fn server(database_url: &str) -> Child {
    let example = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../config.example.toml");
    Command::new(env!("CARGO_BIN_EXE_music-library"))
        .env("APP_CONFIG", example)
        .env("APP_LISTEN", "127.0.0.1:0")
        .env("APP__DATABASE__URL", database_url)
        // The example file leaves these blank.
        .env("APP__EMAIL__PASSWORD", "x")
        .env("APP__AUTH__SECRET_KEY", "tests only: not a real secret key")
        .env("APP__AUTH__GOOGLE__CLIENT_ID", "x")
        .env("APP__AUTH__GOOGLE__CLIENT_SECRET", "x")
        .stderr(Stdio::piped())
        .spawn()
        .unwrap()
}

#[sqlx::test(migrations = false)]
async fn server_migrates_its_database_before_listening(db: PgPool) {
    let base = std::env::var("DATABASE_URL").unwrap();
    let (server_url, _) = base.rsplit_once('/').unwrap();
    let name = db.connect_options().get_database().unwrap().to_owned();
    let mut child = server(&format!("{server_url}/{name}"));

    let mut line = String::new();
    BufReader::new(child.stderr.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    child.kill().unwrap();
    child.wait().unwrap();

    assert!(line.starts_with("listening on "), "{line}");
    for table in ["users", "tower_sessions.session"] {
        sqlx::query(&format!("SELECT 1 FROM {table}"))
            .execute(&db)
            .await
            .unwrap();
    }
}

#[test]
fn database_failure_does_not_print_the_url() {
    for url in [
        // Refused by the development database.
        "postgres://music:hunter2-secret@127.0.0.1:5432/music",
        // Not a URL at all.
        "postgres://music:hunter2-secret@[nowhere",
        "postgres://music@127.0.0.1:5432/music?sslmode=hunter2-secret",
    ] {
        let mut child = server(url);
        let mut stderr = String::new();
        child
            .stderr
            .take()
            .unwrap()
            .read_to_string(&mut stderr)
            .unwrap();

        assert!(!child.wait().unwrap().success(), "{stderr}");
        assert!(stderr.contains("database"), "{stderr}");
        assert!(!stderr.contains("hunter2"), "{stderr}");
    }
}
