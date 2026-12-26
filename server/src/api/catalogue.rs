//! MusicBrainz: searching it, adding what it knows as an entry, and finding an
//! entry's links again. Everyone's requests share one queue, one request a
//! second, and answers are kept for 30 days. Rate Your Music is only linked to.

use std::time::{Duration, Instant};
use ts_rs::TS;

use axum::{
    Json,
    extract::{Query, State},
    http::{HeaderValue, StatusCode},
};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use sqlx::{PgPool, types::Uuid};
use tokio::sync::{Mutex, Semaphore};
use url::Url;

use crate::{
    api::items::{self, Item, Link, MAX_LINKS, MAX_TEXT_CHARS, MAX_TYPE_CHARS, MAX_URL_BYTES},
    auth::AuthUser,
    error::{ApiJson, ApiPath, AppError},
    perm::{self, Role},
    state::AppState,
    token_hash,
};

pub const MUSICBRAINZ: &str = "https://musicbrainz.org/ws/2";

/// Between the starts of two requests: a second, and some room for the network
/// to bring them closer together.
const INTERVAL: Duration = Duration::from_millis(1100);
/// How long one request may take.
const TIMEOUT: Duration = Duration::from_secs(10);
/// How many requests may be waiting or under way before more are turned away.
const MAX_PENDING: usize = 10;
/// Of a search link's words, so that the address stays within a link's limit.
const MAX_QUERY_CHARS: usize = 150;

const UNAVAILABLE: AppError = AppError(StatusCode::SERVICE_UNAVAILABLE, "catalogue_unavailable");
const BUSY: AppError = AppError(StatusCode::SERVICE_UNAVAILABLE, "catalogue_busy");

/// The way to MusicBrainz. There must be only one, or its limit is not kept.
pub struct Catalogue {
    base_url: String,
    http: reqwest::Client,
    pending: Semaphore,
    /// When the latest request set out.
    latest: Mutex<Option<Instant>>,
}

impl Catalogue {
    /// `contact` goes in the `User-Agent`, as MusicBrainz asks.
    pub fn new(contact: &str, base_url: &str) -> Catalogue {
        let contact: String = contact.chars().filter(|c| !c.is_control()).collect();
        let agent = format!("music-library/{} ( {contact} )", env!("CARGO_PKG_VERSION"));
        let http = reqwest::Client::builder()
            .user_agent(HeaderValue::from_bytes(agent.as_bytes()).expect("no control characters"))
            .timeout(TIMEOUT)
            .build()
            .expect("an HTTP client");
        Catalogue {
            base_url: base_url.trim_end_matches('/').to_owned(),
            http,
            pending: Semaphore::new(MAX_PENDING),
            latest: Mutex::default(),
        }
    }

    /// The answer to `path`, from the cache if it is there and `fresh` is not
    /// asked for. Only an answer that reads as `T` is cached.
    async fn get<T: DeserializeOwned>(
        &self,
        db: &PgPool,
        path: &str,
        fresh: bool,
    ) -> Result<T, AppError> {
        let key = data_encoding::HEXLOWER.encode(&token_hash(path));
        if !fresh {
            let cached: Option<String> = sqlx::query_scalar(
                "SELECT body::text FROM catalogue_cache
                 WHERE key = $1 AND fetched_at > now() - interval '30 days'",
            )
            .bind(&key)
            .fetch_optional(db)
            .await?;
            // One an older version wrote may not read, and is fetched again.
            if let Some(Ok(answer)) = cached.map(|body| serde_json::from_str(&body)) {
                return Ok(answer);
            }
        }
        let body = self.fetch(path).await?;
        let answer = serde_json::from_str(&body).map_err(|_| {
            eprintln!("catalogue: unreadable answer");
            UNAVAILABLE
        })?;
        let stored = sqlx::query(
            "INSERT INTO catalogue_cache (key, body) VALUES ($1, $2::jsonb)
             ON CONFLICT (key) DO UPDATE SET body = excluded.body, fetched_at = now()",
        )
        .bind(&key)
        .bind(&body)
        .execute(db)
        .await;
        if stored.is_err() {
            eprintln!("catalogue: cannot cache an answer");
        }
        Ok(answer)
    }

    /// Asks MusicBrainz, when its turn comes.
    async fn fetch(&self, path: &str) -> Result<String, AppError> {
        let _place = self.pending.try_acquire().map_err(|_| BUSY)?;
        {
            let mut latest = self.latest.lock().await;
            if let Some(at) = *latest {
                tokio::time::sleep_until((at + INTERVAL).into()).await;
            }
            *latest = Some(Instant::now());
        }
        let url = format!("{}/{path}&fmt=json", self.base_url);
        let failed = |error: reqwest::Error| {
            // Without the address, which holds what was searched for.
            eprintln!("catalogue: {}", error.without_url());
            UNAVAILABLE
        };
        let response = self.http.get(url).send().await.map_err(failed)?;
        match response.status() {
            StatusCode::OK => response.text().await.map_err(failed),
            StatusCode::NOT_FOUND => Err(AppError(StatusCode::NOT_FOUND, "not_found")),
            status => {
                eprintln!("catalogue: MusicBrainz answered {status}");
                Err(UNAVAILABLE)
            }
        }
    }
}

/// Forgets the answers that are too old to be used.
pub async fn purge_cache(db: &PgPool) -> Result<(), sqlx::Error> {
    sqlx::query("DELETE FROM catalogue_cache WHERE fetched_at <= now() - interval '30 days'")
        .execute(db)
        .await?;
    Ok(())
}

/// What MusicBrainz calls the two things that can be looked for.
#[derive(Clone, Copy, PartialEq)]
enum Entity {
    ReleaseGroup,
    Recording,
}

impl Entity {
    fn name(self) -> &'static str {
        match self {
            Entity::ReleaseGroup => "release-group",
            Entity::Recording => "recording",
        }
    }

    fn parse(name: &str) -> Option<Entity> {
        [Entity::ReleaseGroup, Entity::Recording]
            .into_iter()
            .find(|entity| entity.name() == name)
    }

    fn cover(self, mbid: Uuid) -> Option<String> {
        (self == Entity::ReleaseGroup)
            .then(|| format!("https://coverartarchive.org/release-group/{mbid}/front-250"))
    }
}

/// A release group or a recording, as a search or a lookup describes it.
#[derive(Deserialize)]
#[serde(rename_all = "kebab-case")]
struct Found {
    id: Uuid,
    title: String,
    #[serde(default)]
    artist_credit: Vec<Credit>,
    first_release_date: Option<String>,
    primary_type: Option<String>,
    secondary_types: Option<Vec<String>>,
    /// Milliseconds.
    length: Option<u64>,
    disambiguation: Option<String>,
    releases: Option<Vec<Release>>,
    relations: Option<Vec<Relation>>,
}

#[derive(Deserialize)]
struct Credit {
    name: String,
    joinphrase: Option<String>,
}

#[derive(Deserialize)]
struct Release {
    title: Option<String>,
    relations: Option<Vec<Relation>>,
}

#[derive(Deserialize)]
struct Relation {
    r#type: String,
    ended: Option<bool>,
    url: Option<Resource>,
}

#[derive(Deserialize)]
struct Resource {
    resource: String,
}

impl Found {
    fn artist(&self) -> String {
        let credits = self.artist_credit.iter();
        credits
            .flat_map(|c| [c.name.as_str(), c.joinphrase.as_deref().unwrap_or("")])
            .collect()
    }

    fn year(&self) -> Option<i32> {
        let date = self.first_release_date.as_deref()?;
        date.get(..4)?.parse().ok().filter(|year| *year >= 0)
    }

    fn kind(&self, entity: Entity) -> String {
        match entity {
            Entity::ReleaseGroup => self.primary_type.clone().unwrap_or("Release".into()),
            Entity::Recording => "Song".into(),
        }
    }

    /// What else tells this result from the others.
    fn extra(&self, entity: Entity) -> String {
        match entity {
            Entity::ReleaseGroup => self.secondary_types.as_deref().unwrap_or(&[]).join(", "),
            Entity::Recording => {
                let release = self.releases.iter().flatten().next();
                let length = self.length.filter(|ms| *ms > 0).map(|ms| {
                    let seconds = (ms + 500) / 1000;
                    format!("{}:{:02}", seconds / 60, seconds % 60)
                });
                [
                    release.and_then(|r| r.title.clone()),
                    length,
                    self.disambiguation.clone(),
                ]
                .into_iter()
                .flatten()
                .filter(|part| !part.is_empty())
                .collect::<Vec<_>>()
                .join(" · ")
            }
        }
    }
}

/// One field of a search: all its words, with Lucene's syntax taken from them.
fn lucene(field: &str, text: &str) -> Option<String> {
    const SPECIAL: &str = r#"+-&|!(){}[]^"~*?:\/"#;
    let words: Vec<String> = text
        .split_whitespace()
        .map(|word| {
            if matches!(word, "AND" | "OR" | "NOT") {
                return word.to_ascii_lowercase();
            }
            let mut escaped = String::new();
            for c in word.chars() {
                if SPECIAL.contains(c) {
                    escaped.push('\\');
                }
                escaped.push(c);
            }
            escaped
        })
        .collect();
    (!words.is_empty()).then(|| format!("{field}:({})", words.join(" AND ")))
}

/// As the browser's `encodeURIComponent`.
fn encode(text: &str) -> String {
    let mut encoded = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            encoded.push(byte.into());
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// A search on each service for something with this title.
fn search_links(kind: &str, artist: &str, title: &str) -> Vec<Link> {
    let words: Vec<&str> = [artist, title]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
    let words: String = words.join(" ").chars().take(MAX_QUERY_CHARS).collect();
    let q = encode(&words);
    let rym = if kind == "Song" { 'z' } else { 'l' };
    [
        ("Spotify", format!("https://open.spotify.com/search/{q}")),
        (
            "Apple Music",
            format!("https://music.apple.com/search?term={q}"),
        ),
        (
            "YouTube Music",
            format!("https://music.youtube.com/search?q={q}"),
        ),
        ("Deezer", format!("https://www.deezer.com/search/{q}")),
        ("Tidal", format!("https://tidal.com/search?q={q}")),
        ("Bandcamp", format!("https://bandcamp.com/search?q={q}")),
        (
            "RYM",
            format!("https://rateyourmusic.com/search?searchtype={rym}&searchterm={q}"),
        ),
    ]
    .into_iter()
    .filter_map(|(label, url)| {
        Some(Link {
            label: label.into(),
            url: Url::parse(&url).ok()?.into(),
            direct: false,
        })
    })
    .collect()
}

/// The first link to each known service among the relations, in the order of
/// [`items::SERVICES`], whatever order they came in.
fn pick_links<'a>(relations: impl IntoIterator<Item = &'a Relation>) -> Vec<Link> {
    const TYPES: &[&str] = &[
        "streaming",
        "free streaming",
        "purchase for download",
        "download for free",
        "other databases",
        "bandcamp",
        "youtube",
        "soundcloud",
    ];
    let mut links: Vec<(usize, Link)> = Vec::new();
    for relation in relations {
        if relation.ended == Some(true) || !TYPES.contains(&relation.r#type.as_str()) {
            continue;
        }
        let Some(url) = &relation.url else { continue };
        let Ok(url) = Url::parse(&url.resource) else {
            continue;
        };
        if !matches!(url.scheme(), "http" | "https") || url.as_str().len() > MAX_URL_BYTES {
            continue;
        }
        let label = items::label_for(&url);
        let Some(rank) = items::SERVICES.iter().position(|(_, name)| *name == label) else {
            continue;
        };
        if links.iter().all(|(_, link)| link.label != label) {
            let link = Link {
                label,
                url: url.into(),
                direct: true,
            };
            links.push((rank, link));
        }
    }
    links.sort_by_key(|(rank, _)| *rank);
    links.into_iter().map(|(_, link)| link).collect()
}

/// An item's links: the user's own, then the catalogue's direct ones for other
/// services, then searches on the services still without a direct one. Returns
/// them with the addresses of those that are the catalogue's.
fn compose(own: Vec<Link>, found: Vec<Link>, searches: Vec<Link>) -> (Vec<Link>, Vec<String>) {
    let mut links = own;
    let mut catalogue = Vec::new();
    for link in found.into_iter().chain(searches) {
        let covered = links
            .iter()
            .any(|l| l.url == link.url || (l.direct && l.label == link.label));
        if !covered && links.len() < MAX_LINKS {
            catalogue.push(link.url.clone());
            links.push(link);
        }
    }
    (links, catalogue)
}

/// Looks the thing up, with the links of a release group's releases too.
async fn look_up(
    state: &AppState,
    entity: Entity,
    mbid: Uuid,
    fresh: bool,
) -> Result<(Found, Vec<Link>), AppError> {
    let catalogue = &state.catalogue;
    let path = format!("{}/{mbid}?inc=url-rels+artist-credits", entity.name());
    let found: Found = catalogue.get(&state.db, &path, fresh).await?;
    let mut releases = Vec::new();
    if entity == Entity::ReleaseGroup {
        #[derive(Deserialize)]
        struct Releases {
            releases: Vec<Release>,
        }
        let path = format!("release?release-group={mbid}&inc=url-rels&limit=100");
        let answer: Releases = catalogue.get(&state.db, &path, fresh).await?;
        releases = answer.releases;
    }
    let of_releases = releases.iter().flat_map(|r| r.relations.iter().flatten());
    let links = pick_links(found.relations.iter().flatten().chain(of_releases));
    Ok((found, links))
}

#[derive(Deserialize)]
pub struct Search {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    artist: String,
}

/// One row of the search results.
#[derive(Serialize, TS)]
#[ts(export)]
pub struct Match {
    mbid: Uuid,
    entity: &'static str,
    title: String,
    artist: String,
    year: Option<i32>,
    r#type: String,
    extra: String,
    cover_url: Option<String>,
}

pub async fn search(
    State(state): State<AppState>,
    AuthUser(_): AuthUser,
    Query(search): Query<Search>,
) -> Result<Json<Vec<Match>>, AppError> {
    let invalid = |code| AppError(StatusCode::BAD_REQUEST, code);
    let (entity, field) = match search.kind.as_str() {
        "release" => (Entity::ReleaseGroup, "releasegroup"),
        "recording" => (Entity::Recording, "recording"),
        _ => return Err(invalid("invalid_kind")),
    };
    if search.title.chars().count() > MAX_TEXT_CHARS {
        return Err(invalid("invalid_title"));
    }
    if search.artist.chars().count() > MAX_TEXT_CHARS {
        return Err(invalid("invalid_artist"));
    }
    let title = lucene(field, &search.title).ok_or(invalid("invalid_title"))?;
    let query = match lucene("artist", &search.artist) {
        Some(artist) => format!("{title} AND {artist}"),
        None => title,
    };

    #[derive(Deserialize)]
    #[serde(rename_all = "kebab-case")]
    struct Results {
        release_groups: Option<Vec<Found>>,
        recordings: Option<Vec<Found>>,
    }
    let path = format!("{}?limit=20&query={}", entity.name(), encode(&query));
    let results: Results = state.catalogue.get(&state.db, &path, false).await?;
    let found = match entity {
        Entity::ReleaseGroup => results.release_groups,
        Entity::Recording => results.recordings,
    };
    let matches = found.unwrap_or_default().into_iter().map(|found| Match {
        mbid: found.id,
        entity: entity.name(),
        artist: found.artist(),
        year: found.year(),
        r#type: found.kind(entity),
        extra: found.extra(entity),
        cover_url: entity.cover(found.id),
        title: found.title,
    });
    Ok(Json(matches.collect()))
}

#[derive(Deserialize)]
pub struct FromCatalogue {
    entity: String,
    mbid: Uuid,
}

/// MusicBrainz's text, as an item may hold it.
fn clean(text: &str, max: usize) -> String {
    let text: String = text.chars().filter(|c| !c.is_control()).collect();
    text.trim().chars().take(max).collect()
}

pub async fn add(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(group): ApiPath<Uuid>,
    ApiJson(body): ApiJson<FromCatalogue>,
) -> Result<(StatusCode, Json<Item>), AppError> {
    perm::require(&state.db, user.id, group, Role::Editor).await?;
    let entity =
        Entity::parse(&body.entity).ok_or(AppError(StatusCode::BAD_REQUEST, "invalid_entity"))?;
    let (found, direct) = look_up(&state, entity, body.mbid, false).await?;
    let kind = clean(&found.kind(entity), MAX_TYPE_CHARS);
    let title = clean(&found.title, MAX_TEXT_CHARS);
    let artist = clean(&found.artist(), MAX_TEXT_CHARS);
    if title.is_empty() || kind.is_empty() {
        return Err(UNAVAILABLE);
    }
    let searches = search_links(&kind, &artist, &title);
    let (links, from_catalogue) = compose(Vec::new(), direct, searches);

    let mut tx = state.db.begin().await?;
    // Again: the wait for MusicBrainz may have been long.
    perm::require(&mut *tx, user.id, group, Role::Editor).await?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO items
             (group_id, added_by, kind, type, title, artist, year, mbid, entity, cover_url)
         VALUES ($1, $2, 'entry', $3, $4, $5, $6, $7, $8, $9) RETURNING id",
    )
    .bind(group)
    .bind(user.id)
    .bind(kind)
    .bind(title)
    .bind(artist)
    .bind(found.year())
    .bind(body.mbid)
    .bind(entity.name())
    .bind(entity.cover(body.mbid))
    .fetch_one(&mut *tx)
    .await?;
    save_links(&mut tx, id, &links, &from_catalogue).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, items::view(&state.db, id).await?))
}

async fn save_links(
    tx: &mut sqlx::PgConnection,
    item: Uuid,
    links: &[Link],
    from_catalogue: &[String],
) -> Result<(), sqlx::Error> {
    items::set_links(tx, item, links).await?;
    sqlx::query("UPDATE item_links SET from_catalogue = true WHERE item_id = $1 AND url = ANY($2)")
        .bind(item)
        .bind(from_catalogue)
        .execute(tx)
        .await?;
    Ok(())
}

/// Locks the item for an editor, and returns what it is in the catalogue.
async fn locked_entry(
    tx: &mut sqlx::PgConnection,
    user: Uuid,
    id: Uuid,
) -> Result<(Entity, Uuid), AppError> {
    let (_, role) = items::lock_live(tx, user, id).await?;
    if role < Role::Editor {
        return Err(AppError(StatusCode::FORBIDDEN, "forbidden"));
    }
    let (mbid, entity): (Option<Uuid>, Option<String>) =
        sqlx::query_as("SELECT mbid, entity FROM items WHERE id = $1")
            .bind(id)
            .fetch_one(tx)
            .await?;
    match (entity.as_deref().and_then(Entity::parse), mbid) {
        (Some(entity), Some(mbid)) => Ok((entity, mbid)),
        _ => Err(AppError(StatusCode::BAD_REQUEST, "not_in_catalogue")),
    }
}

/// Asks MusicBrainz again, past the cache, and replaces the links it gave
/// before. Those the user added stay.
pub async fn refresh_links(
    State(state): State<AppState>,
    AuthUser(user): AuthUser,
    ApiPath(id): ApiPath<Uuid>,
) -> Result<Json<Item>, AppError> {
    // Checked before anything is asked of MusicBrainz, and the lock let go.
    let mut tx = state.db.begin().await?;
    let (entity, mbid) = locked_entry(&mut tx, user.id, id).await?;
    tx.rollback().await?;
    let (_, direct) = look_up(&state, entity, mbid, true).await?;

    let mut tx = state.db.begin().await?;
    locked_entry(&mut tx, user.id, id).await?;
    let (kind, artist, title): (String, String, String) =
        sqlx::query_as("SELECT type, artist, title FROM items WHERE id = $1")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    let own: Vec<(String, String, bool)> = sqlx::query_as(
        "SELECT label, url, direct FROM item_links
         WHERE item_id = $1 AND NOT from_catalogue ORDER BY position",
    )
    .bind(id)
    .fetch_all(&mut *tx)
    .await?;
    let own = own
        .into_iter()
        .map(|(label, url, direct)| Link { label, url, direct })
        .collect();
    let (links, from_catalogue) = compose(own, direct, search_links(&kind, &artist, &title));
    save_links(&mut tx, id, &links, &from_catalogue).await?;
    tx.commit().await?;
    items::view(&state.db, id).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lucene_takes_the_syntax_out_of_words() {
        assert_eq!(lucene("artist", "  "), None);
        assert_eq!(
            lucene("artist", r#"a+b-c&d|e!f{g}h[i]j^k"l~m*n?o:p\q NOT Or"#).unwrap(),
            r#"artist:(a\+b\-c\&d\|e\!f\{g\}h\[i\]j\^k\"l\~m\*n\?o\:p\\q AND not AND Or)"#
        );
    }

    #[test]
    fn a_search_link_stays_within_a_link_s_limit() {
        let links = search_links("Album", &"é".repeat(500), &"𝄞".repeat(500));
        assert_eq!(links.len(), 7);
        assert!(links.iter().all(|link| link.url.len() <= MAX_URL_BYTES));
    }
}
