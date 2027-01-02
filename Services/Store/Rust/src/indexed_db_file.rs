/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The file that has the IndexedDB databases of one storage key. Its rows are bytes that only the backend reads.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use libdatabase_rust::{Database, Error, Migration, MigrationMode, MigrationOutcome, Statement, Value};
use libwebcommon_rust::indexed_db::backend::persistence::{
    DatabaseRowSink, Persistence, RecordRowSink, RowValue, Write,
};
use libwebcommon_rust::indexed_db::schema;

const MIGRATIONS: [Migration<'static>; 1] = [Migration {
    version: 1,
    sql: schema::VERSION_1,
}];

struct Statements {
    select_databases: Statement,
    select_records: Statement,
    select_value: Statement,
    select_last_write: Statement,
    put_database: Statement,
    put_record: Statement,
    delete_record: Statement,
    delete_store: Statement,
    delete_database: Statement,
    delete_database_records: Statement,
    set_last_write: Statement,
}

/// The file while it is open.
struct OpenFile {
    // NB: The statements hold the connection too.
    statements: Statements,
    database: Database,
    has_uncheckpointed_writes: Cell<bool>,
}

/// A database's name and metadata.
type DatabaseRow = (Vec<u8>, Vec<u8>);

struct RecordRow {
    database: Vec<u8>,
    store: u64,
    key: Vec<u8>,
    value: Option<Vec<u8>>,
    value_length: usize,
    index_keys: Vec<u8>,
}

// NB: SQLite's integers are signed; an id that the backend gives an object store stays far below 2^63.
fn store_id(store: u64) -> Value<'static> {
    Value::Integer(store.cast_signed())
}

fn milliseconds_since_epoch(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |duration| i64::try_from(duration.as_millis()).unwrap_or(i64::MAX))
}

impl OpenFile {
    fn open(directory: &Path) -> Result<Self, Error> {
        Self::with_database(Database::create(directory, schema::FILE_NAME)?)
    }

    fn with_database(database: Database) -> Result<Self, Error> {
        if database.migrate(schema::STORE_NAME, &MIGRATIONS, MigrationMode::Apply)? == MigrationOutcome::DatabaseTooNew
        {
            return Err(Error::Message("A newer version of Ladybird wrote the databases"));
        }
        let statements = Statements {
            select_databases: database.prepare_statement("SELECT name, metadata FROM Databases;")?,
            select_records: database.prepare_statement(
                "SELECT database_name, store, key, OCTET_LENGTH(value), \
                 CASE WHEN OCTET_LENGTH(value) <= ? THEN value END, index_keys FROM Records;",
            )?,
            select_value: database
                .prepare_statement("SELECT value FROM Records WHERE database_name = ? AND store = ? AND key = ?;")?,
            select_last_write: database.prepare_statement("SELECT COUNT(*), MAX(last_write) FROM Databases;")?,
            // Keep last_write when updating the metadata. A write after a clock rollback must not take the database
            // out of the range of a failed clear.
            put_database: database.prepare_statement(
                "INSERT INTO Databases (name, metadata) VALUES (?, ?) \
                 ON CONFLICT(name) DO UPDATE SET metadata = excluded.metadata;",
            )?,
            put_record: database.prepare_statement(
                "INSERT OR REPLACE INTO Records (database_name, store, key, value, index_keys) VALUES (?, ?, ?, ?, ?);",
            )?,
            delete_record: database
                .prepare_statement("DELETE FROM Records WHERE database_name = ? AND store = ? AND key = ?;")?,
            delete_store: database.prepare_statement("DELETE FROM Records WHERE database_name = ? AND store = ?;")?,
            delete_database: database.prepare_statement("DELETE FROM Databases WHERE name = ?;")?,
            delete_database_records: database.prepare_statement("DELETE FROM Records WHERE database_name = ?;")?,
            set_last_write: database
                .prepare_statement("UPDATE Databases SET last_write = MAX(last_write, ?) WHERE name = ?;")?,
        };
        Ok(Self {
            statements,
            database,
            has_uncheckpointed_writes: Cell::new(false),
        })
    }

    /// When any of the databases last changed, in milliseconds since the epoch, or none if there is no database.
    fn last_write(&self) -> Result<Option<i64>, Error> {
        let mut last_write = None;
        self.statements.select_last_write.execute(&[], |row| {
            last_write = (row.integer(0) > 0).then(|| row.integer(1));
        })?;
        Ok(last_write)
    }

    fn checkpoint(&self) {
        self.has_uncheckpointed_writes.set(false);
        if let Err(error) = self.database.checkpoint() {
            ak::warnln!("Unable to checkpoint IndexedDB databases: {error}");
        }
    }

    fn try_load(&self, largest_value: usize) -> Result<(Vec<DatabaseRow>, Vec<RecordRow>), Error> {
        let mut databases = Vec::new();
        self.statements
            .select_databases
            .execute(&[], |row| databases.push((row.blob(0), row.blob(1))))?;

        let mut records = Vec::new();
        let mut has_invalid_row = false;
        let largest_stored_value = i64::try_from(largest_value).unwrap_or(i64::MAX);
        self.statements
            .select_records
            .execute(&[Value::Integer(largest_stored_value)], |row| {
                let (Ok(store), Ok(value_length)) = (u64::try_from(row.integer(1)), usize::try_from(row.integer(3)))
                else {
                    has_invalid_row = true;
                    return;
                };
                records.push(RecordRow {
                    database: row.blob(0),
                    store,
                    key: row.blob(2),
                    value: (value_length <= largest_value).then(|| row.blob(4)),
                    value_length,
                    index_keys: row.blob(5),
                });
            })?;
        if has_invalid_row {
            return Err(Error::Message("A record has a negative object store id"));
        }
        Ok((databases, records))
    }

    fn write(&self, database: &[u8], writes: &[Write], durable: bool) -> Result<(), Error> {
        self.has_uncheckpointed_writes.set(true);
        let apply = || self.apply(database, writes);
        if durable {
            self.database.durable_transaction(apply)
        } else {
            self.database.transaction(apply)
        }
    }

    fn apply(&self, database: &[u8], writes: &[Write]) -> Result<(), Error> {
        let statements = &self.statements;
        let name = Value::Blob(database);
        for write in writes {
            match write {
                Write::Metadata(metadata) => {
                    statements
                        .put_database
                        .execute(&[name, Value::Blob(metadata)], |_| {})?;
                }
                Write::Record {
                    store,
                    key,
                    value,
                    index_keys,
                } => {
                    statements.put_record.execute(
                        &[
                            name,
                            store_id(*store),
                            Value::Blob(key),
                            Value::Blob(value),
                            Value::Blob(index_keys),
                        ],
                        |_| {},
                    )?;
                }
                Write::DeleteRecord { store, key } => {
                    statements
                        .delete_record
                        .execute(&[name, store_id(*store), Value::Blob(key)], |_| {})?;
                }
                Write::DeleteStore(store) => {
                    statements.delete_store.execute(&[name, store_id(*store)], |_| {})?;
                }
                Write::DeleteDatabase => {
                    statements.delete_database.execute(&[name], |_| {})?;
                    statements.delete_database_records.execute(&[name], |_| {})?;
                }
            }
        }
        statements.set_last_write.execute(
            &[Value::Integer(milliseconds_since_epoch(SystemTime::now())), name],
            |_| {},
        )
    }
}

enum State {
    /// There are no databases, and no file.
    Missing,
    Open(Box<OpenFile>),
    /// There is a file, but it could not be opened or removed. Everything but removing it fails, as databases that only
    /// looked empty would have pages start over.
    Unusable,
}

/// The file with the databases of a storage key, which exists only while there are any.
// NB: The process can be killed at any time, as it is on Linux once Hub exits, so nothing is left to do for when it
//     ends. Hub forgets a storage key without a file, and nothing of a database that was deleted stays behind.
pub struct IndexedDbFile {
    directory: PathBuf,
    state: State,
}

impl IndexedDbFile {
    pub fn open(directory: PathBuf) -> Self {
        let mut this = Self {
            directory,
            state: State::Missing,
        };
        this.reopen();
        this
    }

    fn reopen(&mut self) {
        if let Err(error) = self.try_open() {
            ak::warnln!("Unable to open IndexedDB databases: {error}");
            self.state = State::Unusable;
        }
    }

    fn try_open(&mut self) -> Result<(), Error> {
        self.state = State::Missing;
        if self.directory.join(format!("{}.db", schema::FILE_NAME)).try_exists()? {
            self.state = State::Open(Box::new(OpenFile::open(&self.directory)?));
            self.remove_if_empty()?;
        } else {
            // NB: The write-ahead log is still there if removing the databases stopped halfway.
            schema::remove_file_in(&self.directory)?;
        }
        Ok(())
    }

    fn open_file(&self) -> Option<&OpenFile> {
        match &self.state {
            State::Open(file) => Some(file),
            State::Missing | State::Unusable => None,
        }
    }

    /// When any of the databases last changed, in milliseconds since the epoch, or none if there is no database.
    pub fn last_write(&self) -> Result<Option<i64>, Error> {
        match &self.state {
            State::Missing => Ok(None),
            State::Open(file) => file.last_write(),
            State::Unusable => {
                let kept = schema::kept_in(&self.directory)?;
                Ok(kept.map(|kept| milliseconds_since_epoch(kept.last_change)))
            }
        }
    }

    pub fn has_uncheckpointed_writes(&self) -> bool {
        self.open_file()
            .is_some_and(|file| file.has_uncheckpointed_writes.get())
    }

    /// Moves the changes from the write-ahead log into the file. Hub goes by when the file changed to tell what was
    /// written in a time range, so this is not left for when the file is closed, which can be long after the write.
    pub fn checkpoint(&self) {
        if let Some(file) = self.open_file() {
            file.checkpoint();
        }
    }

    fn remove(&mut self) -> bool {
        // NB: Windows removes no file that is open.
        self.state = State::Missing;
        if let Err(error) = schema::remove_file_in(&self.directory) {
            ak::warnln!("Unable to remove IndexedDB databases: {error}");
            self.state = State::Unusable;
            return false;
        }
        true
    }

    fn remove_if_empty(&mut self) -> Result<(), Error> {
        if self.last_write()?.is_none() {
            self.remove();
        }
        Ok(())
    }

    fn try_write(&mut self, database: &[u8], writes: &[Write], durable: bool) -> Result<(), Error> {
        // NB: The file may be unusable because it was left without databases and then could not be removed. Nothing is
        //     written to one with databases, as the backend does not know of those.
        if matches!(self.state, State::Unusable) {
            self.reopen();
            if matches!(self.state, State::Open(_)) {
                self.state = State::Unusable;
            }
        }
        if matches!(self.state, State::Missing) {
            self.state = State::Open(Box::new(OpenFile::open(&self.directory)?));
        }
        let file = self.open_file().ok_or(Error::Message("The file can't be used"))?;
        file.write(database, writes, durable)?;
        if writes.iter().any(|write| matches!(write, Write::DeleteDatabase)) {
            self.remove_if_empty()?;
        }
        Ok(())
    }
}

// NB: The file has one storage key's databases, so the storage keys that the backend names are all the same one.
impl Persistence for IndexedDbFile {
    fn load(
        &mut self,
        _: &str,
        largest_value: usize,
        on_database: &mut DatabaseRowSink<'_>,
        on_record: &mut RecordRowSink<'_>,
    ) -> bool {
        // NB: What kept the file from being opened may have passed.
        if matches!(self.state, State::Unusable) {
            self.reopen();
        }
        let file = match &self.state {
            State::Missing => return true,
            State::Open(file) => file,
            State::Unusable => return false,
        };
        // NB: Nothing is handed over unless every row could be read: A database without some of its records would have
        //     its next write replace rows that this didn't read.
        let (databases, records) = match file.try_load(largest_value) {
            Ok(rows) => rows,
            Err(error) => {
                ak::warnln!("Unable to load IndexedDB databases: {error}");
                return false;
            }
        };
        for (name, metadata) in &databases {
            on_database(name, metadata);
        }
        for record in &records {
            let value = record
                .value
                .as_deref()
                .map_or(RowValue::Length(record.value_length), RowValue::Bytes);
            on_record(&record.database, record.store, &record.key, value, &record.index_keys);
        }
        true
    }

    fn read_value(&mut self, _: &str, database: &[u8], store: u64, key: &[u8]) -> Option<Vec<u8>> {
        let mut value = None;
        self.open_file()?
            .statements
            .select_value
            .execute(&[Value::Blob(database), store_id(store), Value::Blob(key)], |row| {
                value = Some(row.blob(0));
            })
            .inspect_err(|error| ak::warnln!("Unable to read an IndexedDB value: {error}"))
            .ok()?;
        value
    }

    fn delete_storage_key(&mut self, _: &str) -> bool {
        self.remove()
    }

    fn write(&mut self, _: &str, database: &[u8], writes: Vec<Write>, durable: bool) -> bool {
        self.try_write(database, &writes, durable)
            .inspect_err(|error| ak::warnln!("Unable to persist an IndexedDB change: {error}"))
            .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, PartialEq, Eq)]
    enum LoadedValue {
        Bytes(Vec<u8>),
        Length(usize),
    }

    type LoadedRecord = (Vec<u8>, u64, Vec<u8>, LoadedValue, Vec<u8>);

    fn load(file: &mut IndexedDbFile, largest_value: usize) -> (Vec<(Vec<u8>, Vec<u8>)>, Vec<LoadedRecord>) {
        let mut databases = Vec::new();
        let mut records = Vec::new();
        assert!(file.load(
            "",
            largest_value,
            &mut |name, metadata| databases.push((name.to_vec(), metadata.to_vec())),
            &mut |database, store, key, value, index_keys| {
                let value = match value {
                    RowValue::Bytes(bytes) => LoadedValue::Bytes(bytes.to_vec()),
                    RowValue::Length(length) => LoadedValue::Length(length),
                };
                records.push((database.to_vec(), store, key.to_vec(), value, index_keys.to_vec()));
            },
        ));
        databases.sort();
        records.sort_by(|a, b| (&a.0, a.1, &a.2).cmp(&(&b.0, b.1, &b.2)));
        (databases, records)
    }

    fn record(store: u64, key: &str, value: &str) -> Write {
        Write::Record {
            store,
            key: key.into(),
            value: value.as_bytes().to_vec().into(),
            index_keys: b"index keys".to_vec(),
        }
    }

    fn file_with_databases(names: &[&str]) -> IndexedDbFile {
        let mut file = IndexedDbFile {
            directory: PathBuf::from("/nonexistent"),
            state: State::Open(Box::new(
                OpenFile::with_database(Database::create_memory_backed().unwrap()).unwrap(),
            )),
        };
        for name in names {
            let writes = vec![
                Write::Metadata(b"shape".to_vec()),
                record(1, "a", "first"),
                record(1, "b", "second"),
                record(2, "a", "other store"),
            ];
            assert!(file.write("", name.as_bytes(), writes, false));
        }
        file
    }

    #[test]
    fn writes_replace_and_delete_rows() {
        let mut file = file_with_databases(&["db"]);
        let writes = vec![
            record(1, "a", "replaced"),
            Write::DeleteRecord {
                store: 1,
                key: b"b".to_vec(),
            },
        ];
        assert!(file.write("", b"db", writes, true));

        let (databases, records) = load(&mut file, 1024);
        assert_eq!(databases, [(b"db".to_vec(), b"shape".to_vec())]);
        let values: Vec<_> = records.iter().map(|record| (record.1, &record.3)).collect();
        assert_eq!(
            values,
            [
                (1, &LoadedValue::Bytes(b"replaced".to_vec())),
                (2, &LoadedValue::Bytes(b"other store".to_vec()))
            ]
        );
        assert_eq!(records[0].4, b"index keys");
    }

    #[test]
    fn large_values_are_left_out_of_a_load_and_read_one_by_one() {
        let mut file = file_with_databases(&["db"]);
        let (_, records) = load(&mut file, "first".len());
        let values: Vec<_> = records.into_iter().map(|record| record.3).collect();
        assert_eq!(
            values,
            [
                LoadedValue::Bytes(b"first".to_vec()),
                LoadedValue::Length("second".len()),
                LoadedValue::Length("other store".len())
            ]
        );
        assert_eq!(file.read_value("", b"db", 2, b"a"), Some(b"other store".to_vec()));
        assert_eq!(file.read_value("", b"db", 2, b"b"), None);
    }

    #[test]
    fn deleting_an_object_store_or_a_database_drops_its_rows() {
        let mut file = file_with_databases(&["db", "kept"]);
        assert!(file.write("", b"db", vec![Write::DeleteStore(1)], false));
        let (_, records) = load(&mut file, 1024);
        assert_eq!(records.len(), 4);
        assert!(records.iter().all(|record| record.0 == b"kept" || record.1 == 2));

        assert!(file.write("", b"db", vec![Write::DeleteDatabase], false));
        let (databases, records) = load(&mut file, 1024);
        assert_eq!(databases, [(b"kept".to_vec(), b"shape".to_vec())]);
        assert_eq!(records.len(), 3);

        assert!(file.delete_storage_key(""));
        assert_eq!(load(&mut file, 1024), (Vec::new(), Vec::new()));
        assert_eq!(file.last_write().unwrap(), None);
    }

    #[test]
    fn a_clock_that_goes_back_does_not_take_a_write_out_of_a_range() {
        let mut file = file_with_databases(&["db"]);
        let later = milliseconds_since_epoch(SystemTime::now()) + 60_000;
        file.open_file()
            .unwrap()
            .database
            .execute_raw(&format!("UPDATE Databases SET last_write = {later};"))
            .unwrap();
        assert!(file.write("", b"db", vec![Write::Metadata(b"changed".to_vec())], false));
        assert_eq!(file.last_write().unwrap(), Some(later));
    }

    #[test]
    fn a_file_of_a_newer_version_is_refused() {
        let database = Database::create_memory_backed().unwrap();
        database
            .execute_raw("CREATE TABLE SchemaVersions (store TEXT PRIMARY KEY, version INTEGER NOT NULL);")
            .unwrap();
        database
            .execute_raw(&format!(
                "INSERT INTO SchemaVersions (store, version) VALUES ('{}', 99);",
                schema::STORE_NAME
            ))
            .unwrap();
        assert!(OpenFile::with_database(database).is_err());
    }
}
