//! Paging: `?pg={n}&hits=500` until `n × 500 >= head.data.total` or a page is
//! empty, at most ten pages.

mod common;

use common::*;
use rpodder_provider_sdk::Provider;
use serde_json::Value;
use wiremock::matchers::{method, path, query_param};
use wiremock::{Mock, MockServer, ResponseTemplate};

/// Serves page `pg` of podcast `podcast` with episodes `ids`, every episode a
/// minute newer than the one before, so the pages come oldest first.
async fn mount_page(
    server: &MockServer,
    podcast: &str,
    total: u64,
    pg: u64,
    ids: std::ops::RangeInclusive<u64>,
) {
    let items: Vec<Value> = ids
        .map(|id| episode_item(id, i64::try_from(id).expect("a small id")))
        .collect();
    Mock::given(method("GET"))
        .and(path(episodes_path(podcast)))
        .and(query_param("pg", pg.to_string()))
        .and(query_param("hits", "500"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(total, pg, items)))
        .mount(server)
        .await;
}

fn pages_asked(requests: &[wiremock::Request]) -> Vec<String> {
    requests
        .iter()
        .map(|r| {
            r.url
                .query_pairs()
                .find(|(k, _)| k == "pg")
                .map(|(_, v)| v.into_owned())
                .unwrap_or_default()
        })
        .collect()
}

#[tokio::test]
async fn three_pages_are_read_and_sorted() {
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    mount_page(&server, "7", 1001, 1, 1..=500).await;
    mount_page(&server, "7", 1001, 2, 501..=1000).await;
    mount_page(&server, "7", 1001, 3, 1001..=1001).await;

    let episodes = provider(&server)
        .episodes(&config(), "7", None)
        .await
        .expect("episodes");

    assert_eq!(episodes.len(), 1001);
    assert_eq!(episodes[0].id, "1001", "newest first");
    assert_eq!(episodes[1000].id, "1");
    let requests = requests_to(&server, &episodes_path("7")).await;
    assert_eq!(pages_asked(&requests), ["1", "2", "3"]);
    assert_eq!(requests_to(&server, LOGIN_PATH).await.len(), 1);
}

#[tokio::test]
async fn an_empty_page_ends_the_list() {
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    // The total says 1200, but the second page is already empty.
    mount_page(&server, "7", 1200, 1, 1..=500).await;
    Mock::given(method("GET"))
        .and(path(episodes_path("7")))
        .and(query_param("pg", "2"))
        .respond_with(ResponseTemplate::new(200).set_body_json(page(1200, 2, Vec::new())))
        .mount(&server)
        .await;

    let episodes = provider(&server)
        .episodes(&config(), "7", None)
        .await
        .expect("episodes");

    assert_eq!(episodes.len(), 500);
    let requests = requests_to(&server, &episodes_path("7")).await;
    assert_eq!(pages_asked(&requests), ["1", "2"]);
}

#[tokio::test]
async fn reading_stops_after_ten_pages() {
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    for pg in 1..=11 {
        let first = (pg - 1) * 500 + 1;
        mount_page(&server, "7", 6000, pg, first..=first + 499).await;
    }

    let episodes = provider(&server)
        .episodes(&config(), "7", None)
        .await
        .expect("episodes");

    assert_eq!(episodes.len(), 5000);
    let requests = requests_to(&server, &episodes_path("7")).await;
    assert_eq!(requests.len(), 10, "the eleventh page is never asked for");
}

#[tokio::test]
async fn the_podcast_list_is_paged_too() {
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    for (pg, ids) in [(1, 1..=500), (2, 501..=600)] {
        let items: Vec<Value> = ids
            .map(|id| serde_json::json!({"id": id, "title": format!("Podcast {id}")}))
            .collect();
        Mock::given(method("GET"))
            .and(path(LIST_PATH))
            .and(query_param("pg", pg.to_string()))
            .and(query_param("hits", "500"))
            .respond_with(ResponseTemplate::new(200).set_body_json(page(600, pg, items)))
            .mount(&server)
            .await;
    }

    let podcasts = provider(&server)
        .podcasts(&config())
        .await
        .expect("podcasts");

    assert_eq!(podcasts.len(), 600);
    assert_eq!(podcasts[0].id, "1", "Il Post's order is kept");
    assert_eq!(podcasts[599].id, "600");
    let requests = requests_to(&server, LIST_PATH).await;
    assert_eq!(pages_asked(&requests), ["1", "2"]);
}
