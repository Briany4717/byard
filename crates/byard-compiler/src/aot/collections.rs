//! Native AOT support for `Map<K, V>` and `Set<T>`.
//!
//! Each distinct map or set shape is interned in [`Registry`] and referenced by
//! ID from `Kind::Map(usize)` / `Kind::Set(usize)`, keeping `Kind` compact and
//! composable with nested lists or other collection types.

use std::collections::HashMap;
use std::fmt::Write as _;

use super::Failure;
use super::expr::{Expressions, Kind, Scope, ValType, Value};
use crate::Span;
use crate::parser::ast::{Arg, Expr, PUT_ITEM};

/// Key and value types of an interned `Map<K, V>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct MapType {
    pub key: ValType,
    pub val: ValType,
}

/// Element type of an interned `Set<T>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) struct SetType {
    pub item: ValType,
}

/// Interning table of all `Map` and `Set` types used by a lowered view.
#[derive(Default)]
pub(super) struct Registry {
    maps: Vec<MapType>,
    map_ids: HashMap<MapType, usize>,
    sets: Vec<SetType>,
    set_ids: HashMap<SetType, usize>,
}

impl Registry {
    pub fn is_empty(&self) -> bool {
        self.maps.is_empty() && self.sets.is_empty()
    }

    pub fn intern_map(&mut self, key: ValType, val: ValType) -> usize {
        let entry = MapType { key, val };
        if let Some(&id) = self.map_ids.get(&entry) {
            return id;
        }
        let id = self.maps.len();
        self.maps.push(entry);
        self.map_ids.insert(entry, id);
        id
    }

    pub fn intern_set(&mut self, item: ValType) -> usize {
        let entry = SetType { item };
        if let Some(&id) = self.set_ids.get(&entry) {
            return id;
        }
        let id = self.sets.len();
        self.sets.push(entry);
        self.set_ids.insert(entry, id);
        id
    }

    pub fn map_type(&self, id: usize) -> MapType {
        self.maps[id]
    }

    pub fn set_type(&self, id: usize) -> SetType {
        self.sets[id]
    }
}

/// Whether `method` is handled on a `Map` or `Set` receiver.
pub(super) fn is_collection_method(method: &str) -> bool {
    matches!(
        method,
        "set"
            | "remove"
            | "keys"
            | "values"
            | "add"
            | "contains"
            | "union"
            | "intersection"
            | "difference"
            | PUT_ITEM
    )
}

const RUNTIME: &str = r#"
#[allow(dead_code)]
const BYLD_FLOAT_GRID_LIMIT: f64 = 4.0;
#[allow(dead_code)]
const BYLD_FLOAT_GRID_SCALE: f64 = 1_099_511_627_776.0;

#[allow(dead_code)]
fn byld_float_grid_bucket(q: i64) -> u64 {
    use std::hash::Hash as _;
    let mut h = std::collections::hash_map::DefaultHasher::new();
    1u8.hash(&mut h);
    q.hash(&mut h);
    std::hash::Hasher::finish(&h)
}

#[allow(dead_code)]
trait ByldHash {
    fn byld_hash(&self, h: &mut std::collections::hash_map::DefaultHasher);
    fn byld_primary_bucket(&self) -> u64 {
        byld_bucket(self)
    }
    fn byld_probe_buckets(&self, out: &mut [u64; 3]) -> usize {
        out[0] = self.byld_primary_bucket();
        1
    }
}
fn byld_bucket<T: ByldHash + ?Sized>(value: &T) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    value.byld_hash(&mut h);
    std::hash::Hasher::finish(&h)
}
impl ByldHash for i64 {
    fn byld_hash(&self, h: &mut std::collections::hash_map::DefaultHasher) {
        use std::hash::Hash as _;
        0u8.hash(h);
        self.hash(h);
    }
}
impl ByldHash for f64 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    fn byld_hash(&self, h: &mut std::collections::hash_map::DefaultHasher) {
        use std::hash::Hash as _;
        if !self.is_finite() {
            9u8.hash(h);
        } else if self.abs() < BYLD_FLOAT_GRID_LIMIT {
            1u8.hash(h);
        } else if self.fract() == 0.0 && self.abs() < 9.0e15 {
            0u8.hash(h);
            (*self as i64).hash(h);
        } else {
            2u8.hash(h);
            self.to_bits().hash(h);
        }
    }
    #[allow(clippy::cast_possible_truncation)]
    fn byld_primary_bucket(&self) -> u64 {
        if self.is_finite() && self.abs() < BYLD_FLOAT_GRID_LIMIT {
            let q = (*self * BYLD_FLOAT_GRID_SCALE).floor() as i64;
            byld_float_grid_bucket(q)
        } else {
            byld_bucket(self)
        }
    }
    #[allow(clippy::cast_possible_truncation)]
    fn byld_probe_buckets(&self, out: &mut [u64; 3]) -> usize {
        if self.is_finite() && self.abs() < BYLD_FLOAT_GRID_LIMIT {
            let q = (*self * BYLD_FLOAT_GRID_SCALE).floor() as i64;
            out[0] = byld_float_grid_bucket(q - 1);
            out[1] = byld_float_grid_bucket(q);
            out[2] = byld_float_grid_bucket(q + 1);
            3
        } else {
            out[0] = byld_bucket(self);
            1
        }
    }
}
impl ByldHash for bool {
    fn byld_hash(&self, h: &mut std::collections::hash_map::DefaultHasher) {
        use std::hash::Hash as _;
        2u8.hash(h);
        self.hash(h);
    }
}
impl ByldHash for Str {
    fn byld_hash(&self, h: &mut std::collections::hash_map::DefaultHasher) {
        use std::hash::Hash as _;
        3u8.hash(h);
        AsRef::<str>::as_ref(self).hash(h);
    }
}
impl<T: ByldHash> ByldHash for Option<T> {
    fn byld_hash(&self, h: &mut std::collections::hash_map::DefaultHasher) {
        use std::hash::Hash as _;
        match self {
            None => 4u8.hash(h),
            Some(v) => v.byld_hash(h),
        }
    }
    fn byld_primary_bucket(&self) -> u64 {
        match self {
            None => byld_bucket(self),
            Some(v) => v.byld_primary_bucket(),
        }
    }
    fn byld_probe_buckets(&self, out: &mut [u64; 3]) -> usize {
        match self {
            None => {
                out[0] = byld_bucket(self);
                1
            }
            Some(v) => v.byld_probe_buckets(out),
        }
    }
}
impl<T: ByldHash + Clone> ByldHash for std::borrow::Cow<'static, [T]> {
    fn byld_hash(&self, h: &mut std::collections::hash_map::DefaultHasher) {
        use std::hash::Hash as _;
        5u8.hash(h);
        self.len().hash(h);
        for item in self.iter() {
            item.byld_hash(h);
        }
    }
}

#[allow(dead_code)]
struct ByldMap<K, V>(std::sync::Arc<(Vec<(K, V)>, std::collections::HashMap<u64, Vec<usize>>)>);
impl<K, V> Clone for ByldMap<K, V> {
    fn clone(&self) -> Self { Self(std::sync::Arc::clone(&self.0)) }
}
impl<K, V> Default for ByldMap<K, V> {
    fn default() -> Self {
        Self(std::sync::Arc::new((Vec::new(), std::collections::HashMap::new())))
    }
}
#[allow(dead_code)]
impl<K, V> ByldMap<K, V> {
    fn len(&self) -> usize { self.0.0.len() }
    fn pairs(&self) -> &[(K, V)] { &self.0.0 }
}
#[allow(dead_code)]
impl<K: ByldHash + ByldEq, V> ByldMap<K, V> {
    fn find_in(pairs: &[(K, V)], index: &std::collections::HashMap<u64, Vec<usize>>, key: &K) -> Option<usize> {
        let mut buckets = [0u64; 3];
        let count = key.byld_probe_buckets(&mut buckets);
        // Epsilon equality can match entries in more than one bucket.
        // Preserve insertion order across all candidate buckets.
        buckets[..count].iter()
            .filter_map(|b| index.get(b))
            .filter_map(|slot| slot.iter().copied().find(|&i| pairs[i].0.byld_eq(key)))
            .min()
    }
    fn from_pairs(pairs: Vec<(K, V)>) -> Self {
        let mut out: Vec<(K, V)> = Vec::with_capacity(pairs.len());
        let mut index: std::collections::HashMap<u64, Vec<usize>> = std::collections::HashMap::new();
        for (k, v) in pairs {
            if let Some(i) = Self::find_in(&out, &index, &k) {
                out[i].1 = v;
            } else {
                index.entry(k.byld_primary_bucket()).or_default().push(out.len());
                out.push((k, v));
            }
        }
        Self(std::sync::Arc::new((out, index)))
    }
    fn position(&self, key: &K) -> Option<usize> {
        Self::find_in(&self.0.0, &self.0.1, key)
    }
}
#[allow(dead_code)]
impl<K: ByldHash + ByldEq, V: ByldCopy> ByldMap<K, V> {
    fn get(&self, key: &K) -> Option<V> {
        self.position(key).map(|i| self.0.0[i].1.byld_copy())
    }
}
#[allow(dead_code)]
impl<K: ByldHash + ByldEq + ByldCopy, V: ByldCopy> ByldMap<K, V> {
    fn set(&self, key: K, val: V) -> Self {
        let mut pairs: Vec<(K, V)> = self.0.0.iter().map(|(k, v)| (k.byld_copy(), v.byld_copy())).collect();
        let mut index = self.0.1.clone();
        if let Some(i) = Self::find_in(&pairs, &index, &key) {
            pairs[i].1 = val;
        } else {
            index.entry(key.byld_primary_bucket()).or_default().push(pairs.len());
            pairs.push((key, val));
        }
        Self(std::sync::Arc::new((pairs, index)))
    }
    fn set_in_place(&mut self, key: K, val: V) -> bool
    where
        V: ByldBits,
    {
        let at = self.position(&key);
        if let Some(i) = at
            && self.0.0[i].1.byld_bits(&val)
        {
            return false;
        }
        if let Some((pairs, index)) = std::sync::Arc::get_mut(&mut self.0) {
            if let Some(i) = at {
                pairs[i].1 = val;
            } else {
                index.entry(key.byld_primary_bucket()).or_default().push(pairs.len());
                pairs.push((key, val));
            }
            return true;
        }
        *self = self.set(key, val);
        true
    }
    fn remove(&self, key: &K) -> Self {
        let Some(at) = self.position(key) else {
            return self.clone();
        };
        let pairs: Vec<(K, V)> = self.0.0.iter().enumerate()
            .filter(|(i, _)| *i != at)
            .map(|(_, (k, v))| (k.byld_copy(), v.byld_copy()))
            .collect();
        let mut index: std::collections::HashMap<u64, Vec<usize>> = std::collections::HashMap::new();
        for (i, (k, _)) in pairs.iter().enumerate() {
            index.entry(k.byld_primary_bucket()).or_default().push(i);
        }
        Self(std::sync::Arc::new((pairs, index)))
    }
    fn remove_in_place(&mut self, key: &K) -> bool {
        let Some(at) = self.position(key) else {
            return false;
        };
        if let Some((pairs, index)) = std::sync::Arc::get_mut(&mut self.0) {
            pairs.remove(at);
            index.clear();
            for (i, (k, _)) in pairs.iter().enumerate() {
                index.entry(k.byld_primary_bucket()).or_default().push(i);
            }
            return true;
        }
        *self = self.remove(key);
        true
    }
}
#[allow(dead_code)]
impl<K: ByldCopy + Clone, V> ByldMap<K, V> {
    fn keys(&self) -> std::borrow::Cow<'static, [K]> {
        std::borrow::Cow::Owned(self.0.0.iter().map(|(k, _)| k.byld_copy()).collect())
    }
}
#[allow(dead_code)]
impl<K, V: ByldCopy + Clone> ByldMap<K, V> {
    fn values(&self) -> std::borrow::Cow<'static, [V]> {
        std::borrow::Cow::Owned(self.0.0.iter().map(|(_, v)| v.byld_copy()).collect())
    }
}
impl<K: ByldHash + ByldEq, V: ByldEq> PartialEq for ByldMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len()
            && self.0.0.iter().all(|(k, vx)| {
                other.position(k).is_some_and(|i| vx.byld_eq(&other.0.0[i].1))
            })
    }
}
impl<K: Eq + ByldHash + ByldEq, V: Eq + ByldEq> Eq for ByldMap<K, V> {}
impl<K, V> ByldCopy for ByldMap<K, V> {
    fn byld_copy(&self) -> Self { self.clone() }
}
impl<K: ByldHash + ByldEq, V: ByldEq> ByldEq for ByldMap<K, V> {
    fn byld_eq(&self, other: &Self) -> bool { self == other }
}
impl<K: ByldBits, V: ByldBits> ByldBits for ByldMap<K, V> {
    fn byld_bits(&self, other: &Self) -> bool {
        if std::sync::Arc::ptr_eq(&self.0, &other.0) { return true; }
        self.0.0.len() == other.0.0.len()
            && self.0.0.iter().zip(other.0.0.iter()).all(|((ka, va), (kb, vb))| {
                ka.byld_bits(kb) && va.byld_bits(vb)
            })
    }
}
impl<K, V> ByldHash for ByldMap<K, V> {
    fn byld_hash(&self, h: &mut std::collections::hash_map::DefaultHasher) {
        use std::hash::Hash as _;
        8u8.hash(h);
        self.len().hash(h);
    }
}
impl<K: ByldShow, V: ByldShow> ByldShow for ByldMap<K, V> {
    fn byld_show(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.0.0.is_empty() {
            return f.write_str("[:]");
        }
        f.write_str("[")?;
        for (i, (k, v)) in self.0.0.iter().enumerate() {
            if i > 0 { f.write_str(", ")?; }
            k.byld_show(f)?;
            f.write_str(": ")?;
            v.byld_show(f)?;
        }
        f.write_str("]")
    }
}

#[allow(dead_code)]
struct ByldSet<T>(std::sync::Arc<(Vec<T>, std::collections::HashMap<u64, Vec<usize>>)>);
impl<T> Clone for ByldSet<T> {
    fn clone(&self) -> Self { Self(std::sync::Arc::clone(&self.0)) }
}
impl<T> Default for ByldSet<T> {
    fn default() -> Self {
        Self(std::sync::Arc::new((Vec::new(), std::collections::HashMap::new())))
    }
}
#[allow(dead_code)]
impl<T> ByldSet<T> {
    fn len(&self) -> usize { self.0.0.len() }
    fn is_empty(&self) -> bool { self.0.0.is_empty() }
    fn items(&self) -> &[T] { &self.0.0 }
}
#[allow(dead_code)]
impl<T: ByldHash + ByldEq> ByldSet<T> {
    fn contains_in(items: &[T], index: &std::collections::HashMap<u64, Vec<usize>>, item: &T) -> bool {
        let mut buckets = [0u64; 3];
        let count = item.byld_probe_buckets(&mut buckets);
        for &b in &buckets[..count] {
            if let Some(slot) = index.get(&b)
                && slot.iter().any(|&i| items[i].byld_eq(item))
            {
                return true;
            }
        }
        false
    }
    fn from_items(items: Vec<T>) -> Self {
        let mut out: Vec<T> = Vec::with_capacity(items.len());
        let mut index: std::collections::HashMap<u64, Vec<usize>> = std::collections::HashMap::new();
        for item in items {
            if !Self::contains_in(&out, &index, &item) {
                index.entry(item.byld_primary_bucket()).or_default().push(out.len());
                out.push(item);
            }
        }
        Self(std::sync::Arc::new((out, index)))
    }
    fn contains(&self, item: &T) -> bool {
        Self::contains_in(&self.0.0, &self.0.1, item)
    }
}
#[allow(dead_code)]
impl<T: ByldHash + ByldEq + ByldCopy> ByldSet<T> {
    fn add(&self, item: T) -> Self {
        if self.contains(&item) {
            return self.clone();
        }
        let mut items: Vec<T> = self.0.0.iter().map(ByldCopy::byld_copy).collect();
        let mut index = self.0.1.clone();
        index.entry(item.byld_primary_bucket()).or_default().push(items.len());
        items.push(item);
        Self(std::sync::Arc::new((items, index)))
    }
    fn add_in_place(&mut self, item: T) -> bool {
        if self.contains(&item) {
            return false;
        }
        if let Some((items, index)) = std::sync::Arc::get_mut(&mut self.0) {
            index.entry(item.byld_primary_bucket()).or_default().push(items.len());
            items.push(item);
            return true;
        }
        *self = self.add(item);
        true
    }
    fn remove(&self, item: &T) -> Self {
        if !self.contains(item) {
            return self.clone();
        }
        let items: Vec<T> = self.0.0.iter()
            .filter(|x| !x.byld_eq(item))
            .map(ByldCopy::byld_copy)
            .collect();
        Self::from_items(items)
    }
    fn remove_in_place(&mut self, item: &T) -> bool {
        if !self.contains(item) {
            return false;
        }
        if let Some((items, index)) = std::sync::Arc::get_mut(&mut self.0) {
            items.retain(|x| !x.byld_eq(item));
            index.clear();
            for (i, x) in items.iter().enumerate() {
                index.entry(x.byld_primary_bucket()).or_default().push(i);
            }
            return true;
        }
        *self = self.remove(item);
        true
    }
    fn union(&self, other: &Self) -> Self {
        if other.is_empty() { return self.clone(); }
        if self.is_empty() { return other.clone(); }
        let mut items: Vec<T> = self.0.0.iter().map(ByldCopy::byld_copy).collect();
        let mut index = self.0.1.clone();
        for item in other.items() {
            if !Self::contains_in(&items, &index, item) {
                index.entry(item.byld_primary_bucket()).or_default().push(items.len());
                items.push(item.byld_copy());
            }
        }
        Self(std::sync::Arc::new((items, index)))
    }
    fn intersection(&self, other: &Self) -> Self {
        if self.is_empty() || other.is_empty() { return Self::default(); }
        let items: Vec<T> = self.items().iter()
            .filter(|x| other.contains(x))
            .map(ByldCopy::byld_copy)
            .collect();
        Self::from_items(items)
    }
    fn difference(&self, other: &Self) -> Self {
        if self.is_empty() || other.is_empty() { return self.clone(); }
        let items: Vec<T> = self.items().iter()
            .filter(|x| !other.contains(x))
            .map(ByldCopy::byld_copy)
            .collect();
        Self::from_items(items)
    }
}
impl<T: ByldHash + ByldEq> PartialEq for ByldSet<T> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.0.0.iter().all(|x| other.contains(x))
    }
}
impl<T: Eq + ByldHash + ByldEq> Eq for ByldSet<T> {}
impl<T> ByldCopy for ByldSet<T> {
    fn byld_copy(&self) -> Self { self.clone() }
}
impl<T: ByldHash + ByldEq> ByldEq for ByldSet<T> {
    fn byld_eq(&self, other: &Self) -> bool { self == other }
}
impl<T: ByldBits> ByldBits for ByldSet<T> {
    fn byld_bits(&self, other: &Self) -> bool {
        if std::sync::Arc::ptr_eq(&self.0, &other.0) { return true; }
        self.0.0.len() == other.0.0.len()
            && self.0.0.iter().zip(other.0.0.iter()).all(|(a, b)| a.byld_bits(b))
    }
}
impl<T> ByldHash for ByldSet<T> {
    fn byld_hash(&self, h: &mut std::collections::hash_map::DefaultHasher) {
        use std::hash::Hash as _;
        9u8.hash(h);
        self.len().hash(h);
    }
}
impl<T: ByldShow> ByldShow for ByldSet<T> {
    fn byld_show(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Set([")?;
        for (i, item) in self.0.0.iter().enumerate() {
            if i > 0 { f.write_str(", ")?; }
            item.byld_show(f)?;
        }
        f.write_str("])")
    }
}
"#;

/// Emit the `ByldHash`, `ByldMap`, and `ByldSet` runtime types plus `ByldHash`
/// impls for every generated record and enum when the program uses a map or set.
pub(super) fn emit(x: &Expressions<'_>, out: &mut String) {
    if x.collections.is_empty() {
        return;
    }
    out.push_str(RUNTIME);
    for (id, rec) in x.records().iter().enumerate() {
        let _ = writeln!(
            out,
            "impl ByldHash for ByldRec{id} {{\n    fn byld_hash(&self, h: &mut std::collections::hash_map::DefaultHasher) {{\n        use std::hash::Hash as _;\n        6u8.hash(h);"
        );
        for idx in 0..rec.fields.len() {
            let _ = writeln!(out, "        self.f{idx}.byld_hash(h);");
        }
        out.push_str("    }\n}\n");
    }
    for (id, info) in x.enums().iter().enumerate() {
        let _ = writeln!(
            out,
            "impl ByldHash for ByldEnum{id} {{\n    fn byld_hash(&self, h: &mut std::collections::hash_map::DefaultHasher) {{\n        use std::hash::Hash as _;\n        match self {{"
        );
        for (k, variant) in info.variants.iter().enumerate() {
            if variant.fields.is_empty() {
                let _ = writeln!(
                    out,
                    "            ByldEnum{id}::V{k} => {{ 7u8.hash(h); {k}usize.hash(h); }}"
                );
            } else {
                let mut pat = format!("ByldEnum{id}::V{k} {{");
                for fi in 0..variant.fields.len() {
                    let _ = write!(pat, " f{fi}: a{fi},");
                }
                pat.push_str(" }");
                let _ = write!(
                    out,
                    "            {pat} => {{ 7u8.hash(h); {k}usize.hash(h);"
                );
                for fi in 0..variant.fields.len() {
                    let _ = write!(out, " a{fi}.byld_hash(h);");
                }
                out.push_str(" }\n");
            }
        }
        out.push_str("        }\n    }\n}\n");
    }
}

impl<'a> Expressions<'a> {
    pub(super) fn compile_map_lit(
        &mut self,
        pairs: &[(Expr, Expr)],
        span: Span,
        scope: &Scope<'_>,
        expected: Option<ValType>,
    ) -> Result<Value, Failure> {
        let exp_map = expected
            .filter(|ty| !ty.optional)
            .and_then(|ty| match ty.kind {
                Kind::Map(id) => Some(self.collections.map_type(id)),
                _ => None,
            })
            .or_else(|| {
                expected.and_then(|ty| match ty.kind {
                    Kind::Map(id) => Some(self.collections.map_type(id)),
                    _ => None,
                })
            });
        if pairs.is_empty() {
            let map_ty = exp_map.ok_or((span, "empty map literal requires a type annotation"))?;
            let id = self.collections.intern_map(map_ty.key, map_ty.val);
            self.mark_traits();
            let k_ty = self.rust_value_type(map_ty.key.kind, map_ty.key.optional);
            let v_ty = self.rust_value_type(map_ty.val.kind, map_ty.val.optional);
            return Ok(self.value(
                Kind::Map(id),
                format!("ByldMap::<{k_ty}, {v_ty}>::default()"),
            ));
        }
        let mut key_ty = exp_map.map(|m| m.key);
        let mut val_ty = exp_map.map(|m| m.val);
        let mut entries = Vec::with_capacity(pairs.len());
        for (k_expr, v_expr) in pairs {
            let k_raw = self.compile_in(k_expr, scope, key_ty)?;
            let k = self.coerce(k_raw, key_ty);
            let kt = ValType {
                kind: k.kind,
                optional: k.optional,
            };
            if let Some(expected_k) = key_ty {
                if kt != expected_k {
                    return Err((k_expr.span(), "map key type does not match"));
                }
            } else {
                key_ty = Some(kt);
            }
            let v_raw = self.compile_in(v_expr, scope, val_ty)?;
            let v = self.coerce(v_raw, val_ty);
            let vt = ValType {
                kind: v.kind,
                optional: v.optional,
            };
            if let Some(expected_v) = val_ty {
                if vt != expected_v {
                    return Err((v_expr.span(), "map value type does not match"));
                }
            } else {
                val_ty = Some(vt);
            }
            let mut pair_code = String::from("(");
            pair_code.push_str(&self.owned(k));
            pair_code.push_str(", ");
            pair_code.push_str(&self.owned(v));
            pair_code.push(')');
            entries.push(pair_code);
        }
        let (key_ty, val_ty) = (
            key_ty.ok_or((span, "empty map literal requires a type annotation"))?,
            val_ty.ok_or((span, "empty map literal requires a type annotation"))?,
        );
        let id = self.collections.intern_map(key_ty, val_ty);
        self.mark_traits();
        let k_ty = self.rust_value_type(key_ty.kind, key_ty.optional);
        let v_ty = self.rust_value_type(val_ty.kind, val_ty.optional);
        Ok(self.value(
            Kind::Map(id),
            format!(
                "ByldMap::<{k_ty}, {v_ty}>::from_pairs(vec![{}])",
                entries.join(", ")
            ),
        ))
    }

    pub(super) fn compile_set_call(
        &mut self,
        args: &[Arg],
        span: Span,
        scope: &Scope<'_>,
        expected: Option<ValType>,
    ) -> Result<Value, Failure> {
        let exp_item = expected.and_then(|ty| match ty.kind {
            Kind::Set(id) => Some(self.collections.set_type(id).item),
            _ => None,
        });
        if args.iter().any(|a| a.bind || a.name.is_some()) {
            return Err((span, "expected a list of items in `Set(...)`"));
        }
        if args.is_empty() {
            let item_ty = exp_item.ok_or((span, "empty set requires a type annotation"))?;
            let id = self.collections.intern_set(item_ty);
            self.mark_traits();
            let t_ty = self.rust_value_type(item_ty.kind, item_ty.optional);
            return Ok(self.value(Kind::Set(id), format!("ByldSet::<{t_ty}>::default()")));
        }
        let [arg] = args else {
            return Err((span, "expected a single list argument in `Set(...)`"));
        };
        if let Expr::Array(items, _) = &arg.value {
            if items.is_empty() {
                let item_ty = exp_item.ok_or((span, "empty set requires a type annotation"))?;
                let id = self.collections.intern_set(item_ty);
                self.mark_traits();
                let t_ty = self.rust_value_type(item_ty.kind, item_ty.optional);
                return Ok(self.value(Kind::Set(id), format!("ByldSet::<{t_ty}>::default()")));
            }
            let mut item_ty = exp_item;
            let mut parts = Vec::with_capacity(items.len());
            for item_expr in items {
                let raw = self.compile_in(item_expr, scope, item_ty)?;
                let item = self.coerce(raw, item_ty);
                let it = ValType {
                    kind: item.kind,
                    optional: item.optional,
                };
                if let Some(expected_it) = item_ty {
                    if it != expected_it {
                        return Err((item_expr.span(), "set item type does not match"));
                    }
                } else {
                    item_ty = Some(it);
                }
                parts.push(self.owned(item).into_owned());
            }
            let item_ty = item_ty.ok_or((span, "empty set requires a type annotation"))?;
            let id = self.collections.intern_set(item_ty);
            self.mark_traits();
            let t_ty = self.rust_value_type(item_ty.kind, item_ty.optional);
            return Ok(self.value(
                Kind::Set(id),
                format!("ByldSet::<{t_ty}>::from_items(vec![{}])", parts.join(", ")),
            ));
        }
        let list_val = self.compile_in(&arg.value, scope, None)?;
        if list_val.optional {
            return Err((arg.value.span(), "expected a present list in `Set(...)`"));
        }
        let Kind::List(elem) = list_val.kind else {
            return Err((arg.value.span(), "expected a list in `Set(...)`"));
        };
        let item_ty = self.elem_to_val(elem);
        if let Some(expected_it) = exp_item
            && expected_it != item_ty
        {
            return Err((arg.value.span(), "set item type does not match"));
        }
        let id = self.collections.intern_set(item_ty);
        self.mark_traits();
        let t_ty = self.rust_value_type(item_ty.kind, item_ty.optional);
        let vec_code = self.vec_from_list(list_val, elem);
        Ok(self.value(
            Kind::Set(id),
            format!("ByldSet::<{t_ty}>::from_items({vec_code})"),
        ))
    }

    pub(super) fn compile_map_index(
        &mut self,
        base_val: Value,
        map_id: usize,
        index: &Expr,
        span: Span,
        scope: &Scope<'_>,
    ) -> Result<Value, Failure> {
        let map_ty = self.collections.map_type(map_id);
        let key_raw = self.compile_in(index, scope, Some(map_ty.key))?;
        let key = self.coerce(key_raw, Some(map_ty.key));
        if key.kind != map_ty.key.kind || key.optional != map_ty.key.optional {
            return Err((span, "map key type does not match"));
        }
        self.mark_traits();
        let get = if map_ty.val.optional {
            format!("_m.get(&({})).flatten()", self.code(key))
        } else {
            format!("_m.get(&({}))", self.code(key))
        };
        let code = if base_val.optional {
            format!("({}).as_ref().and_then(|_m| {get})", self.code(base_val))
        } else {
            format!("{{ let _m = &({}); {get} }}", self.code(base_val))
        };
        Ok(self.value_opt(map_ty.val.kind, code))
    }

    pub(super) fn compile_collection_len(&mut self, base: Value) -> Value {
        let code = self.code(base);
        if base.optional {
            self.value_opt(
                Kind::Int,
                format!("({code}).as_ref().map(|_c| _c.len() as i64)"),
            )
        } else {
            self.value(Kind::Int, format!("(({code}).len() as i64)"))
        }
    }

    pub(super) fn compile_collection_method(
        &mut self,
        base_val: Value,
        method: &str,
        args: &[Arg],
        span: Span,
        scope: &Scope<'_>,
    ) -> Result<Option<Value>, Failure> {
        if base_val.optional {
            return Err((span, "cannot call a method on an optional map or set"));
        }
        if args.iter().any(|a| a.bind || a.name.is_some()) {
            return Err((span, "unsupported native method argument"));
        }
        match base_val.kind {
            Kind::Map(map_id) => {
                let map_ty = self.collections.map_type(map_id);
                match (method, args) {
                    ("set" | PUT_ITEM, [k_arg, v_arg]) => {
                        let k_raw = self.compile_in(&k_arg.value, scope, Some(map_ty.key))?;
                        let k = self.coerce(k_raw, Some(map_ty.key));
                        if k.kind != map_ty.key.kind || k.optional != map_ty.key.optional {
                            return Err((k_arg.value.span(), "map key type does not match"));
                        }
                        let v_raw = self.compile_in(&v_arg.value, scope, Some(map_ty.val))?;
                        let v = self.coerce(v_raw, Some(map_ty.val));
                        if v.kind != map_ty.val.kind || v.optional != map_ty.val.optional {
                            return Err((v_arg.value.span(), "map value type does not match"));
                        }
                        self.mark_traits();
                        let key_code = self.owned(k).into_owned();
                        let val_code = self.owned(v).into_owned();
                        let code = format!("({}).set({key_code}, {val_code})", self.code(base_val));
                        Ok(Some(self.value(Kind::Map(map_id), code)))
                    }
                    ("remove", [k_arg]) => {
                        let k_raw = self.compile_in(&k_arg.value, scope, Some(map_ty.key))?;
                        let k = self.coerce(k_raw, Some(map_ty.key));
                        if k.kind != map_ty.key.kind || k.optional != map_ty.key.optional {
                            return Err((k_arg.value.span(), "map key type does not match"));
                        }
                        self.mark_traits();
                        let code = format!("({}).remove(&({}))", self.code(base_val), self.code(k));
                        Ok(Some(self.value(Kind::Map(map_id), code)))
                    }
                    ("keys", []) => {
                        let elem = self
                            .list_elem_from_val(map_ty.key.kind, map_ty.key.optional)
                            .ok_or((span, "unsupported map element type"))?;
                        self.mark_traits();
                        let code = format!("({}).keys()", self.code(base_val));
                        Ok(Some(self.value(Kind::List(elem), code)))
                    }
                    ("values", []) => {
                        let elem = self
                            .list_elem_from_val(map_ty.val.kind, map_ty.val.optional)
                            .ok_or((span, "unsupported map element type"))?;
                        self.mark_traits();
                        let code = format!("({}).values()", self.code(base_val));
                        Ok(Some(self.value(Kind::List(elem), code)))
                    }
                    _ => Err((span, "unsupported native method on Map")),
                }
            }
            Kind::Set(set_id) => {
                let set_ty = self.collections.set_type(set_id);
                match (method, args) {
                    ("add", [arg]) => {
                        let item_raw = self.compile_in(&arg.value, scope, Some(set_ty.item))?;
                        let item = self.coerce(item_raw, Some(set_ty.item));
                        if item.kind != set_ty.item.kind || item.optional != set_ty.item.optional {
                            return Err((arg.value.span(), "set item type does not match"));
                        }
                        self.mark_traits();
                        let item_code = self.owned(item).into_owned();
                        let code = format!("({}).add({item_code})", self.code(base_val));
                        Ok(Some(self.value(Kind::Set(set_id), code)))
                    }
                    ("remove", [arg]) => {
                        let item_raw = self.compile_in(&arg.value, scope, Some(set_ty.item))?;
                        let item = self.coerce(item_raw, Some(set_ty.item));
                        if item.kind != set_ty.item.kind || item.optional != set_ty.item.optional {
                            return Err((arg.value.span(), "set item type does not match"));
                        }
                        self.mark_traits();
                        let code =
                            format!("({}).remove(&({}))", self.code(base_val), self.code(item));
                        Ok(Some(self.value(Kind::Set(set_id), code)))
                    }
                    ("contains", [arg]) => {
                        let item_raw = self.compile_in(&arg.value, scope, Some(set_ty.item))?;
                        let item = self.coerce(item_raw, Some(set_ty.item));
                        if item.kind != set_ty.item.kind || item.optional != set_ty.item.optional {
                            return Err((arg.value.span(), "set item type does not match"));
                        }
                        self.mark_traits();
                        let code =
                            format!("({}).contains(&({}))", self.code(base_val), self.code(item));
                        Ok(Some(self.value(Kind::Bool, code)))
                    }
                    ("union" | "intersection" | "difference", [arg]) => {
                        let other = self.compile_in(
                            &arg.value,
                            scope,
                            Some(ValType::plain(Kind::Set(set_id))),
                        )?;
                        if other.optional || other.kind != Kind::Set(set_id) {
                            return Err((arg.value.span(), "set type does not match"));
                        }
                        self.mark_traits();
                        let code = format!(
                            "({}).{method}(&({}))",
                            self.code(base_val),
                            self.code(other)
                        );
                        Ok(Some(self.value(Kind::Set(set_id), code)))
                    }
                    _ => Err((span, "unsupported native method on Set")),
                }
            }
            _ => Ok(None),
        }
    }
}

impl<'a> super::Lower<'a> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn lower_collection_for(
        &mut self,
        var: &'a crate::symbol::Symbol,
        index: Option<&'a crate::symbol::Symbol>,
        iter: &'a Expr,
        iter_val: Value,
        key_expr: Option<&'a Expr>,
        body: &'a [crate::parser::ast::Member],
        env: &super::Bindings<'a>,
    ) -> Result<(), Failure> {
        let rows = self.rows.iter().rfind(|list| list.contains(iter));
        super::leaving::refuse(
            self.any_leaves(body, env),
            iter.span(),
            super::leaving::ROWS,
        )?;
        super::leaving::refuse(self.going().is_some(), iter.span(), super::leaving::LIST)?;
        let row_dyn = self.any_in(body, env, &|member| {
            super::is_dynamic(member, &self.own_styles)
        });
        if row_dyn {
            return Err((
                iter.span(),
                "dynamic rows over a Map or Set are not supported yet",
            ));
        }
        if key_expr.is_some() {
            return Err((
                iter.span(),
                "explicit loop keys over a Map or Set are not supported yet",
            ));
        }
        // Map iteration is desugared into an entry and one or two field bindings.
        let (var, index, body) = if matches!(iter_val.kind, Kind::Map(_)) {
            use crate::parser::ast::Member;
            let binding = |member: &'a Member, wanted: &str| {
                if let Member::Let {
                    name,
                    init: Expr::Member { base, field, .. },
                    ..
                } = member
                    && matches!(&**base, Expr::Ident(entry, _) if entry == var)
                    && field.as_str() == wanted
                {
                    Some(name)
                } else {
                    None
                }
            };
            let key = body.first().and_then(|m| binding(m, "key"));
            let remaining = &body[usize::from(key.is_some())..];
            let value = remaining
                .first()
                .and_then(|m| binding(m, "value"))
                .ok_or((iter.span(), "expected a map entry binding"))?;
            (value, key, &remaining[1..])
        } else {
            (var, index, body)
        };
        let parent = self.cur_scope;
        let label_site = self.site;
        let iter_code_id = iter_val.code;
        let tmp = self.passive_tmp;
        self.passive_tmp += 1;
        let idx_name = format!("_pidx_{tmp}");
        let mut nested = env.child();
        let list = self.expressions.code_by_id(iter_code_id);
        let windowed = rows.is_some();
        let slice = match rows {
            Some(rows) => {
                let ask = rows.ask(tmp, &format!("({list}).len()"));
                self.scopes[parent].visit_body.push_str(&ask);
                format!(".take(_shown_{tmp}.end).skip(_shown_{tmp}.start)")
            }
            None => String::new(),
        };
        let header = match iter_val.kind {
            Kind::Map(map_id) => {
                let entry_name = format!("_pentry_{tmp}");
                let map_ty = self.expressions.collections.map_type(map_id);
                let val_place = if map_ty.val.optional {
                    self.expressions
                        .place_opt(map_ty.val.kind, format!("(*{entry_name}).1"))
                } else {
                    self.expressions
                        .place(map_ty.val.kind, format!("(*{entry_name}).1"))
                };
                nested.values.insert(var, val_place);
                nested.init_values.insert(var, val_place);
                nested.writable.remove(var);
                if let Some(key_sym) = index {
                    let key_place = if map_ty.key.optional {
                        self.expressions
                            .place_opt(map_ty.key.kind, format!("(*{entry_name}).0"))
                    } else {
                        self.expressions
                            .place(map_ty.key.kind, format!("(*{entry_name}).0"))
                    };
                    nested.values.insert(key_sym, key_place);
                    nested.init_values.insert(key_sym, key_place);
                    nested.writable.remove(key_sym);
                }
                let list = self.expressions.code_by_id(iter_code_id);
                format!(
                    "for ({idx_name}, {entry_name}) in ({list}).pairs().iter().enumerate(){slice} {{\nlet _ = {idx_name};"
                )
            }
            Kind::Set(set_id) => {
                let item_name = format!("_pitem_{tmp}");
                let item_ty = self.expressions.collections.set_type(set_id).item;
                let item_place = if item_ty.optional {
                    self.expressions
                        .place_opt(item_ty.kind, format!("(*{item_name})"))
                } else {
                    self.expressions
                        .place(item_ty.kind, format!("(*{item_name})"))
                };
                nested.values.insert(var, item_place);
                nested.init_values.insert(var, item_place);
                nested.writable.remove(var);
                if let Some(idx_sym) = index {
                    let idx_val = self
                        .expressions
                        .value(Kind::Int, format!("({idx_name} as i64)"));
                    nested.values.insert(idx_sym, idx_val);
                    nested.init_values.insert(idx_sym, idx_val);
                    nested.writable.remove(idx_sym);
                }
                let list = self.expressions.code_by_id(iter_code_id);
                format!(
                    "for ({idx_name}, {item_name}) in ({list}).items().iter().enumerate(){slice} {{\nlet _ = {idx_name};"
                )
            }
            _ => unreachable!("expected Map or Set"),
        };
        let _ = writeln!(self.scopes[parent].visit_body, "{header}");
        self.rows_stack.push(super::RowMeta {
            label_site,
            key: format!("Key::Int({idx_name} as i64)"),
        });
        self.passive_depth += 1;
        let mut result = Ok(());
        for child in body {
            if let Err(err) = self.member(child, &nested) {
                result = Err(err);
                break;
            }
        }
        self.passive_depth -= 1;
        self.rows_stack.pop();
        result?;
        self.scopes[parent].visit_body.push_str("}\n");
        if windowed {
            self.scopes[parent]
                .visit_body
                .push_str("send(Node::EndRows);\n");
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::aot::compile;
    use crate::edition::Edition;
    use crate::interp::theme::Theme;
    use crate::resolve::{PackageProvider, SourceFile, resolve_program_in};

    fn compile_module(source: &str) -> String {
        struct NoPackages;
        impl PackageProvider for NoPackages {
            fn package_files(
                &mut self,
                _dependent: &str,
                _package: &str,
            ) -> Result<Vec<SourceFile>, String> {
                Ok(Vec::new())
            }
        }
        let program = resolve_program_in(
            vec![SourceFile {
                name: "main.byd".to_owned(),
                source: source.to_owned(),
            }],
            &mut NoPackages,
            Edition::BASELINE,
        );
        match compile(&program, &Theme::byard_base()) {
            Ok(view) => view.module(),
            Err(err) => panic!("aot::compile failed: {err}"),
        }
    }

    #[test]
    fn lowers_expressions_guide_maps_and_sets_snippet() {
        let src = r#"
View Main() {
    var stock: Map<Str, Int> = ["A-100": 3, "B-200": 0]
    var tags: Set<Str> = Set(["new", "sale"])

    Column #[p: 24, gap: 6] {
        Text("A-100: {stock["A-100"] ?? 0}, {stock.len} items")
        Text("on sale: {tags.contains("sale")}")
        for sku, qty in stock {
            Text("{sku}: {qty}")
        }
        Button("Restock C-300") => stock["C-300"] = 12
        Button("Tag clearance") => tags = tags.add("clearance")
    }
}
"#;
        let code = compile_module(src);
        assert!(code.contains("struct ByldMap<K, V>"));
        assert!(code.contains("struct ByldSet<T>"));
        assert!(code.contains("ByldMap::<Str, i64>::from_pairs"));
        assert!(code.contains("ByldSet::<Str>::from_items"));
        assert!(code.contains(".pairs().iter().enumerate()"));
        assert!(code.contains(".set_in_place(_k, _v)"));
        assert!(code.contains("let _k = Str::Borrowed(\"C-300\"); let _v = (12_i64);"));
        assert!(code.contains(".add_in_place(_i)"));
        assert!(code.contains("let _i = Str::Borrowed(\"clearance\");"));
    }

    #[test]
    fn lowers_language_reference_maps_and_sets_fragment() {
        let src = r#"
View Main() {
    var stock: Map<Str, Int> = ["A-100": 3, "B-200": 0]
    var tags: Set<Str> = Set(["new", "sale"])

    on mount => {
        stock = stock.set("C-300", 12)
        tags = tags.add("clearance")
    }
    Column {
        Text("{stock["A-100"] ?? 0} {stock.len} {tags.contains("sale")}")
        for sku, qty in stock { Text("{sku}: {qty}") }
    }
}
"#;
        let code = compile_module(src);
        assert!(code.contains("ByldMap::<Str, i64>::from_pairs"));
        assert!(code.contains(".set_in_place(_k, _v)"));
        assert!(code.contains("let _k = Str::Borrowed(\"C-300\"); let _v = (12_i64);"));
        assert!(code.contains(".add_in_place(_i)"));
        assert!(code.contains("let _i = Str::Borrowed(\"clearance\");"));
        assert!(code.contains(".contains("));
        assert!(code.contains(".pairs().iter().enumerate()"));
    }

    #[test]
    fn lowers_language_reference_map_index_assign_fragment() {
        let src = r#"
View Main() {
    var stock: Map<Str, Int> = ["A-100": 3]
    on mount => {
        stock["B-200"] = 5
    }
    Text("{stock["B-200"] ?? 0}")
}
"#;
        let code = compile_module(src);
        assert!(code.contains("ByldMap::<Str, i64>::from_pairs"));
        assert!(code.contains(".set_in_place(_k, _v)"));
        assert!(code.contains("let _k = Str::Borrowed(\"B-200\"); let _v = (5_i64);"));
        assert!(code.contains(".get("));
    }

    #[test]
    fn lowers_map_and_set_methods_and_empty_literals() {
        let src = r#"
View Main() {
    var empty: Map<Str, Int> = [:]
    var s: Set<Str> = Set()
    var other: Set<Str> = Set(["b", "c"])
    var m: Map<Str, Int> = ["a": 1, "b": 2]

    on mount => {
        empty = empty.set("x", 9)
        m = m.remove("a")
        s = s.add("a").union(other).intersection(other).difference(Set(["c"]))
    }
    Column {
        Text("{empty.len} {m.keys().len} {m.values().len} {s.len}")
        for tag in s {
            Text("{tag}")
        }
    }
}
"#;
        let code = compile_module(src);
        assert!(code.contains("ByldMap::<Str, i64>::default()"));
        assert!(code.contains("ByldSet::<Str>::default()"));
        assert!(code.contains(".remove("));
        assert!(code.contains(".keys()"));
        assert!(code.contains(".values()"));
        assert!(code.contains(".union("));
        assert!(code.contains(".intersection("));
        assert!(code.contains(".difference("));
        assert!(code.contains(".items().iter().enumerate()"));
    }
}
