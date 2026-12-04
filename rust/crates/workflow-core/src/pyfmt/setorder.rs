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

#[derive(Clone)]
enum Slot {
    Empty,
    Dummy,
    Full(i64, PyKey, Value),
}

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
        if (new.fill + self.used) * 5 >= new.mask() * 3 {
            new.resize((new.used + self.used) * 2);
        }
        if new.fill == 0 && new.mask() == self.mask() && self.fill == self.used {
            new.slots = self.slots.clone();
        } else {
            for (h, k, v) in self.entries() {
                Self::insert_clean(&mut new.slots, h, k, v);
            }
        }
        new.fill = self.used;
        new.used = self.used;
        new
    }

    fn discard(&mut self, hash: i64, key: &PyKey) {
        let (at, found) = self.probe(hash, key);
        if found {
            self.slots[at] = Slot::Dummy;
            self.used -= 1;
        }
    }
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
    if (so.used >> 2) > owned_len {
        // `set_copy_and_difference`: copy, then discard what `owned` holds
        // (owned's own table order does not matter: discards do not move elements)
        let mut result = so.copy();
        for (h, k, _) in so.entries() {
            if owned_contains(&k) {
                result.discard(h, &k);
            }
        }
        return Some(result.entries().into_iter().map(|(_, _, v)| v).collect());
    }
    let mut result = Table::new();
    for (h, k, v) in so.entries() {
        if !owned_contains(&k) {
            result.add(h, k, v);
        }
    }
    Some(result.entries().into_iter().map(|(_, _, v)| v).collect())
}
