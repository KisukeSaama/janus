//! What makes a console password acceptable (`security/PasswordPolicy.java`): the bootstrap
//! password at startup, and every password set from the console.

use crate::error::ApiError;

pub const MIN_LENGTH: usize = 8;

/// Every value the repository ships as an example.
const FORBIDDEN: [&str; 7] = [
    "change-me-in-production",
    "admin",
    "password",
    "changeme",
    "janus",
    "replace-with-a-long-random-value",
    "replace-with-a-long-random-value-9!",
];

/// `Ok`, or the sentence Java threw as `IllegalArgumentException`.
pub fn check_password(username: &str, password: &str) -> Result<(), String> {
    if password.trim().is_empty() {
        return Err("A password is required".into());
    }
    // Java counts UTF-16 units.
    if password.encode_utf16().count() < MIN_LENGTH {
        return Err(format!("A password must be at least {MIN_LENGTH} characters"));
    }
    if FORBIDDEN.contains(&password.to_lowercase().as_str()) {
        return Err("That password is a well-known placeholder and must be replaced".into());
    }
    if password.to_lowercase() == username.to_lowercase() {
        return Err("A password must differ from the username".into());
    }
    let (mut lower, mut upper, mut digit) = (false, false, false);
    for c in password.chars() {
        if c.is_lowercase() {
            lower = true;
        } else if c.is_uppercase() {
            upper = true;
        } else if c.is_numeric() {
            digit = true;
        }
    }
    let mut missing = Vec::new();
    if !lower {
        missing.push("a lower-case letter");
    }
    if !upper {
        missing.push("an upper-case letter");
    }
    if !digit {
        missing.push("a digit");
    }
    if !missing.is_empty() {
        return Err(format!("A password must contain {}", missing.join(", ")));
    }
    Ok(())
}

/// [`check_password`] as the 400 `bad_request` the console receives.
pub fn require_acceptable(username: &str, password: &str) -> Result<(), ApiError> {
    check_password(username, password).map_err(ApiError::bad_request)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_what_java_refuses() {
        assert_eq!(check_password("kisuke", " ").unwrap_err(), "A password is required");
        assert_eq!(check_password("kisuke", "Ab1").unwrap_err(), "A password must be at least 8 characters");
        assert!(check_password("kisuke", "Change-Me-In-Production").unwrap_err().contains("placeholder"));
        assert_eq!(check_password("Kisuke12", "kISUKE12").unwrap_err(), "A password must differ from the username");
        assert_eq!(
            check_password("kisuke", "alllowercase").unwrap_err(),
            "A password must contain an upper-case letter, a digit"
        );
        assert!(check_password("kisuke", "Sturdy-Passw0rd").is_ok());
        assert!(check_password("kisuke", "Ünïcödé9x").is_ok());
    }
}
