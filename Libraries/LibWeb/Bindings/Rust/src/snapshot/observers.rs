/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The registered observers of each node, and the observers and media query lists of the document.

use core::cell::Cell;
use std::rc::Rc;

use ak::Utf16FlyString;
use libjs_rust::api::snapshot::header;
use libsnapshot_rust::{Loader, Refusal, SavedFlags, Snapshot, StandsFor, Writer};
use libweb_rust::IntersectionObserverMargin;
use libweb_rust::dom::mutation_observers::page_snapshot::{
    MutationObserverOptions, RegisteredObserverInList, registered_observers_of,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_ref::NodeRef;
use libweb_rust::dom::observer_geometry::BoxSize;
use libweb_rust::dom::page_snapshot::reference_to_node::ReferenceToNode;

use super::nodes::as_node;
use super::{PageLoader, PageWriter, Stage};
use crate::bindings::conversions::WorldArrays;
use crate::bindings::cpp_cell::{CppCell, WeakCppCell};
use crate::bindings::interface::Ref;
use crate::bindings::world::{StoredValue, on_main_thread};
use crate::css::document_media_query_lists::{add_media_query_list, live_media_query_lists_of};
use crate::css::media_query_list::MediaQueryList;
use crate::dom::document::{CppDocument, WeakCppDocument};
use crate::dom::mutation_observer::{MutationObserver, note_creation_index_of_loaded_observer, registered_observer_of};
use crate::intersection_observer::document_intersection_observers::live_intersection_observers_of_scripts;
use crate::intersection_observer::intersection_observer::{
    IntersectionObserver, ObservationTarget, first_rendering_update,
};
use crate::resize_observer::document_resize_observers::live_resize_observers_of;
use crate::resize_observer::resize_observation::ResizeObservation;
use crate::resize_observer::resize_observer::{
    ResizeObserver, ResizeObserverBoxOptions, first_rendering_update_to_gather,
};

#[derive(Snapshot)]
pub(super) struct SavedRegisteredObservers {
    #[snapshot("registered observers")]
    registered_observers: Vec<SavedRegisteredObserver>,
}

#[derive(Snapshot)]
struct SavedRegisteredObserver {
    #[snapshot("observer")]
    observer: Ref<MutationObserver>,
    #[snapshot("options")]
    options: SavedFlags<MutationObserverOptions>,
    #[snapshot("attribute filter")]
    attribute_filter: Vec<Utf16FlyString>,
}

impl SavedRegisteredObservers {
    pub(super) fn of(page: &PageWriter<'_>, node: &NodeCell) -> Self {
        let registered_observers = registered_observers_of(on_main_thread(page.vm), node)
            .into_iter()
            .map(|entry| {
                let RegisteredObserverInList {
                    observer,
                    options,
                    attribute_filter,
                } = entry;
                SavedRegisteredObserver {
                    // SAFETY: The node keeps each observer alive while the page is written.
                    observer: unsafe { registered_observer_of(observer) },
                    options: SavedFlags::new(options),
                    attribute_filter,
                }
            })
            .collect();
        Self { registered_observers }
    }

    pub(super) fn restore(self, page: &PageLoader<'_>, node: NodeRef) {
        if self.registered_observers.is_empty() {
            return;
        }
        // NB: No observer should hear of the nodes that loading inserts.
        page.in_stage(Stage::Listeners, move |page| {
            let target = CppCell::of_node(node.cell());
            for entry in self.registered_observers {
                let options = Cell::new(0);
                entry.options.put_into(&options);
                MutationObserver::append_registered_observer(
                    &entry.observer,
                    page.vm,
                    &target,
                    options.get(),
                    entry.attribute_filter,
                );
            }
            Ok(())
        });
    }
}

/// In the order of the lists of the document, which are weak. NB: The references here also take those to the file that
/// only a target or a change listener keeps alive.
#[derive(Snapshot)]
pub(super) struct SavedObserversOfDocument {
    #[snapshot("intersection observers")]
    intersection_observers: Vec<Ref<IntersectionObserver>>,
    #[snapshot("resize observers")]
    resize_observers: Vec<Ref<ResizeObserver>>,
    #[snapshot("media query lists")]
    media_query_lists: Vec<Ref<MediaQueryList>>,
}

impl SavedObserversOfDocument {
    pub(super) fn of(page: &PageWriter<'_>) -> Self {
        let (vm, document) = (page.vm, &page.document);
        Self {
            intersection_observers: live_intersection_observers_of_scripts(vm, document).to_vec(),
            resize_observers: live_resize_observers_of(vm, document).to_vec(),
            media_query_lists: live_media_query_lists_of(vm, document).to_vec(),
        }
    }

    pub(super) fn restore(self, page: &PageLoader<'_>) {
        if self.intersection_observers.is_empty()
            && self.resize_observers.is_empty()
            && self.media_query_lists.is_empty()
        {
            return;
        }
        // NB: By then all records have been read, so every observer has its targets.
        page.in_stage(Stage::Listeners, move |page| {
            let (vm, document) = (page.vm, &page.document);
            for observer in self.intersection_observers {
                IntersectionObserver::register_again(&observer, vm, document);
            }
            for observer in self.resize_observers {
                ResizeObserver::register_again(&observer, vm, document);
            }
            for list in self.media_query_lists {
                add_media_query_list(vm, on_main_thread(vm), document.cell(), list);
            }
            Ok(())
        });
        page.in_stage(Stage::OnceLoaded, |page| {
            page.document.request_rendering_update(page.vm);
            Ok(())
        });
    }
}

/// What files have in place of a reference to the document.
#[derive(Snapshot)]
pub(crate) struct DocumentOfPage {}

impl DocumentOfPage {
    fn of_document(document: Option<&CppDocument>, writer: &mut Writer<'_>) -> Self {
        if document.map(CppDocument::as_ptr) != Some(PageWriter::of(writer).document.as_ptr()) {
            writer.refuse("an observer or a media query list of another document");
        }
        Self {}
    }
}

impl StandsFor<CppDocument> for DocumentOfPage {
    fn of(document: &CppDocument, writer: &mut Writer<'_>) -> Self {
        Self::of_document(Some(document), writer)
    }

    fn into_field(self, loader: &mut Loader<'_>) -> Result<CppDocument, Refusal> {
        Ok(PageLoader::of(loader).document.clone())
    }
}

impl StandsFor<WeakCppDocument> for DocumentOfPage {
    fn of(document: &WeakCppDocument, writer: &mut Writer<'_>) -> Self {
        Self::of_document(document.get().as_ref(), writer)
    }

    fn into_field(self, loader: &mut Loader<'_>) -> Result<WeakCppDocument, Refusal> {
        let page = PageLoader::of(loader);
        Ok(page.document.downgrade(page.vm))
    }
}

#[derive(Snapshot)]
pub(crate) struct ElementOrDocumentOfPage {
    #[snapshot("node")]
    node: ReferenceToNode,
}

impl StandsFor<CppCell> for ElementOrDocumentOfPage {
    fn of(root: &CppCell, _: &mut Writer<'_>) -> Self {
        Self {
            node: reference_to_node(root),
        }
    }

    fn into_field(self, _: &mut Loader<'_>) -> Result<CppCell, Refusal> {
        let ReferenceToNode(root) = self.node;
        if !root.is_element() && !root.is_document() {
            return Err(Refusal::damaged(
                "the root of an observer is neither an element nor the document",
            ));
        }
        Ok(CppCell::of_node(root.cell()))
    }
}

#[derive(Snapshot)]
pub(crate) struct SavedMargins {
    #[snapshot("margins")]
    margins: Vec<(f64, bool)>,
}

impl StandsFor<[IntersectionObserverMargin; 4]> for SavedMargins {
    fn of(margins: &[IntersectionObserverMargin; 4], _: &mut Writer<'_>) -> Self {
        Self {
            margins: margins
                .iter()
                .map(|&IntersectionObserverMargin { value, is_percentage }| (value, is_percentage))
                .collect(),
        }
    }

    fn into_field(self, _: &mut Loader<'_>) -> Result<[IntersectionObserverMargin; 4], Refusal> {
        let margins: [(f64, bool); 4] = self
            .margins
            .try_into()
            .map_err(|_| Refusal::damaged("an IntersectionObserver needs four margins"))?;
        Ok(margins.map(|(value, is_percentage)| IntersectionObserverMargin { value, is_percentage }))
    }
}

fn reference_to_node(node: &CppCell) -> ReferenceToNode {
    ReferenceToNode(as_node(header(node.non_null())).expect("observers have only nodes as their roots and targets"))
}

fn restored_target(page: &PageLoader<'_>, ReferenceToNode(target): ReferenceToNode) -> Result<WeakCppCell, Refusal> {
    if !target.is_element() {
        return Err(Refusal::damaged("the target of an observer is not an element"));
    }
    Ok(WeakCppCell::new(page.vm, &CppCell::of_node(target.cell())))
}

#[derive(Snapshot)]
pub(crate) struct SavedIntersectionObservations {
    #[snapshot("observations")]
    observations: Vec<SavedIntersectionObservation>,
}

#[derive(Snapshot)]
struct SavedIntersectionObservation {
    #[snapshot("target")]
    target: ReferenceToNode,
    #[snapshot("previousThresholdIndex")]
    previous_threshold_index: Option<usize>,
    #[snapshot("previousIsIntersecting")]
    previous_is_intersecting: bool,
}

impl StandsFor<Vec<ObservationTarget>> for SavedIntersectionObservations {
    fn of(targets: &Vec<ObservationTarget>, _: &mut Writer<'_>) -> Self {
        let observations = targets
            .iter()
            .filter_map(|observation| {
                let ObservationTarget {
                    target,
                    previous_threshold_index,
                    previous_is_intersecting,
                    first_rendering_update: _,
                } = observation;
                Some(SavedIntersectionObservation {
                    target: reference_to_node(&target.get()?),
                    previous_threshold_index: *previous_threshold_index,
                    previous_is_intersecting: *previous_is_intersecting,
                })
            })
            .collect();
        Self { observations }
    }

    fn into_field(self, loader: &mut Loader<'_>) -> Result<Vec<ObservationTarget>, Refusal> {
        let page = PageLoader::of(loader);
        let first_rendering_update = first_rendering_update(Some(&page.document));
        self.observations
            .into_iter()
            .map(|observation| {
                Ok(ObservationTarget {
                    target: restored_target(page, observation.target)?,
                    previous_threshold_index: observation.previous_threshold_index,
                    previous_is_intersecting: observation.previous_is_intersecting,
                    first_rendering_update,
                })
            })
            .collect()
    }
}

#[derive(Snapshot)]
pub(crate) struct SavedResizeObservations {
    #[snapshot("observations")]
    observations: Vec<SavedResizeObservation>,
}

#[derive(Snapshot)]
struct SavedResizeObservation {
    #[snapshot("target")]
    target: ReferenceToNode,
    #[snapshot("observed box")]
    observed_box: ResizeObserverBoxOptions,
    #[snapshot("last reported inline size")]
    last_reported_inline_size: f64,
    #[snapshot("last reported block size")]
    last_reported_block_size: f64,
}

impl StandsFor<Vec<Rc<ResizeObservation>>> for SavedResizeObservations {
    fn of(targets: &Vec<Rc<ResizeObservation>>, _: &mut Writer<'_>) -> Self {
        let observations = targets
            .iter()
            .filter_map(|observation| {
                let size = observation.last_reported_size();
                Some(SavedResizeObservation {
                    target: reference_to_node(&observation.target()?),
                    observed_box: observation.observed_box(),
                    last_reported_inline_size: size.inline_size,
                    last_reported_block_size: size.block_size,
                })
            })
            .collect();
        Self { observations }
    }

    fn into_field(self, loader: &mut Loader<'_>) -> Result<Vec<Rc<ResizeObservation>>, Refusal> {
        let page = PageLoader::of(loader);
        let first_rendering_update = first_rendering_update_to_gather(&page.document);
        self.observations
            .into_iter()
            .map(|saved| {
                let observation = ResizeObservation::new(restored_target(page, saved.target)?, saved.observed_box);
                observation.set_last_reported_size(BoxSize {
                    inline_size: saved.last_reported_inline_size,
                    block_size: saved.last_reported_block_size,
                });
                observation.set_first_rendering_update_to_gather(first_rendering_update);
                Ok(Rc::new(observation))
            })
            .collect()
    }
}

#[derive(Snapshot)]
pub(crate) struct ArrayOfMainWorld {
    #[snapshot("array")]
    array: Option<StoredValue>,
}

impl StandsFor<WorldArrays> for ArrayOfMainWorld {
    fn of(arrays: &WorldArrays, _: &mut Writer<'_>) -> Self {
        Self {
            array: arrays.array_of_main_world(),
        }
    }

    fn into_field(self, loader: &mut Loader<'_>) -> Result<WorldArrays, Refusal> {
        let arrays = WorldArrays::default();
        if let Some(array) = self.array {
            let page = PageLoader::of(loader);
            arrays.restore_array_of_realm(page.vm, page.realm, array);
        }
        Ok(arrays)
    }
}

#[derive(Snapshot)]
pub(crate) struct CreationIndex(#[snapshot("index")] u64);

impl StandsFor<u64> for CreationIndex {
    fn of(index: &u64, _: &mut Writer<'_>) -> Self {
        Self(*index)
    }

    fn into_field(self, loader: &mut Loader<'_>) -> Result<u64, Refusal> {
        note_creation_index_of_loaded_observer(PageLoader::of(loader).vm, self.0);
        Ok(self.0)
    }
}
