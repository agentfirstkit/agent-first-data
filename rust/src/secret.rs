//! A credential held in process memory: [`SecretString`], and the one explicit
//! exit for a payload that has to carry it, [`serialize_exposed`].
//!
//! Two mechanisms keep a secret out of places it does not belong, and they do
//! not overlap. A field name ending in `_secret` keeps the value out of
//! structured output and logs in every language this crate supports; that is a
//! rule about rendering. [`SecretString`] is a Rust type, and it governs what
//! the process does with the value while holding it: it cannot be printed,
//! serialized, or compared in variable time, and its memory is wiped when it is
//! dropped. Use both: `token_secret: SecretString`.

use std::fmt;

use serde::de::{self, Deserialize, Deserializer, Unexpected, Visitor};
use serde::ser::{Serialize, Serializer};
use zeroize::{Zeroize, ZeroizeOnDrop};

/// A string that cannot be printed, serialized, or compared by accident, and
/// whose memory is wiped when it is dropped.
///
/// # What the type promises
///
/// - `Debug` and `Display` render `***`, including inside a derived `Debug` of
///   the struct that holds it.
/// - There is no `Serialize`. A payload that genuinely sends the value names
///   that with `#[serde(serialize_with = "agent_first_data::secret::serialize_exposed")]`,
///   and code that needs the text calls [`SecretString::expose_secret`]. Both
///   are greppable in review in a way that `format!("{value}")` is not.
/// - There is no `PartialEq`. The derived `==` returns at the first differing
///   byte, which is a timing side channel; compare with
///   [`SecretString::ct_eq`].
/// - `Deserialize` accepts only a string, and a value of any other type is
///   rejected without being quoted in the error, so a numeric PIN does not end
///   up in a log line. In YAML an unquoted `0123` is an integer by the time it
///   arrives, so it is rejected too: numeric-looking secrets are quoted there.
/// - Dropping the value zeroes the buffer it owns. Every clone is a separate
///   buffer and is zeroed separately.
///
/// # Where the wiping stops
///
/// Only the buffer this value owns is wiped. A constructor takes over the
/// caller's `String` without copying it, but any copy the caller made before
/// that — the raw request body, an environment block, a buffer that grew by
/// reallocation and left its old allocation behind — is outside the type's
/// reach. During deserialization the same holds for buffers the format keeps
/// for itself: an escape-decoding scratch buffer, or the `Content` that
/// `#[serde(flatten)]` and untagged enums replay. The type offers no way to
/// mutate or grow the value, so it never reallocates one of its own buffers.
///
/// # What it deliberately does not have
///
/// No `Deref<Target = str>` or `AsRef<str>`, which would let the text flow out
/// without saying so; no `into_inner`, which would hand out a buffer the drop
/// no longer wipes (write `expose_secret().to_owned()` instead, visibly); no
/// `Default`, which would let `#[serde(default)]` invent an empty credential;
/// no `Hash`, which would make a credential a map key; no `len`, because a
/// length check is a boundary that calls [`SecretString::expose_secret`].
#[derive(Clone)]
pub struct SecretString(String);

impl SecretString {
    /// Take over `value`'s buffer. A `String` is moved, not copied.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The value itself. Call this at the boundary that needs it — the header
    /// being signed, the connection being opened — and nowhere else.
    #[must_use]
    pub fn expose_secret(&self) -> &str {
        &self.0
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Compare in time that does not depend on where the values differ.
    ///
    /// The length is not hidden: values of different lengths compare unequal
    /// at once. This is the comparison for tokens. A password is not compared
    /// directly at all; compare the outputs of a password hashing function.
    #[must_use]
    pub fn ct_eq(&self, other: &SecretString) -> bool {
        use subtle::ConstantTimeEq as _;
        self.0.as_bytes().ct_eq(other.0.as_bytes()).into()
    }
}

impl Drop for SecretString {
    fn drop(&mut self) {
        self.0.zeroize();
    }
}

impl Zeroize for SecretString {
    fn zeroize(&mut self) {
        self.0.zeroize();
    }
}

impl ZeroizeOnDrop for SecretString {}

impl fmt::Debug for SecretString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("***")
    }
}

impl fmt::Display for SecretString {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("***")
    }
}

impl From<String> for SecretString {
    fn from(value: String) -> Self {
        Self(value)
    }
}

// ── Deserialize ─────────────────────────────────────────────────────────────

/// A self-describing text format (JSON, YAML, TOML) is asked for *any* value,
/// so a value of the wrong type reaches the visitor, which rejects it without
/// quoting it. Asked for a string instead, such a format builds the type error
/// itself, and serde's own error quotes booleans, numbers and characters:
/// `invalid type: integer `12345``.
///
/// A format that is not human-readable is asked for a string, because a
/// non-self-describing format (bincode, postcard) cannot answer `any`. What
/// such a format reports for a value of the wrong type is the format's own
/// error, as it is for every other field.
impl<'de> Deserialize<'de> for SecretString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        if deserializer.is_human_readable() {
            deserializer.deserialize_any(SecretStringVisitor)
        } else {
            deserializer.deserialize_string(SecretStringVisitor)
        }
    }
}

struct SecretStringVisitor;

impl SecretStringVisitor {
    /// Serde's `Unexpected` prints the value only for booleans, numbers and
    /// characters; those are the entries that report this instead. The others
    /// (sequence, map, unit, bytes, enum) name only the kind of value already,
    /// and the narrower integer and float entries forward to these.
    fn reject<E: de::Error>(&self) -> E {
        E::invalid_type(Unexpected::Other("a non-string value"), self)
    }
}

impl Visitor<'_> for SecretStringVisitor {
    type Value = SecretString;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a string")
    }

    fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
        Ok(SecretString(value.to_owned()))
    }

    fn visit_string<E: de::Error>(self, value: String) -> Result<Self::Value, E> {
        Ok(SecretString(value))
    }

    fn visit_bool<E: de::Error>(self, _: bool) -> Result<Self::Value, E> {
        Err(self.reject())
    }

    fn visit_i64<E: de::Error>(self, _: i64) -> Result<Self::Value, E> {
        Err(self.reject())
    }

    fn visit_i128<E: de::Error>(self, _: i128) -> Result<Self::Value, E> {
        Err(self.reject())
    }

    fn visit_u64<E: de::Error>(self, _: u64) -> Result<Self::Value, E> {
        Err(self.reject())
    }

    fn visit_u128<E: de::Error>(self, _: u128) -> Result<Self::Value, E> {
        Err(self.reject())
    }

    fn visit_f64<E: de::Error>(self, _: f64) -> Result<Self::Value, E> {
        Err(self.reject())
    }

    fn visit_char<E: de::Error>(self, _: char) -> Result<Self::Value, E> {
        Err(self.reject())
    }
}

// ── Explicit exit ───────────────────────────────────────────────────────────

/// The field shapes [`serialize_exposed`] accepts: [`SecretString`], and any
/// reference to or `Option` of an accepted shape, so `SecretString`,
/// `&SecretString`, `Option<SecretString>` and `Option<&SecretString>` all use
/// the one function. Sealed: no other type can opt in.
pub trait ExposeSerialize: sealed::Sealed {}

mod sealed {
    pub trait Sealed {
        fn serialize_exposed<S: serde::Serializer>(&self, serializer: S)
        -> Result<S::Ok, S::Error>;
    }
}

impl ExposeSerialize for SecretString {}
impl sealed::Sealed for SecretString {
    fn serialize_exposed<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<T: ExposeSerialize + ?Sized> ExposeSerialize for &T {}
impl<T: ExposeSerialize + ?Sized> sealed::Sealed for &T {
    fn serialize_exposed<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (**self).serialize_exposed(serializer)
    }
}

impl<T: ExposeSerialize> ExposeSerialize for Option<T> {}
impl<T: ExposeSerialize> sealed::Sealed for Option<T> {
    fn serialize_exposed<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Some(value) => serializer.serialize_some(&Exposed(value)),
            None => serializer.serialize_none(),
        }
    }
}

struct Exposed<'a, T: ?Sized>(&'a T);

impl<T: ExposeSerialize + ?Sized> Serialize for Exposed<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize_exposed(serializer)
    }
}

/// Write the secret's text into an outgoing payload:
/// `#[serde(serialize_with = "agent_first_data::secret::serialize_exposed")]`.
///
/// This is the serialization counterpart of [`SecretString::expose_secret`]
/// and, like it, the one name a review searches for. Name the field with a
/// `_secret` suffix as well, so AFDATA rendering and logs still show `***`
/// wherever the payload is printed rather than sent.
///
/// # Errors
///
/// Whatever the serializer reports.
pub fn serialize_exposed<T, S>(value: &T, serializer: S) -> Result<S::Ok, S::Error>
where
    T: ExposeSerialize + ?Sized,
    S: Serializer,
{
    sealed::Sealed::serialize_exposed(value, serializer)
}

// ── JSON Schema ─────────────────────────────────────────────────────────────

/// The schema of a string. Secrecy is carried by the `_secret` field name, not
/// by a schema keyword.
#[cfg(feature = "schemars")]
impl schemars::JsonSchema for SecretString {
    fn inline_schema() -> bool {
        String::inline_schema()
    }

    fn schema_name() -> std::borrow::Cow<'static, str> {
        String::schema_name()
    }

    fn schema_id() -> std::borrow::Cow<'static, str> {
        String::schema_id()
    }

    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        String::json_schema(generator)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used, clippy::unwrap_used)]

    use super::*;

    /// Resolves only when `T` does not implement the trait: with an impl, the
    /// `_` below has two candidates and the crate fails to compile.
    macro_rules! assert_not_impl {
        ($ty:ty: $($trait:path),+ $(,)?) => {
            const _: fn() = || {
                trait AmbiguousIfImpl<A> {
                    fn some_item() {}
                }
                impl<T: ?Sized> AmbiguousIfImpl<()> for T {}
                $(
                    {
                        #[allow(dead_code)]
                        struct Invalid;
                        impl<T: ?Sized + $trait> AmbiguousIfImpl<Invalid> for T {}
                    }
                )+
                let _ = <$ty as AmbiguousIfImpl<_>>::some_item;
            };
        };
    }

    assert_not_impl!(SecretString: Serialize);
    assert_not_impl!(SecretString: PartialEq);
    assert_not_impl!(SecretString: Default);
    assert_not_impl!(SecretString: std::hash::Hash);
    assert_not_impl!(SecretString: std::ops::Deref);
    assert_not_impl!(SecretString: AsRef<str>);

    const _: fn() = || {
        fn wiped_on_drop<T: ZeroizeOnDrop + Zeroize>() {}
        wiped_on_drop::<SecretString>();
    };

    /// Including through `{:?}`, which is how a secret reaches a log nobody
    /// meant to write.
    #[test]
    fn a_secret_string_cannot_be_printed_by_accident() {
        let secret = SecretString::new("s3cret");
        assert_eq!(format!("{secret}"), "***");
        assert_eq!(format!("{secret:?}"), "***");
        assert!(!format!("{secret:?} {secret}").contains("s3cret"));
        assert_eq!(secret.expose_secret(), "s3cret");
        // Held inside something else, it stays redacted there too.
        #[derive(Debug)]
        struct Config {
            #[allow(dead_code)]
            token_secret: SecretString,
        }
        let printed = format!(
            "{:?}",
            Config {
                token_secret: secret
            }
        );
        assert!(!printed.contains("s3cret"), "{printed}");
    }

    #[derive(Debug, serde::Deserialize)]
    struct Login {
        password_secret: SecretString,
    }

    #[derive(Debug, serde::Deserialize)]
    struct MaybeLogin {
        password_secret: Option<SecretString>,
    }

    #[test]
    fn a_string_deserializes_including_escapes() {
        let login: Login = serde_json::from_str(r#"{"password_secret":"x"}"#).unwrap();
        assert_eq!(login.password_secret.expose_secret(), "x");
        let login: Login = serde_json::from_str(r#"{"password_secret":"a\"b\\c\u00e9"}"#).unwrap();
        assert_eq!(login.password_secret.expose_secret(), "a\"b\\cé");
        let login: Login =
            serde_json::from_value(serde_json::json!({"password_secret": "v"})).unwrap();
        assert_eq!(login.password_secret.expose_secret(), "v");

        let maybe: MaybeLogin = serde_json::from_str(r#"{"password_secret":null}"#).unwrap();
        assert!(maybe.password_secret.is_none());
        let maybe: MaybeLogin = serde_json::from_str(r#"{"password_secret":"y"}"#).unwrap();
        assert_eq!(
            maybe
                .password_secret
                .as_ref()
                .map(SecretString::expose_secret),
            Some("y")
        );
    }

    /// Every value of the wrong type, from text and from an already-parsed
    /// value, is rejected without the value appearing in the error.
    #[test]
    fn a_value_of_the_wrong_type_is_not_quoted_in_the_error() {
        let cases: &[(&str, &[&str])] = &[
            ("12345", &["12345"]),
            ("-8642", &["8642"]),
            ("13.75", &["13.75", "13."]),
            ("123456789012345678901234567890", &["1234567890"]),
            ("1e3", &["1e3", "1000"]),
            ("true", &["true"]),
            ("false", &["false"]),
            ("[\"hunter2\"]", &["hunter2"]),
            ("{\"pin\":\"hunter2\"}", &["hunter2", "pin"]),
            ("null", &[]),
        ];
        for (raw, needles) in cases {
            let text = format!(r#"{{"password_secret":{raw}}}"#);
            let from_text = serde_json::from_str::<Login>(&text)
                .expect_err(raw)
                .to_string();
            let parsed: serde_json::Value = serde_json::from_str(&text).unwrap();
            let from_value = serde_json::from_value::<Login>(parsed)
                .expect_err(raw)
                .to_string();
            for error in [&from_text, &from_value] {
                for needle in *needles {
                    assert!(!error.contains(needle), "{raw}: {error}");
                }
            }
            // `Option` adds nothing to leak through.
            if *raw != "null" {
                let error = serde_json::from_str::<MaybeLogin>(&text)
                    .expect_err(raw)
                    .to_string();
                for needle in *needles {
                    assert!(!error.contains(needle), "{raw}: {error}");
                }
            }
        }
    }

    /// The entries serde quotes are rejected without quoting even when the
    /// value arrives from a deserializer other than JSON text.
    #[test]
    fn every_quoting_entry_is_covered() {
        use serde::de::IntoDeserializer as _;
        use serde::de::value::Error;

        fn reject<'de, D: Deserializer<'de, Error = Error>>(deserializer: D) -> String {
            SecretString::deserialize(deserializer)
                .expect_err("not a string")
                .to_string()
        }
        let errors = [
            reject(true.into_deserializer()),
            reject(97_i8.into_deserializer()),
            reject(97_i32.into_deserializer()),
            reject(97_i64.into_deserializer()),
            reject(97_i128.into_deserializer()),
            reject(97_u8.into_deserializer()),
            reject(97_u64.into_deserializer()),
            reject(97_u128.into_deserializer()),
            reject(9.75_f32.into_deserializer()),
            reject(9.75_f64.into_deserializer()),
            reject('Z'.into_deserializer()),
        ];
        for error in errors {
            assert_eq!(
                error, "invalid type: a non-string value, expected a string",
                "{error}"
            );
        }
    }

    /// A deserializer that is not human-readable is asked for a string, so a
    /// format that cannot answer "any" still reads the value.
    #[test]
    fn a_format_that_is_not_human_readable_reads_a_string() {
        struct Compact<'a>(&'a str);
        impl<'de> Deserializer<'de> for Compact<'_> {
            type Error = serde::de::value::Error;
            fn is_human_readable(&self) -> bool {
                false
            }
            fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Self::Error> {
                Err(de::Error::custom("not self-describing"))
            }
            fn deserialize_string<V: Visitor<'de>>(
                self,
                visitor: V,
            ) -> Result<V::Value, Self::Error> {
                visitor.visit_string(self.0.to_owned())
            }
            serde::forward_to_deserialize_any! {
                bool i8 i16 i32 i64 i128 u8 u16 u32 u64 u128 f32 f64 char str
                bytes byte_buf option unit unit_struct newtype_struct seq tuple
                tuple_struct map struct enum identifier ignored_any
            }
        }
        let secret = SecretString::deserialize(Compact("t0ken")).unwrap();
        assert_eq!(secret.expose_secret(), "t0ken");
    }

    #[derive(serde::Serialize)]
    struct Issued<'a> {
        #[serde(serialize_with = "serialize_exposed")]
        token_secret: SecretString,
        #[serde(serialize_with = "serialize_exposed")]
        borrowed_secret: &'a SecretString,
        #[serde(
            serialize_with = "serialize_exposed",
            skip_serializing_if = "Option::is_none"
        )]
        refresh_secret: Option<SecretString>,
        #[serde(serialize_with = "serialize_exposed")]
        maybe_borrowed_secret: Option<&'a SecretString>,
    }

    #[test]
    fn serialize_exposed_writes_the_text_for_every_field_shape() {
        let held = SecretString::new("b");
        let issued = Issued {
            token_secret: SecretString::new("a"),
            borrowed_secret: &held,
            refresh_secret: Some(SecretString::new("c")),
            maybe_borrowed_secret: Some(&held),
        };
        assert_eq!(
            serde_json::to_value(&issued).unwrap(),
            serde_json::json!({
                "token_secret": "a",
                "borrowed_secret": "b",
                "refresh_secret": "c",
                "maybe_borrowed_secret": "b",
            })
        );

        let absent = Issued {
            token_secret: SecretString::new("a"),
            borrowed_secret: &held,
            refresh_secret: None,
            maybe_borrowed_secret: None,
        };
        let value = serde_json::to_value(&absent).unwrap();
        assert!(value.get("refresh_secret").is_none(), "{value}");
        assert_eq!(value["maybe_borrowed_secret"], serde_json::Value::Null);

        // Rendered rather than sent, the `_secret` names still redact.
        let rendered = crate::redacted_value(&serde_json::to_value(&issued).unwrap());
        assert_eq!(rendered["token_secret"], "***");
        assert_eq!(rendered["borrowed_secret"], "***");
        assert_eq!(rendered["refresh_secret"], "***");
    }

    #[test]
    fn ct_eq_compares_values() {
        let token = SecretString::new("token-value");
        assert!(token.ct_eq(&SecretString::new("token-value")));
        assert!(!token.ct_eq(&SecretString::new("token-valuE")));
        assert!(!token.ct_eq(&SecretString::new("token")));
        assert!(!token.ct_eq(&SecretString::new("")));
        assert!(SecretString::new("").ct_eq(&SecretString::new("")));
    }

    #[test]
    fn zeroize_clears_the_value() {
        let mut secret = SecretString::new("s3cret");
        secret.zeroize();
        assert!(secret.is_empty());
    }

    #[cfg(feature = "schemars")]
    #[test]
    fn a_secret_has_the_schema_of_a_string() {
        let required = crate::schema::Schema::of::<SecretString>("urn:test:secret").unwrap();
        assert!(required.validate(&serde_json::json!("p")).is_ok());
        assert!(required.validate(&serde_json::json!(12345)).is_err());
        assert!(required.validate(&serde_json::Value::Null).is_err());
        let optional = crate::schema::Schema::of::<Option<SecretString>>("urn:test:maybe").unwrap();
        assert!(optional.validate(&serde_json::json!("t")).is_ok());
        assert!(optional.validate(&serde_json::Value::Null).is_ok());
    }

    /// YAML resolves an unquoted `0123` or `true` to a number or a boolean
    /// before the secret sees it, so a numeric-looking secret must be quoted.
    /// Unquoted, it is rejected, and neither the value nor the source line it
    /// came from appears in the error.
    #[cfg(feature = "yaml")]
    #[test]
    fn yaml_rejects_an_unquoted_numeric_secret_without_quoting_it() {
        for raw in ["0123", "4567", "0o17", "0x1f", "13.75", "true"] {
            let error = noyalib::from_str::<Login>(&format!("password_secret: {raw}\n"))
                .expect_err(raw)
                .to_string();
            assert!(error.contains("expected a string"), "{raw}: {error}");
            assert!(!error.contains(raw), "{raw}: {error}");
        }
        // The YAML 1.2 core schema keeps the YAML 1.1 boolean spellings text.
        let login: Login = noyalib::from_str("password_secret: yes\n").unwrap();
        assert_eq!(login.password_secret.expose_secret(), "yes");
        for text in ["password_secret: \"0123\"\n", "password_secret: '0123'\n"] {
            let login: Login = noyalib::from_str(text).unwrap();
            assert_eq!(login.password_secret.expose_secret(), "0123");
        }
    }
}
