//! Reading and writing messages whose type is named by a tag, without
//! building a JSON tree of them. [`tagged_union!`] and [`internally_tagged!`]
//! expand to this.
//!
//! A message is written straight from the borrowed value, its tag first. It
//! is read the same way: as soon as the tag is known, the rest of the input
//! goes straight into the payload's type. Only the fields that arrive before
//! the tag are held as JSON values, and this crate's own writer sends none.

use std::borrow::Cow;
use std::marker::PhantomData;

use serde::de::value::MapAccessDeserializer;
use serde::de::{Error as _, IntoDeserializer, MapAccess, Visitor};
use serde::ser::{Error as _, SerializeMap};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;

/// What every [`tagged_union!`] can do with its payload.
pub(crate) trait TaggedUnion: Sized {
    /// Reads the payload of `tag`. A tag this build does not know keeps its
    /// payload as JSON.
    fn read<'de, D: Deserializer<'de>>(tag: &str, payload: D) -> Result<Self, D::Error>;

    /// Writes the payload, without its tag.
    fn write_payload<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error>;
}

/// The payload of a tagged value, for writing beside its tag.
pub(crate) struct Payload<'a, T>(pub &'a T);

impl<T: TaggedUnion> Serialize for Payload<'_, T> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.write_payload(serializer)
    }
}

/// Writes one object of `fields` and the members of a payload this build does
/// not know. `null` has no members; a member named like one of `fields` is
/// left out, so that no key is written twice.
pub(crate) fn write_unknown<S: Serializer>(
    fields: &[(&str, &str)],
    payload: &Value,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let members = match payload {
        Value::Object(members) => Some(members),
        Value::Null => None,
        _ => return Err(S::Error::custom("the payload of an unknown tag is not an object")),
    };
    let mut object = serializer.serialize_map(None)?;
    for (name, value) in fields {
        object.serialize_entry(name, value)?;
    }
    for (name, value) in members.into_iter().flatten() {
        if !fields.iter().any(|(field, _)| field == name) {
            object.serialize_entry(name, value)?;
        }
    }
    object.end()
}

/// A string read without a copy where the input allows it.
#[derive(Deserialize)]
#[serde(transparent)]
pub(crate) struct Text<'a>(#[serde(borrow)] pub Cow<'a, str>);

/// Reads a tagged value whose tag is the field `tag_field` of the object
/// itself.
pub(crate) fn read_internally_tagged<'de, T: TaggedUnion, D: Deserializer<'de>>(
    tag_field: &'static str,
    deserializer: D,
) -> Result<T, D::Error> {
    deserializer.deserialize_map(InternallyTagged {
        tag_field,
        value: PhantomData,
    })
}

struct InternallyTagged<T> {
    tag_field: &'static str,
    value: PhantomData<T>,
}

impl<'de, T: TaggedUnion> Visitor<'de> for InternallyTagged<T> {
    type Value = T;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a map")
    }

    fn visit_map<A: MapAccess<'de>>(self, object: A) -> Result<T, A::Error> {
        let ([tag], payload) = read_fields(object, [self.tag_field])?;
        T::read(&tag, payload.into_deserializer())
    }
}

/// The values of `N` string fields.
type Strings<'de, const N: usize> = [Cow<'de, str>; N];

/// Reads `object` up to the last of the string fields `names`. Returns their
/// values and everything else in the object, still to be read.
pub(crate) fn read_fields<'de, A: MapAccess<'de>, const N: usize>(
    mut object: A,
    names: [&'static str; N],
) -> Result<(Strings<'de, N>, OtherFields<A>), A::Error> {
    let mut found = [const { None }; N];
    let mut held = Vec::new();
    while let Some(missing) = found.iter().position(Option::is_none) {
        let Some(Text(key)) = object.next_key()? else {
            return Err(A::Error::missing_field(names[missing]));
        };
        match names.iter().position(|name| *name == key) {
            Some(index) => found[index] = Some(object.next_value::<Text<'de>>()?.0),
            None => held.push((key.into_owned(), object.next_value()?)),
        }
    }
    let others = OtherFields {
        held: held.into_iter(),
        held_value: None,
        unread: object,
    };
    Ok((found.map(Option::unwrap_or_default), others))
}

/// The fields of an object beside those [`read_fields`] took: first the ones
/// it had to pass over, then the ones not read yet.
pub(crate) struct OtherFields<A> {
    held: std::vec::IntoIter<(String, Value)>,
    held_value: Option<Value>,
    unread: A,
}

impl<'de, A: MapAccess<'de>> OtherFields<A> {
    /// These fields as an object of their own.
    pub(crate) fn into_deserializer(self) -> MapAccessDeserializer<Self> {
        MapAccessDeserializer::new(self)
    }
}

impl<'de, A: MapAccess<'de>> MapAccess<'de> for OtherFields<A> {
    type Error = A::Error;

    fn next_key_seed<K: serde::de::DeserializeSeed<'de>>(
        &mut self,
        seed: K,
    ) -> Result<Option<K::Value>, A::Error> {
        match self.held.next() {
            Some((key, value)) => {
                self.held_value = Some(value);
                seed.deserialize(key.into_deserializer()).map(Some)
            }
            None => self.unread.next_key_seed(seed),
        }
    }

    fn next_value_seed<V: serde::de::DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, A::Error> {
        match self.held_value.take() {
            Some(value) => seed.deserialize(value).map_err(A::Error::custom),
            None => self.unread.next_value_seed(seed),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use crate::client::ServerMsg;
    use crate::daemon::{DaemonCall, DaemonToControl};
    use crate::events::{Item, ItemDetail};

    fn written(message: &impl serde::Serialize) -> String {
        serde_json::to_string(message).unwrap()
    }

    #[test]
    fn the_tag_may_stand_anywhere() {
        let ack =
            r#"{"op":"ack","client_msg_id":"m1","thread_id":"0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01","seq":4}"#;
        let expected: ServerMsg = serde_json::from_str(ack).unwrap();
        assert!(matches!(expected, ServerMsg::Ack(_)));
        assert_eq!(written(&expected), ack, "written with its tag first");
        for text in [
            r#"{"client_msg_id":"m1","op":"ack","thread_id":"0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01","seq":4}"#,
            r#"{"client_msg_id":"m1","new":{"a":[1]},"thread_id":"0193a6c2-7b1e-7c3a-9f00-5b1d2c3e4f01","seq":4,"op":"ack"}"#,
        ] {
            assert_eq!(
                serde_json::from_str::<ServerMsg>(text).unwrap(),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn an_unknown_tag_keeps_every_field_on_both_sides_of_it() {
        for text in [
            r#"{"a":1,"op":"later","b":[null,{"c":"d"}]}"#,
            r#"{"op":"later","a":1,"b":[null,{"c":"d"}]}"#,
        ] {
            let msg: ServerMsg = serde_json::from_str(text).unwrap();
            assert_eq!(
                msg,
                ServerMsg::Unknown {
                    tag: "later".to_owned(),
                    payload: json!({"a": 1, "b": [null, {"c": "d"}]}),
                }
            );
        }
    }

    #[test]
    fn an_unknown_payload_never_writes_the_tag_twice() {
        let unknown = |payload| DaemonToControl::Unknown {
            tag: "later".to_owned(),
            payload,
        };
        assert_eq!(written(&unknown(json!(null))), r#"{"t":"later"}"#);
        assert_eq!(
            written(&unknown(json!({"a": 1, "t": "other"}))),
            r#"{"t":"later","a":1}"#
        );
        assert!(serde_json::to_string(&unknown(json!("text"))).is_err());
    }

    #[test]
    fn null_reads_as_no_fields_only_for_a_known_tag() {
        for call in [
            DaemonCall::from_parts("secrets.list", json!(null)),
            DaemonCall::from_parts_ref("secrets.list", &json!(null)),
        ] {
            assert!(matches!(call.unwrap(), DaemonCall::SecretsList(_)));
        }
        for call in [
            DaemonCall::from_parts("later", json!(null)),
            DaemonCall::from_parts_ref("later", &json!(null)),
        ] {
            assert_eq!(
                call.unwrap().to_parts().unwrap(),
                ("later".to_owned(), json!(null))
            );
        }
    }

    #[test]
    fn an_items_own_fields_may_stand_anywhere() {
        let expected = Item {
            id: "it_1".to_owned(),
            title: "Plan".to_owned(),
            detail: ItemDetail::Unknown {
                tag: "plan".to_owned(),
                payload: json!({"steps": ["a"]}),
            },
        };
        for text in [
            r#"{"id":"it_1","kind":"plan","title":"Plan","steps":["a"]}"#,
            r#"{"steps":["a"],"title":"Plan","kind":"plan","id":"it_1"}"#,
        ] {
            assert_eq!(serde_json::from_str::<Item>(text).unwrap(), expected, "{text}");
        }
        for text in [
            r#"{"id":"it_1","kind":"plan"}"#,
            r#"{"id":1,"kind":"plan","title":"Plan"}"#,
        ] {
            assert!(serde_json::from_str::<Item>(text).is_err(), "{text}");
        }
    }
}
