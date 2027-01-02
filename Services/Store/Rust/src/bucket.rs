/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;

use libwebcommon_rust::indexed_db::backend::persistence::{DatabaseRowSink, Persistence, RecordRowSink, Write};
use libwebcommon_rust::indexed_db::backend::{Backend, Limits};

use crate::indexed_db_file::IndexedDbFile;

/// What a storage key keeps, https://storage.spec.whatwg.org/#storage-bucket.
pub struct Bucket {
    pub indexed_db: Backend,
    /// None if nothing is kept on disk.
    indexed_db_file: Option<Rc<RefCell<IndexedDbFile>>>,
}

/// The bucket's own handle on the file that the backend reads and writes.
struct SharedFile(Rc<RefCell<IndexedDbFile>>);

impl Persistence for SharedFile {
    fn load(
        &mut self,
        storage_key: &str,
        largest_value: usize,
        on_database: &mut DatabaseRowSink<'_>,
        on_record: &mut RecordRowSink<'_>,
    ) -> bool {
        self.0
            .borrow_mut()
            .load(storage_key, largest_value, on_database, on_record)
    }

    fn read_value(&mut self, storage_key: &str, database: &[u8], store: u64, key: &[u8]) -> Option<Vec<u8>> {
        self.0.borrow_mut().read_value(storage_key, database, store, key)
    }

    fn delete_storage_key(&mut self, storage_key: &str) -> bool {
        self.0.borrow_mut().delete_storage_key(storage_key)
    }

    fn write(&mut self, storage_key: &str, database: &[u8], writes: Vec<Write>, durable: bool) -> bool {
        self.0.borrow_mut().write(storage_key, database, writes, durable)
    }
}

impl Bucket {
    /// Opens the bucket that is kept in the directory, or one in memory without one.
    pub fn open(directory: Option<PathBuf>) -> Self {
        let indexed_db_file = directory.map(|directory| Rc::new(RefCell::new(IndexedDbFile::open(directory))));
        Self {
            indexed_db: match &indexed_db_file {
                None => Backend::new(),
                Some(file) => Backend::with_persistence(Box::new(SharedFile(Rc::clone(file)))),
            },
            indexed_db_file,
        }
    }

    /// Bounds the bytes that the bucket may take in memory.
    pub fn set_memory_limit(&mut self, memory: u64) {
        self.indexed_db.set_limits(Limits {
            memory,
            ..Limits::default()
        });
    }

    pub fn bytes_in_memory(&self) -> u64 {
        self.indexed_db.bytes_in_memory()
    }

    /// Whether something would be lost if the bucket was closed while nobody uses it.
    pub fn has_data_only_in_memory(&self) -> bool {
        self.indexed_db_file.is_none() && self.indexed_db.has_databases()
    }

    /// Deletes the databases if any of them changed at or after the time, in milliseconds since the epoch.
    pub fn clear_indexed_db_written_since(&mut self, storage_key: &str, since: i64) -> bool {
        let was_written_since = match &self.indexed_db_file {
            Some(file) => match file.borrow().last_write() {
                Ok(last_write) => last_write.is_some_and(|last_write| last_write >= since),
                Err(error) => {
                    ak::warnln!("Unable to tell when IndexedDB databases were written: {error}");
                    return false;
                }
            },
            None => !self
                .indexed_db
                .storage_keys_written_since(u64::try_from(since).unwrap_or(0))
                .is_empty(),
        };
        !was_written_since || self.indexed_db.clear_storage_key(storage_key)
    }

    pub fn has_uncheckpointed_writes(&self) -> bool {
        self.indexed_db_file
            .as_ref()
            .is_some_and(|file| file.borrow().has_uncheckpointed_writes())
    }

    pub fn checkpoint(&self) {
        if let Some(file) = &self.indexed_db_file {
            file.borrow().checkpoint();
        }
    }
}

impl Drop for Bucket {
    fn drop(&mut self) {
        if self.has_uncheckpointed_writes() {
            self.checkpoint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use libwebcommon_rust::indexed_db::schema::FILE_NAME;

    struct TemporaryDirectory(PathBuf);

    impl TemporaryDirectory {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("ladybird-store-{}-{name}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }

        fn file(&self) -> PathBuf {
            self.0.join(format!("{FILE_NAME}.db"))
        }
    }

    impl Drop for TemporaryDirectory {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn write_database(directory: &TemporaryDirectory) {
        let mut file = IndexedDbFile::open(directory.0.clone());
        assert!(file.write("", b"db", vec![Write::Metadata(b"shape".to_vec())], false));
    }

    #[test]
    fn there_is_a_file_only_while_there_are_databases() {
        let directory = TemporaryDirectory::new("file");
        let mut file = IndexedDbFile::open(directory.0.clone());
        assert!(!directory.file().exists());
        for name in [b"a", b"b"] {
            assert!(file.write("", name, vec![Write::Metadata(b"shape".to_vec())], false));
        }
        assert!(file.write("", b"a", vec![Write::DeleteDatabase], false));
        assert!(directory.file().exists());
        assert!(file.write("", b"b", vec![Write::DeleteDatabase], false));
        assert!(!directory.file().exists());

        write_database(&directory);
        drop(Bucket::open(Some(directory.0.clone())));
        assert!(directory.file().exists());
    }

    #[test]
    fn clearing_goes_by_when_the_databases_were_written() {
        let directory = TemporaryDirectory::new("clear");
        write_database(&directory);
        let mut bucket = Bucket::open(Some(directory.0.clone()));
        assert!(bucket.clear_indexed_db_written_since("https://example.com", i64::MAX));
        drop(bucket);
        assert!(directory.file().exists());

        let mut bucket = Bucket::open(Some(directory.0.clone()));
        assert!(bucket.clear_indexed_db_written_since("https://example.com", 0));
        assert!(!directory.file().exists());
    }

    #[test]
    fn a_file_that_cannot_be_read_is_kept_until_it_is_cleared() {
        let directory = TemporaryDirectory::new("unusable");
        std::fs::write(directory.file(), [b'x'; 8192]).unwrap();
        drop(Bucket::open(Some(directory.0.clone())));
        assert!(directory.file().exists());

        let mut bucket = Bucket::open(Some(directory.0.clone()));
        assert!(bucket.clear_indexed_db_written_since("https://example.com", i64::MAX));
        assert!(directory.file().exists());
        let write = || {
            let file = bucket.indexed_db_file.as_ref().unwrap();
            file.borrow_mut()
                .write("", b"db", vec![Write::Metadata(b"shape".to_vec())], false)
        };
        assert!(!write());
        assert!(bucket.clear_indexed_db_written_since("https://example.com", 0));
        assert!(!directory.file().exists());
        let file = bucket.indexed_db_file.as_ref().unwrap();
        assert!(
            file.borrow_mut()
                .write("", b"db", vec![Write::Metadata(b"shape".to_vec())], false)
        );
    }
}
