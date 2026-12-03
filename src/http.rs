//! Talking to Il Post: the login, the token cache, retries and paging.
//!
//! No error text built here quotes a response body, a credential, the token
//! or a URL; the stderr lines carry ids and counts only.

use std::time::{Duration, Instant};

use reqwest::header::HeaderValue;
use reqwest::{RequestBuilder, Response, StatusCode, Url};
use rpodder_provider_sdk::{Config, ProviderError};
use serde_json::Value;

use crate::IlPost;
use crate::wire::Envelope;

/// The key ilpostapi sends on every data call (`config.py`, `auth.py:41`).
const API_KEY: &str = "testapikey";
/// How long a login token is reused, as ilpostapi's `TOKEN_CACHE_TTL`.
const TOKEN_TTL: Duration = Duration::from_secs(2 * 60 * 60);
/// Retries after a 429, each after the retry delay, as ilpostapi's `MAX_RETRIES`.
const MAX_RATE_LIMIT_RETRIES: u32 = 3;
/// Items asked for per page.
const PAGE_SIZE: u64 = 500;
/// Pages read at most (5000 items), rpodder's `MAX_EPISODES_PER_FEED`.
const MAX_PAGES: u64 = 10;

/// The cached login. It serves a call only when both credentials equal the
/// call's own, so a changed password logs in again at once.
pub(crate) struct CachedToken {
    email: String,
    password: String,
    token: String,
    expires: Instant,
}

/// The email and password of one call.
pub(crate) struct Credentials<'a> {
    email: &'a str,
    password: &'a str,
}

impl<'a> Credentials<'a> {
    pub(crate) fn from_config(config: &'a Config) -> Result<Self, ProviderError> {
        match (config.str("email"), config.str("password")) {
            (Some(email), Some(password)) if !email.trim().is_empty() && !password.is_empty() => {
                Ok(Self { email, password })
            }
            _ => Err(ProviderError::Auth(
                "email and password are required".to_owned(),
            )),
        }
    }
}

/// What a data request reads.
#[derive(Clone, Copy)]
pub(crate) enum Target<'a> {
    /// The podcast list.
    List,
    /// One podcast's episodes.
    Podcast(&'a str),
}

impl Target<'_> {
    /// The id in stderr lines: the podcast id, or `list`.
    pub(crate) fn label(&self) -> &str {
        match self {
            Self::List => "list",
            Self::Podcast(id) => id,
        }
    }
}

pub(crate) fn invalid_credentials() -> ProviderError {
    ProviderError::Auth("invalid credentials".to_owned())
}

fn unexpected_response() -> ProviderError {
    ProviderError::Internal("unexpected response".to_owned())
}

fn http_status(status: StatusCode) -> ProviderError {
    ProviderError::Internal(format!("HTTP {}", status.as_u16()))
}

/// A transport failure, described without `reqwest::Error`'s text, which
/// quotes the URL.
fn transport_error(error: reqwest::Error) -> ProviderError {
    let what = if error.is_timeout() {
        "request timed out"
    } else if error.is_connect() {
        "cannot connect to Il Post"
    } else {
        "request failed"
    };
    ProviderError::Internal(what.to_owned())
}

impl IlPost {
    fn client(&self) -> Result<&reqwest::Client, ProviderError> {
        self.http
            .as_ref()
            .ok_or_else(|| ProviderError::Internal("cannot start the HTTP client".to_owned()))
    }

    /// The base URL plus `segments`, each percent-encoded as one segment.
    fn endpoint(&self, segments: &[&str]) -> Result<Url, ProviderError> {
        let invalid = || ProviderError::Internal("invalid base URL".to_owned());
        let mut url = Url::parse(&self.base_url).map_err(|_| invalid())?;
        url.path_segments_mut()
            .map_err(|_| invalid())?
            .pop_if_empty()
            .extend(segments);
        Ok(url)
    }

    /// Sends the request `build` makes. A 429 waits the retry delay and sends
    /// it again, up to three times, then gives `Limited`.
    async fn send(&self, build: impl Fn() -> RequestBuilder) -> Result<Response, ProviderError> {
        let mut retries = 0;
        loop {
            let response = build().send().await.map_err(transport_error)?;
            if response.status() != StatusCode::TOO_MANY_REQUESTS {
                return Ok(response);
            }
            if retries == MAX_RATE_LIMIT_RETRIES {
                return Err(ProviderError::Limited(format!(
                    "HTTP 429 after {MAX_RATE_LIMIT_RETRIES} retries"
                )));
            }
            retries += 1;
            tokio::time::sleep(self.retry_delay).await;
        }
    }

    /// The cached token for these credentials, or a fresh login. The lock is
    /// held through the login, so two calls never log in at once.
    pub(crate) async fn token(
        &self,
        credentials: &Credentials<'_>,
    ) -> Result<String, ProviderError> {
        let mut cache = self.token.lock().await;
        if let Some(cached) = cache.as_ref()
            && cached.email == credentials.email
            && cached.password == credentials.password
            && Instant::now() < cached.expires
        {
            return Ok(cached.token.clone());
        }
        *cache = None;
        let token = self.login(credentials).await?;
        *cache = Some(CachedToken {
            email: credentials.email.to_owned(),
            password: credentials.password.to_owned(),
            token: token.clone(),
            expires: Instant::now() + TOKEN_TTL,
        });
        Ok(token)
    }

    /// Drops the cached token when it is still `token`.
    async fn forget(&self, token: &str) {
        let mut cache = self.token.lock().await;
        if cache.as_ref().is_some_and(|cached| cached.token == token) {
            *cache = None;
        }
    }

    /// `POST /user/v1/auth/login` with the form `{username, password}` and
    /// neither `Apikey` nor `Token`, as ilpostapi's login. The token is at
    /// `data.data.token` (`auth.py:24`).
    async fn login(&self, credentials: &Credentials<'_>) -> Result<String, ProviderError> {
        let client = self.client()?;
        let url = self.endpoint(&["user", "v1", "auth", "login"])?;
        let form = [
            ("username", credentials.email),
            ("password", credentials.password),
        ];
        let response = self.send(|| client.post(url.clone()).form(&form)).await?;
        let status = response.status();
        if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
            return Err(invalid_credentials());
        }
        if !status.is_success() {
            return Err(http_status(status));
        }
        let body = response.bytes().await.map_err(transport_error)?;
        let answer: Value = serde_json::from_slice(&body).map_err(|_| unexpected_response())?;
        let token = answer
            .pointer("/data/data/token")
            .and_then(Value::as_str)
            .filter(|token| !token.is_empty())
            .ok_or_else(invalid_credentials)?;
        // A token that cannot travel as a header would fail every data call
        // for two hours; refuse it here, where `check` sees it too.
        if HeaderValue::from_str(token).is_err() {
            return Err(unexpected_response());
        }
        Ok(token.to_owned())
    }

    /// One page of `target`. A 401 or 403 drops the token, logs in again and
    /// sends the request once more; the second refusal is final.
    async fn page(
        &self,
        credentials: &Credentials<'_>,
        target: Target<'_>,
        page: u64,
    ) -> Result<Envelope, ProviderError> {
        let client = self.client()?;
        let url = match target {
            Target::List => self.endpoint(&["podcast", "v1", "podcast", ""])?,
            Target::Podcast(id) => {
                if id.is_empty() || id == "." || id == ".." {
                    return Err(ProviderError::BadRequest("unknown podcast".to_owned()));
                }
                self.endpoint(&["podcast", "v1", "podcast", id, ""])?
            }
        };
        let query = [("pg", page), ("hits", PAGE_SIZE)];
        let mut logged_in_again = false;
        loop {
            let token = self.token(credentials).await?;
            let mut token_header =
                HeaderValue::from_str(&token).map_err(|_| unexpected_response())?;
            token_header.set_sensitive(true);
            let response = self
                .send(|| {
                    client
                        .get(url.clone())
                        .query(&query)
                        .header("Apikey", API_KEY)
                        .header("Token", token_header.clone())
                })
                .await?;
            let status = response.status();
            if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
                if !logged_in_again {
                    self.forget(&token).await;
                    logged_in_again = true;
                    continue;
                }
                // The login just succeeded, so a 403 on one podcast concerns
                // that podcast (one the account may not open), not the account.
                return Err(match target {
                    Target::Podcast(id) if status == StatusCode::FORBIDDEN => {
                        ProviderError::BadRequest(format!("forbidden: {id}"))
                    }
                    _ => invalid_credentials(),
                });
            }
            if status == StatusCode::NOT_FOUND && matches!(target, Target::Podcast(_)) {
                return Err(ProviderError::BadRequest("unknown podcast".to_owned()));
            }
            if !status.is_success() {
                return Err(http_status(status));
            }
            let body = response.bytes().await.map_err(transport_error)?;
            return serde_json::from_slice(&body).map_err(|_| unexpected_response());
        }
    }

    /// Reads the pages of `target` in order, `?pg={n}&hits=500`, handing each
    /// page's items to `visit`. It stops when `visit` returns true, a page is
    /// empty, `n × 500 >= head.data.total` (or, without a total, a page is
    /// short), or after ten pages; then one stderr line says how many items
    /// were left unread.
    pub(crate) async fn read_pages(
        &self,
        credentials: &Credentials<'_>,
        target: Target<'_>,
        mut visit: impl FnMut(Vec<Value>) -> bool + Send,
    ) -> Result<(), ProviderError> {
        let mut read: u64 = 0;
        for page in 1..=MAX_PAGES {
            let envelope = self.page(credentials, target, page).await?;
            let total = envelope.total();
            let count = envelope.data.len() as u64;
            read += count;
            if count == 0 || visit(envelope.data) {
                return Ok(());
            }
            let done = match total {
                Some(total) => page * PAGE_SIZE >= total,
                None => count < PAGE_SIZE,
            };
            if done {
                return Ok(());
            }
            if page == MAX_PAGES {
                let total = total.map_or_else(|| "more".to_owned(), |t| t.to_string());
                eprintln!(
                    "ilpost: {}: stopped after {MAX_PAGES} pages, {read} of {total} items read",
                    target.label()
                );
            }
        }
        Ok(())
    }
}
