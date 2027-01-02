/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use core::cell::Cell;
use core::hash::BuildHasher;

use hashbrown::HashTable;
use libgc_api::Trace;
use libsnapshot_rust::{Field, Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};

use crate::gc::class::{ExternalMemorySize, Finalize, GcCell, define_cell};
use crate::gc::defer_gc::DeferGc;
use crate::gc::gc_ref_cell::GcRefCell;
use crate::gc::visitor::{EdgeStores, Visitor};
use crate::interpreter::vm::Vm;
use crate::layout::cell::Gc;
use crate::layout::object::Object;
use crate::layout::value::Value;
use crate::runtime::array::Array;
use crate::runtime::completion::ThrowCompletionOr;
use crate::runtime::iterator::{entry_adder, get_array_values, packed_entry};
use crate::runtime::keyed_collections::canonicalize_keyed_collection_key;
use crate::runtime::map_iterator::MapIterator;
use crate::runtime::object::{MayInterfereWithIndexedPropertyAccess, PropertyKind, allocate_object};
use crate::runtime::property_attributes::DEFAULT_ATTRIBUTES;
use crate::runtime::realm::Realm;
use crate::runtime::realm_watchpoints;
use crate::runtime::shape::Shape;
use crate::runtime::value::same_value;
use crate::snapshot::{RealmLoader, expect};

/// What a keyed collection keeps with each of its keys: a Map keeps a value, and a Set keeps nothing.
pub(crate) trait StoredValue: Copy + SnapshotField {
    /// What the entry of a removed key holds.
    const REMOVED: Self;

    /// Visits the stored value, which is in the entries of its collection, see Storage::trace().
    ///
    /// # Safety
    ///
    /// As for Visitor::visit_owned_values().
    unsafe fn trace_owned<'c>(&'c self, visitor: &mut Visitor<'c>);
}

impl StoredValue for Value {
    const REMOVED: Self = Value::UNDEFINED;

    unsafe fn trace_owned<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // SAFETY: Forwarded from the caller.
        unsafe { visitor.visit_owned_values(core::slice::from_ref(self)) };
    }
}

/// What a Set keeps with each of its values.
#[derive(Clone, Copy)]
pub(crate) struct NoValue;

impl StoredValue for NoValue {
    const REMOVED: Self = NoValue;

    unsafe fn trace_owned(&self, _: &mut Visitor) {}
}

impl SnapshotField for NoValue {
    fn wire() -> Wire {
        Wire::NOTHING
    }

    fn write(&self, _: &mut Writer<'_>) {}

    fn read(_: &mut Loader<'_>) -> Result<Self, Refusal> {
        Ok(Self)
    }
}

#[derive(Clone, Copy)]
struct StoredEntry<V: StoredValue> {
    key: Value,
    value: V,
    insertion_id: u64,
}

impl<V: StoredValue> StoredEntry<V> {
    fn is_removed(&self) -> bool {
        self.key.is_empty()
    }
}

/// A collection with at most this many entries (holes included) has no indices, and finds its keys with a linear search
/// through the entries. Most collections on the web hold only a few entries, and for those the hash table costs more
/// memory than the entries themselves.
const MAX_ENTRY_COUNT_WITHOUT_INDICES: usize = 8;

/// Where a live entry of a collection is, and a part of the hash of its key.
///
/// OPTIMIZATION: A table that grows takes the hashes from here. It would otherwise read each key again to hash it, and the
///               contents of each string key.
#[derive(Clone, Copy)]
struct IndexedPosition {
    hash: u32,
    position: u32,
}

impl IndexedPosition {
    fn new(hash: u64, position: usize) -> Self {
        Self {
            hash: hash as u32,
            position: u32::try_from(position).expect("a collection has fewer than 2^32 entries"),
        }
    }

    fn position(self) -> usize {
        self.position as usize
    }

    fn matches<V: StoredValue>(self, hash: u64, entries: &[StoredEntry<V>], key: Value) -> bool {
        // NB: hashbrown only checked seven bits. Compare the rest of the saved
        //     hash before loading the key or comparing string contents.
        if self.hash != hash as u32 {
            return false;
        }
        let stored = entries[self.position()].key;
        stored.0 == key.0 || same_value(stored, key)
    }

    fn hash(self) -> u64 {
        Self::spread(self.hash)
    }

    /// The hash the table knows a key by. The table picks a bucket by the low bits, and tells the keys in it apart by
    /// the top bits first, so both come from the part that is kept.
    fn spread(hash: u32) -> u64 {
        u64::from(hash) << 32 | u64::from(hash)
    }
}

/// The positions of the live entries of a collection, found by the hashes of their keys. The keys themselves are only in
/// the entries, where a collection that moves cells rewrites them.
#[derive(Clone)]
struct Indices {
    positions: HashTable<IndexedPosition>,
    hasher: foldhash::fast::RandomState,
}

impl Indices {
    // OPTIMIZATION: Keep the variable-length inputs out of the probe loop so
    //               hashing a single word needs only registers.
    #[inline(always)]
    fn hash(&self, key: Value) -> u64 {
        assert!(!key.is_empty());
        let hash = if !key.is_cell() {
            // NaNs already have the same bits. Value::from_f64() canonicalizes them.
            self.hasher.hash_one(key.0)
        } else if key.is_string() || key.is_bigint() {
            self.hash_by_value(key)
        } else {
            // NB: A cell may move, so it is hashed by its identity, not its address.
            self.hasher.hash_one(key.as_cell())
        };
        IndexedPosition::spread(hash as u32)
    }

    #[inline(never)]
    fn hash_by_value(&self, key: Value) -> u64 {
        if key.is_string() {
            let string = key.as_string();
            return match string.short_string_word() {
                Some(word) => self.hasher.hash_one(word),
                None => self.hasher.hash_one(string.utf16_string_view()),
            };
        }
        self.hasher.hash_one(key.as_bigint().big_integer())
    }

    fn insert(&mut self, hash: u64, position: usize) {
        self.positions
            .insert_unique(hash, IndexedPosition::new(hash, position), |indexed| indexed.hash());
    }

    fn remove<V: StoredValue>(&mut self, entries: &[StoredEntry<V>], key: Value) -> Option<usize> {
        let hash = self.hash(key);
        let entry = self
            .positions
            .find_entry(hash, |indexed| indexed.matches(hash, entries, key))
            .ok()?;
        Some(entry.remove().0.position())
    }
}

/// A lookup already canonicalized this key and, for an indexed collection, computed its hash.
struct MissingKey {
    key: Value,
    hash: Option<u64>,
}

/// The entries of a Map or a Set.
pub(crate) struct Storage<V: StoredValue> {
    /// All entries in insertion order. Removed entries stay in place (as holes) until the next compaction, so the
    /// positions held by iterators stay valid. Compacting or clearing moves entries, which bumps generation.
    entries: Vec<StoredEntry<V>>,
    /// The position of every live entry by its key. None while there are few enough entries to search through.
    indices: Option<Box<Indices>>,
    removed_entry_count: usize,
    next_insertion_id: u64,
    generation: u64,
}

// SAFETY: Visits the key and value of every entry, which are all the cells the storage holds.
unsafe impl<V: StoredValue> Trace for Storage<V> {
    fn trace<'c>(&'c self, visitor: &mut Visitor<'c>) {
        // NB: The entries are visited as owned values, so that a collection that moves their cells rewrites them where
        //     they are. Only the collection's own methods change them, and no finalizer, destructor or sweep callback
        //     calls those.
        for entry in &self.entries {
            // SAFETY: See above.
            unsafe {
                visitor.visit_owned_values(core::slice::from_ref(&entry.key));
                entry.value.trace_owned(visitor);
            }
        }
    }

    fn edge_stores() -> EdgeStores {
        // SAFETY: The entries only change through a GcRefCell that is borrowed mutably, and which dirties the cell.
        unsafe { EdgeStores::assume_recorded() }
    }
}

impl<V: StoredValue> Storage<V> {
    const EMPTY: Self = Self {
        entries: Vec::new(),
        indices: None,
        removed_entry_count: 0,
        next_insertion_id: 0,
        generation: 0,
    };

    pub(crate) fn new(_: &DeferGc<'_>) -> Self {
        Self::EMPTY
    }

    /// Frees the entries of a collection that is finalized.
    pub(crate) fn release(storage: &GcRefCell<Self>) {
        drop(storage.replace(Self::EMPTY));
    }

    /// Changes the storage of a collection, and tells the heap how much the memory of the storage changed.
    pub(crate) fn modify<R>(storage: &GcRefCell<Self>, vm: &Vm, modify: impl FnOnce(&mut Self) -> R) -> R {
        let mut storage = storage.borrow_mut(vm);
        let old_size = storage.external_memory_size();
        let result = modify(&mut storage);
        let new_size = storage.external_memory_size();
        drop(storage);
        if old_size != new_size {
            vm.heap().account_external_memory_change(old_size, new_size);
        }
        result
    }

    pub(crate) fn external_memory_size(&self) -> usize {
        let indices_size = self.indices.as_ref().map_or(0, |indices| {
            size_of::<Indices>().saturating_add(indices.positions.allocation_size())
        });
        (self.entries.capacity() * size_of::<StoredEntry<V>>()).saturating_add(indices_size)
    }

    /// The remaining entries in insertion order while the collection is
    /// borrowed. Resume by insertion ID so that deletion, reinsertion
    /// and compaction since the last step have the effects of next().
    pub(super) fn live_entries_from(
        &self,
        insertion_id: u64,
    ) -> impl ExactSizeIterator<Item = (Value, V)> + Clone + '_ {
        let start = self.index_of_first_entry_not_inserted_before(insertion_id);
        let mut entries = self.entries[start..]
            .iter()
            .filter(|entry| !entry.is_removed())
            .map(|entry| (entry.key, entry.value));
        let count = if start == 0 {
            self.len()
        } else if self.removed_entry_count == 0 {
            self.entries.len() - start
        } else {
            entries.clone().count()
        };
        (0..count).map(move |_| entries.next().expect("one live entry per remaining item"))
    }

    /// Read packed entries in one borrow. Return the index at which ordinary iteration must resume.
    pub(super) fn try_extend_from_array(
        storage: &GcRefCell<Self>,
        vm: &Vm,
        realm: Gc<Realm>,
        object: Gc<Object>,
        entry: impl Fn(Value) -> Option<(Value, V)>,
    ) -> Option<u32> {
        let array = object.downcast::<Array>()?;
        if !array.is_simple_packed_array() || !realm_watchpoints::array_is_iterated_unobservably(vm, realm, &array) {
            return None;
        }
        let length = array.indexed_array_like_size();
        Some(Self::modify(storage, vm, |storage| {
            for index in 0..length {
                let element = array
                    .indexed_get(index)
                    .expect("a packed array has an element at each index");
                let Some((key, value)) = entry(element.value) else {
                    return index;
                };
                storage.set(key, value);
            }
            length
        }))
    }

    /// Add the remaining entries of a builtin iterator to a different collection.
    pub(super) fn extend(storage: &GcRefCell<Self>, vm: &Vm, source: &GcRefCell<Self>, start: u64) {
        Self::modify(storage, vm, |target| {
            let source = source.borrow();
            // OPTIMIZATION: Copy a dense collection along with its index. An adder
            //               getter may already have inserted keys in the destination.
            if start == 0 && target.next_insertion_id == 0 && source.removed_entry_count == 0 {
                target.entries = source.entries.clone();
                if source.len() > MAX_ENTRY_COUNT_WITHOUT_INDICES {
                    target.indices = source.indices.clone();
                }
                target.next_insertion_id = source.next_insertion_id;
                return;
            }
            for (key, value) in source.live_entries_from(start) {
                target.set(key, value);
            }
        });
    }

    pub(crate) fn len(&self) -> usize {
        self.entries.len() - self.removed_entry_count
    }

    pub(crate) fn clear(&mut self) {
        self.entries = Vec::new();
        self.indices = None;
        self.removed_entry_count = 0;
        self.generation += 1;
    }

    pub(crate) fn remove(&mut self, key: Value) -> bool {
        let key = canonicalize_keyed_collection_key(key);
        let index = match &mut self.indices {
            Some(indices) => indices.remove(&self.entries, key),
            None => self.find_linear(key),
        };
        let Some(index) = index else {
            return false;
        };

        let entry = &mut self.entries[index];
        entry.key = Value::EMPTY;
        entry.value = V::REMOVED;
        self.removed_entry_count += 1;

        // Compact once removed entries outnumber the live ones, so removal stays amortized O(1).
        const MINIMUM_REMOVED_ENTRY_COUNT_FOR_COMPACTION: usize = 8;
        if self.removed_entry_count >= MINIMUM_REMOVED_ENTRY_COUNT_FOR_COMPACTION
            && self.removed_entry_count > self.len()
        {
            self.compact_entries();
        }
        true
    }

    #[inline(always)]
    fn find(&self, key: Value) -> Result<usize, MissingKey> {
        let key = canonicalize_keyed_collection_key(key);
        let Some(indices) = &self.indices else {
            return self.find_linear(key).ok_or(MissingKey { key, hash: None });
        };
        let hash = indices.hash(key);
        indices
            .positions
            .find(hash, |indexed| indexed.matches(hash, &self.entries, key))
            .map(|indexed| indexed.position())
            .ok_or(MissingKey { key, hash: Some(hash) })
    }

    #[inline(always)]
    pub(crate) fn get(&self, key: Value) -> Option<V> {
        self.find(key).ok().map(|index| self.entries[index].value)
    }

    #[inline(always)]
    pub(crate) fn set(&mut self, key: Value, value: V) {
        match self.find(key) {
            Ok(index) => self.entries[index].value = value,
            Err(missing) => self.insert(missing, value),
        }
    }

    /// Return the existing value, if any. Only make a new value when inserting.
    /// The new value is made under a mutable borrow, so it must not run user code.
    pub(super) fn insert_if_absent(
        storage: &GcRefCell<Self>,
        vm: &Vm,
        key: Value,
        make_value: impl FnOnce() -> V,
    ) -> Option<V> {
        let collection = storage.borrow();
        let missing = match collection.find(key) {
            Ok(index) => return Some(collection.entries[index].value),
            Err(missing) => missing,
        };
        drop(collection);
        Self::modify(storage, vm, |storage| storage.insert(missing, make_value()));
        None
    }

    #[inline(always)]
    fn insert(&mut self, MissingKey { key, hash }: MissingKey, value: V) {
        if let Some(indices) = &mut self.indices {
            indices.insert(hash.expect("the lookup hashed the key"), self.entries.len());
        } else if self.entries.len() == MAX_ENTRY_COUNT_WITHOUT_INDICES {
            self.grow_small_collection(key);
        }
        self.reserve_one_entry();
        let insertion_id = self.next_insertion_id;
        self.next_insertion_id += 1;
        self.entries.push(StoredEntry {
            key,
            value,
            insertion_id,
        });
    }

    #[inline(always)]
    fn find_linear(&self, key: Value) -> Option<usize> {
        // NB: The key of a removed entry is the empty value, so an empty key would find a removed entry.
        assert!(!key.is_empty());

        // OPTIMIZATION: Look for an identical key first. Only strings and
        //               BigInts can be the same value with different bits.
        if let Some(index) = self.entries.iter().position(|entry| entry.key.0 == key.0) {
            return Some(index);
        }
        if !(key.is_string() || key.is_bigint()) {
            return None;
        }
        self.find_by_value(key)
    }

    fn find_by_value(&self, key: Value) -> Option<usize> {
        if key.is_string() {
            let string = key.as_string();
            self.entries
                .iter()
                .position(|entry| entry.key.is_string() && *entry.key.as_string() == *string)
        } else {
            let bigint = key.as_bigint();
            self.entries
                .iter()
                .position(|entry| entry.key.is_bigint() && entry.key.as_bigint().big_integer() == bigint.big_integer())
        }
    }

    /// Makes room for one more entry. The entries of a small collection grow one step at a time (1, 2, 4), so that a
    /// collection with one or two entries does not pay for four.
    fn reserve_one_entry(&mut self) {
        let capacity = self.entries.capacity();
        if self.entries.len() == capacity && capacity < 4 {
            self.entries.reserve_exact(capacity.max(1));
        }
    }

    /// A small collection can stay small if it has holes. Otherwise index
    /// all its keys, including the one we are about to append.
    fn grow_small_collection(&mut self, key: Value) {
        if self.removed_entry_count > 0 {
            self.compact_entries();
            return;
        }
        let mut indices = Box::new(Indices {
            positions: HashTable::with_capacity(self.entries.len() + 1),
            hasher: Default::default(),
        });
        for (index, entry) in self.entries.iter().enumerate() {
            indices.insert(indices.hash(entry.key), index);
        }
        indices.insert(indices.hash(key), self.entries.len());
        self.indices = Some(indices);
    }

    fn index_of_first_entry_not_inserted_before(&self, insertion_id: u64) -> usize {
        if insertion_id == 0 {
            return 0;
        }
        // Entries are stored in insertion order, so their insertion IDs are increasing.
        self.entries.partition_point(|entry| entry.insertion_id < insertion_id)
    }

    fn compact_entries(&mut self) {
        let live_entry_count = self.len();

        // NB: A collection that keeps its indices until it is well below the limit does not build them again and again
        //     when its size moves around the limit.
        if live_entry_count <= MAX_ENTRY_COUNT_WITHOUT_INDICES / 2 {
            self.indices = None;
        }

        if let Some(indices) = &mut self.indices {
            let mut new_indices = vec![0u32; self.entries.len()];
            let mut new_entry_count = 0usize;
            for (i, new_index) in new_indices.iter_mut().enumerate() {
                if self.entries[i].is_removed() {
                    continue;
                }
                *new_index = new_entry_count as u32;
                self.entries.swap(new_entry_count, i);
                new_entry_count += 1;
            }
            self.entries.truncate(new_entry_count);
            for indexed in &mut indices.positions {
                indexed.position = new_indices[indexed.position()];
            }
            // NB: Bound the space and time a copy takes by the current size,
            //     even if the collection used to be much larger.
            indices
                .positions
                .shrink_to(live_entry_count + 1, |indexed| indexed.hash());
        } else {
            self.entries.retain(|entry| !entry.is_removed());
        }
        assert!(self.entries.len() == live_entry_count);
        if self.entries.capacity() > live_entry_count * 2 {
            self.entries.shrink_to_fit();
        }

        self.removed_entry_count = 0;
        self.generation += 1;
    }
}

/// The list that the specification describes, in which removed entries leave empty ones behind, so that an iterator goes
/// on after the last one that it has visited.
impl<V: StoredValue> SnapshotField for Storage<V> {
    fn wire() -> Wire {
        Wire::Record(vec![
            Field::new("number of entries", Wire::Unsigned),
            Field::new(
                "entries that are not empty",
                // NB: The [[Value]] in a Set is nothing, which takes no space.
                Wire::list(Wire::Record(vec![
                    Field::new("number of empty entries before it", Wire::Unsigned),
                    Field::new("[[Key]]", Value::wire()),
                    Field::new("[[Value]]", V::wire()),
                ])),
            ),
        ])
    }

    fn write(&self, writer: &mut Writer<'_>) {
        writer.write_unsigned(self.next_insertion_id);
        writer.write_unsigned(self.len() as u64);
        let mut next_insertion_id = 0;
        for entry in self.entries.iter().filter(|entry| !entry.is_removed()) {
            writer.write_unsigned(entry.insertion_id - next_insertion_id);
            next_insertion_id = entry.insertion_id + 1;
            entry.key.write(writer);
            entry.value.write(writer);
        }
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let (number_of_entries, count) = (loader.read_unsigned()?, loader.read_count()?);
        let mut storage = Self::new(RealmLoader::of(loader).defer_gc);
        for _ in 0..count {
            let next_insertion_id = storage.next_insertion_id.checked_add(loader.read_unsigned()?);
            storage.next_insertion_id = next_insertion_id
                .filter(|&id| id < number_of_entries)
                .ok_or_else(|| Refusal::damaged("a collection has more entries than it says"))?;
            let (key, value) = (Value::read(loader)?, V::read(loader)?);
            let previous_count = storage.len();
            storage.set(key, value);
            expect(storage.len() != previous_count, "a collection has a key twice")?;
        }
        storage.next_insertion_id = number_of_entries;
        Ok(storage)
    }
}

/// A position in the entries of a collection that stays valid while the collection is modified, with the visiting rules
/// of the spec's index-based loops: entries added during iteration are visited, removed entries are skipped, and
/// entries that were moved by a compaction or cleared are found again by their insertion ID.
#[derive(Default, Trace)]
pub(crate) struct Position {
    /// The index of the next entry to examine, valid until the storage is compacted or cleared.
    index: Cell<usize>,
    generation: Cell<u64>,
    next_insertion_id: Cell<u64>,
}

impl Position {
    pub(super) fn next_insertion_id(&self) -> u64 {
        self.next_insertion_id.get()
    }

    /// Read and advance in one borrow. By the time the caller can run JavaScript, the position already
    /// describes the next entry, even if the caller removes the one we just returned.
    #[inline]
    pub(super) fn next<V: StoredValue>(&self, storage: &Storage<V>) -> Option<(Value, V)> {
        if self.generation.get() != storage.generation {
            self.index
                .set(storage.index_of_first_entry_not_inserted_before(self.next_insertion_id.get()));
            self.generation.set(storage.generation);
        }
        let mut index = self.index.get();
        loop {
            let entry = storage.entries.get(index)?;
            index += 1;
            if !entry.is_removed() {
                self.index.set(index);
                self.next_insertion_id.set(entry.insertion_id + 1);
                return Some((entry.key, entry.value));
            }
        }
    }
}

impl SnapshotField for Position {
    fn wire() -> Wire {
        Wire::Unsigned
    }

    fn write(&self, writer: &mut Writer<'_>) {
        writer.write_unsigned(self.next_insertion_id.get());
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        // NB: The generation is that of no storage, so that the first step looks for the entry.
        Ok(Self {
            index: Cell::new(0),
            generation: Cell::new(u64::MAX),
            next_insertion_id: Cell::new(loader.read_unsigned()?),
        })
    }
}

#[repr(C)]
#[derive(Trace, Snapshot)]
#[snapshot(kind = "Map")]
pub struct Map {
    base: Object,
    #[snapshot("[[MapData]]")]
    storage: GcRefCell<Storage<Value>>,
}

define_cell!(
    Map,
    Object,
    extends: [Object],
    finalize: finalize,
    external_memory_size: external_memory_size
);

impl ExternalMemorySize for Map {
    fn external_memory_size(&self) -> usize {
        self.storage.borrow().external_memory_size()
    }
}

impl Finalize for Map {
    fn finalize(&self) {
        Storage::release(&self.storage);
    }
}

impl Map {
    pub fn create(vm: &Vm, realm: Gc<Realm>) -> Gc<Self> {
        Self::create_with_shape(vm, realm.intrinsics().new_map_shape(vm))
    }

    pub(super) fn create_with_shape(vm: &Vm, shape: Gc<Shape>) -> Gc<Self> {
        allocate_object(vm, |defer_gc| Self {
            base: Object::new_with_shape(Self::CLASS, shape, MayInterfereWithIndexedPropertyAccess::No),
            storage: GcRefCell::new(Storage::new(defer_gc)),
        })
    }

    // 24.1.3.1 Map.prototype.clear ( ), https://tc39.es/ecma262/#sec-map.prototype.clear
    pub fn map_clear(&self, vm: &Vm) {
        Storage::modify(&self.storage, vm, Storage::clear);
    }

    // 24.1.3.3 Map.prototype.delete ( key ), https://tc39.es/ecma262/#sec-map.prototype.delete
    pub fn map_remove(&self, vm: &Vm, key: Value) -> bool {
        Storage::modify(&self.storage, vm, |storage| storage.remove(key))
    }

    // 24.1.3.6 Map.prototype.get ( key ), https://tc39.es/ecma262/#sec-map.prototype.get
    #[inline]
    pub fn map_get(&self, key: Value) -> Option<Value> {
        self.storage.borrow().get(key)
    }

    // 24.1.3.9 Map.prototype.has ( key ), https://tc39.es/ecma262/#sec-map.prototype.has
    pub fn map_has(&self, key: Value) -> bool {
        self.map_get(key).is_some()
    }

    // 24.1.3.11 Map.prototype.set ( key, value ), https://tc39.es/ecma262/#sec-map.prototype.set
    pub fn map_set(&self, vm: &Vm, key: Value, value: Value) {
        Storage::modify(&self.storage, vm, |storage| storage.set(key, value));
    }

    pub(crate) fn map_get_or_insert(&self, vm: &Vm, key: Value, value: Value) -> Value {
        Storage::insert_if_absent(&self.storage, vm, key, || value).unwrap_or(value)
    }

    // AddValueToKeyedGroup ( groups, key, value ), https://tc39.es/ecma262/#sec-add-value-to-keyed-group
    pub(super) fn add_value_to_keyed_group(&self, vm: &Vm, realm: Gc<Realm>, key: Value, value: Value) {
        let new_group = || Value::from_object(Array::create_from(vm, realm, &[value]));
        if let Some(elements) = Storage::insert_if_absent(&self.storage, vm, key, new_group) {
            elements.as_object().indexed_append(value, DEFAULT_ATTRIBUTES);
        }
    }

    pub(super) fn try_add_entries_from(
        &self,
        vm: &Vm,
        realm: Gc<Realm>,
        object: Gc<Object>,
    ) -> ThrowCompletionOr<bool> {
        if let Some(start) = Storage::try_extend_from_array(&self.storage, vm, realm, object, packed_entry) {
            let add = entry_adder(vm, |key, value| {
                self.map_set(vm, key, value);
                Ok(())
            });
            get_array_values(vm, realm, object, u64::from(start), add).into_throw_completion_or()?;
            return Ok(true);
        }
        Ok(MapIterator::try_consume(vm, realm, object, |source, kind, start| {
            (kind == PropertyKind::KeyAndValue).then(|| Storage::extend(&self.storage, vm, &source.storage, start))
        })
        .is_some())
    }

    /// Borrow the storage for an operation that neither runs user code nor collects.
    pub(super) fn borrow_storage(&self, _: &DeferGc<'_>) -> core::cell::Ref<'_, Storage<Value>> {
        self.storage.borrow()
    }

    pub fn map_size(&self) -> usize {
        self.storage.borrow().len()
    }

    pub(super) fn next_entry(&self, position: &Position) -> Option<(Value, Value)> {
        position.next(&self.storage.borrow())
    }

    /// Visit entries in insertion order, including entries added during iteration.
    pub fn entries(&self) -> impl Iterator<Item = (Value, Value)> {
        let position = Position::default();
        core::iter::from_fn(move || self.next_entry(&position))
    }

    pub fn for_each_entry(&self, mut callback: impl FnMut(Value, Value)) {
        for (key, value) in self.entries() {
            callback(key, value);
        }
    }
}
