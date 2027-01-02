/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Which directory has what each storage key keeps.
//!
//! A site has a directory, which its store process can reach, and a storage key has one within that of its site.
//! Their names say nothing about the site, and only the index, which Hub alone reads, tells which is whose.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use libdatabase_rust::{Database, Error, Migration, MigrationMode, MigrationOutcome, Value};
use libwebcommon_rust::indexed_db::schema::{self, Kept};

const MIGRATIONS: [Migration<'static>; 1] = [Migration {
    version: 1,
    sql: "
        CREATE TABLE StorageKeys (
            storage_key TEXT PRIMARY KEY NOT NULL,
            site TEXT NOT NULL,
            site_directory TEXT NOT NULL,
            directory TEXT NOT NULL
        );
    ",
}];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub site: Rc<str>,
    /// Empty if nothing is kept on disk, as is the other one.
    pub site_directory: String,
    pub directory: String,
}

struct Disk {
    root: PathBuf,
    database: Database,
}

/// The storage keys that have something, or may come to have it.
#[derive(Default)]
pub struct Index {
    entries: HashMap<String, Entry>,
    /// None for a session that keeps everything in memory.
    disk: Option<Disk>,
    /// Those with something in them that belongs to another site, but could not be moved out.
    site_directories_of_several_sites: HashSet<String>,
}

fn random_directory_name() -> String {
    let mut bytes = [0; 16];
    ak::fill_with_random(&mut bytes);
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn create_private_directory(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)
}

/// The site whose store process has what the storage key, a serialized origin, keeps.
fn site_of(storage_key: &str) -> Rc<str> {
    liburl_rust::basic_parse(storage_key, liburl_rust::BasicParseOptions::new())
        .and_then(|url| url.origin().serialize_site_for_partitioning())
        .map_or_else(|| storage_key.into(), Into::into)
}

impl Index {
    /// Opens the index of the directory. Returns nothing if a newer version of Ladybird wrote it.
    pub fn open(root: &Path) -> Result<Option<Self>, Error> {
        create_private_directory(root)?;
        let database = Database::create(root, "Index")?;
        if database.migrate("StorageKeys", &MIGRATIONS, MigrationMode::Apply)? == MigrationOutcome::DatabaseTooNew {
            return Ok(None);
        }

        let mut entries = HashMap::new();
        database
            .prepare_statement("SELECT storage_key, site, site_directory, directory FROM StorageKeys;")?
            .execute(&[], |row| {
                entries.insert(
                    row.text(0),
                    Entry {
                        site: row.text(1).into(),
                        site_directory: row.text(2),
                        directory: row.text(3),
                    },
                );
            })?;
        let mut index = Self {
            entries,
            disk: Some(Disk {
                root: root.to_owned(),
                database,
            }),
            site_directories_of_several_sites: HashSet::new(),
        };
        index.find_moved_directories()?;
        index.update_sites()?;
        Ok(Some(index))
    }

    /// Takes each storage key to the site that it belongs to now. That changes with the list of public suffixes, and
    /// storage keys that are no longer of the same site must not share a store process.
    fn update_sites(&mut self) -> Result<(), Error> {
        let moved: Vec<(String, Rc<str>)> = self
            .entries
            .keys()
            .map(|storage_key| (storage_key.clone(), site_of(storage_key)))
            .filter(|(storage_key, site)| self.entries[storage_key].site != *site)
            .collect();
        for (storage_key, site) in moved {
            let site_directory = self.directory_name_for(&site);
            let entry = &self.entries[&storage_key];
            let old_site_directory = self.site_directory_of(entry).expect("the index is on disk");
            let new_site_directory = old_site_directory.with_file_name(&site_directory);
            let result = create_private_directory(&new_site_directory).and_then(|()| {
                match std::fs::rename(
                    old_site_directory.join(&entry.directory),
                    new_site_directory.join(&entry.directory),
                ) {
                    Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                    _ => Ok(()),
                }
            });
            if let Err(error) = result {
                // NB: It stays where it was until the next start, and no store process gets the directory until then.
                ak::warnln!("Unable to move what a storage key keeps to the directory of its site: {error}");
                self.site_directories_of_several_sites
                    .insert(entry.site_directory.clone());
                continue;
            }
            self.set_site(&storage_key, site, site_directory)?;
            // NB: This fails for as long as there are directories of other storage keys in it.
            let _ = std::fs::remove_dir(old_site_directory);
        }
        Ok(())
    }

    fn set_site(&mut self, storage_key: &str, site: Rc<str>, site_directory: String) -> Result<(), Error> {
        let disk = self.disk.as_ref().expect("the index is on disk");
        disk.database.durable_transaction(|| {
            disk.database
                .prepare_statement("UPDATE StorageKeys SET site = ?, site_directory = ? WHERE storage_key = ?;")?
                .execute(
                    &[
                        Value::Text(&site),
                        Value::Text(&site_directory),
                        Value::Text(storage_key),
                    ],
                    |_| {},
                )
        })?;
        let entry = self.entries.get_mut(storage_key).expect("the entry is there");
        entry.site = site;
        entry.site_directory = site_directory;
        Ok(())
    }

    /// Finds the directories that were moved by a run that ended before it could write down where to.
    fn find_moved_directories(&mut self) -> Result<(), Error> {
        let missing: Vec<(String, String)> = self
            .entries
            .iter()
            .filter(|(_, entry)| self.directory_of(entry).is_some_and(|directory| !directory.exists()))
            .map(|(storage_key, entry)| (storage_key.clone(), entry.directory.clone()))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let root = self.disk.as_ref().expect("the index is on disk").root.clone();
        for child in std::fs::read_dir(root)?.flatten() {
            for (storage_key, directory) in &missing {
                if child.path().join(directory).is_dir()
                    && let Ok(site_directory) = child.file_name().into_string()
                {
                    // NB: If another site has the directory by now, update_sites() takes the storage key out of it. If
                    //     none has, that takes it to the directory that its site may have.
                    let site = self
                        .entries
                        .values()
                        .find(|entry| entry.site_directory == site_directory)
                        .map_or_else(|| "".into(), |entry| Rc::clone(&entry.site));
                    self.set_site(storage_key, site, site_directory)?;
                }
            }
        }
        Ok(())
    }

    /// The name of the directory of the site, which is a new one if nothing of the site has one.
    fn directory_name_for(&self, site: &str) -> String {
        self.entries
            .values()
            .find(|entry| &*entry.site == site)
            .map_or_else(random_directory_name, |entry| entry.site_directory.clone())
    }

    pub fn storage_keys(&self) -> impl Iterator<Item = &str> {
        self.entries.keys().map(String::as_str)
    }

    pub fn storage_key_count_of(&self, site: &str) -> usize {
        self.entries.values().filter(|entry| &*entry.site == site).count()
    }

    pub fn get(&self, storage_key: &str) -> Option<&Entry> {
        self.entries.get(storage_key)
    }

    /// The entry of the storage key, which is made, along with its directory, if there is none.
    pub fn ensure(&mut self, storage_key: &str) -> Result<Entry, Error> {
        let entry = match self.entries.get(storage_key) {
            Some(entry) => entry.clone(),
            None => self.add(storage_key)?,
        };
        if let Some(path) = self.directory_of(&entry) {
            create_private_directory(&path)?;
        }
        Ok(entry)
    }

    fn add(&mut self, storage_key: &str) -> Result<Entry, Error> {
        let site = site_of(storage_key);
        let entry = match &self.disk {
            None => Entry {
                site,
                site_directory: String::new(),
                directory: String::new(),
            },
            Some(disk) => {
                let entry = Entry {
                    site_directory: self.directory_name_for(&site),
                    site,
                    directory: random_directory_name(),
                };
                // NB: Without the row, nothing would find what is in the directory. So the row is on the disk before
                //     anything is, even if the power fails.
                disk.database.durable_transaction(|| {
                    disk.database
                        .prepare_statement(
                            "INSERT INTO StorageKeys (storage_key, site, site_directory, directory) \
                             VALUES (?, ?, ?, ?);",
                        )?
                        .execute(
                            &[
                                Value::Text(storage_key),
                                Value::Text(&entry.site),
                                Value::Text(&entry.site_directory),
                                Value::Text(&entry.directory),
                            ],
                            |_| {},
                        )
                })?;
                entry
            }
        };
        self.entries.insert(storage_key.to_owned(), entry.clone());
        Ok(entry)
    }

    /// Whether a store process that gets the directory of the entry's site would get at another site's data.
    pub fn is_with_other_sites(&self, entry: &Entry) -> bool {
        self.site_directories_of_several_sites.contains(&entry.site_directory)
    }

    pub fn site_directory_of(&self, entry: &Entry) -> Option<PathBuf> {
        Some(self.disk.as_ref()?.root.join(&entry.site_directory))
    }

    pub fn directory_of(&self, entry: &Entry) -> Option<PathBuf> {
        Some(self.site_directory_of(entry)?.join(&entry.directory))
    }

    /// What the databases of IndexedDB of the storage key take on disk, or nothing.
    pub fn indexed_db_kept_on_disk(&self, storage_key: &str) -> std::io::Result<Option<Kept>> {
        self.get(storage_key)
            .and_then(|entry| self.directory_of(entry))
            .map_or(Ok(None), |directory| schema::kept_in(&directory))
    }

    /// Deletes the databases of IndexedDB of the storage key, which no store process may have open.
    pub fn remove_indexed_db(&self, storage_key: &str) -> std::io::Result<()> {
        self.get(storage_key)
            .and_then(|entry| self.directory_of(entry))
            .map_or(Ok(()), |directory| schema::remove_file_in(&directory))
    }

    /// Forgets the storage keys of the site, or of every site, that have nothing on disk any more.
    // NB: Only empty directories are ever removed. So nothing that some later kind of storage keeps in one can be lost
    //     here, and a store process that somebody took over can leave nothing that is trouble for Hub to delete.
    pub fn remove_empty(&mut self, site: Option<&str>) {
        let Some(disk) = &self.disk else {
            return;
        };
        let empty: Vec<String> = self
            .entries
            .iter()
            .filter(|(_, entry)| site.is_none_or(|site| &*entry.site == site))
            .filter(|(_, entry)| {
                let directory = disk.root.join(&entry.site_directory).join(&entry.directory);
                match std::fs::remove_dir(directory) {
                    Ok(()) => true,
                    Err(error) => error.kind() == std::io::ErrorKind::NotFound,
                }
            })
            .map(|(storage_key, _)| storage_key.clone())
            .collect();
        for storage_key in empty {
            let deleted = disk
                .database
                .prepare_statement("DELETE FROM StorageKeys WHERE storage_key = ?;")
                .and_then(|statement| statement.execute(&[Value::Text(&storage_key)], |_| {}));
            if let Err(error) = deleted {
                ak::warnln!("Unable to forget a storage key that has nothing on disk: {error}");
                continue;
            }
            if let Some(entry) = self.entries.remove(&storage_key) {
                // NB: This fails for as long as there are directories of other storage keys in it.
                let _ = std::fs::remove_dir(disk.root.join(&entry.site_directory));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::web_extensions::resource_path::tests::TemporaryDirectory;

    fn write_file(index: &Index, entry: &Entry) {
        let path = index.directory_of(entry).unwrap().join("IndexedDB.db");
        std::fs::write(path, "databases").unwrap();
    }

    #[test]
    fn origins_of_a_site_share_its_directory() {
        // NB: The unit tests have no list of public suffixes, without which a site has one host.
        let root = TemporaryDirectory::new("storage-index-sites");
        let mut index = Index::open(&root.path).unwrap().unwrap();
        let a = index.ensure("https://example.com").unwrap();
        let b = index.ensure("https://example.com:8443").unwrap();
        let other = index.ensure("https://example.org").unwrap();
        assert_eq!(a.site, b.site);
        assert_eq!(a.site_directory, b.site_directory);
        assert_ne!(a.directory, b.directory);
        assert_ne!(a.site_directory, other.site_directory);
        assert_eq!(index.ensure("https://example.com").unwrap(), a);

        drop(index);
        let index = Index::open(&root.path).unwrap().unwrap();
        assert_eq!(index.get("https://example.com"), Some(&a));
        assert_eq!(index.storage_keys().count(), 3);
    }

    #[test]
    fn what_is_empty_is_forgotten() {
        let root = TemporaryDirectory::new("storage-index-removal");
        let mut index = Index::open(&root.path).unwrap().unwrap();
        let kept = index.ensure("https://a.example.com").unwrap();
        let empty = index.ensure("https://b.example.com").unwrap();
        let other_kind = index.ensure("https://example.org").unwrap();
        write_file(&index, &kept);
        std::fs::write(index.directory_of(&other_kind).unwrap().join("Other"), "data").unwrap();
        assert_eq!(
            index
                .indexed_db_kept_on_disk("https://a.example.com")
                .unwrap()
                .unwrap()
                .size,
            9
        );

        index.remove_empty(None);
        assert!(!index.site_directory_of(&empty).unwrap().exists());
        assert!(index.get("https://b.example.com").is_none());
        assert!(index.get("https://a.example.com").is_some());
        assert!(index.get("https://example.org").is_some());

        index.remove_indexed_db("https://a.example.com").unwrap();
        index.remove_empty(None);
        assert!(!index.site_directory_of(&kept).unwrap().exists());
        assert_eq!(index.storage_keys().collect::<Vec<_>>(), ["https://example.org"]);
    }

    #[test]
    fn storage_keys_follow_their_site() {
        let root = TemporaryDirectory::new("storage-index-site-change");
        let mut index = Index::open(&root.path).unwrap().unwrap();
        let before = index.ensure("https://a.example.com").unwrap();
        write_file(&index, &before);
        let disk = index.disk.as_ref().unwrap();
        disk.database
            .execute_raw("UPDATE StorageKeys SET site = 'https://example.com';")
            .unwrap();

        drop(index);
        let index = Index::open(&root.path).unwrap().unwrap();
        let after = index.get("https://a.example.com").unwrap().clone();
        assert_eq!(after.site, before.site);
        assert_ne!(after.site_directory, before.site_directory);
        assert!(
            index
                .indexed_db_kept_on_disk("https://a.example.com")
                .unwrap()
                .is_some()
        );
        assert!(!index.site_directory_of(&before).unwrap().exists());

        // As if the run that moved the directory had ended before it updated the index.
        let moved = root.path.join("moved");
        std::fs::rename(index.site_directory_of(&after).unwrap(), &moved).unwrap();
        drop(index);
        let index = Index::open(&root.path).unwrap().unwrap();
        let after = index.get("https://a.example.com").unwrap().clone();
        assert_eq!(after.site, before.site);
        assert!(!moved.exists());
        assert!(
            index
                .indexed_db_kept_on_disk("https://a.example.com")
                .unwrap()
                .is_some()
        );

        // As above, but the directory that it was moved to is that of another site.
        let mut index = index;
        let other = index.ensure("https://example.org").unwrap();
        std::fs::rename(
            index.directory_of(&after).unwrap(),
            index.site_directory_of(&other).unwrap().join(&after.directory),
        )
        .unwrap();
        drop(index);
        let index = Index::open(&root.path).unwrap().unwrap();
        let after = index.get("https://a.example.com").unwrap();
        assert_eq!(after.site, before.site);
        assert_ne!(after.site_directory, other.site_directory);
        assert!(
            index
                .indexed_db_kept_on_disk("https://a.example.com")
                .unwrap()
                .is_some()
        );

        // As above, but there is something in the way of moving it out again.
        let after = after.clone();
        std::fs::rename(
            index.directory_of(&after).unwrap(),
            index.site_directory_of(&other).unwrap().join(&after.directory),
        )
        .unwrap();
        let disk = index.disk.as_ref().unwrap();
        disk.database
            .execute_raw(
                "UPDATE StorageKeys SET site_directory = 'in the way' WHERE storage_key = 'https://a.example.com';
                 INSERT INTO StorageKeys VALUES ('https://a.example.com:8443', 'https://a.example.com', 'in the way', 'x');",
            )
            .unwrap();
        std::fs::write(root.path.join("in the way"), "").unwrap();
        drop(index);
        let index = Index::open(&root.path).unwrap().unwrap();
        assert!(index.is_with_other_sites(index.get("https://a.example.com").unwrap()));
        assert!(index.is_with_other_sites(index.get("https://example.org").unwrap()));
    }
}
