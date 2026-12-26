//! Who may do what with a group. A role on a group covers everything under it,
//! and a trashed group takes its branch with it.

use axum::http::StatusCode;
use serde::Serialize;
use sqlx::{PgExecutor, types::Uuid};
use ts_rs::TS;

use crate::error::AppError;

/// What someone may do with a group; a higher role may do all a lower one may.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum Role {
    Reader,
    Editor,
    Owner,
}

impl Role {
    /// The role of a user who owns a group or not, and has this membership.
    pub(crate) fn of(owns: bool, membership: Option<&str>) -> Option<Role> {
        let shared = match membership {
            Some("editor") => Some(Role::Editor),
            Some("reader") => Some(Role::Reader),
            _ => None,
        };
        if owns { Some(Role::Owner) } else { shared }
    }
}

/// The user's highest role on the group or any ancestor of it. `None` if they
/// have none, or the group or an ancestor is in the trash, or does not exist.
pub async fn role_on(
    db: impl PgExecutor<'_>,
    user_id: Uuid,
    group_id: Uuid,
) -> Result<Option<Role>, sqlx::Error> {
    // UNION, not UNION ALL: it would end even on a cycle.
    let chain: Vec<(bool, Option<String>, bool)> = sqlx::query_as(
        "WITH RECURSIVE chain AS (
             SELECT id, parent_id, owner_id, deleted_at FROM groups WHERE id = $2
             UNION
             SELECT g.id, g.parent_id, g.owner_id, g.deleted_at
             FROM groups g JOIN chain c ON g.id = c.parent_id
         )
         SELECT c.owner_id = $1, m.role, c.deleted_at IS NOT NULL
         FROM chain c
         LEFT JOIN memberships m ON m.group_id = c.id AND m.user_id = $1",
    )
    .bind(user_id)
    .bind(group_id)
    .fetch_all(db)
    .await?;
    if chain.iter().any(|(_, _, trashed)| *trashed) {
        return Ok(None);
    }
    Ok(chain
        .iter()
        .filter_map(|(owns, membership, _)| Role::of(*owns, membership.as_deref()))
        .max())
}

/// The user's role on the group, if it is at least `min`. Without any role the
/// group does not exist for them (404 `not_found`); with too low a one the
/// answer is 403 `forbidden`.
pub async fn require(
    db: impl PgExecutor<'_>,
    user: Uuid,
    group: Uuid,
    min: Role,
) -> Result<Role, AppError> {
    match role_on(db, user, group).await? {
        None => Err(AppError(StatusCode::NOT_FOUND, "not_found")),
        Some(role) if role < min => Err(AppError(StatusCode::FORBIDDEN, "forbidden")),
        Some(role) => Ok(role),
    }
}
