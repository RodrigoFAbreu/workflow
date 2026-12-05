//! The iteration order of a CPython 3.14 `set` whose elements all hash without the string
//! seed (int, bool, `None`), so that `sorted(a - b)` over mixed unorderable ids raises the same
//! `TypeError` as Python: the open-addressing table of `Objects/setobject.c` (eight slots,
//! linear probes then perturbation, growth when the table is three fifths full, `set_merge`'s
//! presizing, and `set_difference`'s two strategies).

use serde_json::Value;

use super::ops::PyKey;
use super::py_int;

const LINEAR_PROBES: usize = 9;
const PERTURB_SHIFT: u32 = 5;
const MODULUS: u128 = (1 << 61) - 1;

/// `hash(value)` of an int, bool or `None`; `None` for any other (a string hash is seeded).
fn py_hash(v: &Value) -> Option<i64> {
    match v {
        Value::Null => Some(0xFCA8_6420),
        Value::Bool(_) | Value::Number(_) => {
            let (neg, digits) = py_int(v)?;
            let mut acc: u128 = 0;
            for b in digits.bytes() {
                acc = (acc * 10 + u128::from(b - b'0')) % MODULUS;
            }
            let h = acc as i64;
            let h = if neg { -h } else { h };
            Some(if h == -1 { -2 } else { h })
        }
        _ => None,
    }
}

#[derive(Clone, Debug)]
enum Slot {
    Empty,
    Dummy,
    Full(i64, PyKey, Value),
}

#[derive(Clone, Debug)]
struct Table {
    slots: Vec<Slot>,
    fill: usize,
    used: usize,
}

impl Table {
    fn new() -> Self {
        Table {
            slots: vec![Slot::Empty; 8],
            fill: 0,
            used: 0,
        }
    }

    fn mask(&self) -> usize {
        self.slots.len() - 1
    }

    /// The slot index where `key` is, or the first empty slot of its probe sequence.
    fn probe(&self, hash: i64, key: &PyKey) -> (usize, bool) {
        let mask = self.mask();
        let mut perturb = hash as u64;
        let mut i = (hash as u64 as usize) & mask;
        loop {
            let probes = if i + LINEAR_PROBES <= mask {
                LINEAR_PROBES
            } else {
                0
            };
            for j in 0..=probes {
                match &self.slots[i + j] {
                    Slot::Empty => return (i + j, false),
                    Slot::Full(h, k, _) if *h == hash && k == key => return (i + j, true),
                    _ => {}
                }
            }
            perturb >>= PERTURB_SHIFT;
            i = (i
                .wrapping_mul(5)
                .wrapping_add(1)
                .wrapping_add(perturb as usize))
                & mask;
        }
    }

    /// `set_add_entry`. Unlike CPython's (which remembers the first dummy slot it passes, `freeslot`,
    /// and reuses it for a new key), this never reuses a `Dummy` slot. That is unreachable today:
    /// `discard` runs only on a finished copy and nothing adds afterwards. Add the `freeslot`
    /// reuse before anything deletes and then adds.
    fn add(&mut self, hash: i64, key: PyKey, value: Value) {
        let (at, found) = self.probe(hash, &key);
        if found {
            return;
        }
        self.slots[at] = Slot::Full(hash, key, value);
        self.fill += 1;
        self.used += 1;
        if self.fill * 5 >= self.mask() * 3 {
            let minused = if self.used > 50000 {
                self.used * 2
            } else {
                self.used * 4
            };
            self.resize(minused);
        }
    }

    /// A member whose slot is unknown (a str): counted, not placed. Growth is the same as `add`'s.
    fn add_phantom(&mut self) {
        self.fill += 1;
        self.used += 1;
        if self.fill * 5 >= self.mask() * 3 {
            let minused = if self.used > 50000 {
                self.used * 2
            } else {
                self.used * 4
            };
            self.resize(minused);
        }
    }

    /// `set_insert_clean` into a table known to hold no equal key.
    fn insert_clean(slots: &mut [Slot], hash: i64, key: PyKey, value: Value) {
        let mask = slots.len() - 1;
        let mut perturb = hash as u64;
        let mut i = (hash as u64 as usize) & mask;
        loop {
            let probes = if i + LINEAR_PROBES <= mask {
                LINEAR_PROBES
            } else {
                0
            };
            for j in 0..=probes {
                if matches!(slots[i + j], Slot::Empty) {
                    slots[i + j] = Slot::Full(hash, key, value);
                    return;
                }
            }
            perturb >>= PERTURB_SHIFT;
            i = (i
                .wrapping_mul(5)
                .wrapping_add(1)
                .wrapping_add(perturb as usize))
                & mask;
        }
    }

    /// `set_table_resize` (the table is always larger than the minimum size here).
    fn resize(&mut self, minused: usize) {
        let mut size = 8;
        while size <= minused {
            size <<= 1;
        }
        let mut slots = vec![Slot::Empty; size];
        for slot in std::mem::take(&mut self.slots) {
            if let Slot::Full(h, k, v) = slot {
                Self::insert_clean(&mut slots, h, k, v);
            }
        }
        self.slots = slots;
        self.fill = self.used;
    }

    fn entries(&self) -> Vec<(i64, PyKey, Value)> {
        self.slots
            .iter()
            .filter_map(|s| match s {
                Slot::Full(h, k, v) => Some((*h, k.clone(), v.clone())),
                _ => None,
            })
            .collect()
    }

    /// `set_copy`: a new set filled by `set_merge`.
    fn copy(&self) -> Table {
        let mut new = Table::new();
        new.merge(self);
        new
    }

    /// `set_merge(self, other)`.
    fn merge(&mut self, other: &Table) {
        if other.used == 0 {
            return;
        }
        if (self.fill + other.used) * 5 >= self.mask() * 3 {
            self.resize((self.used + other.used) * 2);
        }
        if self.fill == 0 && self.mask() == other.mask() && other.fill == other.used {
            self.slots = other.slots.clone();
            self.fill = other.used;
            self.used = other.used;
            return;
        }
        if self.fill == 0 {
            for (h, k, v) in other.entries() {
                Self::insert_clean(&mut self.slots, h, k, v);
            }
            self.fill = other.used;
            self.used = other.used;
            return;
        }
        for (h, k, v) in other.entries() {
            self.add(h, k, v);
        }
    }

    fn discard(&mut self, hash: i64, key: &PyKey) {
        let (at, found) = self.probe(hash, key);
        if found {
            self.slots[at] = Slot::Dummy;
            self.used -= 1;
        }
    }
}

/// `so - other` in the order Python iterates it (`set_difference`'s two strategies), `other`
/// given by its element count and a membership test.
fn difference_of(
    so: &Table,
    other_len: usize,
    other_contains: impl Fn(&PyKey) -> bool,
) -> Vec<Value> {
    if (so.used >> 2) > other_len {
        // `set_copy_and_difference`: copy, then discard what `other` holds
        // (other's own table order does not matter: discards do not move elements)
        let mut result = so.copy();
        for (h, k, _) in so.entries() {
            if other_contains(&k) {
                result.discard(h, &k);
            }
        }
        return result.entries().into_iter().map(|(_, _, v)| v).collect();
    }
    let mut result = Table::new();
    for (h, k, v) in so.entries() {
        if !other_contains(&k) {
            result.add(h, k, v);
        }
    }
    result.entries().into_iter().map(|(_, _, v)| v).collect()
}

/// The elements of `ids_set - owned`, in the order Python iterates them, where `ids` are the
/// values the set comprehension adds in order and `owned` is the other set (given by its
/// element count and a membership test). `None` when an id is not an int, bool or `None`.
pub fn difference_order(
    ids: &[Value],
    owned_len: usize,
    owned_contains: impl Fn(&PyKey) -> bool,
) -> Option<Vec<Value>> {
    let mut so = Table::new();
    for v in ids {
        let hash = py_hash(v)?;
        let key = super::ops::py_key(v, super::ops::Hashing::SetElement).ok()?;
        so.add(hash, key, v.clone());
    }
    Some(difference_of(&so, owned_len, owned_contains))
}

/// What `set(x)` is built from: a generic iterable (list, str: each element added) or a dict
/// (its keys, after one presizing resize).
#[derive(Debug, Clone, Copy)]
pub enum SetSource<'a> {
    Iterable(&'a [Value]),
    DictKeys(&'a [Value]),
}

/// A CPython 3.14 `set` of hashable decoded JSON values (the elements must already be known to
/// hash: a list or dict element is the caller's `TypeError`). A set of int, bool and `None`
/// only is iterated in CPython's slot order. A set holding any str is iterated in document
/// order (first appearance): the str's real slot follows the hash seed and shifts every
/// collision, so no partial emulation is real (DIV-HASH-SEED-ORDER).
#[derive(Clone, Debug)]
pub struct OrderedSet {
    table: Table,
    document: Vec<(PyKey, Value)>,
    has_str: bool,
}

impl OrderedSet {
    /// `set(source)`.
    pub fn new(source: SetSource) -> Self {
        let mut table = Table::new();
        let (items, dict) = match source {
            SetSource::Iterable(i) => (i, false),
            SetSource::DictKeys(i) => (i, true),
        };
        let has_str = items.iter().any(|v| matches!(v, Value::String(_)));
        let mut document: Vec<(PyKey, Value)> = Vec::new();
        if dict && (table.fill + items.len()) * 5 >= table.mask() * 3 {
            table.resize((table.used + items.len()) * 2);
        }
        for v in items {
            let Ok(key) = super::ops::py_key(v, super::ops::Hashing::SetElement) else {
                continue;
            };
            if document.iter().any(|(k, _)| *k == key) {
                continue;
            }
            document.push((key.clone(), v.clone()));
            if v.is_string() {
                // a str's slot follows the hash seed: it counts toward `fill`, `used` and so the
                // table size, and occupies no slot (DIV-HASH-SEED-ORDER: only collisions)
                table.add_phantom();
            } else if let Some(hash) = py_hash(v) {
                table.add(hash, key, v.clone());
            }
        }
        OrderedSet {
            table,
            document,
            has_str,
        }
    }

    /// Whether a member is a str (the set is then iterated in document order).
    pub fn has_str(&self) -> bool {
        self.has_str
    }

    /// `self | other` (`set_copy`, then `set_merge`; document order: `self`'s, then `other`'s
    /// new elements).
    pub fn union(&self, other: &OrderedSet) -> OrderedSet {
        let mut document = self.document.clone();
        for (k, v) in &other.document {
            if !document.iter().any(|(d, _)| d == k) {
                document.push((k.clone(), v.clone()));
            }
        }
        let has_str = self.has_str || other.has_str;
        let mut table = self.table.copy();
        if !has_str {
            table.merge(&other.table);
        } else {
            // set_merge with a str on either side: presize once from the other table's size (its
            // strs counted), then add the other table's non-str members in its slot order and
            // count each new str; only collisions with a str's seed-dependent slot stay
            // DIV-HASH-SEED-ORDER
            if other.table.used > 0 && (table.fill + other.table.used) * 5 >= table.mask() * 3 {
                table.resize((table.used + other.table.used) * 2);
            }
            for (hash, k, v) in other.table.entries() {
                table.add(hash, k, v);
            }
            for (k, v) in &other.document {
                if v.is_string() && !self.document.iter().any(|(d, _)| d == k) {
                    table.add_phantom();
                }
            }
        }
        OrderedSet {
            table,
            document,
            has_str,
        }
    }

    /// `self - {excluded}` as the elements in iteration order.
    pub fn difference_single(&self, excluded: &Value) -> Vec<Value> {
        let key = super::ops::py_key(excluded, super::ops::Hashing::SetElement).ok();
        if self.has_str {
            return self.survivors(1, |k| key.as_ref() != Some(k));
        }
        difference_of(&self.table, 1, |k| key.as_ref() == Some(k))
    }

    /// The members of a str-holding set that `keep` keeps, in iteration order. While a str
    /// survives its real slot follows the hash seed: document order (DIV-HASH-SEED-ORDER). When
    /// none survives, the order is CPython's `set_difference` on a source whose str members are
    /// phantoms (counted, not placed): its two strategies, with the table size the real one gets;
    /// only slot collisions with a str's slot depend on the seed (DIV-HASH-SEED-ORDER).
    fn survivors(&self, other_len: usize, keep: impl Fn(&PyKey) -> bool) -> Vec<Value> {
        let kept: Vec<&(PyKey, Value)> = self.document.iter().filter(|(k, _)| keep(k)).collect();
        if kept.iter().any(|(_, v)| v.is_string()) {
            return kept.into_iter().map(|(_, v)| v.clone()).collect();
        }
        if (self.table.used >> 2) > other_len {
            // `set_copy_and_difference`: a copy of the source table (sized by the whole source,
            // the str included), then the removed members discarded
            let mut result = self.table.copy();
            for (k, v) in self.document.iter().filter(|(k, _)| !keep(k)) {
                match py_hash(v) {
                    Some(hash) => result.discard(hash, k),
                    None => result.used -= 1,
                }
            }
            return result.entries().into_iter().map(|(_, _, v)| v).collect();
        }
        // otherwise a new set of the survivors, added while iterating the source table: its slot
        // order for the non-`str` members (the `str` members, absent from the table, have no
        // observable place here once none of them survives)
        let mut table = Table::new();
        for (hash, k, v) in self.table.entries() {
            if keep(&k) {
                table.add(hash, k, v);
            }
        }
        table.entries().into_iter().map(|(_, _, v)| v).collect()
    }

    /// `value in self` (a hashable value; an unhashable one is never a member).
    pub fn contains(&self, value: &Value) -> bool {
        super::ops::py_key(value, super::ops::Hashing::SetElement)
            .is_ok_and(|k| self.document.iter().any(|(d, _)| *d == k))
    }

    /// The number of elements.
    pub fn len(&self) -> usize {
        self.document.len()
    }

    pub fn is_empty(&self) -> bool {
        self.document.is_empty()
    }

    /// The `str` members, in iteration order.
    pub fn str_members(&self) -> Vec<String> {
        self.order()
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect()
    }

    /// `self - {excluded...}` as the elements in iteration order (the excluded values are
    /// hashable: a `str` literal set).
    pub fn difference_values(&self, excluded: &[Value]) -> Vec<Value> {
        let keys: Vec<PyKey> = excluded
            .iter()
            .filter_map(|v| super::ops::py_key(v, super::ops::Hashing::SetElement).ok())
            .collect();
        let mut distinct: Vec<&PyKey> = Vec::new();
        for k in &keys {
            if !distinct.contains(&k) {
                distinct.push(k);
            }
        }
        if self.has_str {
            return self.survivors(distinct.len(), |k| !keys.contains(k));
        }
        difference_of(&self.table, distinct.len(), |k| keys.contains(k))
    }

    /// `self - other` as the elements in iteration order.
    pub fn difference(&self, other: &OrderedSet) -> Vec<Value> {
        if self.has_str {
            return self.survivors(other.len(), |k| !other.document.iter().any(|(d, _)| d == k));
        }
        difference_of(&self.table, other.len(), |k| {
            other.document.iter().any(|(d, _)| d == k)
        })
    }

    /// The elements in iteration order.
    pub fn order(&self) -> Vec<Value> {
        if self.has_str {
            return self.document.iter().map(|(_, v)| v.clone()).collect();
        }
        self.table
            .entries()
            .into_iter()
            .map(|(_, _, v)| v)
            .collect()
    }
}

/// `frozenset(x)` of a decoded JSON value: the iteration of `x` (list elements, dict keys, str
/// characters, else `TypeError`), each element hashed (an unhashable one is `TypeError`).
pub fn frozenset_of(x: &Value) -> Result<OrderedSet, crate::errors::WorkflowError> {
    let items = super::ops::py_iter(x)?;
    super::ops::PySet::of(&items)?;
    Ok(OrderedSet::new(match x {
        Value::Object(_) => SetSource::DictKeys(&items),
        _ => SetSource::Iterable(&items),
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn items(v: &Value) -> Vec<Value> {
        v.as_array().unwrap().clone()
    }

    #[test]
    fn union_follows_slot_order() {
        // None hashes to slot 0, 1 to slot 1, 2 to slot 2 of the eight-slot table.
        let a = items(&json!([1, null, 2]));
        let set = OrderedSet::new(SetSource::Iterable(&a));
        assert_eq!(set.order(), items(&json!([null, 1, 2])));
        let b = items(&json!([8, true]));
        let other = OrderedSet::new(SetSource::Iterable(&b));
        // `True` is `1`: one element, the first one added stays.
        assert_eq!(set.union(&other).order(), items(&json!([null, 1, 2, 8])));
    }

    #[test]
    fn a_set_holding_a_str_iterates_in_document_order() {
        let a = items(&json!([2, "a", 1, null]));
        let set = OrderedSet::new(SetSource::Iterable(&a));
        assert!(set.has_str());
        assert_eq!(set.order(), items(&json!([2, "a", 1, null])));
        let b = items(&json!([null, "z", true]));
        let other = OrderedSet::new(SetSource::Iterable(&b));
        assert_eq!(
            set.union(&other).order(),
            items(&json!([2, "a", 1, null, "z"]))
        );
        assert_eq!(
            set.difference_single(&json!(1)),
            items(&json!([2, "a", null]))
        );
    }

    #[test]
    fn difference_single_removes_the_excluded_element() {
        let a = items(&json!([3, 1, 2]));
        let set = OrderedSet::new(SetSource::Iterable(&a));
        assert_eq!(set.difference_single(&json!(2)), items(&json!([1, 3])));
        assert_eq!(set.difference_single(&json!("w")), items(&json!([1, 2, 3])));
    }

    #[test]
    fn a_difference_with_no_str_left_is_listed_in_slot_order() {
        // CPython 3.14.10, seeds 0..7: list(frozenset(['a', None, 2, True]) - {'a'}) == [None, True, 2]
        let a = items(&serde_json::json!(["a", null, 2, true]));
        let set = OrderedSet::new(SetSource::Iterable(&a));
        assert_eq!(
            set.difference_values(&items(&serde_json::json!(["a"]))),
            items(&serde_json::json!([null, true, 2]))
        );
        assert_eq!(
            set.difference_single(&serde_json::json!("a")),
            items(&serde_json::json!([null, true, 2]))
        );
        let b = items(&serde_json::json!(["a"]));
        let other = OrderedSet::new(SetSource::Iterable(&b));
        assert_eq!(
            set.difference(&other),
            items(&serde_json::json!([null, true, 2]))
        );
        // a str that survives keeps the document order
        assert_eq!(
            set.difference_values(&items(&serde_json::json!([2]))),
            items(&serde_json::json!(["a", null, true]))
        );
    }

    #[test]
    fn the_copy_strategy_keeps_the_table_size_of_the_whole_source() {
        // CPython 3.14.10, every seed: list(frozenset(['a', None, 2, True] + list(range(3, 15))) - {'a'})
        // is [True, 2, 3, ..., 14, None]: the source has 16 members, 16 >> 2 > 1, so the result is a
        // copy of a 32-slot table, not a fresh 16-slot one
        let mut v = vec![
            serde_json::json!("a"),
            Value::Null,
            serde_json::json!(2),
            serde_json::json!(true),
        ];
        v.extend((3..15).map(|i| serde_json::json!(i)));
        let set = OrderedSet::new(SetSource::Iterable(&v));
        let got = set.difference_values(&[serde_json::json!("a")]);
        let mut want = vec![serde_json::json!(true)];
        want.extend((2..15).map(|i| serde_json::json!(i)));
        want.push(Value::Null);
        assert_eq!(got, want);
    }

    #[test]
    fn frozenset_of_follows_the_iterable_and_refuses_what_python_refuses() {
        let set = |v: Value| frozenset_of(&v).map(|s| s.order());
        assert_eq!(
            set(serde_json::json!({"b": 1, "a": 2})).unwrap(),
            items(&serde_json::json!(["b", "a"]))
        );
        assert_eq!(
            set(serde_json::json!("ab")).unwrap(),
            items(&serde_json::json!(["a", "b"]))
        );
        assert_eq!(
            set(serde_json::json!([3, null, 1])).unwrap(),
            items(&serde_json::json!([null, 1, 3]))
        );
        assert_eq!(
            set(serde_json::json!([[1]])).unwrap_err().message(),
            "cannot use 'list' as a set element (unhashable type: 'list')"
        );
        assert_eq!(
            set(serde_json::json!(5)).unwrap_err().message(),
            "'int' object is not iterable"
        );
    }

    #[test]
    fn differences_keep_the_slot_order_or_the_document_order() {
        let a = items(&serde_json::json!([5, 1, 3]));
        let ints = OrderedSet::new(SetSource::Iterable(&a));
        let b = items(&serde_json::json!([1]));
        let other = OrderedSet::new(SetSource::Iterable(&b));
        assert_eq!(ints.difference(&other), items(&serde_json::json!([3, 5])));
        assert_eq!(
            ints.difference_values(&items(&serde_json::json!(["x", "y"]))),
            items(&serde_json::json!([1, 3, 5]))
        );
        let c = items(&serde_json::json!(["z", "a", "m"]));
        let strs = OrderedSet::new(SetSource::Iterable(&c));
        assert_eq!(
            strs.difference(&other),
            items(&serde_json::json!(["z", "a", "m"]))
        );
        assert_eq!(
            strs.difference_values(&items(&serde_json::json!(["a", "z"]))),
            items(&serde_json::json!(["m"]))
        );
        assert!(
            strs.contains(&serde_json::json!("a")) && !strs.contains(&serde_json::json!(["a"]))
        );
    }

    #[test]
    fn a_str_holding_union_is_presized_and_merged_in_slot_order() {
        // CPython 3.14.10, identical at PYTHONHASHSEED 0..7: [96, 48]
        let a = items(&serde_json::json!([
            -819343, 254438, true, true, null, 290838, 96, 80, 48, 192, "h", 24, 16, false, null
        ]));
        let b = items(&serde_json::json!([
            -2, true, -32033, "i", false, false, 16, null, null, "q", 192, 32, true, false, "b",
            null, 888836, null
        ]));
        let e = items(&serde_json::json!([
            "h", "i", "q", "b", true, 16, 32, false, false, 254438, null, true, 290838, 24, -32033,
            16, 192, false, -2, -819343, 888836, false, null, 80, 619, 628, 530, 605, 529, 612,
            682
        ]));
        let union = OrderedSet::new(SetSource::Iterable(&a))
            .union(&OrderedSet::new(SetSource::Iterable(&b)));
        let excluded = OrderedSet::new(SetSource::Iterable(&e));
        assert_eq!(
            union.difference(&excluded),
            items(&serde_json::json!([96, 48]))
        );
    }
}
