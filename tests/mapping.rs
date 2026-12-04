//! The field mapping, the lenient numbers, the `since` filter and the sort,
//! `media`, the request headers, and the plugin over stdio.

mod common;

use chrono::{DateTime, Utc};
use common::*;
use rpodder_provider_ilpost::IlPost;
use rpodder_provider_sdk::{Media, MediaRequest, Provider, ProviderEpisode, serve_io};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use wiremock::matchers::{header, method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

fn utc(text: &str) -> DateTime<Utc> {
    DateTime::parse_from_rfc3339(text)
        .expect("a test date")
        .with_timezone(&Utc)
}

async fn serve_fixture(server: &MockServer, request_path: &str, fixture_name: &str) {
    Mock::given(method("GET"))
        .and(path(request_path))
        .and(query_param("pg", "1"))
        .and(query_param("hits", "500"))
        .and(header("Apikey", "testapikey"))
        .and(header("Token", "tok-1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(fixture(fixture_name)))
        .mount(server)
        .await;
}

async fn fixture_episodes(since: Option<DateTime<Utc>>) -> Vec<ProviderEpisode> {
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    serve_fixture(&server, &episodes_path(PODCAST), "episodes.json").await;
    provider(&server)
        .episodes(&config(), PODCAST, since)
        .await
        .expect("episodes")
}

fn by_id<'a>(episodes: &'a [ProviderEpisode], id: &str) -> &'a ProviderEpisode {
    episodes
        .iter()
        .find(|e| e.id == id)
        .unwrap_or_else(|| panic!("episode {id}"))
}

#[tokio::test]
async fn podcasts_are_mapped() {
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    serve_fixture(&server, LIST_PATH, "podcasts.json").await;

    let podcasts = provider(&server)
        .podcasts(&config())
        .await
        .expect("podcasts");

    let ids: Vec<_> = podcasts.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, ["99", "100", "101"]);

    let first = &podcasts[0];
    assert_eq!(first.title, "Il Podcast Test");
    assert_eq!(first.description, "Un podcast di test per le integrazioni.");
    assert_eq!(first.author.as_deref(), Some("Marco Rossi"));
    assert_eq!(
        first.image.as_deref(),
        Some("https://cdn.ilpost.it/podcast-test.jpg")
    );
    assert_eq!(
        first.link.as_deref(),
        Some("https://www.ilpost.it/podcasts/test")
    );
    assert_eq!(first.language.as_deref(), Some("it"));

    // No share_url: the link is `url`.
    assert_eq!(
        podcasts[1].link.as_deref(),
        Some("https://www.ilpost.it/podcasts/secondo")
    );

    // Empty author and image, no share_url and a null url: all None.
    let last = &podcasts[2];
    assert_eq!(last.description, "");
    assert_eq!(last.author, None);
    assert_eq!(last.image, None);
    assert_eq!(last.link, None);
    assert_eq!(last.language.as_deref(), Some("it"));
}

#[tokio::test]
async fn requests_carry_the_right_headers() {
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    serve_fixture(&server, LIST_PATH, "podcasts.json").await;

    provider(&server)
        .podcasts(&config())
        .await
        .expect("podcasts");

    let user_agent = format!(
        "rpodder-provider-ilpost/{} (+https://github.com/thekoma/rpodder-provider-ilpost)",
        env!("CARGO_PKG_VERSION")
    );

    let logins = requests_to(&server, LOGIN_PATH).await;
    assert_eq!(logins.len(), 1);
    let login = &logins[0];
    assert_eq!(login.method.as_str(), "POST");
    assert!(
        login.headers.get("apikey").is_none(),
        "no Apikey on the login"
    );
    assert!(
        login.headers.get("token").is_none(),
        "no Token on the login"
    );
    assert_eq!(login.headers["user-agent"], user_agent.as_str());
    let form: Vec<(String, String)> = url_form(&login.body);
    assert_eq!(
        form,
        [
            ("username".to_owned(), EMAIL.to_owned()),
            ("password".to_owned(), PASSWORD.to_owned()),
        ]
    );

    let lists = requests_to(&server, LIST_PATH).await;
    assert_eq!(lists.len(), 1);
    assert_eq!(lists[0].headers["apikey"], "testapikey");
    assert_eq!(lists[0].headers["token"], "tok-1");
    assert_eq!(lists[0].headers["user-agent"], user_agent.as_str());
}

/// `application/x-www-form-urlencoded` pairs, decoded.
fn url_form(body: &[u8]) -> Vec<(String, String)> {
    let text = std::str::from_utf8(body).expect("a UTF-8 form");
    let url = reqwest::Url::parse(&format!("http://form.test/?{text}")).expect("a form");
    url.query_pairs()
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

#[tokio::test]
async fn episodes_are_mapped() {
    let episodes = fixture_episodes(None).await;
    assert_eq!(episodes.len(), 4);

    let first = by_id(&episodes, "1001");
    assert_eq!(first.title, "Primo episodio");
    assert_eq!(
        first.description,
        "<p>Contenuto <strong>HTML</strong> del primo episodio.</p>"
    );
    assert_eq!(
        first.guid.as_deref(),
        Some("https://www.ilpost.it/episodes/ep1")
    );
    assert_eq!(
        first.link.as_deref(),
        Some("https://www.ilpost.it/episodes/ep1")
    );
    assert_eq!(first.released, Some(utc("2026-03-20T07:00:00Z")));
    assert_eq!(first.mimetype.as_deref(), Some("audio/mpeg"));
    assert_eq!(
        first.media.as_deref(),
        Some("https://cdn.ilpost.it/ep1.mp3")
    );

    // An empty share_url gives no guid and no link.
    let second = by_id(&episodes, "1002");
    assert_eq!(second.guid, None);
    assert_eq!(second.link, None);
    assert_eq!(second.description, "<p>Secondo episodio con contenuto.</p>");

    // An empty content_html falls back to description; a naive date is +01:00.
    let bonus = by_id(&episodes, "1003");
    assert_eq!(bonus.description, "Un episodio speciale");
    assert_eq!(bonus.released, Some(utc("2026-03-22T09:00:00Z")));

    // A null date, and a non-ASCII audio URL encoded as ilpostapi does.
    let undated = by_id(&episodes, "1004");
    assert_eq!(undated.released, None);
    assert_eq!(
        undated.media.as_deref(),
        Some("https://cdn.ilpost.it/2026/03/23/caff%C3%A8%20%E2%80%A6%20ep4.mp3")
    );
}

#[tokio::test]
async fn size_and_milliseconds_are_read_leniently() {
    let episodes = fixture_episodes(None).await;
    // `size` as a number, as a string, missing, and "abc".
    assert_eq!(by_id(&episodes, "1001").filesize, Some(1234));
    assert_eq!(by_id(&episodes, "1002").filesize, Some(1234));
    assert_eq!(by_id(&episodes, "1003").filesize, None);
    assert_eq!(by_id(&episodes, "1004").filesize, None);
    // Integer division, as feeds.py:203.
    assert_eq!(by_id(&episodes, "1001").duration, Some(1800));
    assert_eq!(by_id(&episodes, "1002").duration, Some(900));
}

#[tokio::test]
async fn episodes_are_sorted_newest_first() {
    let episodes = fixture_episodes(None).await;
    let ids: Vec<_> = episodes.iter().map(|e| e.id.as_str()).collect();
    // The fixture lists 1002, 1001, 1004 (undated), 1003; undated goes last.
    assert_eq!(ids, ["1003", "1002", "1001", "1004"]);
}

#[tokio::test]
async fn since_drops_older_episodes_and_keeps_undated_ones() {
    let episodes = fixture_episodes(Some(utc("2026-03-21T07:00:00Z"))).await;
    let ids: Vec<_> = episodes.iter().map(|e| e.id.as_str()).collect();
    // 1002 is released exactly at `since` and is kept.
    assert_eq!(ids, ["1003", "1002", "1004"]);
}

#[tokio::test]
async fn items_without_a_usable_id_are_skipped() {
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    let items = vec![
        json!({"title": "no id"}),
        json!("not an object"),
        episode_item(7, 0),
        episode_item(7, 0),
    ];
    Mock::given(method("GET"))
        .and(path(episodes_path("5")))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(4, 1, items)))
        .mount(&server)
        .await;

    let episodes = provider(&server)
        .episodes(&config(), "5", None)
        .await
        .expect("episodes");
    let ids: Vec<_> = episodes.iter().map(|e| e.id.as_str()).collect();
    assert_eq!(
        ids,
        ["7"],
        "unreadable items skipped, a repeated id kept once"
    );
}

fn media_request(podcast: &str, episode: &str, dest: impl AsRef<std::path::Path>) -> MediaRequest {
    MediaRequest {
        podcast: podcast.to_owned(),
        episode: episode.to_owned(),
        dest: dest.as_ref().to_path_buf(),
        max_bytes: None,
        max_rate: None,
    }
}

#[tokio::test]
async fn media_answers_the_audio_url() {
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    serve_fixture(&server, &episodes_path(PODCAST), "episodes.json").await;
    let ilpost = provider(&server);
    let dest = tempfile::tempdir().expect("a temp dir");
    let dest = dest.path().join("audio");

    let media = ilpost
        .media(&config(), &media_request(PODCAST, "1004", &dest))
        .await
        .expect("media");
    assert_eq!(
        media,
        Media::Url {
            url: "https://cdn.ilpost.it/2026/03/23/caff%C3%A8%20%E2%80%A6%20ep4.mp3".to_owned(),
            expires_at: None,
        }
    );
    assert!(!dest.exists(), "nothing is written to dest");

    let error = ilpost
        .media(&config(), &media_request(PODCAST, "999", &dest))
        .await
        .expect_err("an unknown episode");
    assert_error(&error, "bad_request", "unknown episode");
}

#[tokio::test]
async fn media_stops_paging_when_it_finds_the_episode() {
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    let first: Vec<Value> = (1..=500).map(|id| episode_item(id, 0)).collect();
    Mock::given(method("GET"))
        .and(path(episodes_path("5")))
        .and(query_param("pg", "1"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(1500, 1, first)))
        .mount(&server)
        .await;

    let media = provider(&server)
        .media(&config(), &media_request("5", "321", "/nonexistent"))
        .await
        .expect("media");
    assert_eq!(
        media,
        Media::Url {
            url: "https://cdn.ilpost.it/ep321.mp3".to_owned(),
            expires_at: None,
        }
    );
    assert_eq!(requests_to(&server, &episodes_path("5")).await.len(), 1);
}

/// The binary's loop: `serve_io` over the provider answers `describe`, and a
/// call without credentials gives kind `auth` without any HTTP request.
#[tokio::test]
async fn the_plugin_answers_over_stdio() {
    let (host, plugin) = tokio::io::duplex(1 << 16);
    let (plugin_read, plugin_write) = tokio::io::split(plugin);
    let served = tokio::spawn(serve_io(
        IlPost::new().with_base_url("http://127.0.0.1:9"),
        BufReader::new(plugin_read),
        plugin_write,
    ));
    let (host_read, mut host_write) = tokio::io::split(host);
    let requests = concat!(
        r#"{"jsonrpc":"2.0","id":1,"method":"describe","params":{}}"#,
        "\n",
        r#"{"jsonrpc":"2.0","id":2,"method":"check","params":{"config":{"email":"x@example.test"}}}"#,
        "\n",
    );
    host_write
        .write_all(requests.as_bytes())
        .await
        .expect("write");
    host_write.shutdown().await.expect("close");

    let mut lines = BufReader::new(host_read).lines();
    let describe: Value =
        serde_json::from_str(&lines.next_line().await.expect("read").expect("a line"))
            .expect("JSON");
    assert_eq!(describe["id"], 1);
    assert_eq!(describe["result"]["id"], "ilpost");
    assert_eq!(describe["result"]["config"][1]["kind"], "secret");

    let check: Value =
        serde_json::from_str(&lines.next_line().await.expect("read").expect("a line"))
            .expect("JSON");
    assert_eq!(check["id"], 2);
    assert_eq!(check["error"]["data"]["kind"], "auth");
    assert_eq!(check["error"]["message"], "email and password are required");

    served.await.expect("join").expect("served until EOF");
}
