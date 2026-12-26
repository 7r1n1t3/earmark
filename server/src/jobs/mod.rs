//! Work that happens outside a request, queued in the `jobs` table.
//!
//! A job is deleted once it succeeds. A failed one is retried after 1, 5 and
//! 30 minutes and then deleted. One that failed because the storage is
//! unavailable is retried every 30 minutes for 48 hours instead. Either way
//! [`Handler::give_up`] is called before the job is dropped. A job whose process died is picked up again
//! when its lock has not been renewed for [`LEASE_SECONDS`], so a handler may
//! run more than once. A new kind of job is a [`Handler`] registered with
//! [`Jobs::handle`], in [`crate::jobs()`](fn@crate::jobs) or in a queue with a
//! worker of its own.

pub mod process_audio;
pub mod purge;

use std::{collections::HashMap, sync::Arc, time::Duration};

use async_trait::async_trait;
use serde_json::Value;
use sqlx::{PgExecutor, PgPool, types::Uuid};
use tokio::{task, time};

/// Minutes to wait after each failure; one more failure is final.
const BACKOFF_MINUTES: [i32; 3] = [1, 5, 30];

/// How long to go on trying while the storage is unavailable, and how often.
const OUTAGE_HOURS: i32 = 48;
const OUTAGE_MINUTES: i32 = 30;

/// How long a lock holds without being renewed.
const LEASE_SECONDS: i32 = 5 * 60;

/// How often a running job renews its lock.
const RENEW: Duration = Duration::from_secs(60);

/// How long the worker sleeps when nothing is due.
const IDLE: Duration = Duration::from_secs(2);

/// Why a job did not succeed. The text is logged and stored: it must hold no
/// secret.
pub enum Failure {
    /// The storage could not be reached, which may last a while.
    Unavailable(String),
    Other(String),
}

impl From<String> for Failure {
    fn from(error: String) -> Failure {
        Failure::Other(error)
    }
}

impl From<&str> for Failure {
    fn from(error: &str) -> Failure {
        Failure::Other(error.to_owned())
    }
}

#[async_trait]
pub trait Handler: Send + Sync + 'static {
    async fn run(&self, payload: Value) -> Result<(), Failure>;

    /// Records that the job will not be tried again. If this fails, the job is
    /// kept and it is called again later.
    async fn give_up(&self, _payload: Value) -> Result<(), String> {
        Ok(())
    }
}

#[derive(sqlx::FromRow)]
struct Job {
    id: Uuid,
    kind: String,
    payload: Value,
    /// Including this one.
    attempts: i32,
    /// The storage has been unavailable to it for too long.
    outage_over: bool,
}

/// The queue, and what runs each kind of job in it.
#[derive(Clone)]
pub struct Jobs {
    db: PgPool,
    handlers: HashMap<&'static str, Arc<dyn Handler>>,
}

impl Jobs {
    pub fn new(db: PgPool) -> Jobs {
        Jobs {
            db,
            handlers: HashMap::new(),
        }
    }

    /// Makes this queue run the jobs of `kind`. Other kinds are left alone.
    pub fn handle(mut self, kind: &'static str, handler: impl Handler) -> Jobs {
        self.handlers.insert(kind, Arc::new(handler));
        self
    }

    /// Adds a job, due now. In a transaction, it exists only if that commits.
    pub async fn enqueue(
        db: impl PgExecutor<'_>,
        kind: &str,
        payload: Value,
    ) -> Result<(), sqlx::Error> {
        sqlx::query("INSERT INTO jobs (kind, payload) VALUES ($1, $2)")
            .bind(kind)
            .bind(payload)
            .execute(db)
            .await?;
        Ok(())
    }

    /// Runs due jobs one after another, for as long as the program runs.
    pub async fn work(&self) {
        loop {
            match self.run_one().await {
                Ok(true) => continue,
                Ok(false) => {}
                Err(e) => match e {
                    sqlx::Error::Database(e) => eprintln!("job queue: {}", e.message()),
                    _ => eprintln!("job queue: database unavailable"),
                },
            }
            time::sleep(IDLE).await;
        }
    }

    /// Runs jobs until none is due, and returns how many there were.
    pub async fn run_due(&self) -> Result<usize, sqlx::Error> {
        let mut count = 0;
        while self.run_one().await? {
            count += 1;
        }
        Ok(count)
    }

    /// Runs the job that has been due the longest, if there is one.
    async fn run_one(&self) -> Result<bool, sqlx::Error> {
        let kinds: Vec<&str> = self.handlers.keys().copied().collect();
        let job: Option<Job> = sqlx::query_as(
            "UPDATE jobs SET locked_at = now(), attempts = attempts + 1
             WHERE id = (
                 SELECT id FROM jobs
                 WHERE kind = ANY($1) AND run_after <= now()
                   AND (locked_at IS NULL OR locked_at < now() - $2 * interval '1 second')
                 ORDER BY run_after
                 FOR UPDATE SKIP LOCKED
                 LIMIT 1
             )
             RETURNING id, kind, payload, attempts,
                 coalesce(unavailable_since < now() - $3 * interval '1 hour', false)
                     AS outage_over",
        )
        .bind(kinds)
        .bind(LEASE_SECONDS)
        .bind(OUTAGE_HOURS)
        .fetch_optional(&self.db)
        .await?;
        let Some(job) = job else {
            return Ok(false);
        };

        let max_attempts = BACKOFF_MINUTES.len() + 1;
        // Past the maximum, every attempt took the process down with it.
        let result = if usize::try_from(job.attempts).is_ok_and(|n| n <= max_attempts) {
            self.run_locked(&job).await
        } else {
            Err("never finished".into())
        };
        self.record(&job, result).await?;
        Ok(true)
    }

    /// Runs the handler, renewing the lock while it is at work.
    async fn run_locked(&self, job: &Job) -> Result<(), Failure> {
        let handler = self.handlers[job.kind.as_str()].clone();
        let payload = job.payload.clone();
        // A task of its own, so that a panic is a failure like any other.
        let mut work = task::spawn(async move { handler.run(payload).await });
        let mut renew = time::interval_at(time::Instant::now() + RENEW, RENEW);
        loop {
            tokio::select! {
                result = &mut work => {
                    return result.unwrap_or_else(|_| Err("panicked".into()));
                }
                _ = renew.tick() => {
                    // If this fails the next one may not; the job runs on.
                    let _ = sqlx::query(
                        "UPDATE jobs SET locked_at = now() WHERE id = $1 AND attempts = $2",
                    )
                    .bind(job.id)
                    .bind(job.attempts)
                    .execute(&self.db)
                    .await;
                }
            }
        }
    }

    /// Deletes a finished job, or schedules its next attempt. Matching the
    /// attempt leaves alone a job that another worker has since taken over.
    async fn record(&self, job: &Job, result: Result<(), Failure>) -> Result<(), sqlx::Error> {
        let error = match result {
            Ok(()) => return self.delete(job).await,
            Err(Failure::Unavailable(error)) if !job.outage_over => {
                eprintln!(
                    "{} job waits for the storage, again in {OUTAGE_MINUTES} minutes: {error}",
                    job.kind
                );
                // Not counted as an attempt: those are for other failures.
                sqlx::query(
                    "UPDATE jobs SET locked_at = NULL, error = $3, attempts = attempts - 1,
                            unavailable_since = coalesce(unavailable_since, now()),
                            run_after = now() + $4 * interval '1 minute'
                     WHERE id = $1 AND attempts = $2",
                )
                .bind(job.id)
                .bind(job.attempts)
                .bind(error)
                .bind(OUTAGE_MINUTES)
                .execute(&self.db)
                .await?;
                return Ok(());
            }
            Err(Failure::Unavailable(error)) => error,
            Err(Failure::Other(error)) => {
                let next = usize::try_from(job.attempts - 1)
                    .ok()
                    .and_then(|failed| BACKOFF_MINUTES.get(failed));
                if let Some(&minutes) = next {
                    eprintln!(
                        "{} job failed, again in {minutes} minutes: {error}",
                        job.kind
                    );
                    return self.retry(job, &error, minutes).await;
                }
                error
            }
        };
        eprintln!("{} job failed for good: {error}", job.kind);
        let handler = &self.handlers[job.kind.as_str()];
        if let Err(error) = handler.give_up(job.payload.clone()).await {
            eprintln!("{} job could not be given up: {error}", job.kind);
            return self.retry(job, &error, OUTAGE_MINUTES).await;
        }
        self.delete(job).await
    }

    async fn retry(&self, job: &Job, error: &str, minutes: i32) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE jobs SET locked_at = NULL, error = $3, unavailable_since = NULL,
                    run_after = now() + $4 * interval '1 minute'
             WHERE id = $1 AND attempts = $2",
        )
        .bind(job.id)
        .bind(job.attempts)
        .bind(error)
        .bind(minutes)
        .execute(&self.db)
        .await?;
        Ok(())
    }

    async fn delete(&self, job: &Job) -> Result<(), sqlx::Error> {
        sqlx::query("DELETE FROM jobs WHERE id = $1 AND attempts = $2")
            .bind(job.id)
            .bind(job.attempts)
            .execute(&self.db)
            .await?;
        Ok(())
    }
}
