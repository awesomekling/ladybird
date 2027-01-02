/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What Hub knows of the store processes of a browsing session: which process has the data of which site, and where
//! that data is. Hub connects agents to the process of their site, and never reads what the pages keep there.

mod ffi;
mod index;
mod legacy_indexed_db;

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, UNIX_EPOCH};

use ak::time::UnixDateTime;
use libcore_rust::core_event_loop::CoreEventLoop;
use libcore_rust::event_loop_handle::{LoopBoundWeak, Timer};
use libdatabase_rust::{Database, Error};
use libipc_rust::ChannelEnd;
use libipc_rust::hosted_connection::HostedConnection;
use libipc_rust::wire::Misbehavior;
use libwebcommon_rust::indexed_db::schema::Kept;

use index::{Entry, Index};
use ipc_types::store_control::{self, messages as control};
use ipc_types::{store_control_client, store_server};

/// The endpoints of the store process, which the IPC compiler generates.
mod ipc_types {
    include!(concat!(env!("OUT_DIR"), "/StoreServer.rs"));
    include!(concat!(env!("OUT_DIR"), "/StoreControl.rs"));
    include!(concat!(env!("OUT_DIR"), "/StoreControlClient.rs"));
}

pub type AgentEnd = ChannelEnd<{ store_server::ENDPOINT_MAGIC }>;
type ControlEnd = ChannelEnd<{ store_control::ENDPOINT_MAGIC }>;
type ControlConnection = HostedConnection<store_control_client::Endpoint, store_control::Endpoint>;

/// How long a store process may take to clear something. One that takes longer is ended.
const CLEAR_TIMEOUT: ak::time::Duration = ak::time::Duration::from_seconds(30);

/// What a session does with store processes that is not up to this crate.
pub trait ProcessHost {
    /// Launches a store process for the site, which can reach the directory if there is one. Returns what identifies
    /// the process, or nothing if it could not be launched.
    fn launch(&self, site: &str, directory: Option<&Path>, server_end: ControlEnd) -> Option<u64>;

    /// Kills the process unless it ends by itself soon.
    fn kill_unless_it_ends(&self, child_id: u64);
}

/// A store process that is running.
struct Process {
    site: Rc<str>,
    child_id: u64,
    connection: Rc<ControlConnection>,
    sent_message_count: Cell<u64>,
    /// What waits until the process is gone. None unless it was told to end.
    after_end: RefCell<Option<Vec<Task>>>,
}

impl Process {
    fn count_message(&self) {
        self.sent_message_count.set(self.sent_message_count.get() + 1);
    }

    /// Runs the task once the process, which is ending, is gone.
    fn run_after_end(&self, task: impl FnOnce(&SiteStorage) + 'static) {
        if let Some(tasks) = self.after_end.borrow_mut().as_mut() {
            tasks.push(Box::new(task));
        }
    }
}

type Task = Box<dyn FnOnce(&SiteStorage)>;
type OnCleared = Box<dyn FnOnce(bool)>;

/// The storage of the sites of a browsing session.
pub struct SiteStorage {
    this: Weak<Self>,
    host: Box<dyn ProcessHost>,
    index: RefCell<Index>,
    processes: RefCell<HashMap<Rc<str>, Rc<Process>>>,
    /// What waits until the databases that Hub used to keep are where the store processes look for them.
    waiting: RefCell<Option<Vec<Task>>>,
    /// Where the profile has its data, if this keeps any there.
    profile_data: Option<PathBuf>,
    out_of_reach: OutOfReach,
    /// The storage keys with databases that could not be moved there. They get no storage, as what a page wrote now
    /// would be lost once its older data can be moved.
    unavailable: RefCell<HashSet<String>>,
}

/// Whether the profile has something on disk that this can't get at, so that clearing it has to fail.
#[derive(Clone, Copy, PartialEq, Eq)]
enum OutOfReach {
    Nothing,
    /// A newer version of Ladybird wrote it. Sites start from nothing, and keep what they store in memory.
    WrittenByNewerVersion,
    /// It could not be opened. Sites get no storage, as they would take their data for gone, and lose what they stored
    /// instead once the session ends.
    Unusable,
}

/// The sizes of what the sites keep on disk.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sizes {
    pub since_requested_time: u64,
    pub total: u64,
}

// NB: A time that is not after the epoch stands for all time, whatever the time of a file is.
fn has_changed_since(kept: &Kept, since: UnixDateTime) -> bool {
    u64::try_from(since.milliseconds_since_epoch())
        .ok()
        .filter(|milliseconds| *milliseconds > 0)
        .and_then(|milliseconds| UNIX_EPOCH.checked_add(Duration::from_millis(milliseconds)))
        .is_none_or(|since| kept.last_change >= since)
}

/// Calls back with whether all of a number of parts succeeded, once every handle on it is gone.
struct Outcome {
    failed: Cell<bool>,
    on_done: Cell<Option<OnCleared>>,
    timeout: RefCell<Option<Timer>>,
}

impl Outcome {
    fn new(on_done: OnCleared) -> Rc<Self> {
        Rc::new(Self {
            failed: Cell::new(false),
            on_done: Cell::new(Some(on_done)),
            timeout: RefCell::default(),
        })
    }

    fn part(self: &Rc<Self>) -> Part {
        Part {
            outcome: Rc::clone(self),
            succeeded: false,
        }
    }
}

impl Drop for Outcome {
    fn drop(&mut self) {
        if let Some(on_done) = self.on_done.take() {
            on_done(!self.failed.get());
        }
    }
}

/// One of the parts of an outcome, which failed unless it says otherwise before it is dropped.
struct Part {
    outcome: Rc<Outcome>,
    succeeded: bool,
}

impl Part {
    fn finish(mut self, succeeded: bool) {
        self.succeeded = succeeded;
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        if !self.succeeded {
            self.outcome.failed.set(true);
        }
    }
}

/// Who waits for a number, and gets 0 if nobody answers.
struct Answer(Option<Box<dyn FnOnce(u64)>>);

impl Answer {
    fn give(mut self, number: u64) {
        if let Some(on_done) = self.0.take() {
            on_done(number);
        }
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        if let Some(on_done) = self.0.take() {
            on_done(0);
        }
    }
}

struct Opened {
    index: Index,
    to_move: Vec<(String, PathBuf)>,
    unavailable: HashSet<String>,
    has_leftovers: bool,
}

impl SiteStorage {
    fn new(
        host: Box<dyn ProcessHost>,
        index: Index,
        profile_data: Option<PathBuf>,
        out_of_reach: OutOfReach,
        unavailable: HashSet<String>,
    ) -> Rc<Self> {
        Rc::new_cyclic(|this| Self {
            this: this.clone(),
            host,
            index: RefCell::new(index),
            processes: RefCell::default(),
            waiting: RefCell::new(None),
            profile_data,
            out_of_reach,
            unavailable: RefCell::new(unavailable),
        })
    }

    /// Keeps everything in memory, and only for as long as the session lasts.
    pub fn in_memory(host: Box<dyn ProcessHost>) -> Rc<Self> {
        Self::new(host, Index::default(), None, OutOfReach::Nothing, HashSet::new())
    }

    /// Keeps everything in memory, and leaves what there is on disk alone, as a newer version of Ladybird wrote it.
    pub fn in_memory_as_profile_is_newer(host: Box<dyn ProcessHost>) -> Rc<Self> {
        let out_of_reach = OutOfReach::WrittenByNewerVersion;
        Self::new(host, Index::default(), None, out_of_reach, HashSet::new())
    }

    /// Keeps everything in the `Storage` directory of the profile data. Databases of IndexedDB that are still in the
    /// browsing database of the profile are moved there first.
    pub fn on_disk(host: Box<dyn ProcessHost>, profile_data: &Path) -> Rc<Self> {
        let out_of_reach = match Self::open(profile_data) {
            Ok(Some(opened)) => {
                let this = Self::new(
                    host,
                    opened.index,
                    Some(profile_data.to_owned()),
                    OutOfReach::Nothing,
                    opened.unavailable,
                );
                if !opened.to_move.is_empty() || opened.has_leftovers {
                    this.move_legacy_databases(profile_data.to_owned(), opened.to_move);
                }
                return this;
            }
            Ok(None) => {
                ak::warnln!("A newer version of Ladybird wrote the storage of sites, so it is not used or added to");
                OutOfReach::WrittenByNewerVersion
            }
            Err(error) => {
                ak::warnln!("Unable to open the storage of sites, which can store nothing in this session: {error}");
                OutOfReach::Unusable
            }
        };
        Self::new(host, Index::default(), None, out_of_reach, HashSet::new())
    }

    /// Returns nothing if a newer version of Ladybird wrote the storage.
    fn open(profile_data: &Path) -> Result<Option<Opened>, Error> {
        let Some(mut index) = Index::open(&profile_data.join("Storage"))? else {
            return Ok(None);
        };
        let browsing_database = Database::create(profile_data, "Ladybird")?;
        if legacy_indexed_db::is_of_newer_version(&browsing_database)? {
            return Ok(None);
        }
        let storage_keys = legacy_indexed_db::storage_keys(&browsing_database)?;
        let has_leftovers = legacy_indexed_db::has_leftover_records(&browsing_database)?;

        index.remove_empty(None);
        let mut to_move = Vec::new();
        let mut unavailable = HashSet::new();
        for storage_key in storage_keys {
            match index.ensure(&storage_key) {
                Ok(entry) => {
                    let directory = index.directory_of(&entry).expect("the index is on disk");
                    to_move.push((storage_key, directory));
                }
                Err(error) => {
                    ak::warnln!("Unable to make a place for the storage of a site: {error}");
                    unavailable.insert(storage_key);
                }
            }
        }
        Ok(Some(Opened {
            index,
            to_move,
            unavailable,
            has_leftovers,
        }))
    }

    /// Moves the databases on a thread of its own, as there may be a lot in them. Everything asked for meanwhile waits.
    fn move_legacy_databases(&self, profile_data: PathBuf, storage_keys: Vec<(String, PathBuf)>) {
        self.waiting.replace(Some(Vec::new()));
        let this = LoopBoundWeak::new(CoreEventLoop::current(), self.this.clone());
        std::thread::Builder::new()
            .name("MoveIndexedDB".to_owned())
            .spawn(move || {
                let failed = legacy_indexed_db::move_all(&profile_data, storage_keys);
                this.post(move |this| {
                    this.unavailable.borrow_mut().extend(failed);
                    let waiting = this.waiting.take();
                    for task in waiting.into_iter().flatten() {
                        task(&this);
                    }
                });
                legacy_indexed_db::delete_leftovers(&profile_data);
            })
            .expect("a thread can be started");
    }

    fn when_ready(&self, task: impl FnOnce(&Self) + 'static) {
        if let Some(waiting) = self.waiting.borrow_mut().as_mut() {
            waiting.push(Box::new(task));
            return;
        }
        task(self);
    }

    /// The storage keys that have something, or may come to have it.
    pub fn storage_keys(&self) -> Vec<String> {
        let index = self.index.borrow();
        let unavailable = self.unavailable.borrow();
        index
            .storage_keys()
            .chain(
                unavailable
                    .iter()
                    .map(String::as_str)
                    .filter(|storage_key| index.get(storage_key).is_none()),
            )
            .map(str::to_owned)
            .collect()
    }

    /// Connects an agent to the store process of the site, for its environments with the storage key. If that fails,
    /// the agent finds its connection lost.
    pub fn connect(&self, storage_key: String, agent: AgentEnd) {
        self.when_ready(move |this| {
            if this.out_of_reach == OutOfReach::Unusable || this.unavailable.borrow().contains(&storage_key) {
                return;
            }
            let entry = match this.index.borrow_mut().ensure(&storage_key) {
                Ok(entry) => entry,
                Err(error) => {
                    ak::warnln!("Unable to make a place for the storage of a site: {error}");
                    return;
                }
            };
            if let Some(ending) = this.ending_process_of(&entry.site) {
                ending.run_after_end(move |this| this.connect(storage_key, agent));
                return;
            }
            if let Some(process) = this.ensure_process(&entry) {
                process.count_message();
                process.connection.post(control::ConnectNewClient {
                    client: agent,
                    storage_key: storage_key.into(),
                    directory: entry.directory.into(),
                });
            }
        });
    }

    fn process_of(&self, site: &str) -> Option<Rc<Process>> {
        self.processes.borrow().get(site).cloned()
    }

    /// The process of the site if it is on its way out. Another one is launched only once it is gone, so that no two
    /// processes ever have the same files open.
    fn ending_process_of(&self, site: &str) -> Option<Rc<Process>> {
        let process = self.process_of(site)?;
        // NB: The process may be gone already, with the turn of the event loop that says so still to come.
        if !process.connection.connection().is_open() {
            process.after_end.borrow_mut().get_or_insert_default();
        }
        let is_ending = process.after_end.borrow().is_some();
        is_ending.then_some(process)
    }

    fn ensure_process(&self, entry: &Entry) -> Option<Rc<Process>> {
        if let Some(process) = self.process_of(&entry.site) {
            return Some(process);
        }
        let (transport, server_end) = ControlEnd::with_transport_of_peer()
            .inspect_err(|error| ak::warnln!("Unable to make a channel to a store process: {error}"))
            .ok()?;
        let site_directory = {
            let index = self.index.borrow();
            if index.is_with_other_sites(entry) {
                ak::warnln!("The storage of a site is not used, as that of another site is still in its directory");
                return None;
            }
            index.site_directory_of(entry)
        };
        let child_id = self.host.launch(&entry.site, site_directory.as_deref(), server_end)?;

        let process = Rc::new_cyclic(|process: &Weak<Process>| {
            let storage = self.this.clone();
            let process = process.clone();
            Process {
                site: Rc::clone(&entry.site),
                child_id,
                connection: HostedConnection::new(transport, move |mut messages| {
                    if let (Some(storage), Some(process)) = (storage.upgrade(), process.upgrade()) {
                        let handler: &mut dyn store_control_client::Handler =
                            &mut MessagesFromProcess { storage, process };
                        while messages.dispatch_next(handler) {}
                    }
                }),
                sent_message_count: Cell::new(0),
                after_end: RefCell::new(None),
            }
        });
        self.processes
            .borrow_mut()
            .insert(Rc::clone(&entry.site), Rc::clone(&process));
        Some(process)
    }

    /// Has the process end. Whoever still waits for an answer of it is told that there is none once it is gone.
    fn end_process(&self, process: &Process) {
        if process.after_end.borrow().is_some() {
            return;
        }
        process.after_end.replace(Some(Vec::new()));
        process.connection.post(control::End {});
        self.host.kill_unless_it_ends(process.child_id);
    }

    fn process_ended(&self, process: &Rc<Process>) {
        self.processes.borrow_mut().remove(&process.site);
        self.index.borrow_mut().remove_empty(Some(&process.site));
        for task in process.after_end.take().into_iter().flatten() {
            task(self);
        }
    }

    /// The bytes that the databases of the storage key take of its quota.
    pub fn indexed_db_usage(&self, storage_key: String, on_done: Box<dyn FnOnce(u64)>) {
        self.ask_for_indexed_db_usage(storage_key, Answer(Some(on_done)));
    }

    fn ask_for_indexed_db_usage(&self, storage_key: String, answer: Answer) {
        self.when_ready(move |this| {
            if this.unavailable.borrow().contains(&storage_key) {
                return;
            }
            let Some(entry) = this.index.borrow().get(&storage_key).cloned() else {
                return;
            };
            if let Some(ending) = this.ending_process_of(&entry.site) {
                ending.run_after_end(move |this| this.ask_for_indexed_db_usage(storage_key, answer));
                return;
            }
            // NB: Nothing is launched to say that there is nothing.
            if this.process_of(&entry.site).is_none()
                && matches!(this.index.borrow().indexed_db_kept_on_disk(&storage_key), Ok(None))
            {
                return;
            }
            let Some(process) = this.ensure_process(&entry) else {
                return;
            };
            process.count_message();
            let request = control::IndexedDbUsage {
                storage_key: storage_key.into(),
                directory: entry.directory.into(),
            };
            // NB: If this can't be sent, the answer is dropped, which gives it.
            let _ = process.connection.connection().call_local(request, move |response| {
                answer.give(response.map_or(0, |response| response.usage));
            });
        });
    }

    /// Deletes the databases of each of the storage keys if any of them changed at or after the time, and calls back
    /// with whether that worked.
    pub fn clear_indexed_db_written_since(&self, storage_keys: Vec<String>, since: UnixDateTime, on_done: OnCleared) {
        self.when_ready(move |this| {
            let outcome = Outcome::new(on_done);
            if this.out_of_reach != OutOfReach::Nothing {
                drop(outcome.part());
            }

            let mut storage_keys_of_sites: BTreeMap<Rc<str>, Vec<String>> = BTreeMap::new();
            for storage_key in storage_keys {
                if this.unavailable.borrow().contains(&storage_key) {
                    this.clear_unavailable(&storage_key, since, outcome.part());
                } else if let Some(entry) = this.index.borrow().get(&storage_key) {
                    storage_keys_of_sites
                        .entry(Rc::clone(&entry.site))
                        .or_default()
                        .push(storage_key);
                }
            }

            for (site, storage_keys) in storage_keys_of_sites {
                this.clear_of_site(&site, storage_keys, since, outcome.clone());
            }
        });
    }

    fn clear_of_site(&self, site: &Rc<str>, storage_keys: Vec<String>, since: UnixDateTime, outcome: Rc<Outcome>) {
        let Some(process) = self.process_of(site) else {
            self.clear_on_disk(&storage_keys, since, &outcome);
            return;
        };
        // NB: If nothing of the site is to be left, its process is ended, so this does not depend on what the process
        //     says it did. The pages see their databases close, as they do when they are cleared.
        let is_everything = since.milliseconds_since_epoch() <= 0
            && self.index.borrow().storage_key_count_of(site) == storage_keys.len();
        if is_everything {
            self.end_process(&process);
        }
        if self.ending_process_of(site).is_some() {
            // NB: Something else that waited may have launched another process by then, so this starts over.
            let site = Rc::clone(site);
            process.run_after_end(move |this| this.clear_of_site(&site, storage_keys, since, outcome));
            return;
        }

        // NB: The timeout goes with the last answer of this process, however long those of other sites take.
        let part = outcome.part();
        let of_site = Outcome::new(Box::new(move |succeeded| part.finish(succeeded)));
        for storage_key in &storage_keys {
            self.ask_to_clear(&process, storage_key, since, of_site.part());
        }
        let this = LoopBoundWeak::new(CoreEventLoop::current(), self.this.clone());
        let child_id = process.child_id;
        let timeout = Timer::create_single_shot(CoreEventLoop::current(), CLEAR_TIMEOUT, move || {
            if let Some(this) = this.upgrade() {
                this.end_process_with_id(child_id);
            }
        });
        timeout.start();
        of_site.timeout.replace(Some(timeout));
    }

    fn end_process_with_id(&self, child_id: u64) {
        let process = self
            .processes
            .borrow()
            .values()
            .find(|process| process.child_id == child_id)
            .cloned();
        if let Some(process) = process {
            self.end_process(&process);
        }
    }

    // NB: A process has the files of its site open, and the pages that use the databases to tell.
    fn ask_to_clear(&self, process: &Process, storage_key: &str, since: UnixDateTime, part: Part) {
        let Some(entry) = self.index.borrow().get(storage_key).cloned() else {
            part.finish(true);
            return;
        };
        process.count_message();
        let request = control::ClearIndexedDbWrittenSince {
            storage_key: storage_key.to_owned().into(),
            directory: entry.directory.into(),
            since,
        };
        // NB: If this can't be sent, the part is dropped, which fails it.
        let _ = process.connection.connection().call_local(request, move |response| {
            part.finish(response.is_ok_and(|response| response.success));
        });
    }

    /// Clears what no process has open.
    fn clear_on_disk(&self, storage_keys: &[String], since: UnixDateTime, outcome: &Rc<Outcome>) {
        let mut index = self.index.borrow_mut();
        for storage_key in storage_keys {
            let result = match index.indexed_db_kept_on_disk(storage_key) {
                Ok(kept) if !kept.is_some_and(|kept| has_changed_since(&kept, since)) => continue,
                Ok(_) => index.remove_indexed_db(storage_key),
                Err(error) => Err(error),
            };
            if let Err(error) = &result {
                ak::warnln!("Unable to delete the storage of a site: {error}");
            }
            outcome.part().finish(result.is_ok());
            if let Some(site) = index.get(storage_key).map(|entry| Rc::clone(&entry.site)) {
                index.remove_empty(Some(&site));
            }
        }
    }

    /// Clears databases that are still where Hub used to keep them, and what the move of them may have left in the
    /// directory of the storage key. No process has that open, as the storage key gets no storage until this is done.
    fn clear_unavailable(&self, storage_key: &str, since: UnixDateTime, part: Part) {
        let Some(profile_data) = &self.profile_data else {
            return;
        };
        let was_moved_since = match self.index.borrow().indexed_db_kept_on_disk(storage_key) {
            Ok(kept) => kept.is_some_and(|kept| has_changed_since(&kept, since)),
            Err(error) => {
                ak::warnln!("Unable to look at databases that could not be moved: {error}");
                return;
            }
        };
        let since = if was_moved_since {
            0
        } else {
            since.milliseconds_since_epoch()
        };
        match legacy_indexed_db::delete_written_since(profile_data, storage_key, since) {
            Ok(false) => part.finish(true),
            Ok(true) => {
                if let Err(error) = self.index.borrow().remove_indexed_db(storage_key) {
                    ak::warnln!("Unable to delete databases that could not be moved: {error}");
                    return;
                }
                // NB: With nothing left that is still to be moved, the storage key can be used again.
                self.unavailable.borrow_mut().remove(storage_key);
                part.finish(true);
            }
            Err(error) => ak::warnln!("Unable to delete databases that could not be moved: {error}"),
        }
    }

    /// The sizes of what the storage keys keep on disk.
    pub fn sizes_written_since(&self, since: UnixDateTime) -> Sizes {
        let index = self.index.borrow();
        let mut sizes = Sizes::default();
        for kept in index
            .storage_keys()
            .filter_map(|storage_key| index.indexed_db_kept_on_disk(storage_key).ok().flatten())
        {
            sizes.total += kept.size;
            if has_changed_since(&kept, since) {
                sizes.since_requested_time += kept.size;
            }
        }
        sizes
    }
}

impl Drop for SiteStorage {
    fn drop(&mut self) {
        for process in self.processes.get_mut().values() {
            self.host.kill_unless_it_ends(process.child_id);
        }
    }
}

struct MessagesFromProcess {
    storage: Rc<SiteStorage>,
    process: Rc<Process>,
}

impl store_control_client::Handler for MessagesFromProcess {
    fn did_become_idle(&mut self, message: store_control_client::messages::DidBecomeIdle) -> Result<(), Misbehavior> {
        // NB: What was sent since would be lost with the process. It says so again once it is done with that.
        if message.handled_message_count == self.process.sent_message_count.get() {
            self.storage.end_process(&self.process);
        }
        Ok(())
    }

    fn peer_disconnected(&mut self) {
        // NB: A process that only closed its connection is not to go on next to the one that is launched after it.
        self.storage.host.kill_unless_it_ends(self.process.child_id);
        self.storage.process_ended(&self.process);
    }
}
