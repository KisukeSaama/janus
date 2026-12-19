//! Bean Validation, by hand: collect field errors, then answer them all at once as
//! `validation_failed` with an `errors` member (`MethodArgumentNotValidException` in Java).
//!
//! ```ignore
//! let mut v = Validator::new();
//! v.not_blank("username", body.username.as_deref())
//!  .size("username", body.username.as_deref(), 0, 60);
//! v.finish()?;
//! ```
//!
//! The default messages are Hibernate Validator's, so the console shows the same sentences. Where a
//! Java constraint carries its own `message = "…"`, pass it with [`Validator::check`]. The first
//! error recorded for a field wins, like the Java collector's `(a, b) -> a`.

use std::collections::BTreeMap;

use regex::Regex;

use crate::error::ApiError;

#[derive(Debug, Default)]
pub struct Validator {
    errors: BTreeMap<String, String>,
}

impl Validator {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records `message` against `field` unless the field already has one.
    pub fn add(&mut self, field: impl Into<String>, message: impl Into<String>) -> &mut Self {
        self.errors.entry(field.into()).or_insert_with(|| message.into());
        self
    }

    /// Records `message` when `ok` is false.
    pub fn check(&mut self, field: &str, ok: bool, message: &str) -> &mut Self {
        if !ok {
            self.add(field, message);
        }
        self
    }

    /// `@NotBlank`: present and not only whitespace.
    pub fn not_blank(&mut self, field: &str, value: Option<&str>) -> &mut Self {
        let ok = value.is_some_and(|v| !v.trim().is_empty());
        self.check(field, ok, "must not be blank")
    }

    /// `@NotNull`.
    pub fn not_null<T>(&mut self, field: &str, value: &Option<T>) -> &mut Self {
        self.check(field, value.is_some(), "must not be null")
    }

    /// `@Size(min, max)` on a string, counted in UTF-16 units like Java. Absent passes.
    pub fn size(&mut self, field: &str, value: Option<&str>, min: usize, max: usize) -> &mut Self {
        if let Some(v) = value {
            let len = v.encode_utf16().count();
            if len < min || len > max {
                self.add(field, format!("size must be between {min} and {max}"));
            }
        }
        self
    }

    /// `@Size(min, max)` on a collection. Absent passes.
    pub fn count<T>(&mut self, field: &str, value: Option<&[T]>, min: usize, max: usize) -> &mut Self {
        if let Some(v) = value
            && (v.len() < min || v.len() > max)
        {
            self.add(field, format!("size must be between {min} and {max}"));
        }
        self
    }

    /// `@Min(value)`. Absent passes.
    pub fn min(&mut self, field: &str, value: Option<i64>, min: i64) -> &mut Self {
        if value.is_some_and(|v| v < min) {
            self.add(field, format!("must be greater than or equal to {min}"));
        }
        self
    }

    /// `@Max(value)`. Absent passes.
    pub fn max(&mut self, field: &str, value: Option<i64>, max: i64) -> &mut Self {
        if value.is_some_and(|v| v > max) {
            self.add(field, format!("must be less than or equal to {max}"));
        }
        self
    }

    /// `@Positive`. Absent passes.
    pub fn positive(&mut self, field: &str, value: Option<i64>) -> &mut Self {
        if value.is_some_and(|v| v <= 0) {
            self.add(field, "must be greater than 0");
        }
        self
    }

    /// `@PositiveOrZero`. Absent passes.
    pub fn positive_or_zero(&mut self, field: &str, value: Option<i64>) -> &mut Self {
        if value.is_some_and(|v| v < 0) {
            self.add(field, "must be greater than or equal to 0");
        }
        self
    }

    /// `@Pattern(regexp)`: the whole value must match. Absent passes. `regexp` is quoted in the
    /// default message, as Hibernate does; pass the Java source text.
    pub fn pattern(&mut self, field: &str, value: Option<&str>, regex: &Regex, regexp: &str) -> &mut Self {
        if let Some(v) = value {
            let whole = regex.find(v).is_some_and(|m| m.start() == 0 && m.end() == v.len());
            if !whole {
                self.add(field, format!("must match \"{regexp}\""));
            }
        }
        self
    }

    /// `@Email`: Hibernate's check is lenient; this accepts `local@domain` with no spaces.
    pub fn email(&mut self, field: &str, value: Option<&str>) -> &mut Self {
        if let Some(v) = value
            && !v.is_empty()
            && !looks_like_email(v)
        {
            self.add(field, "must be a well-formed email address");
        }
        self
    }

    pub fn is_empty(&self) -> bool {
        self.errors.is_empty()
    }

    pub fn into_errors(self) -> BTreeMap<String, String> {
        self.errors
    }

    /// `Ok(())`, or the `validation_failed` problem naming every field.
    pub fn finish(self) -> Result<(), ApiError> {
        if self.errors.is_empty() { Ok(()) } else { Err(ApiError::validation(self.errors)) }
    }
}

fn looks_like_email(v: &str) -> bool {
    let Some((local, domain)) = v.rsplit_once('@') else { return false };
    !local.is_empty()
        && !domain.is_empty()
        && !v.chars().any(char::is_whitespace)
        && !domain.starts_with('.')
        && !domain.ends_with('.')
        && !domain.contains("..")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_every_field_and_keeps_the_first_message() {
        let mut v = Validator::new();
        v.not_blank("username", Some("  "))
            .size("username", Some("  "), 3, 60)
            .not_blank("password", None)
            .email("email", Some("nope"))
            .min("limit", Some(-1), 0);
        let errors = v.into_errors();
        assert_eq!(errors["username"], "must not be blank");
        assert_eq!(errors["password"], "must not be blank");
        assert_eq!(errors["email"], "must be a well-formed email address");
        assert_eq!(errors["limit"], "must be greater than or equal to 0");
    }

    #[test]
    fn pattern_must_match_whole_value() {
        let re = Regex::new("[a-z]+").unwrap();
        let mut v = Validator::new();
        v.pattern("slug", Some("abc-1"), &re, "[a-z]+");
        assert_eq!(v.into_errors()["slug"], "must match \"[a-z]+\"");
        let mut v = Validator::new();
        v.pattern("slug", Some("abc"), &re, "[a-z]+");
        assert!(v.finish().is_ok());
    }
}
