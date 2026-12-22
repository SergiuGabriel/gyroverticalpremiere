// SPDX-License-Identifier: MIT OR Apache-2.0
// Copyright © 2021 Adrian <adrian.eddy at gmail>

use serde::Serialize;
use std::collections::*;

macro_rules! declare_groups {
    ($($field:ident),*,) => {
        #[allow(dead_code)]
        #[derive(PartialEq, Eq, PartialOrd, Ord, Hash, Clone, Debug)]
        pub enum GroupId {
            $($field,)*
            UnknownGroup(u32),
            Custom(std::borrow::Cow<'static, str>),
            Any // For filtering, shouldn't be used directly
        }
        impl Serialize for GroupId {
            fn serialize<S>(&self, s: S) -> Result<S::Ok, S::Error> where S: serde::Serializer {
                match self {
                    GroupId::UnknownGroup(x) => s.serialize_str(&format!("0x{:x}", x)),
                    GroupId::Custom(x)       => s.serialize_str(x),
                    GroupId::Any             => s.serialize_str("*"),
                    $(GroupId::$field        => s.serialize_str(stringify!($field)),)*
                }
            }
        }
        impl std::fmt::Display for GroupId {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                match self {
                    GroupId::UnknownGroup(x) => f.write_str(&format!("0x{:x}", x)),
                    GroupId::Custom(x)       => f.write_str(x),
                    GroupId::Any             => f.write_str("*"),
                    $(GroupId::$field        => f.write_str(stringify!($field)),)*
                }
            }
        }
        impl std::str::FromStr for GroupId {
            type Err = std::num::ParseIntError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Ok(match s {
                    $(stringify!($field) => GroupId::$field,)*
                    "*" => GroupId::Any,
                    _ if s.starts_with("0x") => GroupId::UnknownGroup(u32::from_str_radix(&s[2..], 16)?),
                    _ => GroupId::Custom(s.to_string().into())
                })
            }
        }
    }
}

macro_rules! declare_ids {
    ($($field:ident),*,) => {
        #[allow(dead_code)]
        #[derive(PartialEq, Eq, PartialOrd, Ord, Hash, Clone, Debug)]
        pub enum TagId {
            $($field,)*
            Unknown(u32),
            File(String),
            Custom(std::borrow::Cow<'static, str>),
            Any // For filtering, shouldn't be used directly
        }
        impl Serialize for TagId {
            fn serialize<S>(&self, s: S) -> Result<S::Ok, S::Error> where S: serde::Serializer {
                match self {
                    TagId::Unknown(x)      => s.serialize_str(&format!("0x{:x}", x)),
                    TagId::Custom(x)       => s.serialize_str(x),
                    TagId::File(x)         => s.serialize_str(x),
                    TagId::Any             => s.serialize_str("*"),
                    $(TagId::$field        => s.serialize_str(stringify!($field)),)*
                }
            }
        }
        impl std::fmt::Display for TagId {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                match self {
                    TagId::Unknown(x)      => f.write_str(&format!("0x{:x}", x)),
                    TagId::Custom(x)       => f.write_str(x),
                    TagId::File(x)         => f.write_str(x),
                    TagId::Any             => f.write_str("*"),
                    $(TagId::$field        => f.write_str(stringify!($field)),)*
                }
            }
        }
        impl std::str::FromStr for TagId {
            type Err = std::num::ParseIntError;

            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Ok(match s {
                    $(stringify!($field) => TagId::$field,)*
                    "*" => TagId::Any,
                    _ if s.starts_with("0x") => TagId::Unknown(u32::from_str_radix(&s[2..], 16)?),
                    _ => TagId::Custom(s.to_string().into())
                })
            }
        }
    }
}

macro_rules! declare_types {
    ($($field:ident:$type:ty),*,) => {
        #[allow(non_camel_case_types)]
        #[allow(dead_code)]
        #[derive(Clone)]
        pub enum TagValue {
            $($field(ValueType<$type>),)*
            Unknown(ValueType<()>),
        }
        impl ToString for TagValue {
            fn to_string(&self) -> String {
                match &self {
                    $(TagValue::$field(t) => (t.format_fn)(t.get()),)*
                    TagValue::Unknown(t) => format!("{} bytes: {}", t.raw_data.len(), crate::util::to_hex(&t.raw_data[..])),
                }
            }
        }
        impl Serialize for TagValue {
            fn serialize<S>(&self, s: S) -> Result<S::Ok, S::Error> where S: serde::Serializer {
                match &self {
                    $(TagValue::$field(t) => serde::Serialize::serialize(t.get(), s),)*
                    TagValue::Unknown(t) => s.serialize_bytes(&t.raw_data),
                }
            }
        }

        /*impl<T> std::convert::TryInto<ValueType<T>> for TagValue {
            type Error = &'static str;
            fn try_into(self) -> Result<ValueType<T>, Self::Error> {
                match self {
                    $(TagValue::$field(t) => Ok(t),)*
                    TagValue::Unknown(t) => Err("Unknown TagValue"),
                    _ => Err("Unknown TagValue")
                }
            }
        }*/
        pub trait GetWithType<T> { fn get_t(&self, k: TagId) -> Option<&T>; }
        $(
            impl std::convert::TryInto<$type> for TagValue {
                type Error = &'static str;
                fn try_into(self) -> Result<$type, Self::Error> {
                    if let TagValue::$field(t) = self {
                        return Ok(t.get().clone());
                    }
                    Err("Unknown TagValue")
                }
            }
            impl GetWithType<$type> for TagMap {
                fn get_t(&self, k: TagId) -> Option<&$type> {
                    if let Some(v) = self.get(&k) {
                        if let TagValue::$field(vv) = &v.value {
                            return Some(vv.get());
                        }
                    }
                    None
                }
            }
        )*
        impl std::fmt::Debug for TagValue {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                match &self {
                    $(TagValue::$field(t) => f.write_fmt(format_args!("TagValue(\n\tType: {}\n\tValue: {:?}\n\tFormatted value: {}\n)", stringify!($field), &t.get(), self.to_string())),)*
                    TagValue::Unknown(_)  => f.write_fmt(format_args!("TagValue(\n\tType: Unknown\n\tValue: {}\n)", self.to_string()))
                }
            }
        }
    };
}

include!("tags.rs");

#[derive(Debug, Clone, Serialize)]
#[allow(non_camel_case_types)]
pub enum Scalar {
    u8(u8),   i8(i8),
    u16(u16), i16(i16),
    u32(u32), i32(i32),
    u64(u64), i64(i64),
    f32(f32), f64(f64),
    String(String),
    bool(bool),
}

#[derive(Debug, Clone)]
pub struct TagDescription {
    pub group: GroupId,
    pub id: TagId,
    pub native_id: Option<u32>,
    /// afterwedd: borrowed for the names the parsers have in their code, instead of a copy of the name for every tag of
    /// every frame
    pub description: std::borrow::Cow<'static, str>,
    pub value: TagValue,
}

type ParseFn<T> = fn(&mut std::io::Cursor::<&[u8]>) -> std::io::Result<T>;

/// afterwedd: the parsed value is boxed. Inline, `TagValue` was as large as its largest type (560 bytes), so a tag took 648
/// bytes and every node of a sample's maps 7.5 KB: 215 KB for each frame of a Sony FX6 clip, 38 GB for an hour of it.
/// `OnceLock` rather than `OnceCell`, so the samples can be read from several threads
#[derive(Clone)]
pub struct ValueType<T> {
    parse_fn: Option<ParseFn<T>>,
    format_fn: fn(&T) -> String,
    parsed_value: std::sync::OnceLock<Box<T>>,
    pub raw_data: Vec<u8>
}
impl<T: Default> ValueType<T> {
    pub fn new(parse_fn: ParseFn<T>, format_fn: fn(&T) -> String, raw_data: Vec<u8>) -> ValueType<T> {
        ValueType {
            parse_fn: Some(parse_fn),
            format_fn,
            raw_data,
            parsed_value: std::sync::OnceLock::new()
        }
    }
    pub fn new_parsed(format_fn: fn(&T) -> String, parsed_value: T, raw_data: Vec<u8>) -> ValueType<T> {
        let v = std::sync::OnceLock::new();
        let _ = v.set(Box::new(parsed_value));
        ValueType {
            parse_fn: None,
            format_fn,
            raw_data,
            parsed_value: v
        }
    }
    pub fn get(&self) -> &T {
        self.parsed_value.get_or_init(|| {
            let mut tag_slice = std::io::Cursor::new(&self.raw_data[..]);
            match (self.parse_fn.expect("value not parsed"))(&mut tag_slice) {
                Ok(v) => { return Box::new(v); },
                Err(e) => {
                    log::error!("Parsing error {:?}: {}", e, pretty_hex::pretty_hex(&self.raw_data));
                    return Box::new(T::default());
                }
            }
        })
    }
    pub fn get_mut(&mut self) -> &mut T {
        self.parsed_value.get_mut().unwrap()
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct Vector3<T> {
    pub x: T,
    pub y: T,
    pub z: T,
}
impl<T: std::convert::Into<f64>> Vector3<T> {
    pub fn into_scaled(self, raw2unit: &f64, unit2deg: &f64) -> Vector3<f64> {
        Vector3 {
            x: self.x.into() / raw2unit * unit2deg,
            y: self.y.into() / raw2unit * unit2deg,
            z: self.z.into() / raw2unit * unit2deg,
        }
    }
}
impl Vector3<f64> {
    pub fn orient(&self, io: &[u8]) -> Vector3<f64> {
        let map = |o: u8| -> f64 {
            match o as char {
                'X' => self.x, 'x' => -self.x,
                'Y' => self.y, 'y' => -self.y,
                'Z' => self.z, 'z' => -self.z,
                err => { panic!("Invalid orientation {}", err); }
            }
        };
        Vector3 { x: map(io[0]), y: map(io[1]), z: map(io[2]) }
    }
}
#[derive(Debug, Clone, Serialize, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct TimeVector3<T, TT = T> {
    pub t: TT,
    pub x: T,
    pub y: T,
    pub z: T,
}
impl<T: std::convert::Into<f64>> TimeVector3<T> {
    pub fn into_scaled(self, raw2unit: &f64, unit2deg: &f64) -> Vector3<f64> {
        Vector3 {
            x: self.x.into() / raw2unit * unit2deg,
            y: self.y.into() / raw2unit * unit2deg,
            z: self.z.into() / raw2unit * unit2deg,
        }
    }
}
#[derive(Debug, Clone, Serialize, Default)]
pub struct TimeArray8<T> {
    pub t: f64,
    pub v: [T; 8]
}
#[derive(Debug, Clone, Serialize, Default)]
pub struct TimeArray4<T> {
    pub t: f64,
    pub v: [T; 4]
}
#[derive(Debug, Clone, Serialize, Default)]
pub struct TimeArray2<T> {
    pub t: f64,
    pub v: [T; 2]
}
#[derive(Debug, Clone, Serialize, Default)]
pub struct TimeScalar<T> {
    pub t: f64,
    pub v: T
}
#[derive(Debug, Copy, Clone, Serialize, Default)]
pub struct Quaternion<T> {
    pub w: T,
    pub x: T,
    pub y: T,
    pub z: T,
}
impl<T: Copy + std::ops::Mul<Output = T> + std::ops::Sub<Output = T> + std::ops::Add<Output = T>> std::ops::Mul for Quaternion<T> {
    type Output = Self;
    fn mul(self, rhs: Self) -> Self {
        Self {
            w: self.w * rhs.w - self.x * rhs.x - self.y * rhs.y - self.z * rhs.z,
            x: self.w * rhs.x + self.x * rhs.w + self.y * rhs.z - self.z * rhs.y,
            y: self.w * rhs.y - self.x * rhs.z + self.y * rhs.w + self.z * rhs.x,
            z: self.w * rhs.z + self.x * rhs.y - self.y * rhs.x + self.z * rhs.w
        }
    }
}
impl<T: Copy + std::ops::Sub<Output = T>> std::ops::Sub for Quaternion<T> {
    type Output = Self;
    fn sub(self, rhs: Self) -> Self {
        Self {
            w: self.w - rhs.w,
            x: self.x - rhs.x,
            y: self.y - rhs.y,
            z: self.z - rhs.z
        }
    }
}
impl<T: Copy + std::ops::Neg<Output = T>> std::ops::Neg for Quaternion<T> {
    type Output = Self;
    fn neg(self) -> Self {
        Self { w: -self.w, x: -self.x, y: -self.y, z: -self.z }
    }
}
impl<T: Copy + std::ops::Mul<Output = T> + std::ops::Add<Output = T>> Quaternion<T> {
    pub fn norm_squared(&self) -> T {
        self.w * self.w +
        self.x * self.x +
        self.y * self.y +
        self.z * self.z
    }
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct TimeQuaternion<T> {
    pub t: f64,
    pub v: Quaternion<T>
}

#[derive(Debug, Clone, Serialize, Default)]
pub struct GpsData {
    pub is_acquired: bool,
    pub unix_timestamp: f64,
    pub lat: f64,
    pub lon: f64,
    pub speed: f64, // in km/h
    pub track: f64,
    pub altitude: f64, // in m
}

#[macro_export]
macro_rules! tag {
    ($group:expr, $id:expr, $name:expr, $type:ident, $format:literal, $body:expr, $tag_data:expr) => {
        TagDescription { group: $group, id: $id, description: $name.into(), value: TagValue::$type(ValueType::new($body, |v| format!($format, v), $tag_data.to_vec())), native_id: None }
    };
    ($group:expr, $id:expr, $name:expr, $type:ident, $format:expr, $body:expr, $tag_data:expr) => {
        TagDescription { group: $group, id: $id, description: $name.into(), value: TagValue::$type(ValueType::new($body, $format, $tag_data.to_vec())), native_id: None }
    };
    (parsed $group:expr, $id:expr, $name:expr, $type:ident, $format:expr, $val:expr, $tag_data:expr) => {
        TagDescription { group: $group, id: $id, description: $name.into(), value: TagValue::$type(ValueType::new_parsed($format, $val, $tag_data.to_vec())), native_id: None }
    };
    ($group:expr, $id:expr, $name:expr, $tag_data:expr) => {
        TagDescription { group: $group, id: $id, description: $name.into(), value: TagValue::Unknown(ValueType::new(|_| Ok(()), |_| "".into(), $tag_data.to_vec())), native_id: None }
    };
}

/// afterwedd: the tags of a group, by their id, in a sorted list. A `BTreeMap` takes room for eleven tags for the groups that
/// have one or two, in every frame of the file. The calls are the map's
#[derive(Clone, Debug, Default)]
pub struct TagMap(Vec<(TagId, TagDescription)>);
impl TagMap {
    pub fn new() -> Self { Self::default() }
    fn find(&self, k: &TagId) -> Result<usize, usize> { self.0.binary_search_by(|x| x.0.cmp(k)) }
    pub fn len(&self) -> usize { self.0.len() }
    pub fn is_empty(&self) -> bool { self.0.is_empty() }
    pub fn contains_key(&self, k: &TagId) -> bool { self.find(k).is_ok() }
    pub fn get(&self, k: &TagId) -> Option<&TagDescription> { self.find(k).ok().map(|i| &self.0[i].1) }
    pub fn get_mut(&mut self, k: &TagId) -> Option<&mut TagDescription> { self.find(k).ok().map(|i| &mut self.0[i].1) }
    pub fn insert(&mut self, k: TagId, v: TagDescription) -> Option<TagDescription> {
        match self.find(&k) {
            Ok(i) => Some(std::mem::replace(&mut self.0[i].1, v)),
            Err(i) => {
                // A handful at a time: the lists are short and many
                if self.0.len() == self.0.capacity() { self.0.reserve_exact(4); }
                self.0.insert(i, (k, v));
                None
            }
        }
    }
    pub fn remove(&mut self, k: &TagId) -> Option<TagDescription> { self.find(k).ok().map(|i| self.0.remove(i).1) }
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = (&TagId, &TagDescription)> + ExactSizeIterator + Clone { self.0.iter().map(|x| (&x.0, &x.1)) }
    pub fn iter_mut(&mut self) -> impl DoubleEndedIterator<Item = (&TagId, &mut TagDescription)> + ExactSizeIterator { self.0.iter_mut().map(|x| (&x.0, &mut x.1)) }
    pub fn keys(&self) -> impl DoubleEndedIterator<Item = &TagId> + ExactSizeIterator + Clone { self.0.iter().map(|x| &x.0) }
    pub fn values(&self) -> impl DoubleEndedIterator<Item = &TagDescription> + ExactSizeIterator + Clone { self.0.iter().map(|x| &x.1) }
    pub fn values_mut(&mut self) -> impl DoubleEndedIterator<Item = &mut TagDescription> + ExactSizeIterator { self.0.iter_mut().map(|x| &mut x.1) }
    pub fn shrink_to_fit(&mut self) { self.0.shrink_to_fit(); }
}
impl Extend<(TagId, TagDescription)> for TagMap {
    fn extend<I: IntoIterator<Item = (TagId, TagDescription)>>(&mut self, iter: I) { for (k, v) in iter { self.insert(k, v); } }
}
impl FromIterator<(TagId, TagDescription)> for TagMap {
    fn from_iter<I: IntoIterator<Item = (TagId, TagDescription)>>(iter: I) -> Self { let mut m = Self::new(); m.extend(iter); m }
}
impl<const N: usize> From<[(TagId, TagDescription); N]> for TagMap {
    fn from(x: [(TagId, TagDescription); N]) -> Self { x.into_iter().collect() }
}
impl IntoIterator for TagMap {
    type Item = (TagId, TagDescription);
    type IntoIter = std::vec::IntoIter<(TagId, TagDescription)>;
    fn into_iter(self) -> Self::IntoIter { self.0.into_iter() }
}
impl<'a> IntoIterator for &'a TagMap {
    type Item = (&'a TagId, &'a TagDescription);
    type IntoIter = std::iter::Map<std::slice::Iter<'a, (TagId, TagDescription)>, fn(&'a (TagId, TagDescription)) -> (&'a TagId, &'a TagDescription)>;
    fn into_iter(self) -> Self::IntoIter { self.0.iter().map(|x| (&x.0, &x.1)) }
}
impl std::ops::Index<&TagId> for TagMap {
    type Output = TagDescription;
    fn index(&self, k: &TagId) -> &TagDescription { self.get(k).expect("no entry found for key") }
}
pub type GroupedTagMap = BTreeMap<GroupId, TagMap>;
