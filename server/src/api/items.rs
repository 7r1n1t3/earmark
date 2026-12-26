//! The things in a group, and the trash. File items are made by
//! [`crate::api::uploads`]; here only entries are.

use std::collections::HashMap;
use ts_rs::TS;

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, PgPool, types::Uuid};
use url::Url;

use crate::{
    api::{comments::Comment, present},
    auth::AuthUser,
    error::{ApiJson, ApiPath, AppError},
    jobs::purge,
    perm::{self, Role},
    state::AppState,
};

pub(crate) const MAX_TEXT_CHARS: usize = 500;
pub(crate) const MAX_TYPE_CHARS: usize = 40;
pub(crate) const MAX_LINKS: usize = 50;
const MAX_LABEL_CHARS: usize = 100;
pub(crate) const MAX_URL_BYTES: usize = 2000;

const NOT_FOUND: AppError = AppError(StatusCode::NOT_FOUND, "not_found");
const FORBIDDEN: AppError = AppError(StatusCode::FORBIDDEN, "forbidden");

/// The audio of a file item, from its original.
#[derive(Serialize, sqlx::FromRow, TS)]
#[ts(export)]
pub struct ItemFile {
    #[ts(type = "\"preparing\" | \"ready\" | \"failed\"")]
    status: String,
    /// Seconds. Like the waveform, known once the file is ready.
    duration: Option<f64>,
    /// 0 to 1.
    peaks: Option<Vec<f32>>,
}

/// An item with its links and everyone's comments.
#[derive(Serialize, sqlx::FromRow, TS)]
#[ts(export)]
pub struct Item {
    id: Uuid,
    group_id: Uuid,
    added_by: Uuid,
    /// `file` or `entry`.
    #[ts(type = "\"file\" | \"entry\"")]
    kind: String,
    r#type: String,
    title: String,
    artist: String,
    year: Option<i32>,
    mbid: Option<Uuid>,
    entity: Option<String>,
    cover_url: Option<String>,
    created_at: String,
    /// Present only for an item in the trash.
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    deleted_at: Option<String>,
    #[sqlx(skip)]
    links: Vec<Link>,
    #[sqlx(skip)]
    comments: Vec<Comment>,
    /// Null for an entry.
    #[sqlx(skip)]
    file: Option<ItemFile>,
}

#[derive(Clone, Serialize, sqlx::FromRow, TS)]
#[ts(export)]
pub struct Link {
    pub label: String,
    pub url: String,
    /// A link to the release itself, rather than a search.
    pub direct: bool,
}

/// The items of those ids, oldest first.
pub(crate) async fn load(db: &PgPool, ids: &[Uuid]) -> Result<Vec<Item>, sqlx::Error> {
    let mut items: Vec<Item> = sqlx::query_as(
        r#"SELECT id, group_id, added_by, kind, type, title, artist, year, mbid, entity,
                  cover_url,
                  to_char(created_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')
                      AS created_at,
                  to_char(deleted_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')
                      AS deleted_at
           FROM items WHERE id = ANY($1)
           ORDER BY items.created_at, id"#,
    )
    .bind(ids)
    .fetch_all(db)
    .await?;

    #[derive(sqlx::FromRow)]
    struct Of<T: for<'r> sqlx::FromRow<'r, sqlx::postgres::PgRow>> {
        item_id: Uuid,
        #[sqlx(flatten)]
        value: T,
    }
    let links: Vec<Of<Link>> = sqlx::query_as(
        "SELECT item_id, label, url, direct FROM item_links
         WHERE item_id = ANY($1) ORDER BY position",
    )
    .bind(ids)
    .fetch_all(db)
    .await?;
    let comments: Vec<Of<Comment>> = sqlx::query_as(
        r#"SELECT c.item_id, c.user_id, u.name, c.body,
                  to_char(c.updated_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')
                      AS updated_at
           FROM comments c JOIN users u ON u.id = c.user_id
           WHERE c.item_id = ANY($1) ORDER BY u.name, u.id"#,
    )
    .bind(ids)
    .fetch_all(db)
    .await?;

    let files: Vec<Of<ItemFile>> = sqlx::query_as(
        "SELECT item_id, status, duration, peaks FROM files
         WHERE item_id = ANY($1) AND variant = 'original'",
    )
    .bind(ids)
    .fetch_all(db)
    .await?;

    let at: HashMap<Uuid, usize> = items
        .iter()
        .enumerate()
        .map(|(index, item)| (item.id, index))
        .collect();
    for link in links {
        if let Some(&index) = at.get(&link.item_id) {
            items[index].links.push(link.value);
        }
    }
    for comment in comments {
        if let Some(&index) = at.get(&comment.item_id) {
            items[index].comments.push(comment.value);
        }
    }
    for file in files {
        if let Some(&index) = at.get(&file.item_id) {
            items[index].file = Some(file.value);
        }
    }
    Ok(items)
}

/// One item, as [`load`] shows it.
pub(crate) async fn view(db: &PgPool, id: Uuid) -> Result<Json<Item>, AppError> {
    load(db, &[id]).await?.pop().map(Json).ok_or(NOT_FOUND)
}

/// What permission to change an item depends on.
#[derive(sqlx::FromRow)]
pub(crate) struct Target {
    group_id: Uuid,
    added_by: Uuid,
    trashed: bool,
}

impl Target {
    /// Owners may remove, restore and move any item, editors their own.
    fn allow_own(&self, role: Role, user: Uuid) -> Result<(), AppError> {
        match role {
            Role::Owner => Ok(()),
            Role::Editor if self.added_by == user => Ok(()),
            _ => Err(FORBIDDEN),
        }
    }
}

/// Holds the item's row until the transaction ends, so that what was checked
/// still holds when it is changed.
async fn lock(tx: &mut PgConnection, id: Uuid) -> Result<Target, AppError> {
    let target = sqlx::query_as(
        "SELECT group_id, added_by, deleted_at IS NOT NULL AS trashed
         FROM items WHERE id = $1 FOR NO KEY UPDATE",
    )
    .bind(id)
    .fetch_optional(tx)
    .await?;
    target.ok_or(NOT_FOUND)
}

/// Locks an item that is not in the trash and that the user has a role on.
pub(crate) async fn lock_live(
    tx: &mut PgConnection,
    user: Uuid,
    id: Uuid,
) -> Result<(Target, Role), AppError> {
    let target = lock(tx, id).await?;
    let role = perm::require(tx, user, target.group_id, Role::Reader).await?;
    if target.trashed {
        return Err(NOT_FOUND);
    }
    Ok((target, role))
}

/// The trimmed text, if it has `min` to `max` characters and no control ones.
fn text<'a>(
    value: &'a str,
    min: usize,
    max: usize,
    code: &'static str,
) -> Result<&'a str, AppError> {
    let value = value.trim();
    if (min..=max).contains(&value.chars().count()) && !value.chars().any(char::is_control) {
        Ok(value)
    } else {
        Err(AppError(StatusCode::BAD_REQUEST, code))
    }
}

fn check_year(year: Option<i32>) -> Result<(), AppError> {
    if year.is_some_and(|year| !(0..=9999).contains(&year)) {
        return Err(AppError(StatusCode::BAD_REQUEST, "invalid_year"));
    }
    Ok(())
}

#[derive(Deserialize)]
pub struct NewLink {
    url: String,
    /// Named after the address if left out.
    label: Option<String>,
    /// True if left out: a link someone adds themselves is to the thing itself.
    direct: Option<bool>,
}

/// The services known by name, after the prototype.
pub(crate) const SERVICES: &[(&str, &str)] = &[
    ("spotify.com", "Spotify"),
    ("music.apple.com", "Apple Music"),
    ("itunes.apple.com", "iTunes"),
    ("music.youtube.com", "YouTube Music"),
    ("youtube.com", "YouTube"),
    ("youtu.be", "YouTube"),
    ("deezer.com", "Deezer"),
    ("tidal.com", "Tidal"),
    ("bandcamp.com", "Bandcamp"),
    ("soundcloud.com", "SoundCloud"),
    ("rateyourmusic.com", "RYM"),
    ("music.amazon.", "Amazon Music"),
    ("qobuz.com", "Qobuz"),
];

/// What the address is called, after `labelFor` in the prototype.
pub(crate) fn label_for(url: &Url) -> String {
    let host = url.host_str().unwrap_or_default();
    let is = |domain: &str| {
        if domain.ends_with('.') {
            host.starts_with(domain)
        } else {
            host.strip_suffix(domain)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        }
    };
    match SERVICES.iter().find(|(domain, _)| is(domain)) {
        Some((_, name)) => (*name).to_owned(),
        None => host.strip_prefix("www.").unwrap_or(host).to_owned(),
    }
}

fn check_links(links: Vec<NewLink>) -> Result<Vec<Link>, AppError> {
    let invalid = |code| AppError(StatusCode::BAD_REQUEST, code);
    if links.len() > MAX_LINKS {
        return Err(invalid("invalid_link"));
    }
    links
        .into_iter()
        .map(|link| {
            let url = Url::parse(&link.url).map_err(|_| invalid("bad_url"))?;
            if !matches!(url.scheme(), "http" | "https") || url.as_str().len() > MAX_URL_BYTES {
                return Err(invalid("bad_url"));
            }
            let label = match &link.label {
                Some(label) => text(label, 1, MAX_LABEL_CHARS, "invalid_link")?.to_owned(),
                None => label_for(&url).chars().take(MAX_LABEL_CHARS).collect(),
            };
            Ok(Link {
                label,
                url: url.into(),
                direct: link.direct.unwrap_or(true),
            })
        })
        .collect()
}

/// Replaces the item's links, keeping their order. An address the catalogue
/// had supplied stays marked as its own, so that editing an item and sending
/// all its links back does not make them the user's.
pub(crate) async fn set_links(
    tx: &mut PgConnection,
    item: Uuid,
    links: &[Link],
) -> Result<(), sqlx::Error> {
    let from_catalogue: Vec<Option<String>> = sqlx::query_scalar(
        "DELETE FROM item_links WHERE item_id = $1
         RETURNING CASE WHEN from_catalogue THEN url END",
    )
    .bind(item)
    .fetch_all(&mut *tx)
    .await?;
    for (position, link) in (0i32..).zip(links) {
        sqlx::query(
            "INSERT INTO item_links (item_id, position, label, url, direct, from_catalogue)
             VALUES ($1, $2, $3, $4, $5, $6)",
        )
        .bind(item)
        .bind(position)
        .bind(&link.label)
        .bind(&link.url)
        .bind(link.direct)
        .bind(from_catalogue.iter().flatten().any(|url| *url == link.url))
        .execute(&mut *tx)
        .await?;
    }
    Ok(())
}

pub async fn list(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(group): ApiPath<Uuid>,
) -> Result<Json<Vec<Item>>, AppError> {
    perm::require(&state.db, user.id, group, Role::Reader).await?;
    let ids: Vec<Uuid> =
        sqlx::query_scalar("SELECT id FROM items WHERE group_id = $1 AND deleted_at IS NULL")
            .bind(group)
            .fetch_all(&state.db)
            .await?;
    Ok(Json(load(&state.db, &ids).await?))
}

#[derive(Deserialize)]
pub struct NewItem {
    r#type: String,
    title: String,
    #[serde(default)]
    artist: String,
    year: Option<i32>,
    #[serde(default)]
    links: Vec<NewLink>,
}

pub async fn create(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(group): ApiPath<Uuid>,
    ApiJson(body): ApiJson<NewItem>,
) -> Result<(StatusCode, Json<Item>), AppError> {
    perm::require(&state.db, user.id, group, Role::Editor).await?;
    let kind = text(&body.r#type, 1, MAX_TYPE_CHARS, "invalid_type")?;
    let title = text(&body.title, 1, MAX_TEXT_CHARS, "invalid_title")?;
    let artist = text(&body.artist, 0, MAX_TEXT_CHARS, "invalid_artist")?;
    check_year(body.year)?;
    let links = check_links(body.links)?;

    let mut tx = state.db.begin().await?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO items (group_id, added_by, kind, type, title, artist, year)
         VALUES ($1, $2, 'entry', $3, $4, $5, $6) RETURNING id",
    )
    .bind(group)
    .bind(user.id)
    .bind(kind)
    .bind(title)
    .bind(artist)
    .bind(body.year)
    .fetch_one(&mut *tx)
    .await?;
    set_links(&mut tx, id, &links).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, view(&state.db, id).await?))
}

/// Only what is present changes. For `year`, null is a value. `links` replaces
/// them all, and `group_id` moves the item.
#[derive(Deserialize)]
pub struct Changes {
    r#type: Option<String>,
    title: Option<String>,
    artist: Option<String>,
    #[serde(default, deserialize_with = "present")]
    year: Option<Option<i32>>,
    links: Option<Vec<NewLink>>,
    group_id: Option<Uuid>,
}

pub async fn patch(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
    ApiJson(changes): ApiJson<Changes>,
) -> Result<Json<Item>, AppError> {
    let mut tx = state.db.begin().await?;
    let (target, role) = lock_live(&mut tx, user.id, id).await?;
    if role < Role::Editor {
        return Err(FORBIDDEN);
    }
    let check = |value: &Option<String>, min, max, code| {
        let value = value.as_deref();
        value.map(|value| text(value, min, max, code).map(str::to_owned))
    };
    let kind = check(&changes.r#type, 1, MAX_TYPE_CHARS, "invalid_type").transpose()?;
    let title = check(&changes.title, 1, MAX_TEXT_CHARS, "invalid_title").transpose()?;
    let artist = check(&changes.artist, 0, MAX_TEXT_CHARS, "invalid_artist").transpose()?;
    check_year(changes.year.flatten())?;
    let links = changes.links.map(check_links).transpose()?;
    let to = changes.group_id.filter(|&to| to != target.group_id);
    if let Some(to) = to {
        target.allow_own(role, user.id)?;
        perm::require(&mut *tx, user.id, to, Role::Editor).await?;
    }

    sqlx::query(
        "UPDATE items SET type = coalesce($2, type), title = coalesce($3, title),
                artist = coalesce($4, artist),
                year = CASE WHEN $5 THEN $6 ELSE year END,
                group_id = coalesce($7, group_id)
         WHERE id = $1",
    )
    .bind(id)
    .bind(kind)
    .bind(title)
    .bind(artist)
    .bind(changes.year.is_some())
    .bind(changes.year.flatten())
    .bind(to)
    .execute(&mut *tx)
    .await?;
    if let Some(links) = links {
        set_links(&mut tx, id, &links).await?;
    }
    tx.commit().await?;
    view(&state.db, id).await
}

/// Puts the item in the trash.
pub async fn delete(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<StatusCode, AppError> {
    let mut tx = state.db.begin().await?;
    let (target, role) = lock_live(&mut tx, user.id, id).await?;
    target.allow_own(role, user.id)?;
    sqlx::query("UPDATE items SET deleted_at = now() WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Takes the item out of the trash; whoever may remove it may do this.
pub async fn restore(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<Item>, AppError> {
    let mut tx = state.db.begin().await?;
    let target = lock(&mut tx, id).await?;
    let Some(role) = perm::role_on(&mut *tx, user.id, target.group_id).await? else {
        // Its owner is told why; for everyone else it is not there.
        let owns: bool = sqlx::query_scalar("SELECT owner_id = $2 FROM groups WHERE id = $1")
            .bind(target.group_id)
            .bind(user.id)
            .fetch_one(&mut *tx)
            .await?;
        return Err(if owns {
            AppError(StatusCode::CONFLICT, "parent_deleted")
        } else {
            NOT_FOUND
        });
    };
    target.allow_own(role, user.id)?;
    sqlx::query("UPDATE items SET deleted_at = NULL WHERE id = $1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    view(&state.db, id).await
}

#[derive(Serialize, sqlx::FromRow, TS)]
#[ts(export)]
pub struct TrashedGroup {
    id: Uuid,
    parent_id: Option<Uuid>,
    name: String,
    color: Option<String>,
    deleted_at: String,
}

#[derive(Serialize, TS)]
#[ts(export)]
pub struct Trash {
    groups: Vec<TrashedGroup>,
    items: Vec<Item>,
}

/// What the user may restore. Owners also see the removed items of their trashed
/// groups, which come back with the group first.
pub async fn trash(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
) -> Result<Json<Trash>, AppError> {
    let groups = sqlx::query_as(
        r#"SELECT id, parent_id, name, color,
                  to_char(deleted_at AT TIME ZONE 'UTC', 'YYYY-MM-DD"T"HH24:MI:SS"Z"')
                      AS deleted_at
           FROM groups WHERE owner_id = $1 AND deleted_at IS NOT NULL
           ORDER BY name, id"#,
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;

    let removed: Vec<(Uuid, Uuid, bool)> = sqlx::query_as(
        "SELECT i.id, i.group_id, g.owner_id = $1 FROM items i
         JOIN groups g ON g.id = i.group_id
         WHERE i.deleted_at IS NOT NULL AND (g.owner_id = $1 OR i.added_by = $1)",
    )
    .bind(user.id)
    .fetch_all(&state.db)
    .await?;
    let mut roles = HashMap::new();
    let mut ids = Vec::new();
    for (id, group, owns) in removed {
        if !owns {
            let role = match roles.get(&group) {
                Some(&role) => role,
                None => {
                    let role = perm::role_on(&state.db, user.id, group).await?;
                    roles.insert(group, role);
                    role
                }
            };
            if role < Some(Role::Editor) {
                continue;
            }
        }
        ids.push(id);
    }
    let items = load(&state.db, &ids).await?;
    Ok(Json(Trash { groups, items }))
}

/// Purges the trash of the groups the user owns, and nothing else.
pub async fn empty_trash(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
) -> Result<StatusCode, AppError> {
    purge::empty_trash(&state.db, user.id).await?;
    Ok(StatusCode::NO_CONTENT)
}
