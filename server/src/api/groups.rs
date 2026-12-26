//! Groups and subgroups. Anyone may start one; only its owner changes it, and
//! everything under a group has the same owner.

use std::collections::{HashMap, HashSet};

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Deserializer, Serialize};
use sqlx::{PgConnection, PgPool, types::Uuid};

use crate::{
    api::me::is_valid_name,
    auth::AuthUser,
    error::{ApiJson, ApiPath, AppError},
    perm::{self, Role},
    state::AppState,
};

const MAX_NOTE_CHARS: usize = 2000;

const NOT_FOUND: AppError = AppError(StatusCode::NOT_FOUND, "not_found");

/// A group as one user sees it.
#[derive(Serialize)]
pub struct Group {
    id: Uuid,
    /// Null at the top, and where the user may not see the parent.
    parent_id: Option<Uuid>,
    name: String,
    /// `#rrggbb`, or null for the parent's colour.
    color: Option<String>,
    /// Its own colour, or the nearest ancestor's.
    effective_color: Option<String>,
    note: String,
    role: Role,
}

#[derive(sqlx::FromRow)]
struct Row {
    id: Uuid,
    parent_id: Option<Uuid>,
    name: String,
    color: Option<String>,
    note: String,
    trashed: bool,
    owns: bool,
    membership: Option<String>,
}

/// Every group the user has a role on that is not in the trash, by name.
async fn visible(db: &PgPool, user: Uuid) -> Result<Vec<Group>, sqlx::Error> {
    // `shared` is what the user has a role on; their ancestors are read too,
    // for what is inherited from above.
    let rows: Vec<Row> = sqlx::query_as(
        "WITH RECURSIVE shared AS (
             SELECT id, parent_id FROM groups
             WHERE owner_id = $1
                OR id IN (SELECT group_id FROM memberships WHERE user_id = $1)
             UNION
             SELECT g.id, g.parent_id FROM groups g JOIN shared s ON g.parent_id = s.id
         ), related AS (
             SELECT id, parent_id FROM shared
             UNION
             SELECT g.id, g.parent_id FROM groups g JOIN related r ON g.id = r.parent_id
         )
         SELECT g.id, g.parent_id, g.name, g.color, g.note,
                g.deleted_at IS NOT NULL AS trashed, g.owner_id = $1 AS owns,
                m.role AS membership
         FROM related
         JOIN groups g USING (id)
         LEFT JOIN memberships m ON m.group_id = g.id AND m.user_id = $1
         ORDER BY g.name, g.id",
    )
    .bind(user)
    .fetch_all(db)
    .await?;

    let by_id: HashMap<Uuid, &Row> = rows.iter().map(|row| (row.id, row)).collect();
    let mut groups: Vec<Group> = rows
        .iter()
        .filter_map(|row| {
            let mut role = None;
            let mut effective_color = None;
            let up = |at: &&Row| at.parent_id.and_then(|id| by_id.get(&id).copied());
            // Bounded, so that even a circle in the data could not hang this.
            for at in std::iter::successors(Some(row), up).take(rows.len()) {
                if at.trashed {
                    return None;
                }
                role = role.max(Role::of(at.owns, at.membership.as_deref()));
                effective_color = effective_color.or_else(|| at.color.clone());
            }
            Some(Group {
                id: row.id,
                parent_id: row.parent_id,
                name: row.name.clone(),
                color: row.color.clone(),
                effective_color,
                note: row.note.clone(),
                role: role?,
            })
        })
        .collect();

    let ids: HashSet<Uuid> = groups.iter().map(|group| group.id).collect();
    for group in &mut groups {
        group.parent_id = group.parent_id.filter(|id| ids.contains(id));
    }
    Ok(groups)
}

/// One group, as [`visible`] shows it.
async fn view(db: &PgPool, user: Uuid, id: Uuid) -> Result<Json<Group>, AppError> {
    let groups = visible(db, user).await?;
    let group = groups.into_iter().find(|group| group.id == id);
    group.map(Json).ok_or(NOT_FOUND)
}

/// The trimmed name, if the values that are present are acceptable.
fn check<'a>(
    name: Option<&'a str>,
    color: Option<&str>,
    note: Option<&str>,
) -> Result<Option<&'a str>, AppError> {
    let invalid = |code| Err(AppError(StatusCode::BAD_REQUEST, code));
    let name = name.map(str::trim);
    if name.is_some_and(|name| !is_valid_name(name)) {
        return invalid("invalid_name");
    }
    if color.is_some_and(|color| {
        !color
            .strip_prefix('#')
            .is_some_and(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
    }) {
        return invalid("invalid_color");
    }
    // Postgres takes no NUL.
    if note.is_some_and(|note| note.chars().count() > MAX_NOTE_CHARS || note.contains('\0')) {
        return invalid("invalid_note");
    }
    Ok(name)
}

pub async fn list(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
) -> Result<Json<Vec<Group>>, AppError> {
    Ok(Json(visible(&state.db, user.id).await?))
}

#[derive(Deserialize)]
pub struct NewGroup {
    name: String,
    parent_id: Option<Uuid>,
    color: Option<String>,
    #[serde(default)]
    note: String,
}

pub async fn create(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiJson(body): ApiJson<NewGroup>,
) -> Result<(StatusCode, Json<Group>), AppError> {
    // Owning the parent means being its owner, so the subgroup gets the same.
    if let Some(parent) = body.parent_id {
        perm::require(&state.db, user.id, parent, Role::Owner).await?;
    }
    let color = body.color.map(|color| color.to_ascii_lowercase());
    let name = check(Some(&body.name), color.as_deref(), Some(&body.note))?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO groups (owner_id, parent_id, name, color, note)
         VALUES ($1, $2, $3, $4, $5) RETURNING id",
    )
    .bind(user.id)
    .bind(body.parent_id)
    .bind(name)
    .bind(color)
    .bind(body.note)
    .fetch_one(&state.db)
    .await?;
    Ok((StatusCode::CREATED, view(&state.db, user.id, id).await?))
}

/// Only what is present changes. For `parent_id` and `color`, null is a value.
#[derive(Deserialize)]
pub struct Changes {
    name: Option<String>,
    note: Option<String>,
    #[serde(default, deserialize_with = "present")]
    color: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    parent_id: Option<Option<Uuid>>,
}

/// Tells a null apart from an absent field.
fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::deserialize(deserializer).map(Some)
}

/// Refuses to put `group` under itself or its own branch. Holds the owner's row
/// until the transaction ends, so that their moves happen one at a time: two
/// could otherwise each pass the check and together close a circle.
async fn check_move(
    tx: &mut PgConnection,
    owner: Uuid,
    group: Uuid,
    parent: Uuid,
) -> Result<(), AppError> {
    sqlx::query("SELECT 1 FROM users WHERE id = $1 FOR NO KEY UPDATE")
        .bind(owner)
        .execute(&mut *tx)
        .await?;
    perm::require(&mut *tx, owner, parent, Role::Owner).await?;
    let cycle: bool = sqlx::query_scalar(
        "WITH RECURSIVE chain AS (
             SELECT id, parent_id FROM groups WHERE id = $1
             UNION
             SELECT g.id, g.parent_id FROM groups g JOIN chain c ON g.id = c.parent_id
         )
         SELECT EXISTS (SELECT 1 FROM chain WHERE id = $2)",
    )
    .bind(parent)
    .bind(group)
    .fetch_one(&mut *tx)
    .await?;
    if cycle {
        return Err(AppError(StatusCode::CONFLICT, "group_cycle"));
    }
    Ok(())
}

pub async fn patch(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(changes): ApiJson<Changes>,
) -> Result<Json<Group>, AppError> {
    perm::require(&state.db, user.id, id, Role::Owner).await?;
    let color = changes
        .color
        .map(|color| color.map(|color| color.to_ascii_lowercase()));
    let name = check(
        changes.name.as_deref(),
        color.as_ref().and_then(Option::as_deref),
        changes.note.as_deref(),
    )?;

    let mut tx = state.db.begin().await?;
    if let Some(Some(parent)) = changes.parent_id {
        check_move(&mut tx, user.id, id, parent).await?;
    }
    sqlx::query(
        "UPDATE groups SET name = coalesce($2, name), note = coalesce($3, note),
                color = CASE WHEN $4 THEN $5 ELSE color END,
                parent_id = CASE WHEN $6 THEN $7 ELSE parent_id END
         WHERE id = $1",
    )
    .bind(id)
    .bind(name)
    .bind(changes.note)
    .bind(color.is_some())
    .bind(color.flatten())
    .bind(changes.parent_id.is_some())
    .bind(changes.parent_id.flatten())
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    view(&state.db, user.id, id).await
}

/// Marks this group alone; its branch is hidden by hanging from it.
pub async fn delete(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<StatusCode, AppError> {
    perm::require(&state.db, user.id, id, Role::Owner).await?;
    // Keeping the first date: it is what the 30 days count from.
    sqlx::query("UPDATE groups SET deleted_at = now() WHERE id = $1 AND deleted_at IS NULL")
        .bind(id)
        .execute(&state.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The one thing that can be done with a trashed group, by its owner only.
pub async fn restore(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<Group>, AppError> {
    let parent: Option<Option<Uuid>> =
        sqlx::query_scalar("SELECT parent_id FROM groups WHERE id = $1 AND owner_id = $2")
            .bind(id)
            .bind(user.id)
            .fetch_optional(&state.db)
            .await?;
    let Some(parent) = parent else {
        // Not theirs: refused if they can see it, else it is not there.
        perm::require(&state.db, user.id, id, Role::Owner).await?;
        return Err(NOT_FOUND);
    };
    // An owner has no role on a parent only when it is trashed or hidden.
    if let Some(parent) = parent
        && perm::role_on(&state.db, user.id, parent).await?.is_none()
    {
        return Err(AppError(StatusCode::CONFLICT, "parent_deleted"));
    }
    sqlx::query("UPDATE groups SET deleted_at = NULL WHERE id = $1")
        .bind(id)
        .execute(&state.db)
        .await?;
    view(&state.db, user.id, id).await
}
