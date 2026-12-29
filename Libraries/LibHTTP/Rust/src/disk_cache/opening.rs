/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Opens the index of a disk cache, on another thread if need be, so that requests that have no use for it go ahead.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::thread::JoinHandle;

use super::index::CacheIndex;
use super::sqlite::{Database, MigrationMode, MigrationOutcome};
use super::{Error, INDEX_DATABASE, Mode};
use crate::cache::{
    DEFAULT_MAXIMUM_DISK_CACHE_SIZE, compute_maximum_disk_cache_entry_size, compute_maximum_disk_cache_size,
};

/// Removes everything in a directory. The directory itself stays, as whoever launched this process may have set it up
/// for the sandbox of this process, and a new directory in its place would not be set up.
pub(super) fn remove_contents_of(directory: &Path) {
    let Ok(leftovers) = std::fs::read_dir(directory) else {
        return;
    };
    for leftover in leftovers.flatten() {
        let path = leftover.path();
        let _ = if leftover.file_type().is_ok_and(|file_type| file_type.is_dir()) {
            std::fs::remove_dir_all(path)
        } else {
            std::fs::remove_file(path)
        };
    }
}

/// Opens the index of the cache in a directory, or gives nothing if a newer version of Ladybird made it.
pub(super) fn open_index(mode: Mode, cache_directory: &Path) -> Result<Option<CacheIndex>, Error> {
    let result = try_to_open_index(mode, cache_directory);
    let Err(Error::DamagedDatabase(message)) = result else {
        return result;
    };

    // NB: A new index is not flushed to the disk as it is made, so it may be damaged if the machine lost power then.
    //     Nothing finds the entries of a cache without its index, so they go with it.
    eprintln!("Disk cache index is damaged, starting a new one: {message}");
    remove_contents_of(cache_directory);
    try_to_open_index(mode, cache_directory)
}

fn try_to_open_index(mode: Mode, cache_directory: &Path) -> Result<Option<CacheIndex>, Error> {
    let database = match mode {
        Mode::Normal => Database::create(cache_directory, INDEX_DATABASE)?,
        Mode::Testing => Database::create_memory_backed()?,
    };

    if CacheIndex::migrate_schema(&database, MigrationMode::Apply)? == MigrationOutcome::DatabaseTooNew {
        // Entry file names are derived from the cache key, so writing into the existing cache directory without its
        // index would corrupt entries the newer build's index refers to. (A fresh memory-backed database always
        // migrates, so this is necessarily Mode::Normal.)
        eprintln!("Disk cache index was created by a newer Ladybird version; disabling disk cache for this session");
        return Ok(None);
    }
    database.start_syncing()?;

    CacheIndex::create(&database, cache_directory).map(Some)
}

/// An index on its way from the thread that opened it.
struct OpenedIndex(CacheIndex);

// SAFETY: What an index shares with anything is the database connection, which its statements hold, and all of those are
//         part of the index. So all of it goes to the other thread at once. SQLite lets a connection be used by any
//         thread, as long as it is one at a time.
unsafe impl Send for OpenedIndex {}

type OpeningThread = JoinHandle<Result<Option<OpenedIndex>, Error>>;

enum State {
    Open(Box<CacheIndex>),
    Opening {
        thread: OpeningThread,
        /// Whether there was no index before, so that nothing can be in the one that is being opened.
        is_new: bool,
    },
    /// The index could not be opened, or belongs to a newer version of Ladybird.
    Unavailable,
}

/// The index of a cache, which another thread may still be opening.
pub(super) struct IndexSlot {
    state: State,
    maximum_disk_cache_size: Option<u64>,
    estimated_size_changed: Rc<Cell<bool>>,
}

impl IndexSlot {
    pub(super) fn new(index: CacheIndex, estimated_size_changed: Rc<Cell<bool>>) -> Self {
        let mut this = Self {
            state: State::Unavailable,
            maximum_disk_cache_size: None,
            estimated_size_changed,
        };
        this.set_opened_index(index);
        this
    }

    /// Opens the index on another thread.
    pub(super) fn opening(
        mode: Mode,
        cache_directory: &Path,
        estimated_size_changed: Rc<Cell<bool>>,
    ) -> Result<Self, Error> {
        let is_new = mode == Mode::Testing || !Database::path_in(cache_directory, INDEX_DATABASE).exists();
        let cache_directory = cache_directory.to_owned();
        let thread = std::thread::Builder::new()
            .name("Cache index".to_owned())
            .spawn(move || open_index(mode, &cache_directory).map(|index| index.map(OpenedIndex)))?;
        Ok(Self {
            state: State::Opening { thread, is_new },
            maximum_disk_cache_size: None,
            estimated_size_changed,
        })
    }

    fn set_opened_index(&mut self, mut index: CacheIndex) {
        let estimated_size_changed = Rc::clone(&self.estimated_size_changed);
        index.on_total_estimated_size_change = Some(Box::new(move || estimated_size_changed.set(true)));
        if let Some(maximum_disk_cache_size) = self.maximum_disk_cache_size {
            index.set_maximum_disk_cache_size(maximum_disk_cache_size);
        }
        self.state = State::Open(Box::new(index));
    }

    /// The index, or nothing if the cache has to do without one. This waits for the index to be open.
    pub(super) fn get(&mut self) -> Option<&mut CacheIndex> {
        if matches!(self.state, State::Opening { .. })
            && let State::Opening { thread, .. } = std::mem::replace(&mut self.state, State::Unavailable)
        {
            match thread.join() {
                Ok(Ok(Some(index))) => self.set_opened_index(index.0),
                Ok(Ok(None)) => {}
                Ok(Err(error)) => eprintln!("Unable to open the disk cache index: {error}"),
                Err(_) => eprintln!("Unable to open the disk cache index: the thread that opened it panicked"),
            }
        }

        match &mut self.state {
            State::Open(index) => Some(index),
            State::Opening { .. } | State::Unavailable => None,
        }
    }

    /// Whether the index has no entries because it is still being made. Nothing but the cache adds any, and that waits
    /// for the index to be open.
    pub(super) fn is_being_made(&self) -> bool {
        matches!(self.state, State::Opening { is_new: true, .. })
    }

    /// The index, or nothing if there is none or it can't have any entries yet, for what has nothing to do then. This
    /// waits for the index to be open only if there may be entries in it.
    pub(super) fn get_if_it_may_have_entries(&mut self) -> Option<&mut CacheIndex> {
        if self.is_being_made() {
            return None;
        }
        self.get()
    }

    /// Whether entries may be written, for the index to have later on.
    pub(super) fn takes_entries(&mut self) -> bool {
        self.is_being_made() || self.get().is_some()
    }

    pub(super) fn set_maximum_disk_cache_size(&mut self, maximum_disk_cache_size: u64) {
        self.maximum_disk_cache_size = Some(maximum_disk_cache_size);
        // NB: An index that is still being opened is told once it is open.
        if let State::Open(index) = &mut self.state {
            index.set_maximum_disk_cache_size(maximum_disk_cache_size);
        }
    }

    /// The largest entry to start writing. The index has the last word on whether it takes an entry.
    pub(super) fn maximum_disk_cache_entry_size(&mut self) -> u64 {
        if self.is_being_made() {
            // NB: How much space is free is only known once the index is open, so this goes by the size alone.
            let maximum_size = self.maximum_disk_cache_size.unwrap_or(DEFAULT_MAXIMUM_DISK_CACHE_SIZE);
            return compute_maximum_disk_cache_entry_size(compute_maximum_disk_cache_size(u64::MAX, maximum_size))
                as u64;
        }
        self.get().map_or(0, |index| index.maximum_disk_cache_entry_size())
    }
}
