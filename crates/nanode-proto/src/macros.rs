//! The two patterns every wire enum in this crate follows.
//!
//! - [`string_enum!`]: an enumerated string field. Values this build does not
//!   know are kept in `Unknown(String)` and written back unchanged
//!   (README, Unknown enum values).
//! - [`tagged_union!`]: a message whose type is named by a tag (`op`, `t`,
//!   `type`, `method`, `kind`). Unknown tags are kept with their payload.
//!   [`internally_tagged!`] adds serde for the form where the tag is a field of
//!   the same object. How both read and write is in [`crate::tagged`].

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
                let value = <$crate::tagged::Text<'de> as ::serde::Deserialize>::deserialize(deserializer)?;
                Ok(Self::from(&*value.0))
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
                        .field("payload_bytes", &$crate::json::encoded_len(payload).unwrap_or(0))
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
            /// tag is not. `null` reads as `{}` for a known tag.
            pub fn from_parts(tag: &str, payload: ::serde_json::Value) -> Result<Self, ::serde_json::Error> {
                if payload.is_null() && Self::KNOWN.contains(&tag) {
                    return $crate::tagged::TaggedUnion::read(tag, ::serde_json::Map::new());
                }
                $crate::tagged::TaggedUnion::read(tag, payload)
            }

            /// [`Self::from_parts`] from a borrowed payload: copies only what
            /// the typed value keeps.
            pub fn from_parts_ref(tag: &str, payload: &::serde_json::Value) -> Result<Self, ::serde_json::Error> {
                if payload.is_null() && Self::KNOWN.contains(&tag) {
                    return $crate::tagged::TaggedUnion::read(tag, ::serde_json::Map::new());
                }
                $crate::tagged::TaggedUnion::read(tag, payload)
            }

            /// The tag and payload, for writing.
            pub fn to_parts(&self) -> Result<(String, ::serde_json::Value), ::serde_json::Error> {
                let payload = ::serde_json::to_value($crate::tagged::Payload(self))?;
                Ok((self.tag().to_owned(), payload))
            }
        }

        impl $crate::tagged::TaggedUnion for $name {
            fn read<'de, D: ::serde::Deserializer<'de>>(tag: &str, payload: D) -> Result<Self, D::Error> {
                match tag {
                    $( $tag => <$payload as ::serde::Deserialize>::deserialize(payload).map(Self::$variant), )+
                    _ => Ok(Self::Unknown {
                        tag: tag.to_owned(),
                        payload: ::serde::Deserialize::deserialize(payload)?,
                    }),
                }
            }

            fn write_payload<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                #[cfg(test)]
                if !matches!(self, Self::Unknown { .. }) {
                    $crate::coverage::record(stringify!($name), self.tag());
                }
                match self {
                    $( Self::$variant(payload) => ::serde::Serialize::serialize(payload, serializer), )+
                    Self::Unknown { payload, .. } => ::serde::Serialize::serialize(payload, serializer),
                }
            }
        }
    };
}

/// Serde for a [`tagged_union!`] whose tag is a field of the object itself.
macro_rules! internally_tagged {
    ($name:ident, $field:literal) => {
        impl ::serde::Serialize for $name {
            fn serialize<S: ::serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                #[derive(::serde::Serialize)]
                struct Message<'a> {
                    #[serde(rename = $field)]
                    tag: &'a str,
                    #[serde(flatten)]
                    payload: $crate::tagged::Payload<'a, $name>,
                }
                if let Self::Unknown { tag, payload } = self {
                    return $crate::tagged::write_unknown(&[($field, tag)], payload, serializer);
                }
                let message = Message {
                    tag: self.tag(),
                    payload: $crate::tagged::Payload(self),
                };
                ::serde::Serialize::serialize(&message, serializer)
            }
        }

        impl<'de> ::serde::Deserialize<'de> for $name {
            fn deserialize<D: ::serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                $crate::tagged::read_internally_tagged($field, deserializer)
            }
        }
    };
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
