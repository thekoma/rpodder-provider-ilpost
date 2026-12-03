//! The login, the token cache, retries and the error mapping.

mod common;

use common::*;
use rpodder_provider_sdk::Provider;
use wiremock::matchers::{body_string_contains, header, method, path};
use wiremock::{Mock, MockServer, ResponseTemplate};

async fn mount_list(server: &MockServer, token: &str, status: u16) {
    let response = if status == 200 {
        ResponseTemplate::new(200).set_body_json(fixture("podcasts.json"))
    } else {
        ResponseTemplate::new(status).set_body_string("refused: tok-secret-body")
    };
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .and(header("Token", token))
        .respond_with(response)
        .mount(server)
        .await;
}

/// The first login answers `tok-1`, every later one `tok-2`.
async fn mount_two_logins(server: &MockServer) {
    Mock::given(method("POST"))
        .and(path(LOGIN_PATH))
        .respond_with(login_answer("tok-1"))
        .up_to_n_times(1)
        .mount(server)
        .await;
    mount_login(server, "tok-2").await;
}

#[tokio::test]
async fn rejected_credentials_give_auth() {
    for status in [401, 403] {
        let server = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path(LOGIN_PATH))
            .respond_with(ResponseTemplate::new(status))
            .mount(&server)
            .await;

        let error = provider(&server)
            .check(&config())
            .await
            .expect_err("rejected");
        assert_error(&error, "auth", "invalid credentials");
        assert_no_secret(&error);
    }
}

#[tokio::test]
async fn a_login_answer_without_a_token_gives_auth() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(LOGIN_PATH))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"data": {"data": {}}})),
        )
        .mount(&server)
        .await;

    let error = provider(&server)
        .check(&config())
        .await
        .expect_err("no token");
    assert_error(&error, "auth", "invalid credentials");
}

#[tokio::test]
async fn missing_credentials_give_auth_without_a_request() {
    let server = MockServer::start().await;
    let ilpost = provider(&server);
    for config in [config_with(EMAIL, ""), config_with("", PASSWORD)] {
        let error = ilpost.check(&config).await.expect_err("missing");
        assert_error(&error, "auth", "email and password are required");
    }
    let error = ilpost
        .podcasts(&rpodder_provider_sdk::Config::default())
        .await
        .expect_err("missing");
    assert_error(&error, "auth", "email and password are required");
    assert!(
        server
            .received_requests()
            .await
            .expect("recorded")
            .is_empty()
    );
}

#[tokio::test]
async fn one_login_serves_two_calls() {
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    mount_list(&server, "tok-1", 200).await;
    let ilpost = provider(&server);

    ilpost.check(&config()).await.expect("check");
    ilpost.podcasts(&config()).await.expect("podcasts");
    ilpost.check(&config()).await.expect("check again");

    assert_eq!(requests_to(&server, LOGIN_PATH).await.len(), 1);
}

#[tokio::test]
async fn a_new_password_logs_in_again() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(LOGIN_PATH))
        .and(body_string_contains("password=wrong-password"))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    mount_login(&server, "tok-1").await;
    let ilpost = provider(&server);

    ilpost.check(&config()).await.expect("the right password");
    // A new password, wrong here, is not answered from the cache.
    let error = ilpost
        .check(&config_with(EMAIL, "wrong-password"))
        .await
        .expect_err("the wrong password");
    assert_error(&error, "auth", "invalid credentials");
    // The right one again: the failed login dropped the old token too.
    ilpost
        .check(&config())
        .await
        .expect("the right password again");

    assert_eq!(requests_to(&server, LOGIN_PATH).await.len(), 3);
}

#[tokio::test]
async fn a_new_email_logs_in_again() {
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    let ilpost = provider(&server);

    ilpost.check(&config()).await.expect("check");
    ilpost
        .check(&config_with("other@example.test", PASSWORD))
        .await
        .expect("check");

    assert_eq!(requests_to(&server, LOGIN_PATH).await.len(), 2);
}

#[tokio::test]
async fn a_401_on_a_data_call_logs_in_again_and_retries_once() {
    let server = MockServer::start().await;
    mount_two_logins(&server).await;
    mount_list(&server, "tok-1", 401).await;
    mount_list(&server, "tok-2", 200).await;

    let podcasts = provider(&server)
        .podcasts(&config())
        .await
        .expect("podcasts after a new login");

    assert_eq!(podcasts.len(), 3);
    assert_eq!(requests_to(&server, LOGIN_PATH).await.len(), 2);
    assert_eq!(requests_to(&server, LIST_PATH).await.len(), 2);
}

#[tokio::test]
async fn a_second_401_gives_auth() {
    let server = MockServer::start().await;
    mount_two_logins(&server).await;
    mount_list(&server, "tok-1", 401).await;
    mount_list(&server, "tok-2", 401).await;
    Mock::given(method("GET"))
        .and(path(episodes_path("5")))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    let ilpost = provider(&server);

    let error = ilpost.podcasts(&config()).await.expect_err("refused twice");
    assert_error(&error, "auth", "invalid credentials");
    assert_no_secret(&error);
    assert_eq!(requests_to(&server, LOGIN_PATH).await.len(), 2);
    assert_eq!(requests_to(&server, LIST_PATH).await.len(), 2);

    let error = ilpost
        .episodes(&config(), "5", None)
        .await
        .expect_err("refused twice");
    assert_error(&error, "auth", "invalid credentials");
}

#[tokio::test]
async fn a_second_403_on_episodes_concerns_that_podcast() {
    let server = MockServer::start().await;
    mount_two_logins(&server).await;
    Mock::given(method("GET"))
        .and(path(episodes_path("42")))
        .respond_with(ResponseTemplate::new(403))
        .mount(&server)
        .await;

    let error = provider(&server)
        .episodes(&config(), "42", None)
        .await
        .expect_err("forbidden");

    assert_error(&error, "bad_request", "forbidden: 42");
    assert_eq!(requests_to(&server, LOGIN_PATH).await.len(), 2);
    assert_eq!(requests_to(&server, &episodes_path("42")).await.len(), 2);
}

#[tokio::test]
async fn a_second_403_on_the_list_gives_auth() {
    let server = MockServer::start().await;
    mount_two_logins(&server).await;
    mount_list(&server, "tok-1", 403).await;
    mount_list(&server, "tok-2", 403).await;

    let error = provider(&server)
        .podcasts(&config())
        .await
        .expect_err("forbidden");

    assert_error(&error, "auth", "invalid credentials");
    assert_eq!(requests_to(&server, LOGIN_PATH).await.len(), 2);
}

#[tokio::test]
async fn a_failed_new_login_gives_auth() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(LOGIN_PATH))
        .respond_with(login_answer("tok-1"))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    Mock::given(method("POST"))
        .and(path(LOGIN_PATH))
        .respond_with(ResponseTemplate::new(401))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(episodes_path("42")))
        .respond_with(ResponseTemplate::new(403))
        .mount(&server)
        .await;

    let error = provider(&server)
        .episodes(&config(), "42", None)
        .await
        .expect_err("the new login failed");

    assert_error(&error, "auth", "invalid credentials");
    assert_eq!(requests_to(&server, &episodes_path("42")).await.len(), 1);
}

#[tokio::test]
async fn a_429_is_retried_after_the_delay() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(LOGIN_PATH))
        .respond_with(ResponseTemplate::new(429))
        .up_to_n_times(1)
        .mount(&server)
        .await;
    mount_login(&server, "tok-1").await;
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .respond_with(ResponseTemplate::new(429))
        .up_to_n_times(2)
        .mount(&server)
        .await;
    mount_list(&server, "tok-1", 200).await;

    let podcasts = provider(&server)
        .podcasts(&config())
        .await
        .expect("podcasts after the retries");

    assert_eq!(podcasts.len(), 3);
    assert_eq!(requests_to(&server, LOGIN_PATH).await.len(), 2);
    assert_eq!(requests_to(&server, LIST_PATH).await.len(), 3);
}

#[tokio::test]
async fn a_429_after_three_retries_gives_limited() {
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    Mock::given(method("GET"))
        .and(path(episodes_path("5")))
        .respond_with(ResponseTemplate::new(429))
        .mount(&server)
        .await;

    let error = provider(&server)
        .episodes(&config(), "5", None)
        .await
        .expect_err("limited");

    assert_error(&error, "limited", "HTTP 429 after 3 retries");
    assert_eq!(requests_to(&server, &episodes_path("5")).await.len(), 4);
}

#[tokio::test]
async fn a_rate_limited_login_gives_limited() {
    let server = MockServer::start().await;
    Mock::given(method("POST"))
        .and(path(LOGIN_PATH))
        .respond_with(ResponseTemplate::new(429))
        .mount(&server)
        .await;

    let error = provider(&server)
        .check(&config())
        .await
        .expect_err("limited");

    assert_error(&error, "limited", "HTTP 429 after 3 retries");
    assert_eq!(requests_to(&server, LOGIN_PATH).await.len(), 4);
}

#[tokio::test]
async fn a_404_on_episodes_is_an_unknown_podcast() {
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    Mock::given(method("GET"))
        .and(path(episodes_path("404")))
        .respond_with(ResponseTemplate::new(404))
        .mount(&server)
        .await;

    let error = provider(&server)
        .episodes(&config(), "404", None)
        .await
        .expect_err("unknown");
    assert_error(&error, "bad_request", "unknown podcast");
}

#[tokio::test]
async fn other_statuses_give_internal_without_the_body() {
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    mount_list(&server, "tok-1", 500).await;
    Mock::given(method("GET"))
        .and(path(episodes_path("5")))
        .respond_with(ResponseTemplate::new(502).set_body_string("tok-secret-body"))
        .mount(&server)
        .await;
    let ilpost = provider(&server);

    let error = ilpost.podcasts(&config()).await.expect_err("500");
    assert_error(&error, "internal", "HTTP 500");
    assert_no_secret(&error);

    let error = ilpost
        .episodes(&config(), "5", None)
        .await
        .expect_err("502");
    assert_error(&error, "internal", "HTTP 502");

    // A 404 on the podcast list is no podcast's fault.
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    let error = provider(&server)
        .podcasts(&config())
        .await
        .expect_err("404");
    assert_error(&error, "internal", "HTTP 404");
}

#[tokio::test]
async fn an_unreadable_body_gives_internal() {
    let server = MockServer::start().await;
    mount_login(&server, "tok-1").await;
    Mock::given(method("GET"))
        .and(path(LIST_PATH))
        .respond_with(ResponseTemplate::new(200).set_body_string("<html>tok-secret</html>"))
        .mount(&server)
        .await;
    Mock::given(method("GET"))
        .and(path(episodes_path("5")))
        .respond_with(
            ResponseTemplate::new(200).set_body_json(serde_json::json!({"head": {"data": {}}})),
        )
        .mount(&server)
        .await;
    let ilpost = provider(&server);

    let error = ilpost.podcasts(&config()).await.expect_err("not JSON");
    assert_error(&error, "internal", "unexpected response");
    assert_no_secret(&error);

    let error = ilpost
        .episodes(&config(), "5", None)
        .await
        .expect_err("no data");
    assert_error(&error, "internal", "unexpected response");
}

#[tokio::test]
async fn an_unreachable_api_gives_internal() {
    // A port that was free a moment ago: nothing listens on it.
    let port = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|listener| listener.local_addr())
        .expect("a free port")
        .port();

    let error = rpodder_provider_ilpost::IlPost::new()
        .with_base_url(format!("http://127.0.0.1:{port}"))
        .check(&config())
        .await
        .expect_err("nobody listens");
    assert_eq!(error.kind(), "internal");
    assert!(!error.detail().contains("127.0.0.1"), "{error}");
    assert_no_secret(&error);
}

#[tokio::test]
async fn a_token_that_cannot_be_a_header_is_refused_at_login() {
    let server = MockServer::start().await;
    mount_login(&server, "tok-bad\ntoken").await;

    let error = provider(&server)
        .check(&config())
        .await
        .expect_err("an unusable token");

    assert_error(&error, "internal", "unexpected response");
    assert_no_secret(&error);
}
