//! `Sensitive<T>`: a value that never shows up in logs.

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};

/// Length shown in the redaction marker.
pub trait RedactedLen {
    fn redacted_len(&self) -> usize;
}

impl RedactedLen for str {
    fn redacted_len(&self) -> usize {
        self.len()
    }
}
impl RedactedLen for String {
    fn redacted_len(&self) -> usize {
        self.len()
    }
}
impl RedactedLen for &str {
    fn redacted_len(&self) -> usize {
        self.len()
    }
}
impl RedactedLen for Box<str> {
    fn redacted_len(&self) -> usize {
        self.len()
    }
}
impl<T> RedactedLen for Vec<T> {
    fn redacted_len(&self) -> usize {
        self.len()
    }
}
impl<T> RedactedLen for [T] {
    fn redacted_len(&self) -> usize {
        self.len()
    }
}
impl<T: RedactedLen> RedactedLen for Option<T> {
    fn redacted_len(&self) -> usize {
        self.as_ref().map_or(0, RedactedLen::redacted_len)
    }
}

/// Wraps a sensitive value (transcript text, API key, token).
///
/// `Debug` and `Display` print `‹redacted len=N›`; `Serialize` writes
/// `"‹redacted›"` (so it can't leak via JSON logs or the bundle). `Deserialize`
/// is transparent so settings can still be read. Use [`Sensitive::expose`] at
/// the point of use.
#[derive(Clone, Default, PartialEq, Eq, Hash)]
pub struct Sensitive<T>(T);

impl<T> Sensitive<T> {
    pub const fn new(value: T) -> Self {
        Self(value)
    }

    /// Access the real value. Grep-able on purpose.
    pub fn expose(&self) -> &T {
        &self.0
    }

    pub fn into_inner(self) -> T {
        self.0
    }
}

impl<T> From<T> for Sensitive<T> {
    fn from(v: T) -> Self {
        Self(v)
    }
}

impl<T: RedactedLen> fmt::Debug for Sensitive<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "‹redacted len={}›", self.0.redacted_len())
    }
}

impl<T: RedactedLen> fmt::Display for Sensitive<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(self, f)
    }
}

impl<T> Serialize for Sensitive<T> {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(crate::REDACTED)
    }
}

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Sensitive<T> {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        T::deserialize(d).map(Self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CANARY: &str = "KANARIE-7f3a";

    #[test]
    fn never_prints_value() {
        let s = Sensitive::new(CANARY.to_string());
        assert_eq!(format!("{s:?}"), "‹redacted len=12›");
        assert_eq!(format!("{s}"), "‹redacted len=12›");
        assert!(!format!("{:#?}", Some(&s)).contains(CANARY));
        assert!(!serde_json::to_string(&s).unwrap().contains(CANARY));
        assert_eq!(s.expose(), CANARY);
        let back: Sensitive<String> = serde_json::from_str("\"abc\"").unwrap();
        assert_eq!(back.expose(), "abc");
    }

    #[test]
    fn works_in_derived_debug() {
        #[derive(Debug)]
        #[allow(dead_code)]
        struct Req {
            model: &'static str,
            prompt: Sensitive<String>,
        }
        let r = Req { model: "m", prompt: CANARY.to_string().into() };
        let out = format!("{r:?}");
        assert!(out.contains("model: \"m\""));
        assert!(!out.contains(CANARY));
    }
}
