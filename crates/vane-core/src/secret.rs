//! Redacting string wrapper for tokens, cookies, API keys and passwords.

use std::fmt;

/// The exact text every formatting path emits instead of the secret.
pub const REDACTED: &str = "[REDACTED]";

/// A string whose `Debug` and `Display` implementations always print
/// [`REDACTED`] (AGENTS.md §3). The value can only be read through
/// [`SecretString::expose`], which makes accidental logging a code-review-visible
/// event. Deliberately **not** `Serialize` so secrets cannot leak through
/// generic JSON paths.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct SecretString(Box<str>);

impl SecretString {
    /// Wrap a secret. No validation — emptiness is a domain concern.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into().into_boxed_str())
    }

    /// Read the secret in the clear. Call sites must never log the result.
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Whether the secret is empty.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Length in bytes of the secret (safe to log).
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn debug_and_display_are_redacted() {
        let s = SecretString::new("super-secret-token");
        assert_eq!(format!("{s:?}"), "[REDACTED]");
        assert_eq!(format!("{s}"), "[REDACTED]");
        assert_eq!(format!("{s:.5}"), "[REDACTED]");
        let wrapped = format!("{:?}", vec![s.clone()]);
        assert!(!wrapped.contains("super-secret-token"));
        assert!(!format!("{s:?} {s}").contains("secret"));
    }

    #[test]
    fn expose_is_the_only_clear_text_access() {
        let s = SecretString::new("abc");
        assert_eq!(s.expose(), "abc");
        assert_eq!(s.len(), 3);
        assert!(!s.is_empty());
        assert!(SecretString::default().is_empty());
    }
}
