//! The queue itself, with handlers that record what they are given.

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use music_library::{
    jobs::{Failure, Handler, Jobs},
    state,
};
use serde_json::{Value, json};
use sqlx::PgPool;

/// Records payloads; fails or panics when told to by the payload.
#[derive(Clone, Default)]
struct Recorder(Arc<Mutex<Vec<Value>>>);

impl Recorder {
    fn seen(&self) -> Vec<Value> {
        self.0.lock().unwrap().clone()
    }
}

#[async_trait]
impl Handler for Recorder {
    async fn run(&self, payload: Value) -> Result<(), Failure> {
        self.0.lock().unwrap().push(payload.clone());
        match payload.as_str() {
            Some("fail") => Err("told to".into()),
            Some("panic") => panic!("told to"),
            _ => Ok(()),
        }
    }
}

async fn queue(db: &PgPool) -> (Jobs, Recorder) {
    state::migrate(db).await.unwrap();
    let recorder = Recorder::default();
    let jobs = Jobs::new(db.clone()).handle("test", recorder.clone());
    (jobs, recorder)
}

async fn count(db: &PgPool) -> i64 {
    sqlx::query_scalar("SELECT count(*) FROM jobs")
        .fetch_one(db)
        .await
        .unwrap()
}

async fn make_due(db: &PgPool) {
    sqlx::query("UPDATE jobs SET run_after = now()")
        .execute(db)
        .await
        .unwrap();
}

#[sqlx::test]
async fn a_job_runs_once_and_is_deleted(db: PgPool) {
    let (jobs, recorder) = queue(&db).await;
    for n in 0..20 {
        Jobs::enqueue(&db, "test", json!(n)).await.unwrap();
    }
    let (a, b) = tokio::join!(jobs.run_due(), jobs.run_due());
    assert_eq!(a.unwrap() + b.unwrap(), 20);
    let mut seen: Vec<i64> = recorder.seen().iter().filter_map(Value::as_i64).collect();
    seen.sort();
    assert_eq!(seen, (0..20).collect::<Vec<_>>());
    assert_eq!(count(&db).await, 0);
}

#[sqlx::test]
async fn a_failing_job_is_retried_after_1_5_and_30_minutes_then_dropped(db: PgPool) {
    let (jobs, recorder) = queue(&db).await;
    for payload in ["fail", "panic"] {
        Jobs::enqueue(&db, "test", json!(payload)).await.unwrap();
    }
    for minutes in [1, 5, 30] {
        assert_eq!(jobs.run_due().await.unwrap(), 2);
        let rows: Vec<(i64, bool, bool)> = sqlx::query_as(
            "SELECT round(extract(epoch FROM run_after - now()) / 60)::bigint,
                    locked_at IS NULL, error IS NOT NULL FROM jobs",
        )
        .fetch_all(&db)
        .await
        .unwrap();
        assert_eq!(rows, [(minutes, true, true); 2]);
        // Not before its time.
        assert_eq!(jobs.run_due().await.unwrap(), 0);
        make_due(&db).await;
    }
    assert_eq!(jobs.run_due().await.unwrap(), 2);
    assert_eq!(count(&db).await, 0);
    assert_eq!(recorder.seen().len(), 8);
}

#[sqlx::test]
async fn a_job_left_locked_by_a_dead_process_is_run_again(db: PgPool) {
    let (jobs, recorder) = queue(&db).await;
    Jobs::enqueue(&db, "test", json!("ok")).await.unwrap();
    sqlx::query("UPDATE jobs SET locked_at = now(), attempts = 1")
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(jobs.run_due().await.unwrap(), 0);

    sqlx::query("UPDATE jobs SET locked_at = now() - interval '6 minutes'")
        .execute(&db)
        .await
        .unwrap();
    assert_eq!(jobs.run_due().await.unwrap(), 1);
    assert_eq!(recorder.seen().len(), 1);
    assert_eq!(count(&db).await, 0);
}

#[sqlx::test]
async fn a_job_that_keeps_killing_the_process_is_dropped(db: PgPool) {
    let (jobs, recorder) = queue(&db).await;
    Jobs::enqueue(&db, "test", json!("ok")).await.unwrap();
    sqlx::query("UPDATE jobs SET locked_at = now() - interval '6 minutes', attempts = 4")
        .execute(&db)
        .await
        .unwrap();
    jobs.run_due().await.unwrap();
    assert!(recorder.seen().is_empty());
    assert_eq!(count(&db).await, 0);
}

#[sqlx::test]
async fn a_kind_nobody_handles_is_left_alone(db: PgPool) {
    let (jobs, _) = queue(&db).await;
    Jobs::enqueue(&db, "other", json!(1)).await.unwrap();
    assert_eq!(jobs.run_due().await.unwrap(), 0);
    assert_eq!(count(&db).await, 1);
}
