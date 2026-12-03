//! What Il Post's API sends, read leniently.
//!
//! Field names come from ilpostapi (`src/api_client.py`, `src/feeds.py`) and
//! its `example.json`. Every field but `id` is optional and tolerates another
//! JSON type, so one odd field never costs a whole page.

use serde::{Deserialize, Deserializer};
use serde_json::Value;

/// `{"head": {"data": {"total": N, "pg": n, "hits": h}}, "data": [items]}`,
/// for the podcast list and for one podcast's episodes. The items stay raw
/// JSON here and are read one by one, so one unreadable item is skipped
/// instead of failing the page.
#[derive(Deserialize)]
pub(crate) struct Envelope {
    #[serde(default)]
    head: Option<Head>,
    pub(crate) data: Vec<Value>,
}

#[derive(Deserialize)]
struct Head {
    #[serde(default)]
    data: Option<HeadData>,
}

#[derive(Deserialize)]
struct HeadData {
    #[serde(default, deserialize_with = "lenient_count")]
    total: Option<i64>,
}

impl Envelope {
    /// `head.data.total`, when the answer carries a usable one.
    pub(crate) fn total(&self) -> Option<u64> {
        let total = self.head.as_ref()?.data.as_ref()?.total?;
        u64::try_from(total).ok()
    }
}

/// One item of the podcast list (`example.json`'s `data`).
#[derive(Deserialize)]
pub(crate) struct RawPodcast {
    #[serde(deserialize_with = "item_id")]
    pub(crate) id: String,
    #[serde(default, deserialize_with = "lenient_string")]
    pub(crate) title: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub(crate) description: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub(crate) author: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub(crate) image: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub(crate) share_url: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub(crate) url: Option<String>,
}

/// One episode of a podcast (ilpostapi's `tests/test_rss_integration.py`).
#[derive(Deserialize)]
pub(crate) struct RawEpisode {
    #[serde(deserialize_with = "item_id")]
    pub(crate) id: String,
    #[serde(default, deserialize_with = "lenient_string")]
    pub(crate) title: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub(crate) description: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub(crate) content_html: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub(crate) share_url: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub(crate) date: Option<String>,
    #[serde(default, deserialize_with = "lenient_count")]
    pub(crate) milliseconds: Option<i64>,
    #[serde(default, deserialize_with = "lenient_count")]
    pub(crate) size: Option<i64>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub(crate) episode_raw_url: Option<String>,
}

/// An item id: a JSON integer (as Il Post sends it) or a non-empty string.
fn item_id<'de, D: Deserializer<'de>>(deserializer: D) -> Result<String, D::Error> {
    match Value::deserialize(deserializer)? {
        Value::Number(n) if n.is_u64() || n.is_i64() => Ok(n.to_string()),
        Value::String(s) if !s.trim().is_empty() => Ok(s),
        _ => Err(serde::de::Error::custom(
            "an item id must be an integer or a string",
        )),
    }
}

/// A string, or None for null and any other JSON type.
fn lenient_string<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    match Value::deserialize(deserializer)? {
        Value::String(s) => Ok(Some(s)),
        _ => Ok(None),
    }
}

/// `size` and `milliseconds`: no sample shows their JSON type, so a JSON
/// number or a string holding a non-negative integer gives the value, and
/// anything else (null, another string, a negative or fractional number)
/// gives None. The field never fails the item.
pub(crate) fn lenient_count<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<i64>, D::Error> {
    Ok(count_from(&Value::deserialize(deserializer)?))
}

pub(crate) fn count_from(value: &Value) -> Option<i64> {
    match value {
        Value::Number(n) if n.is_f64() => n
            .as_f64()
            .filter(|f| f.is_finite() && *f >= 0.0 && f.fract() == 0.0 && *f < i64::MAX as f64)
            .map(|f| f as i64),
        Value::Number(n) => n.as_i64().filter(|n| *n >= 0),
        Value::String(s) => s.parse::<u64>().ok().and_then(|n| i64::try_from(n).ok()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn counts_from_numbers_and_numeric_strings() {
        assert_eq!(count_from(&json!(1234)), Some(1234));
        assert_eq!(count_from(&json!("1234")), Some(1234));
        assert_eq!(count_from(&json!(1234.0)), Some(1234));
        assert_eq!(count_from(&json!(0)), Some(0));
    }

    #[test]
    fn anything_else_is_no_count() {
        assert_eq!(count_from(&json!(null)), None);
        assert_eq!(count_from(&json!("abc")), None);
        assert_eq!(count_from(&json!("")), None);
        assert_eq!(count_from(&json!("-5")), None);
        assert_eq!(count_from(&json!("12.5")), None);
        assert_eq!(count_from(&json!(-5)), None);
        assert_eq!(count_from(&json!(12.5)), None);
        assert_eq!(count_from(&json!(u64::MAX)), None);
        assert_eq!(count_from(&json!(true)), None);
        assert_eq!(count_from(&json!([1])), None);
    }

    #[test]
    fn an_episode_with_odd_fields_is_still_read() {
        let raw: RawEpisode = serde_json::from_value(json!({
            "id": 7,
            "title": 12,
            "size": "abc",
            "milliseconds": null,
            "date": false,
        }))
        .expect("read");
        assert_eq!(raw.id, "7");
        assert_eq!(raw.title, None);
        assert_eq!(raw.size, None);
        assert_eq!(raw.milliseconds, None);
        assert_eq!(raw.date, None);
    }

    #[test]
    fn an_item_without_a_usable_id_is_not_read() {
        for item in [
            json!({}),
            json!({"id": null}),
            json!({"id": ""}),
            json!({"id": 1.5}),
        ] {
            assert!(serde_json::from_value::<RawPodcast>(item).is_err());
        }
        let raw: RawPodcast = serde_json::from_value(json!({"id": "abc"})).expect("read");
        assert_eq!(raw.id, "abc");
    }

    #[test]
    fn the_total_is_read_leniently() {
        let envelope: Envelope =
            serde_json::from_value(json!({"head": {"data": {"total": "42"}}, "data": []}))
                .expect("read");
        assert_eq!(envelope.total(), Some(42));
        let envelope: Envelope = serde_json::from_value(json!({"data": []})).expect("read");
        assert_eq!(envelope.total(), None);
        assert!(serde_json::from_value::<Envelope>(json!({"head": {}})).is_err());
    }
}
