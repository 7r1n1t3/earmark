//! The browser tests' stand-ins (mail that can be read, a fake Google) are a
//! program of their own behind the `e2e` feature, never part of the app.

mod common;

use common::TestApp;
use sqlx::PgPool;

/// What makes a normal build leave it out. (Cargo names the binary to the
/// tests even when it skips it, so that cannot be asked.)
#[test]
fn the_stand_in_server_is_built_only_with_the_e2e_feature() {
    let manifest: toml::Table = include_str!("../Cargo.toml").parse().unwrap();
    let default = manifest["features"].get("default");
    assert!(default.is_none(), "no feature is on by default");
    let bins = manifest["bin"].as_array().unwrap();
    let stand_ins: Vec<_> = bins
        .iter()
        .filter(|bin| bin["name"].as_str() == Some("e2e-server"))
        .collect();
    assert_eq!(stand_ins.len(), 1);
    let required = stand_ins[0]["required-features"].as_array().unwrap();
    assert_eq!(required, &[toml::Value::from("e2e")]);
}

#[sqlx::test]
async fn the_app_has_none_of_the_stand_ins_routes(db: PgPool) {
    let app = TestApp::spawn(db).await;
    let client = app.client();
    for path in [
        "/api/mail",
        "/api/users",
        "/api/e2e/mail",
        "/api/google/next",
        "/api/google/auth",
    ] {
        let response = client.get(app.url(path)).send().await.unwrap();
        assert_eq!(response.status(), 404, "{path}");
    }
}
