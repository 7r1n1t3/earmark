//! The mails the program sends, in the recipient's language. They are queued,
//! and delivered over SMTP with TLS.

use std::{sync::Arc, time::Duration};

use async_trait::async_trait;
use data_encoding::BASE64;
use lettre::{
    Address, AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor,
    message::{Mailbox, header::ContentType},
    transport::smtp::{self, authentication::Credentials},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::PgExecutor;

use crate::{
    config,
    i18n::{Locale, t},
    jobs::{Failure, Handler, Jobs},
    seal::Sealer,
};

/// The job kind that delivers one mail.
pub const JOB: &str = "mail";

/// What a sealed mail job is bound to.
const CONTEXT: &[u8] = b"job:mail";

/// For each SMTP command, so that a silent server does not hold up the queue.
const TIMEOUT: Duration = Duration::from_secs(30);

/// A mail's content. No `Debug`: the links sign people in.
#[derive(Clone, Serialize, Deserialize)]
pub enum Mail {
    Invite { url: String },
    Reset { url: String },
    Test,
}

impl Mail {
    /// The subject and the plain text body.
    pub fn render(&self, locale: Locale) -> (String, String) {
        let (name, url) = match self {
            Mail::Invite { url } => ("invite", url.as_str()),
            Mail::Reset { url } => ("reset", url.as_str()),
            Mail::Test => ("test", ""),
        };
        let subject = t(locale, &format!("mail.{name}.subject"));
        let body = t(locale, &format!("mail.{name}.body")).replace("%{url}", url);
        (subject, body)
    }
}

#[async_trait]
pub trait Mailer: Send + Sync {
    /// The error is logged, so it must not quote the mail.
    async fn send(&self, to: &str, locale: Locale, mail: Mail) -> Result<(), String>;
}

pub struct SmtpMailer {
    transport: AsyncSmtpTransport<Tokio1Executor>,
    from: Mailbox,
}

impl SmtpMailer {
    pub fn new(email: &config::Email) -> Result<SmtpMailer, String> {
        let from = email
            .from
            .parse()
            .map_err(|_| "invalid setting email.from: expected a mail address")?;
        // Both refuse to go on unencrypted.
        let builder = match email.tls {
            config::Tls::Tls => AsyncSmtpTransport::<Tokio1Executor>::relay(&email.smtp_host),
            config::Tls::Starttls => {
                AsyncSmtpTransport::<Tokio1Executor>::starttls_relay(&email.smtp_host)
            }
        };
        let credentials = Credentials::new(email.username.clone(), email.password.clone());
        let transport = builder
            .map_err(|_| "invalid setting email.smtp_host: expected a host name")?
            .port(email.smtp_port)
            .credentials(credentials)
            .timeout(Some(TIMEOUT))
            .build();
        Ok(SmtpMailer { transport, from })
    }
}

#[async_trait]
impl Mailer for SmtpMailer {
    async fn send(&self, to: &str, locale: Locale, mail: Mail) -> Result<(), String> {
        let to: Address = to.parse().map_err(|_| "not an email address")?;
        let (subject, body) = mail.render(locale);
        let message = Message::builder()
            .from(self.from.clone())
            .to(Mailbox::new(None, to))
            .subject(subject)
            .message_id(None)
            .header(ContentType::TEXT_PLAIN)
            .body(body)
            .map_err(|e| format!("cannot build the mail: {e}"))?;
        self.transport.send(message).await.map_err(describe)?;
        Ok(())
    }
}

/// An SMTP failure without the server's own words, which may quote the mail.
fn describe(error: smtp::Error) -> String {
    if let Some(code) = error.status() {
        return format!("cannot send: the SMTP server answered {code}");
    }
    let mut message = "cannot send".to_owned();
    // A reply that could not be read is the server's words too.
    if !error.is_response() {
        let mut cause: Option<&dyn std::error::Error> = Some(&error);
        while let Some(error) = cause {
            message = format!("{message}: {error}");
            cause = error.source();
        }
    }
    message
}

/// A queued mail, readable only with the secret key.
#[derive(Serialize, Deserialize)]
struct Envelope {
    to: String,
    locale: Locale,
    mail: Mail,
}

/// Queues `mail`. In a transaction, it is sent only if that commits.
pub async fn enqueue(
    db: impl PgExecutor<'_>,
    sealer: &Sealer,
    to: &str,
    locale: Locale,
    mail: Mail,
) -> Result<(), sqlx::Error> {
    let envelope = Envelope {
        to: to.to_owned(),
        locale,
        mail,
    };
    let plain = serde_json::to_vec(&envelope).expect("strings serialise");
    let sealed = BASE64.encode(&sealer.seal(CONTEXT, &plain));
    Jobs::enqueue(db, JOB, json!({ "sealed": sealed })).await
}

/// Delivers queued mails.
pub struct Deliver {
    pub mailer: Arc<dyn Mailer>,
    pub sealer: Arc<Sealer>,
}

#[async_trait]
impl Handler for Deliver {
    async fn run(&self, payload: Value) -> Result<(), Failure> {
        let envelope: Envelope = payload["sealed"]
            .as_str()
            .and_then(|sealed| BASE64.decode(sealed.as_bytes()).ok())
            .and_then(|sealed| self.sealer.open(CONTEXT, &sealed))
            .and_then(|plain| serde_json::from_slice(&plain).ok())
            .ok_or("cannot decrypt a queued mail: has auth.secret_key changed?")?;
        self.mailer
            .send(&envelope.to, envelope.locale, envelope.mail)
            .await?;
        Ok(())
    }
}
