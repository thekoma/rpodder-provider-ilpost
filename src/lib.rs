//! Il Post podcasts for rpodder.
//!
//! [`IlPost`] implements the SDK's [`Provider`] against Il Post's podcast API,
//! the one ilpostapi reads. rpodder compiles it in behind its
//! `provider-ilpost` feature; the `rpodder-provider-ilpost` binary serves the
//! same provider over stdio, as an external plugin.
//!
//! The account's email and password arrive in the [`Config`] of every call.
//! They, the login token and the response bodies never reach an error text or
//! a log line: stderr lines carry podcast ids and counts only.

mod http;
mod map;
mod wire;

use std::collections::HashSet;
use std::time::Duration;

use chrono::{DateTime, Utc};
use rpodder_provider_sdk::{
    Config, ConfigField, Describe, FieldKind, Media, MediaRequest, Provider, ProviderEpisode,
    ProviderError, ProviderPodcast, icon_data_uri,
};
use serde_json::Value;
use tokio::sync::Mutex;

use crate::http::{CachedToken, Credentials, Target};
use crate::wire::{RawEpisode, RawPodcast};

/// Il Post's API.
const DEFAULT_BASE_URL: &str = "https://api-prod.ilpost.it";
/// The wait before retrying a request that got a 429.
const DEFAULT_RETRY_DELAY: Duration = Duration::from_secs(10);
/// The timeout of each HTTP request.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);

const USER_AGENT: &str = concat!(
    "rpodder-provider-ilpost/",
    env!("CARGO_PKG_VERSION"),
    " (+https://github.com/thekoma/rpodder-provider-ilpost)"
);

/// The Il Post provider. It keeps one login token, for 2 hours, and reuses it
/// only for the same email and password. It has no `Debug`, since it holds
/// the password next to the token.
pub struct IlPost {
    /// None when the HTTP client could not be built; every call then fails
    /// with `Internal` instead of panicking inside rpodder.
    http: Option<reqwest::Client>,
    base_url: String,
    retry_delay: Duration,
    token: Mutex<Option<CachedToken>>,
}

impl IlPost {
    /// A provider for Il Post's API. The credentials come with each call.
    pub fn new() -> Self {
        let http = reqwest::Client::builder()
            .user_agent(USER_AGENT)
            .timeout(REQUEST_TIMEOUT)
            .build()
            .ok();
        Self {
            http,
            base_url: DEFAULT_BASE_URL.to_owned(),
            retry_delay: DEFAULT_RETRY_DELAY,
            token: Mutex::new(None),
        }
    }

    /// Another API address, for tests.
    pub fn with_base_url(mut self, url: impl Into<String>) -> Self {
        self.base_url = url.into();
        self
    }

    /// Another wait after a 429, for tests.
    pub fn with_retry_delay(mut self, delay: Duration) -> Self {
        self.retry_delay = delay;
        self
    }
}

impl Default for IlPost {
    fn default() -> Self {
        Self::new()
    }
}

fn describe() -> Describe {
    let field = |key: &str, label: &str, kind: FieldKind| ConfigField {
        key: key.to_owned(),
        label: label.to_owned(),
        kind,
        required: true,
        ..ConfigField::default()
    };
    Describe {
        id: "ilpost".to_owned(),
        name: "Il Post".to_owned(),
        version: env!("CARGO_PKG_VERSION").to_owned(),
        config_version: 1,
        config: vec![
            field("email", "Email", FieldKind::Text),
            field("password", "Password", FieldKind::Secret),
        ],
        icon: Some(icon_data_uri(
            "image/png",
            include_bytes!("../assets/icon.png"),
        )),
        ..Describe::default()
    }
}

/// Items of one call that could not be read (no usable `id`), reported as
/// one stderr line with the count.
struct Skipped {
    label: String,
    count: usize,
}

impl Skipped {
    fn new(target: Target<'_>) -> Self {
        Self {
            label: target.label().to_owned(),
            count: 0,
        }
    }

    fn report(&self) {
        if self.count > 0 {
            eprintln!(
                "ilpost: {}: skipped {} items without a usable id",
                self.label, self.count
            );
        }
    }
}

/// Reads one raw item, counting it in `skipped` when it cannot be read.
fn read_item<T: serde::de::DeserializeOwned>(item: Value, skipped: &mut Skipped) -> Option<T> {
    let read = serde_json::from_value(item).ok();
    if read.is_none() {
        skipped.count += 1;
    }
    read
}

#[async_trait::async_trait]
impl Provider for IlPost {
    fn describe(&self) -> Describe {
        describe()
    }

    /// A login, cached or fresh.
    async fn check(&self, config: &Config) -> Result<(), ProviderError> {
        let credentials = Credentials::from_config(config)?;
        self.token(&credentials).await.map(drop)
    }

    /// `GET /podcast/v1/podcast/`, every page, in Il Post's order. A podcast
    /// listed twice (the list moved between two pages) is kept once.
    async fn podcasts(&self, config: &Config) -> Result<Vec<ProviderPodcast>, ProviderError> {
        let credentials = Credentials::from_config(config)?;
        let mut skipped = Skipped::new(Target::List);
        let mut seen = HashSet::new();
        let mut podcasts = Vec::new();
        self.read_pages(&credentials, Target::List, |items| {
            for item in items {
                if let Some(raw) = read_item::<RawPodcast>(item, &mut skipped)
                    && seen.insert(raw.id.clone())
                {
                    podcasts.push(map::podcast(raw));
                }
            }
            false
        })
        .await?;
        skipped.report();
        Ok(podcasts)
    }

    /// `GET /podcast/v1/podcast/{podcast}/`, every page; then the episodes
    /// released before `since` are dropped (undated ones are kept) and the
    /// rest sorted newest first.
    async fn episodes(
        &self,
        config: &Config,
        podcast: &str,
        since: Option<DateTime<Utc>>,
    ) -> Result<Vec<ProviderEpisode>, ProviderError> {
        let credentials = Credentials::from_config(config)?;
        let target = Target::Podcast(podcast);
        let mut skipped = Skipped::new(target);
        let mut seen = HashSet::new();
        let mut episodes = Vec::new();
        self.read_pages(&credentials, target, |items| {
            for item in items {
                if let Some(raw) = read_item::<RawEpisode>(item, &mut skipped)
                    && seen.insert(raw.id.clone())
                {
                    episodes.push(map::episode(raw));
                }
            }
            false
        })
        .await?;
        skipped.report();
        Ok(map::newest_first(episodes, since))
    }

    /// The podcast's episodes are paged until `episode` is found; the answer
    /// is its audio URL, the one `episodes` returns. Nothing is written to
    /// `request.dest`.
    async fn media(&self, config: &Config, request: &MediaRequest) -> Result<Media, ProviderError> {
        let (podcast, episode) = (request.podcast.as_str(), request.episode.as_str());
        let credentials = Credentials::from_config(config)?;
        let target = Target::Podcast(podcast);
        let mut skipped = Skipped::new(target);
        let mut found = None;
        self.read_pages(&credentials, target, |items| {
            for item in items {
                if let Some(raw) = read_item::<RawEpisode>(item, &mut skipped)
                    && raw.id == episode
                {
                    found = Some(map::media_url(raw.episode_raw_url));
                    return true;
                }
            }
            false
        })
        .await?;
        skipped.report();
        match found {
            Some(Some(url)) => Ok(Media::Url {
                url,
                expires_at: None,
            }),
            // Listed, but without an audio URL.
            Some(None) => Err(ProviderError::Unsupported),
            None => Err(ProviderError::BadRequest("unknown episode".to_owned())),
        }
    }
}

#[cfg(test)]
mod tests {
    use rpodder_provider_sdk::{parse_icon, validate_describe};

    use super::*;

    #[test]
    fn describe_follows_the_contract() {
        let d = IlPost::new().describe();
        validate_describe(&d).expect("a valid describe");
        assert_eq!(d.id, "ilpost");
        assert_eq!(d.name, "Il Post");
        assert_eq!(d.version, env!("CARGO_PKG_VERSION"));
        assert_eq!(d.contract, 1);
        assert_eq!(d.config_version, 1);
        let fields: Vec<_> = d
            .config
            .iter()
            .map(|f| (f.key.as_str(), f.label.as_str(), f.kind, f.required))
            .collect();
        assert_eq!(
            fields,
            [
                ("email", "Email", FieldKind::Text, true),
                ("password", "Password", FieldKind::Secret, true),
            ]
        );
    }

    #[test]
    fn describe_declares_a_png_icon() {
        let icon = IlPost::new().describe().icon.expect("an icon");
        let parsed = parse_icon(&icon).expect("rpodder accepts the icon");
        assert_eq!(parsed.content_type, "image/png");
    }

    #[test]
    fn the_user_agent_names_the_plugin() {
        assert_eq!(
            USER_AGENT,
            format!(
                "rpodder-provider-ilpost/{} (+https://github.com/thekoma/rpodder-provider-ilpost)",
                env!("CARGO_PKG_VERSION")
            )
        );
    }
}
