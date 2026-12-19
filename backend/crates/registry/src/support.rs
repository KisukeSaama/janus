//! Small things every part of the registry needs.

use chrono::{DateTime, SubsecRound, Utc};
use janus_core::validation::Validator;

/// `Instant.now()` as PostgreSQL will hold it: microseconds, so a response written before the row
/// is read back says the same thing as the row.
pub(crate) fn now() -> DateTime<Utc> {
    Utc::now().trunc_subsecs(6)
}

/// `@Pattern(regexp = "[^\\p{Cntrl}]*", message = "must not contain control characters")`.
/// Java's `\p{Cntrl}` is the ASCII control range and DEL.
pub(crate) fn no_control(v: &mut Validator, field: &str, value: Option<&str>) {
    let ok = value.is_none_or(|s| !s.chars().any(|c| c <= '\u{1f}' || c == '\u{7f}'));
    v.check(field, ok, "must not contain control characters");
}

/// Java's `String.isBlank()` on a nullable reference.
pub(crate) fn is_blank(value: Option<&str>) -> bool {
    value.is_none_or(|v| v.trim().is_empty())
}

/// `value == null || value.isBlank() ? null : value.trim()`.
pub(crate) fn blank_to_null(value: Option<&str>) -> Option<String> {
    value.filter(|v| !v.trim().is_empty()).map(|v| crate::grants::scope::java_trim(v).to_string())
}
