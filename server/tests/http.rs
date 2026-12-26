use std::path::{Path, PathBuf};

use axum::{
    Router,
    body::{Body, to_bytes},
    http::{Request, StatusCode},
    response::IntoResponse,
};
use music_library::{
    api::{catalogue::Catalogue, uploads::Uploads},
    cache::Cache,
    config::Auth,
    error::AppError,
    state::AppState,
    storage::Storage,
};
use sqlx::PgPool;
use tower::ServiceExt;

/// A stand-in for `web/build`.
fn web_dir(test: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(test);
    std::fs::create_dir_all(dir.join("_app")).unwrap();
    std::fs::write(dir.join("index.html"), "<p>shell</p>").unwrap();
    std::fs::write(dir.join("_app/start.js"), "start()").unwrap();
    dir
}

/// The app with a database that is never connected to.
fn app(web_dir: &Path) -> Router {
    let db = PgPool::connect_lazy("postgres://127.0.0.1/unused").unwrap();
    music_library::app(
        AppState::new(
            db,
            "https://music.example.com".into(),
            &Auth {
                invite_expiry_hours: 72,
                reset_expiry_minutes: 30,
                secret_key: "tests only: not a real secret key".into(),
                google: None,
            },
            Storage::fs(Path::new(env!("CARGO_TARGET_TMPDIR"))).unwrap(),
            Catalogue::new("tests@example.com", "http://127.0.0.1:9"),
            Uploads::new(Path::new(env!("CARGO_TARGET_TMPDIR")), 500),
            Cache::new(Path::new(env!("CARGO_TARGET_TMPDIR")), 0),
        ),
        web_dir,
    )
}

async fn send(app: Router, method: &str, uri: &str) -> (StatusCode, String) {
    let request = Request::builder()
        .method(method)
        .uri(uri)
        .body(Body::empty())
        .unwrap();
    let response = app.oneshot(request).await.unwrap();
    let status = response.status();
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    (status, String::from_utf8(body.to_vec()).unwrap())
}

#[tokio::test]
async fn app_error_is_a_json_code() {
    let response = AppError(StatusCode::CONFLICT, "offset_mismatch").into_response();
    assert_eq!(response.status(), StatusCode::CONFLICT);
    let body = to_bytes(response.into_body(), usize::MAX).await.unwrap();
    assert_eq!(&body[..], br#"{"code":"offset_mismatch"}"#);
}

#[tokio::test]
async fn only_hashed_assets_are_cached_for_good() {
    let dir = web_dir("caching");
    std::fs::create_dir_all(dir.join("_app/immutable")).unwrap();
    std::fs::write(dir.join("_app/immutable/chunk.js"), "chunk()").unwrap();
    let cached = async |uri: &str| {
        let request = Request::builder().uri(uri).body(Body::empty()).unwrap();
        let response = app(&dir).oneshot(request).await.unwrap();
        let header = response.headers().get("cache-control");
        header.map(|value| value.to_str().unwrap().to_owned())
    };

    let shell = Some("no-cache".to_owned());
    for uri in ["/", "/index.html", "/group/1", "/_app/start.js"] {
        assert_eq!(cached(uri).await, shell, "{uri}");
    }
    let forever = "public, max-age=31536000, immutable";
    assert_eq!(
        cached("/_app/immutable/chunk.js").await.as_deref(),
        Some(forever)
    );
    // A chunk that is not there yet may be after an upgrade.
    assert_eq!(cached("/_app/immutable/missing.js").await, shell);
    assert_eq!(cached("/api/health").await, None);
}

#[tokio::test]
async fn health_is_ok() {
    let (status, _) = send(app(&web_dir("health")), "GET", "/api/health").await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn unknown_api_path_is_a_json_404() {
    for uri in ["/api", "/api/", "/api/nope"] {
        for method in ["GET", "POST", "PUT", "PATCH", "DELETE"] {
            let (status, body) = send(app(&web_dir("api404")), method, uri).await;
            assert_eq!(status, StatusCode::NOT_FOUND, "{method} {uri}");
            assert_eq!(body, r#"{"code":"not_found"}"#, "{method} {uri}");
        }
    }
}

#[tokio::test]
async fn wrong_api_method_is_a_json_405() {
    let (status, body) = send(app(&web_dir("api405")), "POST", "/api/health").await;
    assert_eq!(status, StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(body, r#"{"code":"method_not_allowed"}"#);
}

#[tokio::test]
async fn client_routes_get_the_spa_shell() {
    let dir = web_dir("spa");
    for uri in ["/", "/groups/42"] {
        let (status, body) = send(app(&dir), "GET", uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(body, "<p>shell</p>", "{uri}");
    }
}

#[tokio::test]
async fn assets_are_served_and_missing_ones_are_404() {
    let dir = web_dir("assets");
    let (status, body) = send(app(&dir), "GET", "/_app/start.js").await;
    assert_eq!((status, body.as_str()), (StatusCode::OK, "start()"));
    let (status, _) = send(app(&dir), "GET", "/_app/gone.js").await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
