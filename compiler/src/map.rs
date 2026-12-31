//! Hash maps for compiler tables. Keys are small ids and short names from the program being
//! compiled, so a quick multiplicative hash replaces the standard library's keyed one.
use std::hash::{BuildHasherDefault, Hasher};

pub type HashMap<K, V> = std::collections::HashMap<K, V, BuildHasherDefault<IdHasher>>;
pub type HashSet<K> = std::collections::HashSet<K, BuildHasherDefault<IdHasher>>;

#[derive(Default, Clone, Copy)]
pub struct IdHasher(u64);

impl IdHasher {
    fn add(&mut self, x: u64) {
        self.0 = (self.0.rotate_left(5) ^ x).wrapping_mul(0x517c_c1b7_2722_0a95);
    }
}

impl Hasher for IdHasher {
    fn write(&mut self, bytes: &[u8]) {
        let mut words = bytes.chunks_exact(8);
        for w in &mut words {
            self.add(u64::from_le_bytes(w.try_into().unwrap()));
        }
        let rest = words.remainder();
        if !rest.is_empty() {
            let mut last = [0; 8];
            last[..rest.len()].copy_from_slice(rest);
            self.add(u64::from_le_bytes(last));
        }
    }
    fn write_u8(&mut self, x: u8) {
        self.add(x as u64);
    }
    fn write_u32(&mut self, x: u32) {
        self.add(x as u64);
    }
    fn write_u64(&mut self, x: u64) {
        self.add(x);
    }
    fn write_usize(&mut self, x: usize) {
        self.add(x as u64);
    }
    fn finish(&self) -> u64 {
        // The table index comes from the low bits, which a product mixes least.
        self.0.rotate_left(26)
    }
}

/// A map keyed by syntax-tree node ids, which are dense: one index lookup and no hashing.
#[derive(Clone, Debug)]
pub struct NodeMap<V> {
    /// For each id, 1 + the position of its value (0: none).
    slots: Vec<u32>,
    values: Vec<V>,
}

impl<V> Default for NodeMap<V> {
    fn default() -> Self {
        NodeMap { slots: vec![], values: vec![] }
    }
}

impl<V> NodeMap<V> {
    /// A map for ids below `ids` that expects about `values` entries.
    pub fn with_capacity(ids: u32, values: usize) -> Self {
        NodeMap { slots: Vec::with_capacity(ids as usize), values: Vec::with_capacity(values) }
    }
    pub fn get(&self, id: &u32) -> Option<&V> {
        match self.slots.get(*id as usize) {
            None | Some(0) => None,
            Some(s) => Some(&self.values[*s as usize - 1]),
        }
    }
    pub fn contains_key(&self, id: &u32) -> bool {
        self.get(id).is_some()
    }
    pub fn insert(&mut self, id: u32, v: V) {
        let id = id as usize;
        if id >= self.slots.len() {
            self.slots.resize(id + 1, 0);
        }
        match self.slots[id] {
            0 => {
                self.values.push(v);
                self.slots[id] = self.values.len() as u32;
            }
            s => self.values[s as usize - 1] = v,
        }
    }
    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.values.iter()
    }
}
