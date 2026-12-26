//! Emptying the trash. Rows are deleted in the same transaction that queues the
//! deletion of their files, so no row ever points at a missing file.

use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use sqlx::{PgPool, types::Uuid};

use crate::{jobs::Handler, storage::Storage};

/// The job that removes one stored file: `{"path": ...}`.
pub const JOB: &str = "delete_file";

pub struct DeleteFile(pub Arc<Storage>);

#[async_trait]
impl Handler for DeleteFile {
    async fn run(&self, payload: Value) -> Result<(), String> {
        let path = payload["path"].as_str().ok_or("no path")?;
        let deleted = self.0.delete(path).await;
        // Named, so that a file left behind for good can be found in the log.
        deleted.map_err(|e| format!("{path}: {e}"))
    }
}

/// Removes what has been in the trash for more than 30 days.
pub async fn expired(db: &PgPool) -> Result<(), sqlx::Error> {
    purge(db, None).await
}

/// Removes everything in the trash of the groups this user owns.
pub async fn empty_trash(db: &PgPool, owner: Uuid) -> Result<(), sqlx::Error> {
    purge(db, Some(owner)).await
}

async fn purge(db: &PgPool, owner: Option<Uuid>) -> Result<(), sqlx::Error> {
    let mut tx = db.begin().await?;
    let roots: Vec<Uuid> = sqlx::query_scalar(
        "SELECT id FROM groups
         WHERE deleted_at IS NOT NULL
           AND CASE WHEN $1::uuid IS NULL THEN deleted_at < now() - interval '30 days'
                    ELSE owner_id = $1 END
         FOR UPDATE",
    )
    .bind(owner)
    .fetch_all(&mut *tx)
    .await?;

    // A group goes with its whole branch. A locked group can take no new item or
    // subgroup, so the branch is read until it is what has been locked.
    let mut branch = Vec::new();
    loop {
        let found: Vec<Uuid> = sqlx::query_scalar(
            "WITH RECURSIVE branch AS (
                 SELECT id FROM groups WHERE id = ANY($1)
                 UNION
                 SELECT g.id FROM groups g JOIN branch b ON g.parent_id = b.id
             )
             SELECT id FROM branch ORDER BY id",
        )
        .bind(&roots)
        .fetch_all(&mut *tx)
        .await?;
        if found == branch {
            break;
        }
        sqlx::query("SELECT 1 FROM groups WHERE id = ANY($1) FOR UPDATE")
            .bind(&found)
            .execute(&mut *tx)
            .await?;
        branch = found;
    }

    // Locked too, so that none is restored or gets a file from here on.
    let items: Vec<Uuid> = sqlx::query_scalar(
        "SELECT i.id FROM items i JOIN groups g ON g.id = i.group_id
         WHERE i.group_id = ANY($2)
            OR i.deleted_at IS NOT NULL
               AND CASE WHEN $1::uuid IS NULL THEN i.deleted_at < now() - interval '30 days'
                        ELSE g.owner_id = $1 END
         FOR UPDATE OF i",
    )
    .bind(owner)
    .bind(&branch)
    .fetch_all(&mut *tx)
    .await?;

    sqlx::query(
        "INSERT INTO jobs (kind, payload)
         SELECT $1, jsonb_build_object('path', path) FROM files WHERE item_id = ANY($2)",
    )
    .bind(JOB)
    .bind(&items)
    .execute(&mut *tx)
    .await?;
    sqlx::query("DELETE FROM items WHERE id = ANY($1)")
        .bind(&items)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM groups WHERE id = ANY($1)")
        .bind(&roots)
        .execute(&mut *tx)
        .await?;
    tx.commit().await
}
