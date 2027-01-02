/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! Writes a page to a file, and loads it in another process, where it goes on as if nothing had happened. LibJS has the
//! language's part of this, see libjs_rust::snapshot, and LibWeb is its embedder: it adds the nodes of the page, its window
//! and what else the two hold.
//!
//! - `page_file` is the way of a page to its file and back.
//! - `nodes` has all nodes but the document, and the trees that they are in.
//! - `interfaces` has the objects of interfaces, and `wrappers` what scripts know those and the nodes by.
//! - `event_targets` has those that are neither nodes nor the window, `listeners` the event listeners of all, and
//!   `abort_signals` what removes them.
//! - `document` has the document.
//! - `observers` has what observes the nodes of the page, and its media query lists.
//! - `fields` has what stands for fields whose types do not say what is in them.
//! - `window` has the window, `objects_of_window` the objects that it has one of, and `timers` its timers.
//! - `performance_timeline` has the performance entries of the window.
//! - `waiting_callbacks` has the callbacks that wait for a frame or for an idle period.
//! - `session_history` has what script sees of the session history.
//! - `images` has the decoded images, and the requests that got them.
//! - `scripts` has the scripts whose code runs on, and `job_callbacks` what LibWeb keeps with the callbacks of jobs.
//! - `modules` has the module map and the import map.
//! - `leftovers` finds what is alive, but that nothing in the file leads to.
//! - `callbacks` has the functions that scripts have given to the page to call them.
//!
//! A page is only saved if its file has all of it. So every field of a node, of the document and of the window says what
//! becomes of it, see SnapshotInParts, and a cell that has no kind here refuses the page.

#![cfg_attr(
    ladybird_gc_lints,
    allow(
        gc_container_in_untraced_type,
        gc_container_on_stack,
        reason = "write_page() and load_page() defer garbage collection until they are done with the page"
    )
)]

mod abort_signals;
mod callbacks;
mod document;
mod event_targets;
pub(crate) mod fields;
pub(crate) mod images;
mod interfaces;
pub(crate) mod job_callbacks;
mod leftovers;
mod listeners;
pub(crate) mod modules;
mod nodes;
mod objects_of_window;
pub(crate) mod observers;
mod page_file;
pub(crate) mod performance_timeline;
mod policies;
mod rendering_updates;
pub(crate) mod scripts;
pub(crate) mod session_history;
pub(crate) mod timers;
pub(crate) mod waiting_callbacks;
pub(crate) mod window;
mod wrappers;

use core::cell::{Cell, RefCell};
use core::ffi::c_void;
use std::collections::HashSet;

use libcompositing_rust::css_pixels::FfiCssPixelSize;
use libgc_api::capi;
use libjs_rust::api::snapshot::{
    self, Embedder, EmbedderWithPage, KindOfClosures, KindsInHostDefined, RealmLoader, RealmWriter, header,
};
use libjs_rust::api::{CellHeader, DeferGc, Gc, Object, Realm, Vm, block_class_pointer_at};
use libsnapshot_rust::{AnyCell, Field, Kind, Loader, Refusal, Rule, SnapshotField, Writer};

use crate::bindings::interface::with_temporary_execution_context;
use crate::bindings::intrinsics::let_properties_lead_to_interface_prototype_objects;
use crate::bindings::world_realms::{forget_realm_of_world, has_realms_of_other_worlds, realm_of_world_for_window};
use crate::bindings::wrapper_world::world_to_compare_with_main_world;
use crate::dom::document::CppDocument;
use crate::html::import_meta::ResolveModuleSpecifier;
use crate::html::microtask_queue::{number_of_microtasks, while_script_is_forbidden};
use interfaces::ObjectsOfInterfaces;
use wrappers::{NumberedCells, ReferenceToWrapper};

/// What there is once while a page is written.
pub(crate) struct PageWriter<'a> {
    pub(crate) vm: &'a Vm,
    realm: Gc<Realm>,
    /// The realm of the window in a world of its own, in which no script has run.
    new_realm: Gc<Realm>,
    document: CppDocument,
    /// The document, and then those of the NODE kind.
    nodes: NumberedCells,
    /// Those of the EVENT_TARGET kind.
    event_targets: NumberedCells,
    objects_of_interfaces: ObjectsOfInterfaces,
    /// What attributes of nodes return, and that no script has seen an object of. To find the attribute that an object
    /// comes from, the writer calls others, and the nodes keep what those make until the page is written again.
    kept_by_nodes_without_an_object: RefCell<HashSet<Gc<CellHeader>>>,
    /// Without what the writer itself makes, such as the realm above and objects of nodes.
    cells_when_writing_began: Vec<Gc<CellHeader>>,
}

impl<'a> PageWriter<'a> {
    pub(crate) fn of(writer: &Writer<'a>) -> &'a Self {
        Self::of_realm_writer(RealmWriter::of(writer))
    }

    fn of_realm_writer(writer: &RealmWriter<'a>) -> &'a Self {
        let page = writer.embedder.expect("LibWeb writes the page").page;
        // SAFETY: write_page() gives one to the writer, which it outlives.
        unsafe { &*page.cast() }
    }
}

/// What there is once while a page is loaded.
pub(crate) struct PageLoader<'a> {
    pub(crate) vm: &'a Vm,
    pub(crate) realm: Gc<Realm>,
    /// The document that the navigation has made, which has no nodes yet.
    pub(crate) document: CppDocument,
    /// As in PageWriter.
    nodes: NumberedCells,
    event_targets: NumberedCells,
    objects_of_interfaces: ObjectsOfInterfaces,
    /// The object of an interface whose record is read. It has no value yet.
    object_being_read: Cell<Option<Gc<CellHeader>>>,
    trees: RefCell<Vec<nodes::TreeToPutTogether>>,
    steps_of_stages: [RefCell<Vec<StepsOfStage>>; Stage::COUNT],
    stage: Cell<Option<Stage>>,
    viewport_size_of_styles: Cell<FfiCssPixelSize>,
    was_under_way: RefCell<UnderWay>,
}

/// NB: Nothing is collected before the last stage is over, so the steps can hold cells.
type StepsOfStage = Box<dyn FnOnce(&PageLoader<'_>) -> Result<(), Refusal>>;

/// When something of a page is put back once all of its cells have their state. Each stage may rely on the ones before
/// it, and its steps may ask for more steps of the same stage or a later one.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Stage {
    /// What the steps of a node look at that run as it gets its attributes or is inserted.
    BeforeInsertion,
    /// The attributes of elements. The nodes are in no tree yet, and they are in theirs from the next stage on.
    Attributes,
    /// The state of elements.
    Elements,
    StyleSheets,
    /// Where the user is in the document. Each part of it relies on the state of elements.
    Interaction,
    /// Listeners and handlers, so that nothing before this is heard.
    Listeners,
    Timers,
    /// The page is back. What can start something, such as a task, only does so here.
    OnceLoaded,
}

impl Stage {
    const COUNT: usize = Self::OnceLoaded as usize + 1;
}

impl<'a> PageLoader<'a> {
    pub(crate) fn of(loader: &Loader<'a>) -> &'a Self {
        Self::of_realm_loader(RealmLoader::of(loader))
    }

    fn of_realm_loader(loader: &RealmLoader<'a>) -> &'a Self {
        let page = loader.embedder.expect("LibWeb loads the page").page;
        // SAFETY: load_page() gives one to the loader, which it outlives.
        unsafe { &*page.cast() }
    }

    pub(crate) fn in_stage(&self, stage: Stage, steps: impl FnOnce(&PageLoader<'_>) -> Result<(), Refusal> + 'static) {
        assert!(self.stage.get() <= Some(stage), "the stage is over");
        self.steps_of_stages[stage as usize].borrow_mut().push(Box::new(steps));
    }

    /// Runs `make`, which makes something with a document of its own, whose tasks are not ones of the page.
    fn beside_the_page<T>(&self, make: impl FnOnce() -> T) -> T {
        let was_under_way = UnderWay::now(self.vm);
        let made = make();
        let came_since = UnderWay::now(self.vm).without(&was_under_way);
        let mut is_allowed = self.was_under_way.borrow_mut();
        is_allowed.sources_of_tasks.extend(came_since.sources_of_tasks);
        is_allowed.number_of_microtasks += came_since.number_of_microtasks;
        made
    }

    fn run_stage(&self, stage: Stage) -> Result<(), Refusal> {
        self.stage.set(Some(stage));
        loop {
            let steps = self.steps_of_stages[stage as usize].take();
            if steps.is_empty() {
                return Ok(());
            }
            steps.into_iter().try_for_each(|steps| steps(self))?;
        }
    }

    fn run_stages(&self) -> Result<(), Refusal> {
        self.run_stage(Stage::BeforeInsertion)?;
        self.run_stage(Stage::Attributes)?;
        nodes::put_trees_together(self)?;
        for stage in [
            Stage::Elements,
            Stage::StyleSheets,
            Stage::Interaction,
            Stage::Listeners,
            Stage::Timers,
        ] {
            self.run_stage(stage)?;
        }
        refuse_what_loading_made_happen(self.vm, &self.was_under_way.borrow())?;
        self.run_stage(Stage::OnceLoaded)?;
        document::lay_out(self);
        Ok(())
    }
}

/// The kinds of cells of LibWeb, which the loader makes in this order.
static EMBEDDER: Embedder = Embedder {
    kinds_with_heads: &[
        images::IMAGE_DATA_WITH_HEAD,
        images::IMAGE_REQUEST_WITH_HEAD,
        nodes::NODE_WITH_HEAD,
        event_targets::EVENT_TARGET_WITH_HEAD,
        wrappers::WRAPPER_WITH_HEAD,
        scripts::CLASSIC_SCRIPT_WITH_HEAD,
        scripts::MODULE_SCRIPT_WITH_HEAD,
    ],
    find_kind_without_heads: |name| {
        let kinds = [
            &document::DOCUMENT,
            &window::WINDOW,
            &job_callbacks::JOB_CALLBACK_HOST_DEFINED,
        ];
        let kind = kinds.into_iter().find(|kind| kind.name == name);
        kind.or_else(|| interfaces::find_kind(name))
    },
    kinds_of_closures: &[KindOfClosures::of::<ResolveModuleSpecifier>("ResolveModuleSpecifier")],
    kinds_in_host_defined: KindsInHostDefined {
        script: scripts::CLASSIC_SCRIPT_WITH_HEAD.kind,
        module: scripts::MODULE_SCRIPT_WITH_HEAD.kind,
        job_callback: &job_callbacks::JOB_CALLBACK_HOST_DEFINED,
    },
    hidden_objects: objects_of_window::HIDDEN_OBJECTS,
    has_no_class: |cell| nodes::as_node(cell).is_some() || is_cpp_cell(cell),
    rule_of,
    refuse_what_was_not_met: leftovers::refuse_what_was_not_met,
    finish_loading: |loader| {
        let page = PageLoader::of_realm_loader(loader);
        page.objects_of_interfaces.refuse_objects_without_record()?;
        event_targets::refuse_event_targets_without_owner(page)?;
        page.run_stages()
    },
};

/// What becomes of a cell that the language does not know.
fn rule_of(writer: &RealmWriter<'_>, cell: Gc<CellHeader>) -> Rule {
    let page = PageWriter::of_realm_writer(writer);
    if let Some(node) = nodes::as_node(cell) {
        return nodes::rule_of(page, node);
    }
    if cell == window::cell_of(page.realm) {
        return Rule::Written(&window::WINDOW);
    }
    if scripts::is_script(cell) {
        return scripts::rule_of(page, cell);
    }
    if event_targets::is_event_target(cell) {
        return event_targets::rule_of(page, cell);
    }
    if is_cpp_cell(cell) {
        return Rule::Written(&UNKNOWN);
    }
    if let Some(object) = cell.downcast::<Object>() {
        return wrappers::rule_of(page, object);
    }
    if let Some(rule) = interfaces::rule_of(page, cell) {
        return rule;
    }
    if let Some(rule) = images::rule_of(page, cell) {
        return rule;
    }
    match job_callbacks::is_host_defined(cell) {
        true => job_callbacks::rule_of(page, cell),
        false => Rule::Written(&UNKNOWN),
    }
}

/// Any other cell, which refuses the page with the name of its class. NB: No file has one, so the loader does not know it.
static UNKNOWN: Kind = Kind {
    name: "Unknown",
    fields: Vec::new,
    write: |cell, writer| writer.refuse(format!("{}, which no file has yet", name_of_cell(header(cell)))),
    holds_weakly: false,
    make: |_| Err(Refusal::damaged("a cell of no kind")),
    read: |_, _| Ok(()),
    after_load: |_, _| Ok(()),
};

/// A kind that no file has yet: `write` only says what of the page is refused.
const fn kind_to_be_written(name: &'static str, write: unsafe fn(AnyCell, &mut Writer<'_>)) -> Kind {
    Kind { name, write, ..UNKNOWN }
}

/// Whether the cell is of a class of C++, which LibJS and LibWeb's Rust code know nothing of.
fn is_cpp_cell(cell: Gc<CellHeader>) -> bool {
    // SAFETY: The cell is live.
    unsafe { block_class_pointer_at(cell.as_ptr().cast()) }.is_null()
}

/// The name of the class of a cell, for messages and for telling the classes of C++ apart.
fn name_of_cell(cell: Gc<CellHeader>) -> String {
    let cell: *const c_void = cell.as_ptr().cast_const().cast();
    // SAFETY: The cell is live, and so is what describes its type.
    let Some(name_of) = (unsafe { (*capi::gc_cell_type_info(cell)).class_name }) else {
        return "a cell of WebAssembly".into();
    };
    let mut length = 0;
    // SAFETY: The cell is live, and the name lives for the rest of the process.
    let name = unsafe { ak::slice_from_raw_parts(name_of(cell, &raw mut length).cast::<u8>(), length) };
    String::from_utf8_lossy(name).into_owned()
}

/// A reference from a record to a cell of LibWeb.
fn write_reference(cell: Gc<CellHeader>, writer: &mut Writer<'_>) {
    // SAFETY: The cell is live.
    unsafe { writer.write_reference(cell.as_non_null().cast()) };
}

/// What the file has of a cell of LibWeb whose class can't say it by itself, because it is one of C++ or has the cells
/// of several kinds.
trait SavedCell: SnapshotField {
    const NAME: &'static str;
    type Cell: Copy;

    fn cell_from(cell: AnyCell) -> Self::Cell;

    /// Refuses the page for everything about the cell that `of` leaves out. Each part of the cell has to be asked, see
    /// SnapshotInParts.
    fn refuse_what_files_lack(cell: Self::Cell, page: &PageWriter<'_>, writer: &mut Writer<'_>);

    fn of(cell: Self::Cell, page: &PageWriter<'_>) -> Self;

    /// Makes the cell, or finds the one that the navigation has made. Cells that it refers to may not be there yet.
    fn make(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal>;

    /// Gives the cell what the file has of it. Cells that it refers to may have no state yet, so what looks at them
    /// has to wait for a stage.
    fn restore(self, cell: Self::Cell, page: &PageLoader<'_>) -> Result<(), Refusal>;
}

const fn kind_of<R: SavedCell>() -> Kind {
    const RECORD: &str = "state";
    Kind {
        name: R::NAME,
        fields: || vec![Field::new(RECORD, R::wire())],
        write: |cell, writer| {
            let (cell, page) = (R::cell_from(cell), PageWriter::of(writer));
            R::refuse_what_files_lack(cell, page, writer);
            writer.enter_field(RECORD);
            R::of(cell, page).write(writer);
        },
        holds_weakly: false,
        make: |loader| R::make(loader),
        read: |cell, loader| {
            let page = PageLoader::of(loader);
            R::read(loader)?.restore(R::cell_from(cell), page)
        },
        after_load: |_, _| Ok(()),
    }
}

/// What waits to run.
struct UnderWay {
    sources_of_tasks: Vec<i32>,
    number_of_microtasks: usize,
}

impl UnderWay {
    fn now(vm: &Vm) -> Self {
        unsafe extern "C" {
            fn web_html_for_each_source_of_a_queued_task(
                context: *mut c_void,
                on_source: unsafe extern "C" fn(context: *mut c_void, source: i32),
            );
        }
        unsafe extern "C" fn push(sources: *mut c_void, source: i32) {
            // SAFETY: The context is the list below.
            unsafe { &mut *sources.cast::<Vec<i32>>() }.push(source);
        }
        let mut sources = Vec::new();
        // SAFETY: The callback takes the context, and C++ keeps neither.
        unsafe { web_html_for_each_source_of_a_queued_task((&raw mut sources).cast(), push) };
        Self {
            sources_of_tasks: sources,
            number_of_microtasks: number_of_microtasks(vm),
        }
    }

    fn without(mut self, earlier: &Self) -> Self {
        for source in &earlier.sources_of_tasks {
            if let Some(index) = self.sources_of_tasks.iter().position(|other| other == source) {
                self.sources_of_tasks.swap_remove(index);
            }
        }
        self.number_of_microtasks = self.number_of_microtasks.saturating_sub(earlier.number_of_microtasks);
        self
    }
}

/// All that a page does was done before it was saved, so nothing may happen because it gets back what it had.
fn refuse_what_loading_made_happen(vm: &Vm, was_under_way: &UnderWay) -> Result<(), Refusal> {
    let came_since = UnderWay::now(vm).without(was_under_way);
    let describe = |source: &i32| format!("a task from source {source}");
    let mut effects: Vec<_> = came_since.sources_of_tasks.iter().map(describe).collect();
    if came_since.number_of_microtasks != 0 {
        effects.push("a microtask".to_string());
    }
    match effects.is_empty() {
        true => Ok(()),
        false => Err(Refusal::new(format!(
            "loading made something happen: {}",
            effects.join(", ")
        ))),
    }
}

/// Writes the page with the document. The caller has frozen it, and knows from Page::has_settled() that no task waits.
fn write_page(vm: &Vm, document: &CppDocument) -> Result<Vec<u8>, Vec<Refusal>> {
    let refuse = |what: &str| Err(vec![Refusal::new(what)]);
    let refuse_for_now = |what: &str| {
        Err(vec![Refusal {
            is_temporary: true,
            ..Refusal::new(what)
        }])
    };
    let Some(window) = document.window() else {
        return refuse("a document without a window");
    };
    if !document.is_fully_active() {
        return refuse("a document that the page has left");
    }
    if !document.is_completely_loaded() {
        return refuse_for_now("a document that is still loading");
    }
    if number_of_microtasks(vm) > 0 {
        return refuse_for_now("a microtask");
    }
    let realm = window.realm();
    if has_realms_of_other_worlds(vm, realm) {
        return refuse("a script of an extension");
    }
    DeferGc::scope(vm, |_| {
        let cells_when_writing_began = leftovers::live_cells(vm);
        let world = world_to_compare_with_main_world(vm);
        // SAFETY: The window is live.
        let new_realm = unsafe { realm_of_world_for_window(vm, world, window.non_null()) };
        let_properties_lead_to_interface_prototype_objects(vm, realm);
        let page = PageWriter {
            vm,
            realm,
            new_realm,
            document: document.clone(),
            nodes: NumberedCells::starting_with(nodes::cell_of(document.cell())),
            event_targets: NumberedCells::default(),
            objects_of_interfaces: ObjectsOfInterfaces::default(),
            kept_by_nodes_without_an_object: RefCell::default(),
            cells_when_writing_began,
        };
        let embedder = EmbedderWithPage {
            embedder: &EMBEDDER,
            page: core::ptr::from_ref(&page).cast(),
        };
        let mut roots = vec![nodes::cell_of(document.cell()), window::cell_of(realm)];
        let document = nodes::as_node(roots[0]).expect("the document is a node");
        let wrappers_of_attributes = ReferenceToWrapper::of_attributes_of_node(&page, document);
        roots.extend(wrappers_of_attributes.into_iter().map(ReferenceToWrapper::cell));
        // NB: Getters of the new realm say what is found by which way.
        let result = with_temporary_execution_context(new_realm, || {
            // SAFETY: The embedder is that of this page, which lives for the call.
            unsafe { snapshot::write_realm_with(vm, realm, &|_| new_realm, Some(embedder), &roots) }
        });
        forget_realm_of_world(vm, &window, world);
        result
    })
}

/// Loads the page into the document that a navigation has made for it, which is completely loaded without any nodes,
/// and whose window has run no script. After an error, cells of the page may be incomplete, and the process has to end
/// without running a script or allocating a cell.
fn load_page(vm: &Vm, document: &CppDocument, file: &[u8]) -> Result<(), Refusal> {
    if !document.is_completely_loaded() {
        return Err(Refusal::new("the document to load the page into is not done loading"));
    }
    let realm = document.relevant_settings_object().realm();
    DeferGc::scope_that_a_failure_never_ends(vm, |_| {
        let page = PageLoader {
            vm,
            realm,
            document: document.clone(),
            nodes: NumberedCells::starting_with(nodes::cell_of(document.cell())),
            event_targets: NumberedCells::default(),
            objects_of_interfaces: ObjectsOfInterfaces::default(),
            object_being_read: Cell::new(None),
            trees: RefCell::default(),
            steps_of_stages: [const { RefCell::new(Vec::new()) }; Stage::COUNT],
            stage: Cell::new(None),
            viewport_size_of_styles: Cell::default(),
            was_under_way: RefCell::new(UnderWay::now(vm)),
        };
        let embedder = EmbedderWithPage {
            embedder: &EMBEDDER,
            page: core::ptr::from_ref(&page).cast(),
        };
        with_temporary_execution_context(realm, || {
            while_script_is_forbidden(|| {
                // NB: The record of the window has the module map.
                // SAFETY: The embedder is that of this page, which lives for the call.
                unsafe { snapshot::load_realm_with(vm, realm, file, &|_| {}, Some(embedder)) }
            })
        })
    })
}
