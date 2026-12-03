//! Helpers shared by the test files: a provider pointed at a wiremock server,
//! configs, fixtures and Il Post's answers.

// Each test file uses a part of these helpers.
#![allow(dead_code)]

use std::path::PathBuf;
use std::time::Duration;

use rpodder_provider_ilpost::IlPost;
use rpodder_provider_sdk::{Config, ProviderError};
use serde_json::{Value, json};
use wiremock::matchers::{method, path};
use wiremock::{Mock, MockServer, Request, ResponseTemplate};

pub const EMAIL: &str = "reader@example.test";
pub const PASSWORD: &str = "correct-horse-battery";
pub const LOGIN_PATH: &str = "/user/v1/auth/login";
pub const LIST_PATH: &str = "/podcast/v1/podcast/";
/// The podcast of `fixtures/episodes.json`.
pub const PODCAST: &str = "99";

pub fn episodes_path(podcast: &str) -> String {
    format!("/podcast/v1/podcast/{podcast}/")
}

pub fn config_with(email: &str, password: &str) -> Config {
    let Value::Object(map) = json!({"email": email, "password": password}) else {
        unreachable!("a JSON object literal");
    };
    Config(map)
}

pub fn config() -> Config {
    config_with(EMAIL, PASSWORD)
}

/// A provider for `server`, waiting 10 ms after a 429.
pub fn provider(server: &MockServer) -> IlPost {
    IlPost::new()
        .with_base_url(server.uri())
        .with_retry_delay(Duration::from_millis(10))
}

pub fn fixture(name: &str) -> Value {
    let file: PathBuf = [env!("CARGO_MANIFEST_DIR"), "tests", "fixtures", name]
        .iter()
        .collect();
    let text = std::fs::read_to_string(&file).expect("a fixture");
    serde_json::from_str(&text).expect("a JSON fixture")
}

pub fn login_answer(token: &str) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({"data": {"data": {"token": token}}}))
}

/// Every login succeeds with `token`.
pub async fn mount_login(server: &MockServer, token: &str) {
    Mock::given(method("POST"))
        .and(path(LOGIN_PATH))
        .respond_with(login_answer(token))
        .mount(server)
        .await;
}

/// The envelope of one page.
pub fn page(total: u64, pg: u64, items: Vec<Value>) -> Value {
    json!({"head": {"data": {"total": total, "pg": pg, "hits": 500}}, "data": items})
}

/// An episode item with ilpostapi's field names, released `minutes` minutes
/// after 2026-01-01T06:00:00+01:00.
pub fn episode_item(id: u64, minutes: i64) -> Value {
    let date = chrono::DateTime::parse_from_rfc3339("2026-01-01T06:00:00+01:00").expect("a date")
        + chrono::Duration::minutes(minutes);
    json!({
        "id": id,
        "title": format!("Episodio {id}"),
        "content_html": format!("<p>Episodio {id}</p>"),
        "episode_raw_url": format!("https://cdn.ilpost.it/ep{id}.mp3"),
        "share_url": format!("https://www.ilpost.it/episodes/ep{id}"),
        "date": date.to_rfc3339(),
        "milliseconds": 60000,
        "size": 1000,
    })
}

/// The requests the server received on `path`.
pub async fn requests_to(server: &MockServer, path: &str) -> Vec<Request> {
    server
        .received_requests()
        .await
        .expect("request recording is on")
        .into_iter()
        .filter(|request| request.url.path() == path)
        .collect()
}

pub fn assert_error(error: &ProviderError, kind: &str, detail: &str) {
    assert_eq!(
        (error.kind(), error.detail()),
        (kind, detail),
        "unexpected error: {error}"
    );
}

/// No error text may carry a credential or a token.
pub fn assert_no_secret(error: &ProviderError) {
    let text = error.to_string();
    for secret in [EMAIL, PASSWORD, "tok-"] {
        assert!(!text.contains(secret), "{text:?} contains a secret");
    }
}
