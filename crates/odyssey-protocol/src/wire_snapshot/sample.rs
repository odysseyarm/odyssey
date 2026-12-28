//! Made-up values of any message type, for the snapshot to encode.
//!
//! The types' own decoders ask for each number, list and enum, so a new field, variant or message
//! needs no change here.

use std::any::type_name;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::string::String;
use std::vec::Vec;

use serde::de::value::Error;
use serde::de::{
    DeserializeOwned, DeserializeSeed, Deserializer, EnumAccess, Error as _, IntoDeserializer as _,
    SeqAccess, VariantAccess, Visitor,
};
use serde::forward_to_deserialize_any;

pub(super) struct Sample<T> {
    pub(super) value: T,
    /// The most items that each list and string in the value holds, by field name.
    pub(super) capacities: BTreeMap<&'static str, usize>,
}

/// Returns values of `T` that together show every variant of every enum in it.
///
/// Numbers count up from 1, so a value matches its byte. Lists hold two items if they can, to show
/// where an item ends. Every `Option` is `Some`.
pub(super) fn samples<T: DeserializeOwned>() -> Vec<Sample<T>> {
    let mut samples = Vec::new();
    let mut shown = BTreeSet::new();
    let mut todo = VecDeque::from([Vec::new()]);
    while let Some(variants) = todo.pop_front() {
        let (sample, enums) = sample::<T>(&variants);
        samples.push(sample);
        for (at, (name, count)) in enums.into_iter().enumerate().skip(variants.len()) {
            for variant in (0..count).filter(|&variant| shown.insert((name, variant))) {
                // Without a choice, an enum takes its first variant, which this sample shows.
                if variant > 0 {
                    let mut variants = variants.clone();
                    variants.resize(at, 0);
                    variants.push(variant);
                    todo.push_back(variants);
                }
            }
        }
    }
    samples
}

/// The type name and the number of variants of an enum.
type Enum = (&'static str, u32);

fn sample<T: DeserializeOwned>(variants: &[u32]) -> (Sample<T>, Vec<Enum>) {
    let mut lengths = Vec::new();
    let mut capacities = BTreeMap::new();
    loop {
        let mut source = Source::new(variants, &lengths);
        let value = T::deserialize(&mut source).expect("the decoder takes the made-up value");
        let Some(&list) = source.lists.get(lengths.len()) else {
            return (Sample { value, capacities }, source.enums);
        };
        let holds = |&length: &usize| {
            let mut lengths = lengths.clone();
            lengths.push(length);
            T::deserialize(&mut Source::new(variants, &lengths)).is_ok()
        };
        // No message has room for a longer list.
        let lengths_sent = 1..=crate::v1::MAX_MESSAGE;
        let capacity = lengths_sent
            .take_while(holds)
            .last()
            .expect("holds an item");
        capacities.insert(list, capacity);
        lengths.push(capacity.min(2));
    }
}

/// Answers a decoder's questions with made-up data.
struct Source<'a> {
    /// Variant of each enum, in the order the decoder asks. The first one for the rest.
    variants: &'a [u32],
    /// Length of each list and string, in the same order. One item for the rest.
    lengths: &'a [usize],
    enums: Vec<Enum>,
    lists: Vec<&'static str>,
    field: &'static str,
    number: u8,
}

impl<'a> Source<'a> {
    fn new(variants: &'a [u32], lengths: &'a [usize]) -> Self {
        Self {
            variants,
            lengths,
            enums: Vec::new(),
            lists: Vec::new(),
            field: "items",
            number: 0,
        }
    }

    fn number(&mut self) -> u8 {
        self.number = self.number.wrapping_add(1);
        self.number
    }

    fn length(&mut self) -> usize {
        let length = self.lengths.get(self.lists.len()).copied().unwrap_or(1);
        self.lists.push(self.field);
        length
    }

    fn items<'s>(&'s mut self, left: usize, fields: &'static [&'static str]) -> Items<'s, 'a> {
        Items {
            source: self,
            left,
            fields: fields.iter(),
        }
    }
}

struct Items<'s, 'a> {
    source: &'s mut Source<'a>,
    left: usize,
    fields: core::slice::Iter<'static, &'static str>,
}

impl<'de> SeqAccess<'de> for Items<'_, '_> {
    type Error = Error;

    fn next_element_seed<S: DeserializeSeed<'de>>(
        &mut self,
        seed: S,
    ) -> Result<Option<S::Value>, Error> {
        let Some(left) = self.left.checked_sub(1) else {
            return Ok(None);
        };
        self.left = left;
        if let Some(field) = self.fields.next() {
            self.source.field = field;
        }
        seed.deserialize(&mut *self.source).map(Some)
    }
}

impl<'de> EnumAccess<'de> for &mut Source<'_> {
    type Error = Error;
    type Variant = Self;

    fn variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<(S::Value, Self), Error> {
        let chosen = self.variants.get(self.enums.len() - 1).copied();
        let variant = chosen.unwrap_or(0).into_deserializer();
        Ok((
            seed.deserialize::<serde::de::value::U32Deserializer<Error>>(variant)?,
            self,
        ))
    }
}

impl<'de> VariantAccess<'de> for &mut Source<'_> {
    type Error = Error;

    fn unit_variant(self) -> Result<(), Error> {
        Ok(())
    }

    fn newtype_variant_seed<S: DeserializeSeed<'de>>(self, seed: S) -> Result<S::Value, Error> {
        seed.deserialize(self)
    }

    fn tuple_variant<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_seq(self.items(len, &[]))
    }

    fn struct_variant<V: Visitor<'de>>(
        self,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_seq(self.items(fields.len(), fields))
    }
}

impl<'de> Deserializer<'de> for &mut Source<'_> {
    type Error = Error;

    fn deserialize_any<V: Visitor<'de>>(self, _: V) -> Result<V::Value, Error> {
        Err(Error::custom(
            "no message has held this type, so add it here",
        ))
    }

    fn deserialize_bool<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_bool(true)
    }

    fn deserialize_u8<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_u8(self.number())
    }

    fn deserialize_u16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_u16(self.number().into())
    }

    fn deserialize_i16<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_i16(self.number().into())
    }

    fn deserialize_u32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_u32(self.number().into())
    }

    fn deserialize_f32<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_f32(self.number().into())
    }

    fn deserialize_str<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let text: String = ('a'..='z').cycle().take(self.length()).collect();
        visitor.visit_str(&text)
    }

    fn deserialize_string<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        self.deserialize_str(visitor)
    }

    /// A fixed byte array takes as many items as it needs.
    fn deserialize_bytes<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_seq(self.items(usize::MAX, &[]))
    }

    fn deserialize_option<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_some(self)
    }

    fn deserialize_unit<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_unit()
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_newtype_struct(self)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, visitor: V) -> Result<V::Value, Error> {
        let length = self.length();
        visitor.visit_seq(self.items(length, &[]))
    }

    fn deserialize_tuple<V: Visitor<'de>>(self, len: usize, visitor: V) -> Result<V::Value, Error> {
        visitor.visit_seq(self.items(len, &[]))
    }

    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _: &'static str,
        fields: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        visitor.visit_seq(self.items(fields.len(), fields))
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _: &'static str,
        variants: &'static [&'static str],
        visitor: V,
    ) -> Result<V::Value, Error> {
        self.enums
            .push((type_name::<V::Value>(), variants.len() as u32));
        visitor.visit_enum(self)
    }

    forward_to_deserialize_any! {
        i8 i32 i64 u64 f64 char byte_buf unit_struct tuple_struct map identifier ignored_any
    }
}
