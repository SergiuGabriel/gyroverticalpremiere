// SPDX-License-Identifier: MIT OR Apache-2.0
// afterwedd

//! A map of times (µs) to values, for the motion data: thousands of readings a second, put in once in their order and then
//! looked up by time and walked over, many times. It's two sorted lists, which take half the memory a `BTreeMap` does and
//! are walked over without following pointers, and a lookup starts from where the time would be if the readings were evenly
//! spaced, which they nearly are: a step or two from there instead of a search from the root. The calls are `BTreeMap`'s,
//! and what they return is the same.

use std::iter::{ FusedIterator, Zip };
use std::ops::{ Bound, RangeBounds };

#[derive(Clone, PartialEq)]
pub struct TimeMap<V> { times: Vec<i64>, values: Vec<V> }

impl<V> Default for TimeMap<V> { fn default() -> Self { Self::new() } }
impl<V: std::fmt::Debug> std::fmt::Debug for TimeMap<V> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result { f.debug_map().entries(self.iter()).finish() }
}

pub type Iter<'a, V> = Zip<std::slice::Iter<'a, i64>, std::slice::Iter<'a, V>>;
pub type IterMut<'a, V> = Zip<std::slice::Iter<'a, i64>, std::slice::IterMut<'a, V>>;
pub type IntoIter<V> = Zip<std::vec::IntoIter<i64>, std::vec::IntoIter<V>>;

impl<V> TimeMap<V> {
    pub const fn new() -> Self { Self { times: Vec::new(), values: Vec::new() } }
    pub fn with_capacity(n: usize) -> Self { Self { times: Vec::with_capacity(n), values: Vec::with_capacity(n) } }
    /// The times and the values of a map, in the order of the times. `None` when the times aren't increasing or there isn't
    /// a value for each
    pub fn from_sorted(times: Vec<i64>, values: Vec<V>) -> Option<Self> {
        (times.len() == values.len() && times.windows(2).all(|w| w[0] < w[1])).then_some(Self { times, values })
    }
    pub fn times(&self) -> &[i64] { &self.times }
    pub fn as_slice(&self) -> &[V] { &self.values }
    pub fn as_mut_slice(&mut self) -> &mut [V] { &mut self.values }
    /// The times, and the values to change
    pub fn split_mut(&mut self) -> (&[i64], &mut [V]) { (&self.times, &mut self.values) }

    pub fn len(&self) -> usize { self.times.len() }
    pub fn is_empty(&self) -> bool { self.times.is_empty() }
    pub fn clear(&mut self) { self.times.clear(); self.values.clear(); }
    pub fn shrink_to_fit(&mut self) { self.times.shrink_to_fit(); self.values.shrink_to_fit(); }

    /// The place of the first time that isn't before `t`: the number of the times before it
    pub fn lower_bound(&self, t: i64) -> usize {
        let times = &self.times[..];
        let n = times.len();
        let (Some(&first), Some(&last)) = (times.first(), times.last()) else { return 0 };
        if t <= first { return 0; }
        if t > last { return n; }
        // first < t <= last, so there are two times at least. Where `t` would be with the times evenly spaced, and from
        // there on in steps twice as long each until it's passed
        let guess = ((t as f64 - first as f64) / (last as f64 - first as f64) * (n - 1) as f64) as usize;
        let guess = guess.min(n - 1);
        let (mut low, mut high);
        let mut step = 1;
        if times[guess] < t {
            low = guess; // before `t`
            high = guess + 1;
            while high < n && times[high] < t { low = high; step *= 2; high += step; }
            high = high.min(n);
        } else {
            high = guess; // not before `t`
            loop {
                low = high.saturating_sub(step);
                if times[low] < t { break; } // reached at the first time at the latest
                high = low;
                step *= 2;
            }
        }
        low + 1 + times[low + 1..high].partition_point(|x| *x < t)
    }
    /// The number of the times that are at `t` or before it
    pub fn upper_bound(&self, t: i64) -> usize {
        let i = self.lower_bound(t);
        i + (self.times.get(i) == Some(&t)) as usize
    }
    fn place(&self, t: i64) -> Option<usize> { let i = self.lower_bound(t); (self.times.get(i) == Some(&t)).then_some(i) }

    pub fn contains_key(&self, t: &i64) -> bool { self.place(*t).is_some() }
    pub fn get(&self, t: &i64) -> Option<&V> { self.place(*t).map(|i| &self.values[i]) }
    pub fn get_mut(&mut self, t: &i64) -> Option<&mut V> { self.place(*t).map(|i| &mut self.values[i]) }
    pub fn get_key_value(&self, t: &i64) -> Option<(&i64, &V)> { self.place(*t).map(|i| (&self.times[i], &self.values[i])) }
    pub fn insert(&mut self, t: i64, v: V) -> Option<V> {
        if self.times.last().is_none_or(|last| *last < t) {
            self.times.push(t);
            self.values.push(v);
            return None;
        }
        let i = self.lower_bound(t);
        if self.times.get(i) == Some(&t) { return Some(std::mem::replace(&mut self.values[i], v)); }
        self.times.insert(i, t);
        self.values.insert(i, v);
        None
    }
    pub fn remove(&mut self, t: &i64) -> Option<V> { self.place(*t).map(|i| { self.times.remove(i); self.values.remove(i) }) }

    pub fn iter(&self) -> Iter<'_, V> { self.times.iter().zip(self.values.iter()) }
    pub fn iter_mut(&mut self) -> IterMut<'_, V> { self.times.iter().zip(self.values.iter_mut()) }
    pub fn keys(&self) -> std::slice::Iter<'_, i64> { self.times.iter() }
    pub fn values(&self) -> std::slice::Iter<'_, V> { self.values.iter() }
    pub fn values_mut(&mut self) -> std::slice::IterMut<'_, V> { self.values.iter_mut() }
    pub fn into_keys(self) -> std::vec::IntoIter<i64> { self.times.into_iter() }
    pub fn into_values(self) -> std::vec::IntoIter<V> { self.values.into_iter() }

    fn places(&self, range: impl RangeBounds<i64>) -> std::ops::Range<usize> {
        let from = match range.start_bound() { Bound::Included(t) => self.lower_bound(*t), Bound::Excluded(t) => self.upper_bound(*t), Bound::Unbounded => 0 };
        let to = match range.end_bound() { Bound::Included(t) => self.upper_bound(*t), Bound::Excluded(t) => self.lower_bound(*t), Bound::Unbounded => self.len() };
        from..to.max(from)
    }
    pub fn range(&self, range: impl RangeBounds<i64>) -> Iter<'_, V> {
        let p = self.places(range);
        self.times[p.clone()].iter().zip(self.values[p].iter())
    }
    pub fn range_mut(&mut self, range: impl RangeBounds<i64>) -> IterMut<'_, V> {
        let p = self.places(range);
        self.times[p.clone()].iter().zip(self.values[p].iter_mut())
    }

    pub fn first_key_value(&self) -> Option<(&i64, &V)> { Some((self.times.first()?, self.values.first()?)) }
    pub fn last_key_value(&self) -> Option<(&i64, &V)> { Some((self.times.last()?, self.values.last()?)) }
    pub fn pop_first(&mut self) -> Option<(i64, V)> { (!self.is_empty()).then(|| (self.times.remove(0), self.values.remove(0))) }
    pub fn pop_last(&mut self) -> Option<(i64, V)> { Some((self.times.pop()?, self.values.pop()?)) }

    pub fn retain(&mut self, mut keep: impl FnMut(&i64, &mut V) -> bool) {
        let mut i = 0;
        let mut kept = Vec::with_capacity(self.len());
        self.values.retain_mut(|v| { let k = keep(&self.times[i], v); kept.push(k); i += 1; k });
        let mut i = 0;
        self.times.retain(|_| { i += 1; kept[i - 1] });
    }
    /// The entries of `other`, which is left empty, in this map: they replace the ones of the same times
    pub fn append(&mut self, other: &mut Self) {
        let other = std::mem::take(other);
        if self.is_empty() { *self = other; return; }
        self.extend(other);
    }
    pub fn split_off(&mut self, t: &i64) -> Self {
        let i = self.lower_bound(*t);
        Self { times: self.times.split_off(i), values: self.values.split_off(i) }
    }
}

impl<V> std::ops::Index<&i64> for TimeMap<V> {
    type Output = V;
    fn index(&self, t: &i64) -> &V { self.get(t).expect("no entry found for key") }
}
impl<V> Extend<(i64, V)> for TimeMap<V> {
    fn extend<I: IntoIterator<Item = (i64, V)>>(&mut self, iter: I) {
        let mut iter = iter.into_iter();
        self.times.reserve(iter.size_hint().0);
        self.values.reserve(iter.size_hint().0);
        // In order, the usual, they go to the end. From the first one that doesn't, all of them are put in order at once:
        // the last one of a time is its value, as when they're put in one after the other
        while let Some((t, v)) = iter.next() {
            match self.times.last() {
                Some(last) if *last > t => {
                    let mut all: Vec<(i64, V)> = std::mem::take(self).into_iter().chain([(t, v)]).chain(iter).collect();
                    all.sort_by_key(|x| x.0);
                    for (t, v) in all { self.push(t, v); }
                    return;
                }
                _ => self.push(t, v),
            }
        }
    }
}
impl<V> TimeMap<V> {
    /// At the end, `t` being the last time or after it
    fn push(&mut self, t: i64, v: V) {
        if self.times.last() == Some(&t) {
            *self.values.last_mut().unwrap() = v;
        } else {
            self.times.push(t);
            self.values.push(v);
        }
    }
}
impl<V> FromIterator<(i64, V)> for TimeMap<V> {
    fn from_iter<I: IntoIterator<Item = (i64, V)>>(iter: I) -> Self { let mut map = Self::new(); map.extend(iter); map }
}
impl<V, const N: usize> From<[(i64, V); N]> for TimeMap<V> {
    fn from(v: [(i64, V); N]) -> Self { v.into_iter().collect() }
}
impl<V> IntoIterator for TimeMap<V> {
    type Item = (i64, V);
    type IntoIter = IntoIter<V>;
    fn into_iter(self) -> IntoIter<V> { self.times.into_iter().zip(self.values) }
}
impl<'a, V> IntoIterator for &'a TimeMap<V> {
    type Item = (&'a i64, &'a V);
    type IntoIter = Iter<'a, V>;
    fn into_iter(self) -> Iter<'a, V> { self.iter() }
}
impl<'a, V> IntoIterator for &'a mut TimeMap<V> {
    type Item = (&'a i64, &'a mut V);
    type IntoIter = IterMut<'a, V>;
    fn into_iter(self) -> IterMut<'a, V> { self.iter_mut() }
}

// As a map, the same in a file as a `BTreeMap`
impl<V: serde::Serialize> serde::Serialize for TimeMap<V> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> { s.collect_map(self.iter()) }
}
impl<'de, V: serde::Deserialize<'de>> serde::Deserialize<'de> for TimeMap<V> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct Visitor<V>(std::marker::PhantomData<V>);
        impl<'de, V: serde::Deserialize<'de>> serde::de::Visitor<'de> for Visitor<V> {
            type Value = TimeMap<V>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result { f.write_str("a map") }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut out: Vec<(i64, V)> = Vec::with_capacity(map.size_hint().unwrap_or(0).min(1 << 20));
                while let Some(x) = map.next_entry()? { out.push(x); }
                Ok(out.into_iter().collect())
            }
        }
        d.deserialize_map(Visitor(std::marker::PhantomData))
    }
}

/// `a` and `b`, one from each, from both ends
#[allow(dead_code)]
fn assert_iterators() {
    fn both<T: DoubleEndedIterator + ExactSizeIterator + FusedIterator>() {}
    both::<Iter<'static, u8>>(); both::<IterMut<'static, u8>>(); both::<IntoIter<u8>>();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn same(a: &TimeMap<u32>, b: &BTreeMap<i64, u32>) { assert!(a.iter().eq(b.iter()), "{a:?}\n{b:?}"); }

    #[test]
    fn a_time_map_is_the_btree_map_of_the_same_entries() {
        // Evenly spaced times with a jitter, times far apart, the same time twice and times out of order
        let mut x = 88172645463325252u64;
        let mut random = move |n: u64| { x ^= x << 13; x ^= x >> 7; x ^= x << 17; x % n };
        for round in 0..200 {
            let n = random(300) as i64;
            let entries: Vec<(i64, u32)> = (0..n).map(|i| {
                let t = match round % 4 {
                    0 => i * 500 + random(499) as i64,
                    1 => i * i * i - 5000,
                    2 => random(200) as i64 - 100,
                    _ => -i * 500,
                };
                (t, random(1000) as u32)
            }).collect();
            let (mut a, mut b): (TimeMap<u32>, BTreeMap<i64, u32>) = (entries.iter().copied().collect(), entries.iter().copied().collect());
            same(&a, &b);
            let (mut c, mut d) = (TimeMap::new(), BTreeMap::new());
            for (t, v) in &entries { assert_eq!(c.insert(*t, *v), d.insert(*t, *v)); }
            same(&c, &d);
            let mut times: Vec<i64> = entries.iter().flat_map(|e| [e.0 - 1, e.0, e.0 + 1]).collect();
            times.extend([i64::MIN, -7, 0, 7, i64::MAX]);
            for t in times.iter().copied() {
                assert_eq!(a.get(&t), b.get(&t));
                assert!(a.range(t..).eq(b.range(t..)) && a.range(..t).eq(b.range(..t)) && a.range(..=t).eq(b.range(..=t)));
                assert_eq!(a.range(..=t).next_back(), b.range(..=t).next_back());
                let u = times[random(times.len() as u64) as usize];
                if t <= u { assert!(a.range(t..u).eq(b.range(t..u)) && a.range(t..=u).eq(b.range(t..=u))); }
            }
            assert_eq!((a.first_key_value(), a.last_key_value()), (b.first_key_value(), b.last_key_value()));
            let json = serde_json::to_string(&a).unwrap();
            assert_eq!(json, serde_json::to_string(&b).unwrap());
            same(&serde_json::from_str(&json).unwrap(), &b);
            let t = times[random(times.len() as u64) as usize];
            let (mut a2, mut b2) = (a.split_off(&t), b.split_off(&t));
            same(&a, &b); same(&a2, &b2);
            a2.retain(|k, v| (*k + *v as i64) % 3 != 0); b2.retain(|k, v| (*k + *v as i64) % 3 != 0);
            same(&a2, &b2);
            a2.append(&mut a); b2.append(&mut b);
            same(&a2, &b2); same(&a, &b);
            assert_eq!(a2.remove(&t), b2.remove(&t));
            same(&a2, &b2);
        }
    }
}
