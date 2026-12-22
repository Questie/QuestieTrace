//! A value as compact bytes and back, field by field.
//!
//! - Integers are LEB128 varints; signed ones are zigzag-encoded first, so small negative numbers
//!   stay small.
//! - Floats are the 8 bytes of their `f64`, so they read back exactly.
//! - Strings, lists and maps are a varint length, then their contents.
//! - An option is a 0/1 byte, then its value.
//! - An enum is one byte.
//!
//! Nothing describes itself: the reader decodes exactly the fields the writer encoded, in the same
//! order. Each type lists its fields once, in [`codec_struct`]: encoding destructures the value
//! and decoding builds a struct literal from that list. A field added to a type therefore does
//! not compile until it is listed there too.

use anyhow::{bail, Context, Result};
use std::collections::BTreeMap;
use std::sync::Arc;

pub trait Encode {
    fn encode(&self, out: &mut Vec<u8>);
}

pub trait Decode: Sized {
    fn decode(input: &mut Input) -> Result<Self>;
}

/// Bytes being decoded.
pub struct Input<'b> {
    bytes: &'b [u8],
}

impl<'b> Input<'b> {
    pub fn new(bytes: &'b [u8]) -> Self {
        Input { bytes }
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn take(&mut self, count: usize) -> Result<&'b [u8]> {
        if count > self.bytes.len() {
            bail!("truncated: {count} bytes needed, {} left", self.bytes.len());
        }
        let (taken, rest) = self.bytes.split_at(count);
        self.bytes = rest;
        Ok(taken)
    }

    pub fn byte(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    /// A list's length, bounded by the bytes left: every element takes at least one byte, so a
    /// corrupt length fails here instead of reserving a huge list.
    fn length(&mut self) -> Result<usize> {
        let length = usize::try_from(read_varint(self)?).context("length out of range")?;
        if length > self.bytes.len() {
            bail!("length {length} exceeds the {} bytes left", self.bytes.len());
        }
        Ok(length)
    }
}

pub fn write_varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 0x80 {
        out.push((value as u8) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}

pub fn read_varint(input: &mut Input) -> Result<u64> {
    let mut value = 0u64;
    for shift in (0..64).step_by(7) {
        let byte = input.byte()?;
        let bits = u64::from(byte & 0x7f);
        if shift == 63 && bits > 1 {
            bail!("varint overflows 64 bits");
        }
        value |= bits << shift;
        if byte & 0x80 == 0 {
            return Ok(value);
        }
    }
    bail!("varint longer than 10 bytes")
}

impl Encode for u64 {
    fn encode(&self, out: &mut Vec<u8>) {
        write_varint(out, *self);
    }
}

impl Decode for u64 {
    fn decode(input: &mut Input) -> Result<Self> {
        read_varint(input)
    }
}

impl Encode for u32 {
    fn encode(&self, out: &mut Vec<u8>) {
        write_varint(out, u64::from(*self));
    }
}

impl Decode for u32 {
    fn decode(input: &mut Input) -> Result<Self> {
        u32::try_from(read_varint(input)?).context("u32 out of range")
    }
}

impl Encode for usize {
    fn encode(&self, out: &mut Vec<u8>) {
        write_varint(out, *self as u64);
    }
}

impl Decode for usize {
    fn decode(input: &mut Input) -> Result<Self> {
        usize::try_from(read_varint(input)?).context("usize out of range")
    }
}

impl Encode for i64 {
    fn encode(&self, out: &mut Vec<u8>) {
        write_varint(out, ((*self << 1) ^ (*self >> 63)) as u64);
    }
}

impl Decode for i64 {
    fn decode(input: &mut Input) -> Result<Self> {
        let zigzag = read_varint(input)?;
        Ok((zigzag >> 1) as i64 ^ -((zigzag & 1) as i64))
    }
}

impl Encode for f64 {
    fn encode(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.to_le_bytes());
    }
}

impl Decode for f64 {
    fn decode(input: &mut Input) -> Result<Self> {
        let bytes: [u8; 8] = input.take(8)?.try_into().expect("took 8 bytes");
        Ok(f64::from_le_bytes(bytes))
    }
}

impl Encode for bool {
    fn encode(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self));
    }
}

impl Decode for bool {
    fn decode(input: &mut Input) -> Result<Self> {
        match input.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            other => bail!("bool byte {other}"),
        }
    }
}

impl Encode for String {
    fn encode(&self, out: &mut Vec<u8>) {
        write_varint(out, self.len() as u64);
        out.extend_from_slice(self.as_bytes());
    }
}

impl Decode for String {
    fn decode(input: &mut Input) -> Result<Self> {
        let length = input.length()?;
        Ok(std::str::from_utf8(input.take(length)?).context("string is not UTF-8")?.to_owned())
    }
}

/// A string shared in memory is written in full with every record that holds it, and each record
/// reads back its own.
impl Encode for Arc<str> {
    fn encode(&self, out: &mut Vec<u8>) {
        write_varint(out, self.len() as u64);
        out.extend_from_slice(self.as_bytes());
    }
}

impl Decode for Arc<str> {
    fn decode(input: &mut Input) -> Result<Self> {
        let length = input.length()?;
        Ok(Arc::from(std::str::from_utf8(input.take(length)?).context("string is not UTF-8")?))
    }
}

impl<T: Encode> Encode for Vec<T> {
    fn encode(&self, out: &mut Vec<u8>) {
        write_varint(out, self.len() as u64);
        for item in self {
            item.encode(out);
        }
    }
}

impl<T: Decode> Decode for Vec<T> {
    fn decode(input: &mut Input) -> Result<Self> {
        let length = input.length()?;
        // Exactly as long as written: no room left over from growing.
        let mut items = Vec::with_capacity(length);
        for _ in 0..length {
            items.push(T::decode(input)?);
        }
        Ok(items)
    }
}

impl<T: Encode> Encode for Option<T> {
    fn encode(&self, out: &mut Vec<u8>) {
        match self {
            None => out.push(0),
            Some(value) => {
                out.push(1);
                value.encode(out);
            }
        }
    }
}

impl<T: Decode> Decode for Option<T> {
    fn decode(input: &mut Input) -> Result<Self> {
        match input.byte()? {
            0 => Ok(None),
            1 => Ok(Some(T::decode(input)?)),
            other => bail!("option byte {other}"),
        }
    }
}

impl<A: Encode, B: Encode> Encode for (A, B) {
    fn encode(&self, out: &mut Vec<u8>) {
        self.0.encode(out);
        self.1.encode(out);
    }
}

impl<A: Decode, B: Decode> Decode for (A, B) {
    fn decode(input: &mut Input) -> Result<Self> {
        Ok((A::decode(input)?, B::decode(input)?))
    }
}

impl<K: Encode, V: Encode> Encode for BTreeMap<K, V> {
    fn encode(&self, out: &mut Vec<u8>) {
        write_varint(out, self.len() as u64);
        for (key, value) in self {
            key.encode(out);
            value.encode(out);
        }
    }
}

impl<K: Decode + Ord, V: Decode> Decode for BTreeMap<K, V> {
    fn decode(input: &mut Input) -> Result<Self> {
        let length = input.length()?;
        let mut map = BTreeMap::new();
        for _ in 0..length {
            let key = K::decode(input)?;
            map.insert(key, V::decode(input)?);
        }
        Ok(map)
    }
}

/// Both directions for a struct, from one list of its fields.
#[macro_export]
macro_rules! codec_struct {
    ($name:ident $(<$param:ident>)? { $($field:ident),* $(,)? }) => {
        impl$(<$param: $crate::Encode>)? $crate::Encode for $name$(<$param>)? {
            fn encode(&self, out: &mut Vec<u8>) {
                // Exhaustive: a field missing from the list does not compile.
                let $name { $($field),* } = self;
                $( $crate::Encode::encode($field, out); )*
            }
        }

        impl$(<$param: $crate::Decode>)? $crate::Decode for $name$(<$param>)? {
            fn decode(input: &mut $crate::Input) -> $crate::Result<Self> {
                // Struct literal fields are evaluated in the order written: the encoding order.
                Ok($name {
                    $($field: $crate::Decode::decode(input)
                        .map_err(|error: $crate::Error| error.context(concat!(stringify!($name), ".", stringify!($field))))?),*
                })
            }
        }
    };
}

/// Both directions for a fieldless enum, one byte per variant.
#[macro_export]
macro_rules! codec_enum {
    ($name:ident { $($variant:ident = $byte:literal),* $(,)? }) => {
        impl $crate::Encode for $name {
            fn encode(&self, out: &mut Vec<u8>) {
                // Exhaustive: a variant missing from the list does not compile.
                out.push(match self { $($name::$variant => $byte),* });
            }
        }

        impl $crate::Decode for $name {
            fn decode(input: &mut $crate::Input) -> $crate::Result<Self> {
                match input.byte()? {
                    $($byte => Ok($name::$variant),)*
                    other => Err($crate::Error::msg(format!(concat!("unknown ", stringify!($name), " byte {}"), other))),
                }
            }
        }
    };
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round_trip<T: Encode + Decode + PartialEq + std::fmt::Debug>(value: &T) -> usize {
        let mut bytes = Vec::new();
        value.encode(&mut bytes);
        let mut input = Input::new(&bytes);
        assert_eq!(&T::decode(&mut input).unwrap(), value);
        assert!(input.is_empty(), "every byte read back");
        bytes.len()
    }

    #[test]
    fn integers_round_trip_at_their_edges_and_small_ones_take_one_byte() {
        for value in [0i64, 1, -1, 63, -64, 64, -65, i64::MAX, i64::MIN, 92514] {
            round_trip(&value);
        }
        for value in [0u64, 127, 128, u64::MAX] {
            round_trip(&value);
        }
        assert_eq!(round_trip(&-64i64), 1);
        assert_eq!(round_trip(&92514i64), 3, "a Forever quest id takes 3 bytes");
        assert_eq!(round_trip(&u32::MAX), 5);
    }

    #[test]
    fn floats_keep_their_exact_bits() {
        for value in [0.0, -0.0, 0.1 + 0.2, 1e-300, f64::MAX, 3601.004999999999] {
            let mut bytes = Vec::new();
            value.encode(&mut bytes);
            let back = f64::decode(&mut Input::new(&bytes)).unwrap();
            assert_eq!(back.to_bits(), value.to_bits());
        }
    }

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Colour {
        Red,
        Blue,
    }
    codec_enum!(Colour { Red = 0, Blue = 1 });

    #[derive(PartialEq, Debug)]
    struct Sample {
        name: String,
        colour: Colour,
        sizes: Vec<i64>,
        note: Option<String>,
        table: BTreeMap<u32, bool>,
    }
    codec_struct!(Sample {
        name,
        colour,
        sizes,
        note,
        table
    });

    fn sample() -> Sample {
        Sample {
            name: "Ü name".into(),
            colour: Colour::Blue,
            sizes: vec![-5, 0, 92514],
            note: None,
            table: BTreeMap::from([(1, true), (300, false)]),
        }
    }

    #[test]
    fn a_struct_round_trips_through_the_macros() {
        round_trip(&sample());
        round_trip(&Sample {
            note: Some(String::new()),
            colour: Colour::Red,
            ..sample()
        });
    }

    #[test]
    fn truncated_or_corrupt_bytes_fail_and_name_the_field() {
        let mut bytes = Vec::new();
        sample().encode(&mut bytes);
        for cut in [0, 1, bytes.len() / 2, bytes.len() - 1] {
            assert!(Sample::decode(&mut Input::new(&bytes[..cut])).is_err(), "cut at {cut}");
        }
        let error = Sample::decode(&mut Input::new(&bytes[..bytes.len() - 1])).unwrap_err();
        assert!(format!("{error:#}").starts_with("Sample.table"), "{error:#}");
        // A length far beyond the bytes left fails up front.
        let mut huge = Vec::new();
        write_varint(&mut huge, u64::MAX >> 1);
        assert!(Vec::<i64>::decode(&mut Input::new(&huge)).is_err());
        assert!(bool::decode(&mut Input::new(&[2])).is_err());
        assert!(Colour::decode(&mut Input::new(&[7])).is_err());
    }
}
