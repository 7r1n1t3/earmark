use std::{
    error::Error,
    io::{self, IsTerminal},
    net::SocketAddr,
    path::PathBuf,
    process::ExitCode,
    sync::Arc,
    time::Duration,
};

use music_library::{
    api::{
        catalogue::{self, Catalogue},
        uploads::Uploads,
    },
    app,
    auth::{password, totp},
    cache::Cache,
    config::{self, Config},
    i18n::Locale,
    jobs::purge,
    mail::{Mail, Mailer, SmtpMailer},
    state::{self, AppState},
    storage::Storage,
};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}

enum Command {
    Serve,
    CreateAdmin(String),
    Reset2fa(String),
    MailTest(String),
}

fn command() -> Result<Command, &'static str> {
    let usage = "usage: music-library [create-admin <email> | reset-2fa <email> | mail-test <to>]";
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.into_string().map_err(|_| usage))
        .collect::<Result<_, _>>()?;
    match args.as_slice() {
        [] => Ok(Command::Serve),
        [command, email] if command == "create-admin" => Ok(Command::CreateAdmin(email.clone())),
        [command, email] if command == "reset-2fa" => Ok(Command::Reset2fa(email.clone())),
        [command, to] if command == "mail-test" => Ok(Command::MailTest(to.clone())),
        _ => Err(usage),
    }
}

async fn run() -> Result<(), Box<dyn Error>> {
    let command = command()?;
    // Relative defaults assume the working directory is `server/`.
    let config_path = std::env::var_os("APP_CONFIG")
        .map_or_else(|| PathBuf::from("../config.toml"), PathBuf::from);
    let listen = std::env::var("APP_LISTEN").unwrap_or_else(|_| "127.0.0.1:8080".into());

    let config = Config::load(&config_path)?;
    // Needs no database.
    if let Command::MailTest(to) = &command {
        return mail_test(&config.email, to).await;
    }
    let db = database(&config.database.url)
        .await
        .map_err(|e| format!("cannot set up the database: {}", describe(&e)))?;
    match command {
        Command::Serve | Command::MailTest(_) => {}
        Command::CreateAdmin(email) => return create_admin(&db, &email).await,
        Command::Reset2fa(email) => return reset_2fa(&db, &email).await,
    }

    let mailer = SmtpMailer::new(&config.email)?;
    let storage = Storage::sftp(&config.storage)?;
    let uploads = Uploads::new(&config.storage.cache_dir, config.storage.max_upload_mb);
    let cache_bytes = config.storage.cache_max_gb.saturating_mul(1 << 30);
    let cache = Cache::new(&config.storage.cache_dir, cache_bytes);
    tokio::spawn(clean_up(db.clone(), config.storage.cache_dir));
    let listener = TcpListener::bind(&listen)
        .await
        .map_err(|e| format!("cannot listen on {listen}: {e}"))?;
    eprintln!("listening on http://{}", listener.local_addr()?);
    let musicbrainz = Catalogue::new(&config.catalogue.contact, catalogue::MUSICBRAINZ);
    let state = AppState::new(
        db,
        config.server.public_url,
        &config.auth,
        storage,
        musicbrainz,
        uploads,
        cache,
    );
    let jobs = music_library::jobs(&state, Arc::new(mailer));
    tokio::spawn(async move { jobs.work().await });
    let deletions = music_library::delete_jobs(&state);
    tokio::spawn(async move { deletions.work().await });
    // What a conversion that was cut off left behind.
    let _ = tokio::fs::remove_dir_all(state.uploads.work_dir()).await;
    let audio = music_library::audio_jobs(&state);
    tokio::spawn(async move { audio.work().await });
    let router = app(state, "../web/build".as_ref());
    axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(shutdown())
    .await?;
    Ok(())
}

/// Sends a test message at once, past the queue, so that failures show.
async fn mail_test(email: &config::Email, to: &str) -> Result<(), Box<dyn Error>> {
    let mailer = SmtpMailer::new(email)?;
    mailer.send(to.trim(), Locale::En, Mail::Test).await?;
    eprintln!("sent a test mail to {}", to.trim());
    Ok(())
}

async fn database(url: &str) -> Result<PgPool, sqlx::Error> {
    let db = PgPoolOptions::new()
        .acquire_timeout(Duration::from_secs(10))
        .connect(url)
        .await?;
    state::migrate(&db).await?;
    Ok(db)
}

async fn create_admin(db: &PgPool, email: &str) -> Result<(), Box<dyn Error>> {
    let email = email.trim();
    let name = match email.split_once('@') {
        Some((name, domain)) if !name.is_empty() && !domain.is_empty() => name,
        _ => return Err("not an email address".into()),
    };
    let password = read_password()?;
    if !password::long_enough(&password) {
        let min = password::MIN_CHARS;
        return Err(format!("the password needs at least {min} characters").into());
    }
    sqlx::query(
        "INSERT INTO users (email, name, password_hash, is_admin)
         VALUES ($1::citext, $2, $3, true)",
    )
    .bind(email)
    .bind(name)
    .bind(password::hash(password).await)
    .execute(db)
    .await
    .map_err(|e| match e.as_database_error() {
        Some(e) if e.is_unique_violation() => "a user with this email already exists".to_owned(),
        _ => format!("cannot create the user: {}", describe(&e)),
    })?;
    eprintln!("created the admin {email}");
    Ok(())
}

async fn reset_2fa(db: &PgPool, email: &str) -> Result<(), Box<dyn Error>> {
    let email = email.trim();
    let found = totp::reset(db, email)
        .await
        .map_err(|e| format!("cannot reset 2FA: {}", describe(&e)))?;
    if !found {
        return Err("no user with this email".into());
    }
    eprintln!("reset 2FA for {email}");
    Ok(())
}

/// Asked for twice without echo at a terminal, else the first line of stdin.
/// Never an argument, which other users of the machine could read.
fn read_password() -> Result<String, Box<dyn Error>> {
    if io::stdin().is_terminal() {
        let password = rpassword::prompt_password("Password: ")?;
        if rpassword::prompt_password("Repeat password: ")? != password {
            return Err("the passwords differ".into());
        }
        return Ok(password);
    }
    let mut line = String::new();
    io::stdin().read_line(&mut line)?;
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

/// Expired sessions, trash, partial uploads and catalogue answers, hourly,
/// starting now.
async fn clean_up(db: PgPool, cache_dir: PathBuf) {
    let mut hourly = tokio::time::interval(Duration::from_secs(3600));
    loop {
        hourly.tick().await;
        if let Err(e) = state::purge_sessions(&db).await {
            eprintln!("cannot delete expired sessions: {}", describe(&e));
        }
        if let Err(e) = purge::expired(&db).await {
            eprintln!("cannot purge the trash: {}", describe(&e));
        }
        if let Err(e) = purge::uploads(&db, &cache_dir).await {
            eprintln!("cannot purge partial uploads: {}", describe(&e));
        }
        if let Err(e) = catalogue::purge_cache(&db).await {
            eprintln!("cannot purge the catalogue cache: {}", describe(&e));
        }
    }
}

/// A database error for the log. The URL can hold a password, and some of
/// sqlx's messages quote parts of it, so only known-safe ones are passed on.
fn describe(error: &sqlx::Error) -> String {
    match error {
        sqlx::Error::Database(e) => e.message().to_owned(),
        sqlx::Error::Migrate(e) => format!("migration failed: {e}"),
        sqlx::Error::Io(e) => e.kind().to_string(),
        sqlx::Error::PoolTimedOut => "no connection within 10 seconds".to_owned(),
        _ => "check database.url and the server".to_owned(),
    }
}

/// Resolves on Ctrl-C, or SIGTERM as sent by `docker stop`.
async fn shutdown() {
    use tokio::signal::unix::{SignalKind, signal};

    let mut terminate = signal(SignalKind::terminate()).expect("SIGTERM handler");
    tokio::select! {
        _ = tokio::signal::ctrl_c() => {}
        _ = terminate.recv() => {}
    }
}
