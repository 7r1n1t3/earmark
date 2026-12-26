//! Share links, and the people who joined through them. A link or a membership
//! on a group covers everything under it. Only the owner sees or changes either.

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use sqlx::types::Uuid;
use time::{OffsetDateTime, format_description::well_known::Rfc3339};
use ts_rs::TS;

use crate::{
    auth::AuthUser,
    error::{ApiJson, ApiPath, AppError},
    new_token,
    perm::{self, Role},
    state::AppState,
    token_hash,
};

const NOT_FOUND: AppError = AppError(StatusCode::NOT_FOUND, "not_found");
const SHARE_INVALID: AppError = AppError(StatusCode::BAD_REQUEST, "share_invalid");

#[derive(Deserialize)]
pub struct NewShare {
    role: String,
    /// RFC 3339; the link does not expire if left out.
    expires_at: Option<String>,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct Created {
    /// The only time the token is to be had; its hash alone is kept.
    url: String,
}

/// The time in seconds since the Unix epoch, if it is one still to come.
fn expiry(value: &str) -> Result<f64, AppError> {
    OffsetDateTime::parse(value, &Rfc3339)
        .ok()
        .filter(|time| *time > OffsetDateTime::now_utc())
        .map(|time| time.unix_timestamp() as f64)
        .ok_or(AppError(StatusCode::BAD_REQUEST, "invalid_expiry"))
}

pub async fn create(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(group): ApiPath<Uuid>,
    ApiJson(body): ApiJson<NewShare>,
) -> Result<(StatusCode, Json<Created>), AppError> {
    perm::require(&state.db, user.id, group, Role::Owner).await?;
    if !["reader", "editor"].contains(&body.role.as_str()) {
        return Err(AppError(StatusCode::BAD_REQUEST, "invalid_role"));
    }
    let expires_at = body.expires_at.as_deref().map(expiry).transpose()?;
    let token = new_token();
    sqlx::query(
        "INSERT INTO share_links (group_id, role, hash, expires_at)
         VALUES ($1, $2, $3, to_timestamp($4))",
    )
    .bind(group)
    .bind(body.role)
    .bind(token_hash(&token))
    .bind(expires_at)
    .execute(&state.db)
    .await?;
    let url = format!("{}/share/{token}", state.public_url);
    Ok((StatusCode::CREATED, Json(Created { url })))
}

#[derive(Serialize, sqlx::FromRow, TS)]
#[ts(export)]
pub struct Share {
    id: Uuid,
    #[ts(as = "Role")]
    role: String,
    expires_at: Option<String>,
}

/// The links made on this group that still work.
pub async fn list(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(group): ApiPath<Uuid>,
) -> Result<Json<Vec<Share>>, AppError> {
    perm::require(&state.db, user.id, group, Role::Owner).await?;
    let shares = sqlx::query_as(
        r#"SELECT id, role,
                  to_char(expires_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')
                      AS expires_at
           FROM share_links
           WHERE group_id = $1 AND revoked_at IS NULL
             AND (expires_at IS NULL OR expires_at > now())
           ORDER BY share_links.expires_at NULLS LAST, role, id"#,
    )
    .bind(group)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(shares))
}

/// Stops new joins; those who joined stay members.
pub async fn revoke(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<StatusCode, AppError> {
    let group: Uuid = sqlx::query_scalar("SELECT group_id FROM share_links WHERE id = $1")
        .bind(id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(NOT_FOUND)?;
    perm::require(&state.db, user.id, group, Role::Owner).await?;
    sqlx::query("UPDATE share_links SET revoked_at = now() WHERE id = $1 AND revoked_at IS NULL")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct Joined {
    group_id: Uuid,
}

/// Makes the signed-in user a member, or raises the role they have there. The
/// owner stays what they are.
pub async fn accept(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(token): ApiPath<String>,
) -> Result<Json<Joined>, AppError> {
    let (group, owner, role): (Uuid, Uuid, String) = sqlx::query_as(
        "SELECT g.id, g.owner_id, s.role
         FROM share_links s JOIN groups g ON g.id = s.group_id
         WHERE s.hash = $1 AND s.revoked_at IS NULL
           AND (s.expires_at IS NULL OR s.expires_at > now())",
    )
    .bind(token_hash(&token))
    .fetch_optional(&state.db)
    .await?
    .ok_or(SHARE_INVALID)?;
    // The owner has no role only on a group that is trashed or under one.
    if perm::role_on(&state.db, owner, group).await?.is_none() {
        return Err(SHARE_INVALID);
    }
    if user.id != owner {
        sqlx::query(
            "INSERT INTO memberships (group_id, user_id, role) VALUES ($1, $2, $3)
             ON CONFLICT (group_id, user_id) DO UPDATE SET role = excluded.role
             WHERE excluded.role = 'editor'",
        )
        .bind(group)
        .bind(user.id)
        .bind(role)
        .execute(&state.db)
        .await?;
    }
    Ok(Json(Joined { group_id: group }))
}

/// A membership that gives access to the group asked about.
#[derive(Serialize, TS)]
#[ts(export)]
pub struct Via {
    /// That group, or an ancestor of it.
    group_id: Uuid,
    name: String,
    role: Role,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct Member {
    user_id: Uuid,
    name: String,
    /// The highest of `via`.
    role: Role,
    /// Nearest group first.
    via: Vec<Via>,
}

/// Everyone but the owner who has access to the group, by name.
pub async fn members(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(group): ApiPath<Uuid>,
) -> Result<Json<Vec<Member>>, AppError> {
    perm::require(&state.db, user.id, group, Role::Owner).await?;
    let rows: Vec<(Uuid, String, Uuid, String, String)> = sqlx::query_as(
        "WITH RECURSIVE chain AS (
             SELECT id, parent_id, name, 0 AS depth FROM groups WHERE id = $1
             UNION ALL
             SELECT g.id, g.parent_id, g.name, c.depth + 1
             FROM groups g JOIN chain c ON g.id = c.parent_id
         ) CYCLE id SET looped USING path
         SELECT u.id, u.name, c.id, c.name, m.role
         FROM chain c
         JOIN memberships m ON m.group_id = c.id
         JOIN users u ON u.id = m.user_id
         WHERE NOT c.looped
         ORDER BY u.name, u.id, c.depth",
    )
    .bind(group)
    .fetch_all(&state.db)
    .await?;

    let mut members: Vec<Member> = Vec::new();
    for (user_id, name, group_id, group_name, membership) in rows {
        let Some(role) = Role::of(false, Some(&membership)) else {
            continue;
        };
        let via = Via {
            group_id,
            name: group_name,
            role,
        };
        match members.last_mut() {
            Some(member) if member.user_id == user_id => {
                member.role = member.role.max(role);
                member.via.push(via);
            }
            _ => members.push(Member {
                user_id,
                name,
                role,
                via: vec![via],
            }),
        }
    }
    Ok(Json(members))
}

/// Takes away the membership on this group only. One on an ancestor or on a
/// subgroup stays.
pub async fn remove_member(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath((group, member)): ApiPath<(Uuid, Uuid)>,
) -> Result<StatusCode, AppError> {
    perm::require(&state.db, user.id, group, Role::Owner).await?;
    let removed = sqlx::query("DELETE FROM memberships WHERE group_id = $1 AND user_id = $2")
        .bind(group)
        .bind(member)
        .execute(&state.db)
        .await?;
    if removed.rows_affected() == 0 {
        return Err(NOT_FOUND);
    }
    Ok(StatusCode::NO_CONTENT)
}
