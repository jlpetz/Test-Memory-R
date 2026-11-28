//! Read JSON with the field names supplied by each type's Serde implementation. A check can skip and report a field even on a plan
//! struct with `deny_unknown_fields`. Ordinary plan loading keeps its strict decoder. Known keys, including duplicates, reach the same
//! visitors as before. A map with dynamic keys (cache tiers) decides for itself which entries it ignores.

use serde::de::{DeserializeSeed, Deserializer, IgnoredAny, IntoDeserializer, MapAccess, SeqAccess, Visitor};

pub(super) fn decode<T: serde::de::DeserializeOwned>(bytes: &[u8], unknown: &mut Vec<String>) -> Result<T, serde_json::Error> {
    let mut json = serde_json::Deserializer::from_slice(bytes);
    let value = T::deserialize(Inspect { inner: &mut json, path: "", unknown })?;
    json.end()?;
    Ok(value)
}

struct Inspect<'a, T> {
    inner: T,
    path: &'a str,
    unknown: &'a mut Vec<String>,
}

impl<'de, S: DeserializeSeed<'de>> DeserializeSeed<'de> for Inspect<'_, S> {
    type Value = S::Value;
    fn deserialize<D: Deserializer<'de>>(self, inner: D) -> Result<Self::Value, D::Error> {
        self.inner.deserialize(Inspect { inner, path: self.path, unknown: self.unknown })
    }
}

// JSON scalar types have no child paths. Delegate to serde_json to retain its numeric range checks and enum/identifier handling.
macro_rules! delegate {
    ($($name:ident $(($($arg:ident : $ty:ty),+))?),+ $(,)?) => {$(
        fn $name<V: Visitor<'de>>(self, $($($arg: $ty,)+)? visitor: V) -> Result<V::Value, D::Error> {
            self.inner.$name($($($arg,)+)? visitor)
        }
    )+};
}
macro_rules! descend {
    ($($name:ident $(($($arg:ident : $ty:ty),+))?),+ $(,)?) => {$(
        fn $name<V: Visitor<'de>>(self, $($($arg: $ty,)+)? visitor: V) -> Result<V::Value, D::Error> {
            self.inner.$name($($($arg,)+)? Children { inner: visitor, path: self.path, unknown: self.unknown, fields: None })
        }
    )+};
}

impl<'de, D: Deserializer<'de>> Deserializer<'de> for Inspect<'_, D> {
    type Error = D::Error;
    delegate!(
        deserialize_any,
        deserialize_bool,
        deserialize_i8,
        deserialize_i16,
        deserialize_i32,
        deserialize_i64,
        deserialize_i128,
        deserialize_u8,
        deserialize_u16,
        deserialize_u32,
        deserialize_u64,
        deserialize_u128,
        deserialize_f32,
        deserialize_f64,
        deserialize_char,
        deserialize_str,
        deserialize_string,
        deserialize_bytes,
        deserialize_byte_buf,
        deserialize_unit,
        deserialize_unit_struct(name: &'static str),
        deserialize_identifier,
        deserialize_enum(name: &'static str, variants: &'static [&'static str]),
    );
    descend!(
        deserialize_option,
        deserialize_seq,
        deserialize_map,
        deserialize_tuple(len: usize),
        deserialize_tuple_struct(name: &'static str, len: usize),
        deserialize_newtype_struct(name: &'static str),
    );
    fn deserialize_struct<V: Visitor<'de>>(
        self, name: &'static str, fields: &'static [&'static str], visitor: V,
    ) -> Result<V::Value, D::Error> {
        self.inner.deserialize_struct(name, fields, Children {
            inner: visitor,
            path: self.path,
            unknown: self.unknown,
            fields: Some(fields),
        })
    }
    fn deserialize_ignored_any<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, D::Error> {
        self.unknown.push(self.path.to_owned());
        self.inner.deserialize_ignored_any(visitor)
    }
}

struct Children<'a, T> {
    inner: T,
    path: &'a str,
    unknown: &'a mut Vec<String>,
    fields: Option<&'static [&'static str]>,
}

impl<'de, V: Visitor<'de>> Visitor<'de> for Children<'_, V> {
    type Value = V::Value;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.inner.expecting(f)
    }
    fn visit_none<E: serde::de::Error>(self) -> Result<V::Value, E> {
        self.inner.visit_none()
    }
    fn visit_some<D: Deserializer<'de>>(self, inner: D) -> Result<V::Value, D::Error> {
        self.inner.visit_some(Inspect { inner, path: self.path, unknown: self.unknown })
    }
    fn visit_newtype_struct<D: Deserializer<'de>>(self, inner: D) -> Result<V::Value, D::Error> {
        self.inner.visit_newtype_struct(Inspect { inner, path: self.path, unknown: self.unknown })
    }
    fn visit_seq<A: SeqAccess<'de>>(self, inner: A) -> Result<V::Value, A::Error> {
        self.inner.visit_seq(Elements { parent: Inspect { inner, path: self.path, unknown: self.unknown }, index: 0 })
    }
    fn visit_map<A: MapAccess<'de>>(self, inner: A) -> Result<V::Value, A::Error> {
        self.inner.visit_map(Properties {
            parent: Inspect { inner, path: self.path, unknown: self.unknown },
            fields: self.fields,
            path: String::new(),
        })
    }
}

struct Elements<'a, A> {
    parent: Inspect<'a, A>,
    index: usize,
}
impl<'de, A: SeqAccess<'de>> SeqAccess<'de> for Elements<'_, A> {
    type Error = A::Error;
    fn next_element_seed<S: DeserializeSeed<'de>>(&mut self, inner: S) -> Result<Option<S::Value>, Self::Error> {
        let path = format!("{}/{}", self.parent.path, self.index);
        self.index += 1;
        self.parent.inner.next_element_seed(Inspect { inner, path: &path, unknown: self.parent.unknown })
    }
}

struct Properties<'a, A> {
    parent: Inspect<'a, A>,
    fields: Option<&'static [&'static str]>,
    path: String,
}
impl<'de, A: MapAccess<'de>> MapAccess<'de> for Properties<'_, A> {
    type Error = A::Error;
    fn next_key_seed<S: DeserializeSeed<'de>>(&mut self, seed: S) -> Result<Option<S::Value>, Self::Error> {
        while let Some(key) = self.parent.inner.next_key::<String>()? {
            self.path = format!("{}/{}", self.parent.path, key.replace('~', "~0").replace('/', "~1"));
            if self.fields.is_none_or(|fields| fields.contains(&key.as_str())) {
                return seed.deserialize(key.into_deserializer()).map(Some);
            }
            self.parent.unknown.push(self.path.clone());
            self.parent.inner.next_value::<IgnoredAny>()?;
        }
        Ok(None)
    }
    fn next_value_seed<S: DeserializeSeed<'de>>(&mut self, inner: S) -> Result<S::Value, Self::Error> {
        self.parent.inner.next_value_seed(Inspect { inner, path: &self.path, unknown: self.parent.unknown })
    }
}
