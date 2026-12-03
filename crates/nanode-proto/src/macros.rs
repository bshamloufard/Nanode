//! The two patterns every wire enum in this crate follows.
//!
//! - [`string_enum!`]: an enumerated string field. Values this build does not
//!   know are kept in `Unknown(String)` and written back unchanged
//!   (README, Unknown enum values).
//! - [`tagged_union!`]: a message whose type is named by a tag (`op`, `t`,
//!   `type`, `method`, `kind`). Unknown tags are kept with their payload.
//!   [`internally_tagged!`] adds serde for the form where the tag is a field of
//!   the same object.

/// An enumerated string with a catch-all variant that keeps the original text.
macro_rules! string_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident => $value:literal, )+
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Debug, PartialEq, Eq, Hash)]
        pub enum $name {
            $( $(#[$vmeta])* $variant, )+
            /// A value this build does not know, kept exactly as read so that
            /// it is written back unchanged. Build values with `From<&str>`,
            /// which never puts a known value here.
            Unknown(String),
        }

        impl $name {
            /// Every value this build knows, in the order the contract lists them.
            pub const KNOWN: &'static [&'static str] = &[$($value),+];

            /// The wire form.
            pub fn as_str(&self) -> &str {
                match self {
                    $( Self::$variant => $value, )+
                    Self::Unknown(other) => other.as_str(),
                }
            }

            /// Whether this build knows the value.
            pub fn is_known(&self) -> bool {
                !matches!(self, Self::Unknown(_))
            }
        }

        impl From<&str> for $name {
            fn from(value: &str) -> Self {
                match value {
                    $( $value => Self::$variant, )+
                    other => Self::Unknown(other.to_owned()),
                }
            }
        }

        impl From<String> for $name {
            fn from(value: String) -> Self {
                match value.as_str() {
                    $( $value => Self::$variant, )+
                    _ => Self::Unknown(value),
                }
            }
        }

        impl ::core::str::FromStr for $name {
            type Err = ::core::convert::Infallible;
            fn from_str(value: &str) -> Result<Self, Self::Err> {
                Ok(Self::from(value))
            }
        }

        impl ::core::fmt::Display for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                #[cfg(test)]
                if self.is_known() {
                    $crate::coverage::record(stringify!($name), self.as_str());
                }
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let value = <String as ::serde::Deserialize>::deserialize(deserializer)?;
                Ok(Self::from(value))
            }
        }
    };
}

/// A message type chosen by a tag, with one payload struct per known tag and
/// an `Unknown` variant that keeps tag and payload as read.
///
/// The payload is the object without its tag (internally tagged) or the
/// sibling `data`/`params` value (adjacently tagged); the container decides.
macro_rules! tagged_union {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $( $(#[$vmeta:meta])* $tag:literal => $variant:ident($payload:ty), )+
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, PartialEq)]
        // Messages are built, sent and dropped; boxing the large payloads
        // would only make matching on them clumsier.
        #[allow(clippy::large_enum_variant)]
        pub enum $name {
            $( $(#[$vmeta])* $variant($payload), )+
            /// A tag this build does not know, with its payload exactly as read.
            Unknown {
                /// The tag as read.
                tag: String,
                /// The payload as read.
                payload: ::serde_json::Value,
            },
        }

        // Hand-written: an unknown payload is opaque, so it may hold
        // anything (a token, a signed URL, a secret); only its size is
        // printed. Known payloads print through their own `Debug`, which
        // redacts every `Secret`.
        impl ::core::fmt::Debug for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                match self {
                    $( Self::$variant(payload) => f.debug_tuple(stringify!($variant)).field(payload).finish(), )+
                    Self::Unknown { tag, payload } => f
                        .debug_struct("Unknown")
                        .field("tag", tag)
                        .field("payload_bytes", &$crate::macros::json_len(payload))
                        .finish(),
                }
            }
        }

        impl $name {
            /// Every tag this build knows, in the order the contract lists them.
            pub const KNOWN: &'static [&'static str] = &[$($tag),+];

            /// The tag of this value.
            pub fn tag(&self) -> &str {
                match self {
                    $( Self::$variant(_) => $tag, )+
                    Self::Unknown { tag, .. } => tag.as_str(),
                }
            }

            /// Build the typed value from a tag and its payload. A known tag
            /// whose payload does not match its type is an error; an unknown
            /// tag is not.
            pub fn from_parts(tag: &str, payload: ::serde_json::Value) -> Result<Self, ::serde_json::Error> {
                match tag {
                    $( $tag => Ok(Self::$variant(::serde_json::from_value($crate::macros::null_as_empty(payload))?)), )+
                    _ => Ok(Self::Unknown { tag: tag.to_owned(), payload }),
                }
            }

            /// The tag and payload, for writing.
            pub fn to_parts(&self) -> Result<(String, ::serde_json::Value), ::serde_json::Error> {
                #[cfg(test)]
                if !matches!(self, Self::Unknown { .. }) {
                    $crate::coverage::record(stringify!($name), self.tag());
                }
                match self {
                    $( Self::$variant(payload) => Ok(($tag.to_owned(), ::serde_json::to_value(payload)?)), )+
                    Self::Unknown { tag, payload } => Ok((tag.clone(), payload.clone())),
                }
            }

            /// The tag and payload, for writing, consuming the value.
            pub fn into_parts(self) -> Result<(String, ::serde_json::Value), ::serde_json::Error> {
                match self {
                    Self::Unknown { tag, payload } => Ok((tag, payload)),
                    known => known.to_parts(),
                }
            }
        }
    };
}

/// Serde for a [`tagged_union!`] whose tag is a field of the object itself.
macro_rules! internally_tagged {
    ($name:ident, $field:literal) => {
        impl $name {
            /// The JSON field that holds the tag.
            pub const TAG_FIELD: &'static str = $field;
        }

        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                use ::serde::ser::Error as _;
                let (tag, payload) = self.to_parts().map_err(S::Error::custom)?;
                let mut object = match payload {
                    ::serde_json::Value::Object(map) => map,
                    ::serde_json::Value::Null => ::serde_json::Map::new(),
                    _ => {
                        return Err(S::Error::custom(concat!(
                            stringify!($name),
                            " payload is not an object"
                        )));
                    }
                };
                object.insert($field.to_owned(), ::serde_json::Value::String(tag));
                ::serde::Serialize::serialize(&object, serializer)
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                use ::serde::de::Error as _;
                let mut object =
                    <::serde_json::Map<String, ::serde_json::Value> as ::serde::Deserialize>::deserialize(
                        deserializer,
                    )?;
                let tag = match object.remove($field) {
                    Some(::serde_json::Value::String(tag)) => tag,
                    Some(_) => return Err(D::Error::custom(concat!("`", $field, "` is not a string"))),
                    None => return Err(D::Error::missing_field($field)),
                };
                Self::from_parts(&tag, ::serde_json::Value::Object(object)).map_err(D::Error::custom)
            }
        }
    };
}

/// The size of a JSON value as written, for `Debug` impls that must not
/// print the value itself.
pub(crate) fn json_len(value: &serde_json::Value) -> usize {
    serde_json::to_vec(value).map(|v| v.len()).unwrap_or(0)
}

/// A known tag with no payload fields may arrive as `null` or absent; its
/// payload struct reads `{}`.
pub(crate) fn null_as_empty(value: serde_json::Value) -> serde_json::Value {
    if value.is_null() {
        serde_json::Value::Object(serde_json::Map::new())
    } else {
        value
    }
}

/// For `#[serde(default, deserialize_with = ...)]` fields: `null` reads as the
/// default, as the README says of every optional field.
pub(crate) fn null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + serde::Deserialize<'de>,
{
    Ok(<Option<T> as serde::Deserialize>::deserialize(deserializer)?.unwrap_or_default())
}

/// A payload with no fields: written as `{}`.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Empty {}
