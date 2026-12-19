//! JSON conventions shared by every response, so they match what Jackson wrote.
//!
//! - Field names are camelCase: put `#[serde(rename_all = "camelCase")]` on every DTO.
//! - Nulls are omitted (`default-property-inclusion: non_null`): put
//!   `#[serde(skip_serializing_if = "Option::is_none")]` on optional fields.
//! - Unknown request properties are ignored: serde's default, never add `deny_unknown_fields`.
//! - An `Instant` is ISO-8601 in UTC with a `Z` and only as many fractional digits as needed in
//!   groups of three (`2026-08-14T09:12:44Z`, `…44.120Z`, `…44.123456Z`): use [`instant`] /
//!   [`instant_opt`] with `#[serde(with = "…")]`, or [`format_instant`].
//! - Enums travel as their Java constant names (`SUPER_ADMIN`): `#[serde(rename_all = "SCREAMING_SNAKE_CASE")]`.

use chrono::{DateTime, SecondsFormat, Utc};

/// `Instant.toString()`.
pub fn format_instant(at: &DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::AutoSi, true)
}

/// `#[serde(with = "janus_core::json::instant")]` on a `DateTime<Utc>`.
pub mod instant {
    use chrono::{DateTime, Utc};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(at: &DateTime<Utc>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&super::format_instant(at))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<DateTime<Utc>, D::Error> {
        let raw = String::deserialize(d)?;
        DateTime::parse_from_rfc3339(&raw)
            .map(|t| t.with_timezone(&Utc))
            .map_err(serde::de::Error::custom)
    }
}

/// `#[serde(with = "janus_core::json::instant_opt", default, skip_serializing_if = "Option::is_none")]`
/// on an `Option<DateTime<Utc>>`.
pub mod instant_opt {
    use chrono::{DateTime, Utc};
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(at: &Option<DateTime<Utc>>, s: S) -> Result<S::Ok, S::Error> {
        match at {
            Some(at) => s.serialize_str(&super::format_instant(at)),
            None => s.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<DateTime<Utc>>, D::Error> {
        let raw = Option::<String>::deserialize(d)?;
        raw.map(|raw| {
            DateTime::parse_from_rfc3339(&raw)
                .map(|t| t.with_timezone(&Utc))
                .map_err(serde::de::Error::custom)
        })
        .transpose()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;

    #[test]
    fn instants_print_like_java() {
        let whole = Utc.with_ymd_and_hms(2026, 8, 14, 9, 12, 44).unwrap();
        assert_eq!(format_instant(&whole), "2026-08-14T09:12:44Z");
        let millis = whole + chrono::Duration::milliseconds(120);
        assert_eq!(format_instant(&millis), "2026-08-14T09:12:44.120Z");
        let micros = whole + chrono::Duration::microseconds(123_456);
        assert_eq!(format_instant(&micros), "2026-08-14T09:12:44.123456Z");
    }
}
