//! From Il Post's items to the SDK's podcasts and episodes.

use std::cmp::Reverse;
use std::fmt::Write as _;

use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, TimeZone, Utc};
use rpodder_provider_sdk::{ProviderEpisode, ProviderPodcast};

use crate::wire::{RawEpisode, RawPodcast};

/// Il Post's podcasts are in Italian.
const LANGUAGE: &str = "it";
/// Il Post serves mp3 files (ilpostapi's enclosures say `audio/mpeg`).
const MIMETYPE: &str = "audio/mpeg";
/// A date without an offset is Italian winter time, as ilpostapi reads it
/// (`feeds.py:190-192`).
const NAIVE_OFFSET_SECONDS: i32 = 3600;
/// The characters ilpostapi's `_sanitize_url` leaves in a path
/// (`quote(path, safe="/:@!$&'()*+,;=-._~")`), besides ASCII letters and digits.
const PATH_SAFE: &[u8] = b"/:@!$&'()*+,;=-._~";

pub(crate) fn podcast(raw: RawPodcast) -> ProviderPodcast {
    ProviderPodcast {
        id: raw.id,
        title: raw.title.map(decode_entities).unwrap_or_default(),
        description: raw.description.unwrap_or_default(),
        author: non_empty(raw.author.map(decode_entities)),
        image: non_empty(raw.image),
        link: non_empty(raw.share_url).or_else(|| non_empty(raw.url)),
        language: Some(LANGUAGE.to_owned()),
    }
}

pub(crate) fn episode(raw: RawEpisode) -> ProviderEpisode {
    let share_url = non_empty(raw.share_url);
    ProviderEpisode {
        id: raw.id,
        title: raw.title.map(decode_entities).unwrap_or_default(),
        description: non_empty(raw.content_html)
            .or(raw.description)
            .unwrap_or_default(),
        guid: share_url.clone(),
        link: share_url,
        released: raw.date.as_deref().and_then(parse_date),
        duration: raw.milliseconds.map(|ms| ms / 1000),
        filesize: raw.size,
        mimetype: Some(MIMETYPE.to_owned()),
        media: media_url(raw.episode_raw_url),
    }
}

/// The episode's audio URL as `episodes` and `media` return it.
pub(crate) fn media_url(episode_raw_url: Option<String>) -> Option<String> {
    non_empty(episode_raw_url).map(|url| sanitize_url(&url))
}

/// Drops the episodes released before `since` (an undated one is kept) and
/// sorts the rest newest first, undated ones last. Il Post's order is not
/// relied upon.
pub(crate) fn newest_first(
    mut episodes: Vec<ProviderEpisode>,
    since: Option<DateTime<Utc>>,
) -> Vec<ProviderEpisode> {
    if let Some(since) = since {
        episodes.retain(|e| e.released.is_none_or(|released| released >= since));
    }
    // None sorts below every date, so undated episodes end up last; the sort
    // is stable, so ties keep Il Post's order.
    episodes.sort_by_key(|e| Reverse(e.released));
    episodes
}

/// An ISO 8601 date as Python's `datetime.fromisoformat` reads it; a naive
/// one is taken as `+01:00`. None when it does not parse.
pub(crate) fn parse_date(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim();
    if let Ok(date) = DateTime::parse_from_rfc3339(text) {
        return Some(date.with_timezone(&Utc));
    }
    for format in ["%Y-%m-%dT%H:%M:%S%.f%z", "%Y-%m-%d %H:%M:%S%.f%z"] {
        if let Ok(date) = DateTime::parse_from_str(text, format) {
            return Some(date.with_timezone(&Utc));
        }
    }
    let naive = [
        "%Y-%m-%dT%H:%M:%S%.f",
        "%Y-%m-%d %H:%M:%S%.f",
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%d %H:%M",
    ]
    .into_iter()
    .find_map(|format| NaiveDateTime::parse_from_str(text, format).ok())
    .or_else(|| {
        NaiveDate::parse_from_str(text, "%Y-%m-%d")
            .ok()
            .and_then(|day| day.and_hms_opt(0, 0, 0))
    })?;
    let offset = FixedOffset::east_opt(NAIVE_OFFSET_SECONDS)?;
    offset
        .from_local_datetime(&naive)
        .single()
        .map(|date| date.with_timezone(&Utc))
}

/// ilpostapi's `_sanitize_url` (`feeds.py:29-35`): every byte of the path
/// that is not an ASCII letter, a digit or one of [`PATH_SAFE`] is
/// percent-encoded, so `è` becomes `%C3%A8` and a space `%20`. The scheme,
/// host, query and fragment are left as they are. The same URL as ilpostapi's
/// enclosures keeps an episode the same episode for rpodder.
///
/// shortcut: two edge cases differ from Python's `urlparse`/`urlunparse`.
/// Python leaves `;params` on the last path segment unquoted, and drops an
/// empty `?` or `#`. Il Post's CDN URLs have neither; if one did, the cost is
/// one duplicated episode when an ilpostapi feed is adopted.
pub(crate) fn sanitize_url(url: &str) -> String {
    let path_start = match url.find("://") {
        Some(i) => {
            let authority = i + 3;
            url[authority..]
                .find(['/', '?', '#'])
                .map_or(url.len(), |j| authority + j)
        }
        None => 0,
    };
    let path_end = url[path_start..]
        .find(['?', '#'])
        .map_or(url.len(), |j| path_start + j);
    let mut out = String::with_capacity(url.len() + 16);
    out.push_str(&url[..path_start]);
    for &byte in &url.as_bytes()[path_start..path_end] {
        if byte.is_ascii_alphanumeric() || PATH_SAFE.contains(&byte) {
            out.push(char::from(byte));
        } else {
            // Writing to a String cannot fail.
            let _ = write!(out, "%{byte:02X}");
        }
    }
    out.push_str(&url[path_end..]);
    out
}

/// A plain-text field (a title, an author) with its HTML character references
/// decoded once: Il Post's API sends `’` as `&#8217;` and `&` as `&amp;` or
/// `&#038;`. Only references that end with `;` and name a valid character are
/// decoded; anything else is kept as it is. Descriptions are HTML for rpodder
/// and keep their references.
fn decode_entities(text: String) -> String {
    if text.contains('&') {
        html_escape::decode_html_entities(&text).into_owned()
    } else {
        text
    }
}

/// None for a missing, empty or blank string, as Python's `or` treats "".
fn non_empty(value: Option<String>) -> Option<String> {
    value.filter(|s| !s.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utc(text: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(text)
            .expect("a test date")
            .with_timezone(&Utc)
    }

    #[test]
    fn sanitize_url_matches_ilpostapi() {
        // Expected values computed with ilpostapi's `_sanitize_url` (Python 3).
        let cases = [
            (
                "https://cdn.ilpost.it/2026/03/23/caffè … ep4.mp3",
                "https://cdn.ilpost.it/2026/03/23/caff%C3%A8%20%E2%80%A6%20ep4.mp3",
            ),
            (
                "https://cdn.ilpost.it/a b/100%.mp3?x=é y#frag è",
                "https://cdn.ilpost.it/a%20b/100%25.mp3?x=é y#frag è",
            ),
            (
                "https://cdn.ilpost.it/ep1.mp3",
                "https://cdn.ilpost.it/ep1.mp3",
            ),
            (
                "https://www.ilpost.it/up/x[1]{2}|^`\"<>.mp3",
                "https://www.ilpost.it/up/x%5B1%5D%7B2%7D%7C%5E%60%22%3C%3E.mp3",
            ),
            (
                "https://cdn.ilpost.it:8443/€.mp3?q=1",
                "https://cdn.ilpost.it:8443/%E2%82%AC.mp3?q=1",
            ),
            (
                "https://cdn.ilpost.it/a/(b);c=d,e~f_g.mp3",
                "https://cdn.ilpost.it/a/(b);c=d,e~f_g.mp3",
            ),
        ];
        for (raw, expected) in cases {
            assert_eq!(sanitize_url(raw), expected, "{raw}");
        }
    }

    #[test]
    fn dates_with_an_offset() {
        let expected = utc("2026-03-20T07:00:00Z");
        for text in [
            "2026-03-20T08:00:00+01:00",
            "2026-03-20 08:00:00+01:00",
            "2026-03-20T08:00:00+0100",
            "2026-03-20T07:00:00Z",
            " 2026-03-20T08:00:00.000+01:00 ",
        ] {
            assert_eq!(parse_date(text), Some(expected), "{text}");
        }
    }

    #[test]
    fn naive_dates_are_read_as_plus_one() {
        let expected = utc("2026-03-22T09:00:00Z");
        for text in [
            "2026-03-22T10:00:00",
            "2026-03-22 10:00:00",
            "2026-03-22T10:00:00.250",
            "2026-03-22T10:00",
        ] {
            let parsed = parse_date(text).expect(text);
            assert_eq!(parsed.timestamp(), expected.timestamp(), "{text}");
        }
        assert_eq!(parse_date("2026-03-22"), Some(utc("2026-03-21T23:00:00Z")));
    }

    #[test]
    fn bad_dates_are_none() {
        for text in ["", "yesterday", "2026-13-40T00:00:00", "20/03/2026"] {
            assert_eq!(parse_date(text), None, "{text}");
        }
    }

    fn dated(id: &str, released: Option<&str>) -> ProviderEpisode {
        ProviderEpisode {
            id: id.to_owned(),
            title: id.to_owned(),
            description: String::new(),
            guid: None,
            link: None,
            released: released.map(utc),
            duration: None,
            filesize: None,
            mimetype: None,
            media: None,
        }
    }

    fn ids(episodes: &[ProviderEpisode]) -> Vec<&str> {
        episodes.iter().map(|e| e.id.as_str()).collect()
    }

    #[test]
    fn newest_first_sorts_and_keeps_undated_last() {
        let episodes = vec![
            dated("b", Some("2026-03-21T07:00:00Z")),
            dated("x", None),
            dated("a", Some("2026-03-20T07:00:00Z")),
            dated("c", Some("2026-03-22T07:00:00Z")),
        ];
        assert_eq!(
            ids(&newest_first(episodes.clone(), None)),
            ["c", "b", "a", "x"]
        );
        let since = utc("2026-03-21T07:00:00Z");
        assert_eq!(ids(&newest_first(episodes, Some(since))), ["c", "b", "x"]);
    }

    fn raw_episode(value: serde_json::Value) -> RawEpisode {
        serde_json::from_value(value).expect("read")
    }

    fn raw_podcast(value: serde_json::Value) -> RawPodcast {
        serde_json::from_value(value).expect("read")
    }

    #[test]
    fn episode_titles_decode_html_entities() {
        // Titles as Il Post's API sends them (seen in a sync of its podcasts),
        // then named and hexadecimal references.
        let cases = [
            (
                "Ep. 1342 – L&#8217;importanza dei numeri primi e le altre storie di oggi",
                "Ep. 1342 – L’importanza dei numeri primi e le altre storie di oggi",
            ),
            (
                "Alta Resa &#8211; Speciale GTA6",
                "Alta Resa – Speciale GTA6",
            ),
            (
                "Cosa pensiamo di H&#038;M cioè Harry e Meghan",
                "Cosa pensiamo di H&M cioè Harry e Meghan",
            ),
            ("Tamarrate &amp; sgommate", "Tamarrate & sgommate"),
            (
                "Ep. 171 – Il plurilinguismo è un problema&#8230; o forse no",
                "Ep. 171 – Il plurilinguismo è un problema… o forse no",
            ),
            (
                "&#8220;Citazione&#8221; e &quot;altro&quot;&hellip; d&#x2019;oggi",
                "“Citazione” e \"altro\"… d’oggi",
            ),
        ];
        for (title, expected) in cases {
            let raw = raw_episode(serde_json::json!({"id": 1, "title": title}));
            assert_eq!(episode(raw).title, expected, "{title}");
        }
    }

    #[test]
    fn podcast_title_and_author_decode_html_entities() {
        let raw = raw_podcast(serde_json::json!({
            "id": 1,
            "title": "Tamarrate &amp; sgommate",
            "author": "Matteo Bordone &#038; Francesco Costa",
        }));
        let podcast = podcast(raw);
        assert_eq!(podcast.title, "Tamarrate & sgommate");
        assert_eq!(
            podcast.author.as_deref(),
            Some("Matteo Bordone & Francesco Costa")
        );
    }

    #[test]
    fn text_that_is_not_an_entity_is_kept() {
        // A bare `&`, an unknown name, a reference without its `;`, an invalid
        // number; a double-encoded reference is decoded once.
        for (title, expected) in [
            ("Q&A con AT&T", "Q&A con AT&T"),
            (
                "&nonesiste; e &amp senza punto e virgola",
                "&nonesiste; e &amp senza punto e virgola",
            ),
            ("&#0; e &#xZZ;", "&#0; e &#xZZ;"),
            ("L&amp;#8217;eco", "L&#8217;eco"),
        ] {
            let raw = raw_episode(serde_json::json!({"id": 1, "title": title}));
            assert_eq!(episode(raw).title, expected, "{title}");
        }
    }

    #[test]
    fn descriptions_keep_their_html() {
        // Descriptions are HTML for rpodder: its feed sends them as such and
        // its web UI reads them through the DOM, which decodes the entities.
        // Decoding them here would turn `&lt;` into markup.
        let html = "<p>L&#8217;HTML &amp; il codice &lt;b&gt;</p>";
        let raw = raw_episode(serde_json::json!({"id": 1, "content_html": html}));
        assert_eq!(episode(raw).description, html);
        let raw = raw_episode(serde_json::json!({"id": 1, "description": html}));
        assert_eq!(episode(raw).description, html);
        let raw = raw_podcast(serde_json::json!({"id": 1, "description": html}));
        assert_eq!(podcast(raw).description, html);
    }

    #[test]
    fn link_falls_back_to_url() {
        let raw: RawPodcast = serde_json::from_value(serde_json::json!({
            "id": 1, "title": "T", "share_url": "", "url": "https://www.ilpost.it/p",
        }))
        .expect("read");
        assert_eq!(
            podcast(raw).link.as_deref(),
            Some("https://www.ilpost.it/p")
        );
    }
}
