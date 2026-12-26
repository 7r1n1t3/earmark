//! The mails, and `mail-test` against a stand-in SMTP server on loopback.

mod common;

use std::{
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    process::Output,
    thread::{self, JoinHandle},
    time::Duration,
};

use common::cli_with_env;
use music_library::{i18n::Locale, mail::Mail};
use sqlx::PgPool;

#[test]
fn every_locale_has_every_mail_with_its_link() {
    let url = || "https://music.example.com/x/TOKEN".to_owned();
    for locale in Locale::ALL {
        for mail in [Mail::Invite { url: url() }, Mail::Reset { url: url() }] {
            let (subject, body) = mail.render(locale);
            assert!(body.contains(&url()), "{locale:?}: {body}");
            for text in [subject, body] {
                assert!(!text.contains("%{") && !text.starts_with("mail."), "{text}");
            }
        }
        let (subject, body) = Mail::Test.render(locale);
        assert!(!subject.starts_with("mail.") && !body.starts_with("mail."));
    }
}

/// Serves one connection with `talk`, and returns what the client sent.
fn server(talk: fn(TcpStream) -> String) -> (String, JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port().to_string();
    let handle = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        talk(stream)
    });
    (port, handle)
}

/// An SMTP server that offers a password sign-in but no STARTTLS.
fn plain_smtp(mut stream: TcpStream) -> String {
    let mut lines = BufReader::new(stream.try_clone().unwrap());
    let mut heard = String::new();
    stream.write_all(b"220 stand-in\r\n").unwrap();
    loop {
        let mut line = String::new();
        if lines.read_line(&mut line).unwrap_or(0) == 0 {
            return heard;
        }
        heard.push_str(&line);
        let reply: &[u8] = if line.starts_with("EHLO") {
            b"250-stand-in\r\n250 AUTH PLAIN LOGIN\r\n"
        } else if line.starts_with("QUIT") {
            b"221 bye\r\n"
        } else {
            b"502 no\r\n"
        };
        let _ = stream.write_all(reply);
    }
}

fn first_byte(mut stream: TcpStream) -> String {
    let mut byte = [0];
    stream.read_exact(&mut byte).unwrap();
    format!("{:#x}", byte[0])
}

fn mail_test(db: &PgPool, to: &str, port: &str, tls: &str) -> Output {
    let env = [
        ("APP__EMAIL__SMTP_HOST", "127.0.0.1"),
        ("APP__EMAIL__SMTP_PORT", port),
        ("APP__EMAIL__TLS", tls),
        ("APP__EMAIL__PASSWORD", "smtp-secret"),
    ];
    cli_with_env(db, &["mail-test", to], "", &env)
}

#[sqlx::test]
async fn starttls_sends_nothing_over_a_server_that_cannot_encrypt(db: PgPool) {
    let (port, heard) = server(plain_smtp);
    let output = mail_test(&db, "ann@x.com", &port, "starttls");
    assert!(!output.status.success());
    let heard = heard.join().unwrap();
    assert!(heard.starts_with("EHLO"), "{heard}");
    assert!(
        !heard.contains("AUTH") && !heard.contains("MAIL"),
        "{heard}"
    );
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("cannot send"), "{stderr}");
    assert!(!stderr.contains("smtp-secret"), "{stderr}");
}

#[sqlx::test]
async fn tls_encrypts_from_the_first_byte(db: PgPool) {
    let (port, heard) = server(first_byte);
    let output = mail_test(&db, "ann@x.com", &port, "tls");
    assert!(!output.status.success());
    // A TLS handshake record.
    assert_eq!(heard.join().unwrap(), "0x16");
}

#[sqlx::test]
async fn mail_test_refuses_what_is_not_an_address(db: PgPool) {
    let output = mail_test(&db, "nobody", "1", "tls");
    assert!(!output.status.success());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("not an email address"), "{stderr}");
}
