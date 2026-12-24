//! Timestamps on the wire: RFC 3339 in UTC with millisecond precision and a
//! `Z`, for example `2026-12-03T01:02:03.123Z` (README, Time).
//!
//! Fields hold `DateTime<Utc>` and use `#[serde(with = "crate::time::ts")]`
//! (or `ts_opt` for an optional one). Reading accepts any RFC 3339 time and
//! converts it to UTC; writing always produces the canonical form, cutting
//! anything finer than a millisecond.

use chrono::{DateTime, SecondsFormat, Utc};

/// The canonical wire form of a timestamp.
pub fn format_ts(t: &DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Read an RFC 3339 timestamp in any offset, as UTC.
pub fn parse_ts(s: &str) -> Result<DateTime<Utc>, chrono::ParseError> {
    DateTime::parse_from_rfc3339(s).map(|t| t.with_timezone(&Utc))
}

/// Serde for a required timestamp field.
pub mod ts {
    use chrono::{DateTime, Utc};
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::tagged::Text;

    /// Write the canonical form.
    pub fn serialize<S: Serializer>(t: &DateTime<Utc>, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&super::format_ts(t))
    }

    /// Read any RFC 3339 time.
    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<DateTime<Utc>, D::Error> {
        let Text(s) = Text::deserialize(deserializer)?;
        super::parse_ts(&s).map_err(serde::de::Error::custom)
    }
}

/// Serde for an optional timestamp field. Use with
/// `#[serde(default, skip_serializing_if = "Option::is_none", with = "crate::time::ts_opt")]`.
pub mod ts_opt {
    use chrono::{DateTime, Utc};
    use serde::{Deserialize, Deserializer, Serializer};

    use crate::tagged::Text;

    /// Write the canonical form; `None` is skipped by the field attribute.
    pub fn serialize<S: Serializer>(t: &Option<DateTime<Utc>>, serializer: S) -> Result<S::Ok, S::Error> {
        match t {
            Some(t) => serializer.serialize_str(&super::format_ts(t)),
            None => serializer.serialize_none(),
        }
    }

    /// Read any RFC 3339 time; `null` is absent.
    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<DateTime<Utc>>, D::Error> {
        match Option::<Text<'de>>::deserialize(deserializer)? {
            Some(Text(s)) => super::parse_ts(&s).map(Some).map_err(serde::de::Error::custom),
            None => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use serde::{Deserialize, Serialize};

    #[derive(Debug, PartialEq, Serialize, Deserialize)]
    struct T {
        #[serde(with = "crate::time::ts")]
        at: DateTime<Utc>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            with = "crate::time::ts_opt"
        )]
        until: Option<DateTime<Utc>>,
    }

    #[test]
    fn written_with_milliseconds_and_z() {
        let at = Utc.with_ymd_and_hms(2026, 12, 3, 1, 2, 3).unwrap();
        assert_eq!(format_ts(&at), "2026-12-03T01:02:03.000Z");
        let fine = at + chrono::Duration::nanoseconds(123_456_789);
        assert_eq!(format_ts(&fine), "2026-12-03T01:02:03.123Z");
    }

    #[test]
    fn any_offset_reads_as_utc() {
        let t: T = serde_json::from_str(r#"{"at": "2026-12-03T03:02:03.5+02:00"}"#).unwrap();
        assert_eq!(
            serde_json::to_string(&t).unwrap(),
            r#"{"at":"2026-12-03T01:02:03.500Z"}"#
        );
        assert!(serde_json::from_str::<T>(r#"{"at": "2026-12-03 01:02:03"}"#).is_err());
    }

    #[test]
    fn null_optional_reads_absent_and_is_not_written() {
        let t: T = serde_json::from_str(r#"{"at": "2026-12-03T01:02:03.123Z", "until": null}"#).unwrap();
        assert_eq!(t.until, None);
        assert_eq!(
            serde_json::to_string(&t).unwrap(),
            r#"{"at":"2026-12-03T01:02:03.123Z"}"#
        );
    }
}
