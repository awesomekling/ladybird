/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The schema of the file that has the databases of one storage key. The store process reads and writes the file, and
//! Hub makes one out of the databases that it kept itself before there was a store process.

use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::SystemTime;

/// The name of the file, without its extension.
pub const FILE_NAME: &str = "IndexedDB";

/// What the schema is recorded as in the file.
pub const STORE_NAME: &str = "IndexedDB";

pub const VERSION_1: &str = "
    CREATE TABLE Databases (
        name BLOB PRIMARY KEY NOT NULL,
        metadata BLOB NOT NULL,
        last_write INTEGER NOT NULL DEFAULT 0
    );
    CREATE TABLE Records (
        database_name BLOB NOT NULL,
        store INTEGER NOT NULL,
        key BLOB NOT NULL,
        value BLOB NOT NULL,
        index_keys BLOB NOT NULL,
        PRIMARY KEY(database_name, store, key)
    );
";

/// How much there is on disk, and when it last changed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Kept {
    pub size: u64,
    pub last_change: SystemTime,
}

/// What the file of the directory takes on disk, or nothing if there is none. This does not open the file.
pub fn kept_in(directory: &Path) -> io::Result<Option<Kept>> {
    let mut kept: Option<Kept> = None;
    // NB: What was written last is only in the write-ahead log until a checkpoint. An empty log says nothing.
    for (suffix, smallest_size) in [("", 0), ("-wal", 1)] {
        // NB: Not through a symbolic link, whose target is not the site's to have measured.
        let metadata = match std::fs::symlink_metadata(directory.join(format!("{FILE_NAME}.db{suffix}"))) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => continue,
            Err(error) => return Err(error),
        };
        if metadata.len() < smallest_size {
            continue;
        }
        let last_change = metadata.modified()?;
        kept = Some(Kept {
            size: metadata.len() + kept.map_or(0, |kept| kept.size),
            last_change: kept.map_or(last_change, |kept| kept.last_change.max(last_change)),
        });
    }
    Ok(kept)
}

/// Deletes the file of the directory, which nothing may have open.
pub fn remove_file_in(directory: &Path) -> io::Result<()> {
    // NB: If this stops halfway, either nothing is lost, or only the write-ahead log is left, which still tells when
    //     it was written. The file without its log would be older databases than there were.
    for suffix in ["-shm", "", "-wal"] {
        match std::fs::remove_file(directory.join(format!("{FILE_NAME}.db{suffix}"))) {
            Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
            _ => {}
        }
    }
    Ok(())
}
