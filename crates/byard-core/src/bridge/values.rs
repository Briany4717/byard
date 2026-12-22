//! The conversions of the types that are not one plain value: whole numbers
//! wider than an `Int`, times, sets and maps (RFC-0080 §5).
//!
//! A set crosses as the list of its items, and a map as the list of its
//! `{ key, value }` entries, which is how a view's own cross. One that keeps no
//! order is sent sorted, so that two runs of an app draw the same screen.

use std::cmp::Ordering;
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{BuildHasher, Hash};
use std::time::Duration;

use super::arguments::integer_fits;
use super::contract::TypeRef;
use super::{FromHostValue, HostValue, HostValueError, IntoHostValue};

/// Whole numbers that hold some an `Int` does not. A negative argument is
/// refused, and so is an answer past the largest `Int`.
macro_rules! wide_host_value {
    ($($t:ident),*) => {$(
        impl FromHostValue for $t {
            const HOST_TYPE: TypeRef = TypeRef::Int {
                min: 0,
                max: i64::MAX,
            };
            fn from_host(value: HostValue) -> Self {
                Self::try_from(i64::from_host(value).max(0)).unwrap_or(Self::MAX)
            }
            fn try_from_host(value: HostValue) -> Result<Self, HostValueError> {
                integer_fits(&value, stringify!($t), 0, i64::MAX)?;
                let n = i64::from_host(value);
                Self::try_from(n).map_err(|_| {
                    HostValueError::new(format!(
                        "{n} is not a `{}`, which goes from 0 to {} on this machine",
                        stringify!($t),
                        Self::MAX,
                    ))
                })
            }
        }
        impl IntoHostValue for $t {
            const HOST_TYPE: TypeRef = <Self as FromHostValue>::HOST_TYPE;
            fn into_host(self) -> HostValue {
                HostValue::Int(i64::try_from(self).unwrap_or(i64::MAX))
            }
            fn try_into_host(self) -> Result<HostValue, HostValueError> {
                i64::try_from(self)
                    .map(HostValue::Int)
                    .map_err(|_| past_the_end(self))
            }
        }
    )*};
}
wide_host_value!(u64, usize);

/// Why `number`, larger than every `Int`, does not cross.
fn past_the_end(number: impl std::fmt::Display) -> HostValueError {
    HostValueError::new(format!(
        "{number} is past the largest `Int`, which is {}",
        i64::MAX
    ))
}

/// A `Duration` crosses in whole milliseconds, which is what one of Byld
/// counts in.
impl FromHostValue for Duration {
    const HOST_TYPE: TypeRef = TypeRef::Duration;
    fn from_host(value: HostValue) -> Self {
        Self::from_millis(u64::from_host(value))
    }
    fn try_from_host(value: HostValue) -> Result<Self, HostValueError> {
        if let HostValue::Int(n @ ..0) = value {
            return Err(HostValueError::new(format!(
                "{n} ms is not a `Duration`, which is never less than nothing"
            )));
        }
        u64::try_from_host(value).map(Self::from_millis)
    }
}
impl IntoHostValue for Duration {
    const HOST_TYPE: TypeRef = TypeRef::Duration;
    fn into_host(self) -> HostValue {
        HostValue::Int(i64::try_from(self.as_millis()).unwrap_or(i64::MAX))
    }
    fn try_into_host(self) -> Result<HostValue, HostValueError> {
        let millis = self.as_millis();
        i64::try_from(millis)
            .map(HostValue::Int)
            .map_err(|_| past_the_end(millis))
    }
}

/// The list of what `items` are, or why one of them does not cross.
pub(super) fn try_list<T: IntoHostValue>(
    items: impl ExactSizeIterator<Item = T>,
) -> Result<HostValue, HostValueError> {
    // Collecting results would not know how many there are.
    let mut list = Vec::with_capacity(items.len());
    for (at, item) in items.enumerate() {
        list.push(item.try_into_host().map_err(|e| e.in_item(at))?);
    }
    Ok(HostValue::List(list))
}

/// The items of a list, each read as a `T`, or why one is not. What is not a
/// list has none.
fn try_items<T: FromHostValue, C: FromIterator<T>>(value: HostValue) -> Result<C, HostValueError> {
    items(value)
        .enumerate()
        .map(|(at, item)| T::try_from_host(item).map_err(|e| e.in_item(at)))
        .collect()
}

fn items(value: HostValue) -> std::vec::IntoIter<HostValue> {
    match value {
        HostValue::List(items) => items,
        _ => Vec::new(),
    }
    .into_iter()
}

impl<T: FromHostValue + Ord> FromHostValue for BTreeSet<T> {
    const HOST_TYPE: TypeRef = TypeRef::Set(&T::HOST_TYPE);
    fn from_host(value: HostValue) -> Self {
        items(value).map(T::from_host).collect()
    }
    fn try_from_host(value: HostValue) -> Result<Self, HostValueError> {
        try_items(value)
    }
}
impl<T: IntoHostValue> IntoHostValue for BTreeSet<T> {
    const HOST_TYPE: TypeRef = TypeRef::Set(&T::HOST_TYPE);
    fn into_host(self) -> HostValue {
        HostValue::List(self.into_iter().map(T::into_host).collect())
    }
    fn try_into_host(self) -> Result<HostValue, HostValueError> {
        try_list(self.into_iter())
    }
}

impl<T, S> FromHostValue for HashSet<T, S>
where
    T: FromHostValue + Eq + Hash,
    S: BuildHasher + Default,
{
    const HOST_TYPE: TypeRef = TypeRef::Set(&T::HOST_TYPE);
    fn from_host(value: HostValue) -> Self {
        items(value).map(T::from_host).collect()
    }
    fn try_from_host(value: HostValue) -> Result<Self, HostValueError> {
        try_items(value)
    }
}
impl<T: IntoHostValue, S> IntoHostValue for HashSet<T, S> {
    const HOST_TYPE: TypeRef = TypeRef::Set(&T::HOST_TYPE);
    fn into_host(self) -> HostValue {
        sorted(self.into_iter().map(T::into_host).collect())
    }
    fn try_into_host(self) -> Result<HostValue, HostValueError> {
        // The place of an item in a set that has no order says nothing.
        let mut list = Vec::with_capacity(self.len());
        for item in self {
            list.push(item.try_into_host()?);
        }
        Ok(sorted(list))
    }
}

/// The case that `value`, of an enum, is, and the values it carries: a case
/// with none is its name, and one with some is a record with `case`. Anything
/// else is of no case, which has no name.
///
/// What `#[derive(FromHostValue)]` reads an enum with.
#[doc(hidden)]
#[must_use]
pub fn case_of(value: HostValue) -> (String, Vec<(String, HostValue)>) {
    match value {
        HostValue::Str(case) => (case, Vec::new()),
        HostValue::Record(mut fields) => {
            let case = fields
                .iter()
                .position(|(name, _)| name == "case")
                .map(|at| fields.swap_remove(at).1);
            match case {
                Some(HostValue::Str(case)) => (case, fields),
                _ => (String::new(), fields),
            }
        }
        _ => (String::new(), Vec::new()),
    }
}

/// Why `case` is not one of the enum `name`, which has `cases`.
#[doc(hidden)]
#[must_use]
pub fn not_a_case(case: &str, name: &str, cases: &[&str]) -> HostValueError {
    let cases = cases.join("`, `");
    HostValueError::new(if case.is_empty() {
        format!("this is not a case of `{name}`, which has `{cases}`")
    } else {
        format!("`{case}` is not a case of `{name}`, which has `{cases}`")
    })
}

/// The entry of a map, as a view has it.
fn entry(key: HostValue, value: HostValue) -> HostValue {
    HostValue::Record(vec![("key".to_owned(), key), ("value".to_owned(), value)])
}

/// The key and the value of an entry. What an entry lacks is nothing.
fn parts(entry: HostValue) -> (HostValue, HostValue) {
    let (mut key, mut value) = (HostValue::Unit, HostValue::Unit);
    if let HostValue::Record(fields) = entry {
        for (name, field) in fields {
            match name.as_str() {
                "key" => key = field,
                "value" => value = field,
                _ => {}
            }
        }
    }
    (key, value)
}

fn entries<K: FromHostValue, V: FromHostValue, C: FromIterator<(K, V)>>(value: HostValue) -> C {
    items(value)
        .map(|entry| {
            let (key, value) = parts(entry);
            (K::from_host(key), V::from_host(value))
        })
        .collect()
}

fn try_entries<K: FromHostValue, V: FromHostValue, C: FromIterator<(K, V)>>(
    value: HostValue,
) -> Result<C, HostValueError> {
    items(value)
        .enumerate()
        .map(|(at, entry)| {
            let (key, value) = parts(entry);
            let key = K::try_from_host(key).map_err(|e| e.in_field("key").in_item(at))?;
            let value = V::try_from_host(value).map_err(|e| e.in_field("value").in_item(at))?;
            Ok((key, value))
        })
        .collect()
}

/// The entries of `map`, or why one of them does not cross.
fn try_map<K: IntoHostValue, V: IntoHostValue>(
    map: impl ExactSizeIterator<Item = (K, V)>,
) -> Result<Vec<HostValue>, HostValueError> {
    let mut list = Vec::with_capacity(map.len());
    for (at, (key, value)) in map.enumerate() {
        let key = key
            .try_into_host()
            .map_err(|e| e.in_field("key").in_item(at))?;
        let value = value
            .try_into_host()
            .map_err(|e| e.in_field("value").in_item(at))?;
        list.push(entry(key, value));
    }
    Ok(list)
}

impl<K: FromHostValue + Ord, V: FromHostValue> FromHostValue for BTreeMap<K, V> {
    const HOST_TYPE: TypeRef = TypeRef::map(&K::HOST_TYPE, &V::HOST_TYPE);
    fn from_host(value: HostValue) -> Self {
        entries(value)
    }
    fn try_from_host(value: HostValue) -> Result<Self, HostValueError> {
        try_entries(value)
    }
}
impl<K: IntoHostValue, V: IntoHostValue> IntoHostValue for BTreeMap<K, V> {
    const HOST_TYPE: TypeRef = TypeRef::map(&K::HOST_TYPE, &V::HOST_TYPE);
    fn into_host(self) -> HostValue {
        HostValue::List(
            self.into_iter()
                .map(|(key, value)| entry(key.into_host(), value.into_host()))
                .collect(),
        )
    }
    fn try_into_host(self) -> Result<HostValue, HostValueError> {
        try_map(self.into_iter()).map(HostValue::List)
    }
}

impl<K, V, S> FromHostValue for HashMap<K, V, S>
where
    K: FromHostValue + Eq + Hash,
    V: FromHostValue,
    S: BuildHasher + Default,
{
    const HOST_TYPE: TypeRef = TypeRef::map(&K::HOST_TYPE, &V::HOST_TYPE);
    fn from_host(value: HostValue) -> Self {
        entries(value)
    }
    fn try_from_host(value: HostValue) -> Result<Self, HostValueError> {
        try_entries(value)
    }
}
impl<K: IntoHostValue, V: IntoHostValue, S> IntoHostValue for HashMap<K, V, S> {
    const HOST_TYPE: TypeRef = TypeRef::map(&K::HOST_TYPE, &V::HOST_TYPE);
    fn into_host(self) -> HostValue {
        sorted(
            self.into_iter()
                .map(|(key, value)| entry(key.into_host(), value.into_host()))
                .collect(),
        )
    }
    fn try_into_host(self) -> Result<HostValue, HostValueError> {
        // The place of an entry in a map that has no order says nothing.
        let mut list = Vec::with_capacity(self.len());
        for (key, value) in self {
            let key = key.try_into_host().map_err(|e| e.in_field("key"))?;
            let value = value.try_into_host().map_err(|e| e.in_field("value"))?;
            list.push(entry(key, value));
        }
        Ok(sorted(list))
    }
}

/// `list` in an order that depends only on what is in it.
fn sorted(mut list: Vec<HostValue>) -> HostValue {
    list.sort_unstable_by(order);
    HostValue::List(list)
}

/// Any fixed order over every value: by kind, and then by what it holds. The
/// entries of a map are ordered by their keys, which come first in them.
fn order(a: &HostValue, b: &HostValue) -> Ordering {
    match (a, b) {
        (HostValue::Bool(a), HostValue::Bool(b)) => a.cmp(b),
        (HostValue::Int(a), HostValue::Int(b)) => a.cmp(b),
        (HostValue::Float(a), HostValue::Float(b)) => a.total_cmp(b),
        (HostValue::Str(a), HostValue::Str(b)) => a.cmp(b),
        (HostValue::Bytes(a), HostValue::Bytes(b)) => a.cmp(b),
        (HostValue::List(a), HostValue::List(b)) => {
            let first = a.iter().zip(b).map(|(a, b)| order(a, b));
            let first = first.into_iter().find(|o| o.is_ne());
            first.unwrap_or_else(|| a.len().cmp(&b.len()))
        }
        (HostValue::Record(a), HostValue::Record(b)) => {
            let first = a
                .iter()
                .zip(b)
                .map(|((an, a), (bn, b))| an.cmp(bn).then_with(|| order(a, b)))
                .find(|o| o.is_ne());
            first.unwrap_or_else(|| a.len().cmp(&b.len()))
        }
        _ => kind(a).cmp(&kind(b)),
    }
}

const fn kind(value: &HostValue) -> u8 {
    match value {
        HostValue::Unit => 0,
        HostValue::Bool(_) => 1,
        HostValue::Int(_) => 2,
        HostValue::Float(_) => 3,
        HostValue::Str(_) => 4,
        HostValue::List(_) => 5,
        HostValue::Record(_) => 6,
        HostValue::Bytes(_) => 7,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(s: &str) -> HostValue {
        HostValue::Str(s.to_owned())
    }

    fn list(items: impl IntoIterator<Item = i64>) -> HostValue {
        HostValue::List(items.into_iter().map(HostValue::Int).collect())
    }

    #[test]
    fn a_wide_number_crosses_as_an_int_or_not_at_all() {
        assert_eq!(7_u64.try_into_host(), Ok(HostValue::Int(7)));
        assert_eq!(7_usize.try_into_host(), Ok(HostValue::Int(7)));
        let past = u64::MAX.try_into_host().map_err(|e| e.to_string());
        assert_eq!(
            past,
            Err(
                "18446744073709551615 is past the largest `Int`, which is 9223372036854775807"
                    .to_owned()
            )
        );
        assert_eq!(u64::MAX.into_host(), HostValue::Int(i64::MAX));
        assert_eq!(u64::try_from_host(HostValue::Int(0)), Ok(0));
        assert!(u64::try_from_host(HostValue::Int(-1)).is_err());
        assert_eq!(u64::from_host(HostValue::Int(-1)), 0);
    }

    #[test]
    fn a_number_that_does_not_cross_is_found_wherever_it_is() {
        let rows = vec![Some(vec![1_u64]), None, Some(vec![2, u64::MAX])];
        let place = rows.try_into_host().map_err(|e| e.path().to_owned());
        assert_eq!(place, Err("[2][1]".to_owned()));
        let sizes = BTreeMap::from([("a".to_owned(), 1_u64), ("b".to_owned(), u64::MAX)]);
        let place = sizes.try_into_host().map_err(|e| e.path().to_owned());
        assert_eq!(place, Err("[1].value".to_owned()));
    }

    #[test]
    fn a_duration_crosses_in_milliseconds() {
        let time = Duration::from_micros(1_500_900);
        assert_eq!(time.try_into_host(), Ok(HostValue::Int(1500)));
        assert_eq!(
            Duration::try_from_host(HostValue::Int(250)),
            Ok(Duration::from_millis(250))
        );
        assert!(Duration::try_from_host(HostValue::Int(-1)).is_err());
        assert!(Duration::MAX.try_into_host().is_err());
    }

    #[test]
    fn a_set_is_the_list_of_its_items_in_order_and_drops_repeats() {
        let hashed: HashSet<i64> = (0..50).rev().collect();
        assert_eq!(hashed.into_host(), list(0..50));
        assert_eq!(BTreeSet::from([3_i64, 1, 2]).into_host(), list(1..4));
        assert_eq!(
            BTreeSet::<i64>::try_from_host(list([2, 1, 2])),
            Ok(BTreeSet::from([1, 2]))
        );
        let refused = HashSet::<u8>::try_from_host(list([1, 300]));
        assert_eq!(
            refused.map_err(|e| e.path().to_owned()),
            Err("[1]".to_owned())
        );
    }

    #[test]
    fn a_map_is_the_list_of_its_entries_sorted_when_it_has_no_order() {
        let counts = || (0..50_i64).map(|n| (n, n * n));
        let hashed: HashMap<i64, i64> = counts().collect();
        let ordered: BTreeMap<i64, i64> = counts().collect();
        let entries = ordered.into_host();
        assert_eq!(hashed.into_host(), entries);
        let back = BTreeMap::<i64, i64>::try_from_host(entries);
        assert_eq!(back, Ok(counts().collect()));
        let one = HostValue::List(vec![entry(text("a"), HostValue::Int(300))]);
        let refused = HashMap::<String, u8>::try_from_host(one);
        assert_eq!(
            refused.map_err(|e| e.path().to_owned()),
            Err("[0].value".to_owned())
        );
    }
}
