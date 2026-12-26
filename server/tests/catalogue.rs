//! The catalogue, against a fake MusicBrainz on a loopback port. No test
//! contacts the real one.

mod common;

use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use axum::{
    Router,
    extract::{Query, State},
    http::{HeaderMap, StatusCode, Uri, header::USER_AGENT},
};
use common::TestApp;
use futures_util::{StreamExt, stream::FuturesUnordered};
use music_library::api::catalogue::{self, Catalogue};
use reqwest::{Client, Method};
use serde_json::{Value, json};
use sqlx::{PgPool, types::Uuid};

const ALBUM: &str = "11111111-1111-1111-1111-111111111111";
const SONG: &str = "22222222-2222-2222-2222-222222222222";

/// A request as the fake received it.
#[derive(Clone)]
struct Seen {
    path: String,
    query: std::collections::HashMap<String, String>,
    agent: String,
    at: Instant,
}

#[derive(Default)]
struct Fake {
    seen: Mutex<Vec<Seen>>,
    /// Answers instead of the usual, for that path, or every one if empty.
    broken: Mutex<Option<(&'static str, StatusCode)>>,
    /// Replaces the relations of the releases of [`ALBUM`].
    release_rels: Mutex<Option<Value>>,
    /// Never answer.
    silent: Mutex<bool>,
}

impl Fake {
    fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

fn rel(kind: &str, url: &str) -> Value {
    json!({ "type": kind, "ended": false, "url": { "resource": url } })
}

async fn answer(
    State(fake): State<Arc<Fake>>,
    uri: Uri,
    Query(query): Query<std::collections::HashMap<String, String>>,
    headers: HeaderMap,
) -> (StatusCode, String) {
    let path = uri.path().to_owned();
    fake.seen.lock().unwrap().push(Seen {
        path: path.clone(),
        query,
        agent: headers[USER_AGENT].to_str().unwrap().to_owned(),
        at: Instant::now(),
    });
    if *fake.silent.lock().unwrap() {
        std::future::pending::<()>().await;
    }
    if let Some((part, status)) = *fake.broken.lock().unwrap()
        && (part.is_empty() || path == part)
    {
        return (status, json!({ "error": "no" }).to_string());
    }
    let credit = json!([
        { "name": "AC", "joinphrase": " & " },
        { "name": "DC" },
    ]);
    let body = if path == "/release-group" {
        json!({ "release-groups": [{
            "id": ALBUM, "title": "Live", "artist-credit": credit,
            "first-release-date": "1992-10-27", "primary-type": "Album",
            "secondary-types": ["Live", "Compilation"],
        }] })
    } else if path == "/recording" {
        json!({ "recordings": [{
            "id": SONG, "title": "Thunder", "artist-credit": credit,
            "length": 292_400, "disambiguation": "live",
            "releases": [{ "title": "Donington" }],
        }] })
    } else if path == format!("/release-group/{ALBUM}") {
        let ended = json!({ "type": "streaming", "ended": true,
            "url": { "resource": "https://tidal.com/album/1" } });
        json!({
            "id": ALBUM, "title": "Live", "artist-credit": credit,
            "first-release-date": "1992-10-27", "primary-type": "Album",
            "relations": [
                rel("other databases", "https://rateyourmusic.com/release/album/x"),
                rel("other databases", "https://www.discogs.com/master/1"),
                rel("review", "https://soundcloud.com/review"),
                ended,
            ],
        })
    } else if path == "/release" {
        let rels = fake
            .release_rels
            .lock()
            .unwrap()
            .clone()
            .unwrap_or_else(|| {
                json!([
                    rel("free streaming", "https://www.deezer.com/album/2"),
                    rel("streaming", "https://open.spotify.com/album/3"),
                    rel("streaming", "https://open.spotify.com/album/4"),
                    rel("streaming", "javascript:alert(1)"),
                ])
            });
        json!({ "releases": [{ "relations": rels }, {}] })
    } else if path == format!("/recording/{SONG}") {
        json!({
            "id": SONG, "title": "Thunder", "artist-credit": credit,
            "first-release-date": "1990",
            "relations": [rel("free streaming", "https://youtu.be/abc")],
        })
    } else {
        return (StatusCode::NOT_FOUND, "{}".to_owned());
    };
    (StatusCode::OK, body.to_string())
}

async fn spawn(pool: PgPool) -> (TestApp, Arc<Fake>) {
    let fake = Arc::new(Fake::default());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().fallback(answer).with_state(fake.clone());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let catalogue = Catalogue::new("ops@example.com", &base);
    let app = TestApp::spawn_with(pool, |state| state.catalogue = Arc::new(catalogue)).await;
    (app, fake)
}

async fn call(
    app: &TestApp,
    client: &Client,
    method: Method,
    path: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let mut request = client.request(method, app.url(path));
    if let Some(body) = body {
        request = request.json(&body);
    }
    let response = request.send().await.unwrap();
    let status = response.status().as_u16();
    let text = response.text().await.unwrap();
    (status, serde_json::from_str(&text).unwrap_or(Value::Null))
}

async fn search(app: &TestApp, client: &Client, query: &str) -> (u16, Value) {
    let path = format!("/api/catalogue/search?{query}");
    call(app, client, Method::GET, &path, None).await
}

fn id_of(body: &Value) -> Uuid {
    body["id"].as_str().unwrap().parse().unwrap()
}

fn error(code: &str) -> Value {
    json!({ "code": code })
}

async fn group(app: &TestApp, client: &Client) -> Uuid {
    let body = json!({ "name": "Rock" });
    let (status, body) = call(app, client, Method::POST, "/api/groups", Some(body)).await;
    assert_eq!(status, 201, "{body}");
    id_of(&body)
}

async fn add(
    app: &TestApp,
    client: &Client,
    group: Uuid,
    entity: &str,
    mbid: &str,
) -> (u16, Value) {
    let path = format!("/api/groups/{group}/items/from-catalogue");
    let body = json!({ "entity": entity, "mbid": mbid });
    call(app, client, Method::POST, &path, Some(body)).await
}

async fn refresh(app: &TestApp, client: &Client, item: Uuid) -> (u16, Value) {
    let path = format!("/api/items/{item}/refresh-links");
    call(app, client, Method::POST, &path, None).await
}

/// `label url direct` of each link, in order.
fn links(item: &Value) -> Vec<(String, String, bool)> {
    let text = |value: &Value| value.as_str().unwrap().to_owned();
    item["links"]
        .as_array()
        .unwrap()
        .iter()
        .map(|link| {
            let direct = link["direct"].as_bool().unwrap();
            (text(&link["label"]), text(&link["url"]), direct)
        })
        .collect()
}

fn labels(item: &Value, direct: bool) -> Vec<String> {
    let links = links(item).into_iter();
    links.filter(|l| l.2 == direct).map(|l| l.0).collect()
}

#[sqlx::test]
async fn searches_are_escaped_spaced_a_second_apart_and_cached(pool: PgPool) {
    let (app, fake) = spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let bob = app.member("bob@x.com").await;

    let query = "kind=release&title=AC%2FDC%20(live)&artist=";
    let (status, body) = search(&app, &ann, query).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        json!([{
            "mbid": ALBUM, "entity": "release-group", "title": "Live", "artist": "AC & DC",
            "year": 1992, "type": "Album", "extra": "Live, Compilation",
            "cover_url": format!("https://coverartarchive.org/release-group/{ALBUM}/front-250"),
        }])
    );
    let seen = fake.seen();
    assert_eq!(seen[0].path, "/release-group");
    assert_eq!(
        seen[0].query["query"],
        r"releasegroup:(AC\/DC AND \(live\))"
    );
    assert_eq!(seen[0].query["limit"], "20");
    assert_eq!(seen[0].query["fmt"], "json");
    assert!(
        seen[0].agent.contains("ops@example.com"),
        "{}",
        seen[0].agent
    );

    // The limit holds across users.
    let (status, body) = search(&app, &bob, "kind=recording&title=Thunder+AND&artist=AC").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        json!([{
            "mbid": SONG, "entity": "recording", "title": "Thunder", "artist": "AC & DC",
            "year": null, "type": "Song", "extra": "Donington · 4:52 · live",
            "cover_url": null,
        }])
    );
    let seen = fake.seen();
    assert_eq!(
        seen[1].query["query"],
        "recording:(Thunder AND and) AND artist:(AC)"
    );
    assert!(seen[1].at - seen[0].at >= Duration::from_secs(1));

    let again = search(&app, &bob, query).await;
    assert_eq!(again.0, 200);
    assert_eq!(fake.seen().len(), 2);

    // Entries expire after 30 days, and are then deleted.
    let age = "UPDATE catalogue_cache SET fetched_at = now() - interval '31 days'";
    sqlx::query(age).execute(&app.db).await.unwrap();
    assert_eq!(search(&app, &bob, query).await.0, 200);
    assert_eq!(fake.seen().len(), 3);
    catalogue::purge_cache(&app.db).await.unwrap();
    let left: i64 = sqlx::query_scalar("SELECT count(*) FROM catalogue_cache")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(left, 1);
}

#[sqlx::test]
async fn search_refuses_what_it_cannot_ask(pool: PgPool) {
    let (app, fake) = spawn(pool).await;
    let anyone = app.client();
    assert_eq!(search(&app, &anyone, "kind=release&title=x").await.0, 401);
    let ann = app.member("ann@x.com").await;
    for (query, code) in [
        ("kind=artist&title=x", "invalid_kind"),
        ("title=x", "invalid_kind"),
        ("kind=release&title=%20", "invalid_title"),
        ("kind=release", "invalid_title"),
    ] {
        assert_eq!(
            search(&app, &ann, query).await,
            (400, error(code)),
            "{query}"
        );
    }
    assert!(fake.seen().is_empty());
}

#[sqlx::test]
async fn upstream_errors_are_reported_and_not_cached(pool: PgPool) {
    let (app, fake) = spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let group = group(&app, &ann).await;

    *fake.broken.lock().unwrap() = Some(("", StatusCode::SERVICE_UNAVAILABLE));
    let unavailable = (503, error("catalogue_unavailable"));
    assert_eq!(
        search(&app, &ann, "kind=release&title=x").await,
        unavailable
    );
    assert_eq!(
        add(&app, &ann, group, "release-group", ALBUM).await,
        unavailable
    );
    // Half an answer, the release group without its releases, adds nothing.
    *fake.broken.lock().unwrap() = Some(("/release", StatusCode::BAD_GATEWAY));
    assert_eq!(
        add(&app, &ann, group, "release-group", ALBUM).await,
        unavailable
    );
    let items: i64 = sqlx::query_scalar("SELECT count(*) FROM items")
        .fetch_one(&app.db)
        .await
        .unwrap();
    assert_eq!(items, 0);

    *fake.broken.lock().unwrap() = None;
    let (status, body) = search(&app, &ann, "kind=release&title=x").await;
    assert_eq!(status, 200, "{body}");
    let unknown = "33333333-3333-3333-3333-333333333333";
    assert_eq!(
        add(&app, &ann, group, "recording", unknown).await,
        (404, error("not_found"))
    );
}

#[sqlx::test]
async fn adding_from_the_catalogue_gathers_links(pool: PgPool) {
    let (app, fake) = spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let group = group(&app, &ann).await;

    let (status, item) = add(&app, &ann, group, "release-group", ALBUM).await;
    assert_eq!(status, 201, "{item}");
    for (key, value) in [
        ("kind", json!("entry")),
        ("type", json!("Album")),
        ("title", json!("Live")),
        ("artist", json!("AC & DC")),
        ("year", json!(1992)),
        ("mbid", json!(ALBUM)),
        ("entity", json!("release-group")),
        (
            "cover_url",
            json!(format!(
                "https://coverartarchive.org/release-group/{ALBUM}/front-250"
            )),
        ),
    ] {
        assert_eq!(item[key], value, "{key}");
    }
    // The releases' links count, one per service; unknown services, other
    // relation types, ended ones and other schemes do not.
    assert_eq!(labels(&item, true), ["Spotify", "Deezer", "RYM"]);
    assert_eq!(links(&item)[0].1, "https://open.spotify.com/album/3");
    assert_eq!(
        labels(&item, false),
        ["Apple Music", "YouTube Music", "Tidal", "Bandcamp"]
    );
    assert!(links(&item).contains(&(
        "Tidal".into(),
        "https://tidal.com/search?q=AC%20%26%20DC%20Live".into(),
        false
    )));
    let seen = fake.seen();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].query["inc"], "url-rels artist-credits");
    assert_eq!(seen[1].query["release-group"], ALBUM);
    assert_eq!(seen[1].query["inc"], "url-rels");
    assert_eq!(seen[1].query["limit"], "100");

    let (status, song) = add(&app, &ann, group, "recording", SONG).await;
    assert_eq!(status, 201, "{song}");
    assert_eq!(song["type"], "Song");
    assert_eq!(song["year"], 1990);
    assert_eq!(song["cover_url"], Value::Null);
    assert_eq!(labels(&song, true), ["YouTube"]);
    let rym = links(&song).into_iter().find(|l| l.0 == "RYM").unwrap();
    assert_eq!(
        rym.1,
        "https://rateyourmusic.com/search?searchtype=z&searchterm=AC%20%26%20DC%20Thunder"
    );
    assert_eq!(fake.seen().len(), 3);

    for (entity, mbid, status, code) in [
        ("artist", ALBUM, 400, "invalid_entity"),
        ("recording", "../x", 422, "bad_request"),
    ] {
        let answer = add(&app, &ann, group, entity, mbid).await;
        assert_eq!(answer, (status, error(code)));
    }
}

#[sqlx::test]
async fn refreshing_keeps_the_links_the_user_added(pool: PgPool) {
    let (app, fake) = spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let group = group(&app, &ann).await;
    let (status, item) = add(&app, &ann, group, "release-group", ALBUM).await;
    assert_eq!(status, 201, "{item}");
    let id = id_of(&item);

    // As the edit form would: everything is sent back, with one link of the
    // user's own for a service the catalogue knows and one for a shop.
    let mut sent = item["links"].as_array().unwrap().clone();
    sent.push(json!({ "url": "https://open.spotify.com/album/mine" }));
    sent.push(json!({ "url": "https://shop.example.com/live" }));
    sent.retain(|l| l["url"] != "https://open.spotify.com/album/3");
    let path = format!("/api/items/{id}");
    let body = json!({ "links": sent });
    let (status, body) = call(&app, &ann, Method::PATCH, &path, Some(body)).await;
    assert_eq!(status, 200, "{body}");

    *fake.release_rels.lock().unwrap() = Some(json!([rel(
        "purchase for download",
        "https://x.bandcamp.com/album/live"
    )]));
    let (status, body) = refresh(&app, &ann, id).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        labels(&body, true),
        ["Spotify", "shop.example.com", "Bandcamp", "RYM"]
    );
    assert_eq!(links(&body)[0].1, "https://open.spotify.com/album/mine");
    assert_eq!(
        labels(&body, false),
        ["Apple Music", "YouTube Music", "Deezer", "Tidal"]
    );
    assert_eq!(body["links"].as_array().unwrap().len(), 8);
    // Nothing moves when nothing changed.
    assert_eq!(refresh(&app, &ann, id).await, (200, body));

    let entry = json!({ "title": "Mine", "type": "Album" });
    let path = format!("/api/groups/{group}/items");
    let (_, entry) = call(&app, &ann, Method::POST, &path, Some(entry)).await;
    assert_eq!(
        refresh(&app, &ann, id_of(&entry)).await,
        (400, error("not_in_catalogue"))
    );
}

#[sqlx::test]
async fn adding_and_refreshing_need_an_editor(pool: PgPool) {
    let (app, fake) = spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    let group = group(&app, &ann).await;
    let (status, item) = add(&app, &ann, group, "recording", SONG).await;
    assert_eq!(status, 201, "{item}");
    let id = id_of(&item);
    let asked = fake.seen().len();

    let bob = app.member("bob@x.com").await;
    let not_found = (404, error("not_found"));
    assert_eq!(add(&app, &bob, group, "recording", SONG).await, not_found);
    assert_eq!(refresh(&app, &bob, id).await, not_found);
    sqlx::query(
        "INSERT INTO memberships (group_id, user_id, role)
         SELECT $1, id, 'reader' FROM users WHERE email = 'bob@x.com'",
    )
    .bind(group)
    .execute(&app.db)
    .await
    .unwrap();
    let forbidden = (403, error("forbidden"));
    assert_eq!(add(&app, &bob, group, "recording", SONG).await, forbidden);
    assert_eq!(refresh(&app, &bob, id).await, forbidden);
    assert_eq!(fake.seen().len(), asked);

    let foreign = ann
        .post(app.url(&format!("/api/items/{id}/refresh-links")))
        .header("origin", "https://evil.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(foreign.status(), 403);
}

#[sqlx::test]
async fn waiting_searches_are_bounded(pool: PgPool) {
    let (app, fake) = spawn(pool).await;
    let ann = app.member("ann@x.com").await;
    *fake.silent.lock().unwrap() = true;
    let mut searches: FuturesUnordered<_> = (0..20)
        .map(|n| {
            let (app, ann) = (&app, &ann);
            async move { search(app, ann, &format!("kind=release&title={n}")).await }
        })
        .collect();
    let first = tokio::time::timeout(Duration::from_secs(5), searches.next()).await;
    assert_eq!(first.unwrap(), Some((503, error("catalogue_busy"))));
}
