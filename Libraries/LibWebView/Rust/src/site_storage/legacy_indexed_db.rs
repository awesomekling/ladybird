/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Moves the IndexedDB databases that Hub kept itself, in the browsing database, to where the store processes have
//! them.

use std::path::{Path, PathBuf};
use std::time::{Duration, UNIX_EPOCH};

use libdatabase_rust::{Database, Error, Migration, MigrationMode, MigrationOutcome, Value};
use libwebcommon_rust::indexed_db::schema;

use crate::ffi_bytes::path_bytes;
use crate::web_extensions::profile_files::sync_directory;

/// How many records are deleted at a time. Each batch locks the browsing database, which Hub writes to meanwhile.
const RECORDS_PER_BATCH: i64 = 100;

/// How long the browsing database is left alone after each batch. Somebody who waits for the lock tries again at least
/// every 100 ms, so they get it in between.
const PAUSE_BETWEEN_BATCHES: Duration = Duration::from_millis(120);

/// Whether a newer version of Ladybird changed how the browsing database has the databases.
pub fn is_of_newer_version(browsing_database: &Database) -> Result<bool, Error> {
    let known = [Migration { version: 1, sql: "" }];
    let outcome = browsing_database.migrate("IndexedDB", &known, MigrationMode::CheckOnly)?;
    Ok(outcome == MigrationOutcome::DatabaseTooNew)
}

/// The storage keys with databases in the browsing database.
pub fn storage_keys(browsing_database: &Database) -> Result<Vec<String>, Error> {
    let mut storage_keys = Vec::new();
    if browsing_database.table_exists("IndexedDBDatabases")? {
        browsing_database
            .prepare_statement("SELECT DISTINCT storage_key FROM IndexedDBDatabases;")?
            .execute(&[], |row| storage_keys.push(row.text(0)))?;
    }
    Ok(storage_keys)
}

/// Whether there are records left of databases that were moved.
pub fn has_leftover_records(browsing_database: &Database) -> Result<bool, Error> {
    let mut has_any = false;
    if browsing_database.table_exists("IndexedDBRecords")? {
        browsing_database
            .prepare_statement("SELECT 1 FROM IndexedDBRecords LIMIT 1;")?
            .execute(&[], |_| has_any = true)?;
    }
    Ok(has_any)
}

/// Adds the databases of the storage key to those in the directory, which are kept if they have the same name, and
/// returns once that is on the disk. If it fails, or the process ends before it is done, it changed nothing.
// NB: There are databases in the directory already if Ladybird ended before the rows were gone from the browsing
//     database, or if an older version of it ran since. Either way, what is in the directory is what the site went on
//     using, and it may have much more in it.
fn copy(browsing_database: &Database, storage_key: &str, directory: &Path) -> Result<(), Error> {
    let migrations = [Migration {
        version: 1,
        sql: schema::VERSION_1,
    }];
    let target = Database::create(directory, schema::FILE_NAME)?;
    if target.migrate(schema::STORE_NAME, &migrations, MigrationMode::Apply)? != MigrationOutcome::Success {
        return Err(Error::Message("A newer version of Ladybird wrote the databases"));
    }
    drop(target);
    let path = directory.join(format!("{}.db", schema::FILE_NAME));

    browsing_database
        .prepare_statement("ATTACH DATABASE ? AS target;")?
        .execute(&[Value::Blob(&path_bytes(&path))], |_| {})?;
    let copy_rows = || {
        // NB: This leaves the browsing database unlocked, as it is only read from.
        browsing_database.execute_raw("PRAGMA target.synchronous=FULL; BEGIN;")?;
        for sql in [
            "INSERT INTO target.Records (database_name, store, key, value, index_keys) \
             SELECT database_name, store, key, value, index_keys FROM main.IndexedDBRecords \
             WHERE storage_key = ? AND database_name NOT IN (SELECT name FROM target.Databases);",
            "INSERT OR IGNORE INTO target.Databases (name, metadata, last_write) \
             SELECT name, metadata, last_write FROM main.IndexedDBDatabases WHERE storage_key = ?;",
        ] {
            browsing_database
                .prepare_statement(sql)?
                .execute(&[Value::Text(storage_key)], |_| {})?;
        }
        browsing_database.execute_raw("COMMIT;")?;
        let mut last_write = 0;
        browsing_database
            .prepare_statement("SELECT MAX(last_write) FROM target.Databases;")?
            .execute(&[], |row| last_write = row.integer(0))?;
        Ok(last_write)
    };
    let result: Result<i64, Error> = copy_rows();
    if result.is_err() {
        // NB: SQLite may have rolled back on its own, and says so with an error.
        let _ = browsing_database.execute_raw("ROLLBACK;");
    }
    browsing_database.execute_raw("DETACH DATABASE target;")?;
    let last_write = result?;

    // NB: Clearing a time range goes by when the file changed. What is still in a write-ahead log, which stays if there
    //     is no space for it in the file, counts as new.
    let file = std::fs::File::options().write(true).open(&path)?;
    file.set_modified(UNIX_EPOCH + Duration::from_millis(u64::try_from(last_write).unwrap_or(0)))?;
    // NB: The rows go next, so the names of the file and of the directories have to be on the disk as well.
    //     Those are of the storage key, of its site, of all the storage, and of the profile.
    for directory in directory.ancestors().take(4) {
        sync_directory(directory)?;
    }
    Ok(())
}

/// Moves the databases of the storage key to the directory. If it fails, the browsing database still has them all.
fn move_storage_key(browsing_database: &Database, storage_key: &str, directory: &Path) -> Result<(), Error> {
    copy(browsing_database, storage_key, directory)?;
    browsing_database
        .prepare_statement("DELETE FROM IndexedDBDatabases WHERE storage_key = ?;")?
        .execute(&[Value::Text(storage_key)], |_| {})
}

/// Deletes the databases of a storage key that could not be moved, if any of them changed at or after the time, in
/// milliseconds since the epoch. Returns whether there are none left.
pub fn delete_written_since(browsing_database_directory: &Path, storage_key: &str, since: i64) -> Result<bool, Error> {
    let browsing_database = Database::create(browsing_database_directory, "Ladybird")?;
    browsing_database.durable_transaction(|| {
        let mut last_write = None;
        browsing_database
            .prepare_statement("SELECT COUNT(*), MAX(last_write) FROM IndexedDBDatabases WHERE storage_key = ?;")?
            .execute(&[Value::Text(storage_key)], |row| {
                last_write = (row.integer(0) > 0).then(|| row.integer(1));
            })?;
        if last_write.is_some_and(|last_write| last_write < since) {
            return Ok(false);
        }
        for table in ["IndexedDBDatabases", "IndexedDBRecords"] {
            browsing_database
                .prepare_statement(&format!("DELETE FROM {table} WHERE storage_key = ?;"))?
                .execute(&[Value::Text(storage_key)], |_| {})?;
        }
        Ok(true)
    })
}

/// Deletes the records whose database was moved.
fn delete_leftover_records(browsing_database: &Database) -> Result<(), Error> {
    let delete_batch = browsing_database.prepare_statement(
        "DELETE FROM IndexedDBRecords WHERE rowid IN (\
             SELECT rowid FROM IndexedDBRecords \
             WHERE storage_key NOT IN (SELECT storage_key FROM IndexedDBDatabases) LIMIT ?\
         ) RETURNING rowid;",
    )?;
    loop {
        let mut deleted = 0;
        delete_batch.execute(&[Value::Integer(RECORDS_PER_BATCH)], |_| deleted += 1)?;
        if deleted < RECORDS_PER_BATCH {
            return Ok(());
        }
        std::thread::sleep(PAUSE_BETWEEN_BATCHES);
    }
}

/// Deletes what is left of the databases that were moved. That takes long if there is much of it, so nothing should
/// wait for this.
pub fn delete_leftovers(browsing_database_directory: &Path) {
    let result = Database::create(browsing_database_directory, "Ladybird")
        .and_then(|browsing_database| delete_leftover_records(&browsing_database));
    if let Err(error) = result {
        ak::warnln!("Unable to delete the records of IndexedDB databases that were moved: {error}");
    }
}

/// Opens the browsing database for a thread that can wait its turn, and whose changes are on the disk once they are
/// made.
fn open_to_move_from(directory: &Path) -> Result<Database, Error> {
    let browsing_database = Database::create(directory, "Ladybird")?;
    browsing_database.execute_raw("PRAGMA busy_timeout=10000; PRAGMA synchronous=FULL; PRAGMA fullfsync=ON;")?;
    Ok(browsing_database)
}

/// Moves the databases of each storage key to its directory, and returns the storage keys whose databases could not be
/// moved. Those are tried again the next time Ladybird starts.
pub fn move_all(browsing_database_directory: &Path, storage_keys: Vec<(String, PathBuf)>) -> Vec<String> {
    let browsing_database = match open_to_move_from(browsing_database_directory) {
        Ok(database) => database,
        Err(error) => {
            ak::warnln!("Unable to open the browsing database to move IndexedDB databases: {error}");
            return storage_keys.into_iter().map(|(storage_key, _)| storage_key).collect();
        }
    };
    let mut failed = Vec::new();
    for (storage_key, directory) in storage_keys {
        if let Err(error) = move_storage_key(&browsing_database, &storage_key, &directory) {
            ak::warnln!("Unable to move IndexedDB databases: {error}");
            failed.push(storage_key);
        }
    }
    failed
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web_extensions::resource_path::tests::TemporaryDirectory;

    const A: &str = "https://a.example.com";
    const B: &str = "https://example.org";

    fn count(database: &Database, table: &str) -> i64 {
        let mut count = 0;
        database
            .prepare_statement(&format!("SELECT COUNT(*) FROM {table};"))
            .unwrap()
            .execute(&[], |row| count = row.integer(0))
            .unwrap();
        count
    }

    fn browsing_database(directory: &Path) -> Database {
        let database = Database::create(directory, "Ladybird").unwrap();
        database
            .execute_raw(
                "CREATE TABLE IndexedDBDatabases (storage_key TEXT, name BLOB, metadata BLOB, last_write INTEGER, \
                     PRIMARY KEY(storage_key, name));
                 CREATE TABLE IndexedDBRecords (storage_key TEXT, database_name BLOB, store INTEGER, key BLOB, \
                     value BLOB, index_keys BLOB, PRIMARY KEY(storage_key, database_name, store, key));",
            )
            .unwrap();
        for (storage_key, records) in [(A, 250), (B, 3)] {
            database
                .prepare_statement("INSERT INTO IndexedDBDatabases VALUES (?, x'6462', x'00', 1700000000000);")
                .unwrap()
                .execute(&[Value::Text(storage_key)], |_| {})
                .unwrap();
            for key in 0..records {
                database
                    .prepare_statement("INSERT INTO IndexedDBRecords VALUES (?, x'6462', 1, ?, x'01', x'02');")
                    .unwrap()
                    .execute(&[Value::Text(storage_key), Value::Blob(&[key as u8])], |_| {})
                    .unwrap();
            }
        }
        database
    }

    #[test]
    fn databases_move_to_the_directories_of_their_storage_keys() {
        let root = TemporaryDirectory::new("storage-move");
        let database = browsing_database(&root.path);
        let directories: Vec<_> = [A, B].map(|key| (key, root.path.join(&key[8..]))).into();
        for (_, directory) in &directories {
            std::fs::create_dir(directory).unwrap();
        }
        assert_eq!(storage_keys(&database).unwrap().len(), 2);

        let moves = directories.iter().map(|(key, path)| ((*key).to_owned(), path.clone()));
        assert!(move_all(&root.path, moves.collect()).is_empty());
        assert!(storage_keys(&database).unwrap().is_empty());
        assert!(has_leftover_records(&database).unwrap());
        delete_leftovers(&root.path);
        assert!(!has_leftover_records(&database).unwrap());

        for ((_, directory), records) in directories.iter().zip([250, 3]) {
            let modified = std::fs::metadata(directory.join("IndexedDB.db")).unwrap().modified();
            assert_eq!(modified.unwrap(), UNIX_EPOCH + Duration::from_millis(1_700_000_000_000));
            let moved = Database::create(directory, schema::FILE_NAME).unwrap();
            assert_eq!(count(&moved, "Databases"), 1);
            assert_eq!(count(&moved, "Records"), records);
        }
    }

    #[test]
    fn databases_that_cannot_be_moved_stay() {
        let root = TemporaryDirectory::new("storage-move-failure");
        let database = browsing_database(&root.path);
        let directory = root.path.join("b");
        std::fs::create_dir(&directory).unwrap();
        let moves = vec![(A.to_owned(), root.path.join("missing/a")), (B.to_owned(), directory)];
        std::fs::write(root.path.join("missing"), "not a directory").unwrap();

        assert_eq!(move_all(&root.path, moves), [A]);
        assert_eq!(storage_keys(&database).unwrap(), [A]);
        delete_leftovers(&root.path);
        assert_eq!(count(&database, "IndexedDBRecords"), 250);

        assert!(!delete_written_since(&root.path, A, i64::MAX).unwrap());
        assert_eq!(storage_keys(&database).unwrap(), [A]);
        assert!(delete_written_since(&root.path, A, 0).unwrap());
        assert!(storage_keys(&database).unwrap().is_empty());
        assert!(!has_leftover_records(&database).unwrap());
    }

    #[test]
    fn databases_that_are_in_the_directory_already_are_kept() {
        let root = TemporaryDirectory::new("storage-move-again");
        let database = browsing_database(&root.path);
        let directory = root.path.join("b");
        std::fs::create_dir(&directory).unwrap();
        let moves = || vec![(B.to_owned(), directory.clone())];
        assert!(move_all(&root.path, moves()).is_empty());

        // An older version of Ladybird made a small database of the same name, and another one.
        for name in ["x'6462'", "x'6e6577'"] {
            for sql in [
                format!("INSERT INTO IndexedDBDatabases VALUES ('{B}', {name}, x'00', 1700000000001);"),
                format!("INSERT OR REPLACE INTO IndexedDBRecords VALUES ('{B}', {name}, 1, x'00', x'ff', x'02');"),
            ] {
                database.execute_raw(&sql).unwrap();
            }
        }
        assert!(move_all(&root.path, moves()).is_empty());
        let moved = Database::create(&directory, schema::FILE_NAME).unwrap();
        assert_eq!(count(&moved, "Databases"), 2);
        assert_eq!(
            count(&moved, "Records WHERE database_name = x'6462' AND value = x'01'"),
            3
        );
        assert_eq!(count(&moved, "Records WHERE database_name = x'6e6577'"), 1);
    }

    #[test]
    fn a_move_that_runs_out_of_space_loses_nothing() {
        let root = TemporaryDirectory::new("storage-move-full");
        let database = browsing_database(&root.path);
        let directory = root.path.join("a");
        std::fs::create_dir(&directory).unwrap();
        let target = Database::create(&directory, schema::FILE_NAME).unwrap();
        target.execute_raw(schema::VERSION_1).unwrap();
        target
            .execute_raw(
                "CREATE TRIGGER full BEFORE INSERT ON Records WHEN (SELECT COUNT(*) FROM Records) = 100 \
                 BEGIN SELECT RAISE(ABORT, 'full'); END;
                 CREATE TABLE SchemaVersions (store TEXT PRIMARY KEY, version INTEGER NOT NULL);
                 INSERT INTO SchemaVersions VALUES ('IndexedDB', 1);",
            )
            .unwrap();

        assert_eq!(move_all(&root.path, vec![(A.to_owned(), directory)]), [A]);
        assert_eq!(count(&target, "Records"), 0);
        assert_eq!(count(&target, "Databases"), 0);
        assert_eq!(count(&database, "IndexedDBRecords"), 253);
        assert_eq!(storage_keys(&database).unwrap().len(), 2);
    }
}
