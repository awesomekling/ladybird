/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! What a file has of an img element. A loaded page has the images that it had, so none of them loads once more, and no
//! event says that one has.

use std::rc::Rc;

use ak::Utf16String;
use libsnapshot_rust::{Refusal, SavedFlags, Snapshot, SnapshotFlags};

use super::*;

#[derive(Snapshot)]
pub struct SavedImageElement {
    #[snapshot("flags")]
    pub(super) flags: SavedFlags<ImageFlags>,
    /// https://html.spec.whatwg.org/multipage/images.html#last-selected-source
    #[snapshot("last selected source")]
    pub(super) last_selected_source: Option<Utf16String>,
    #[snapshot("current request")]
    pub(super) current_request: Option<SavedImageRequest>,
    #[snapshot("pending request")]
    pub(super) pending_request: Option<SavedImageRequest>,
    /// Whether the element has lazy load resumption steps, which fetch the image of the request that it made last.
    #[snapshot("waits to come into view")]
    pub(super) waits_to_come_into_view: bool,
    /// https://html.spec.whatwg.org/multipage/images.html#last-auto-sizes-width
    #[snapshot("last auto-sizes width")]
    pub(super) last_auto_sizes_width: Option<i32>,
}

/// https://html.spec.whatwg.org/multipage/images.html#image-request
#[derive(Snapshot)]
pub(super) struct SavedImageRequest {
    /// An IMAGE_REQUEST_STATE_*.
    #[snapshot("state")]
    pub(super) state: u8,
    #[snapshot("current URL")]
    pub(super) current_url: Utf16String,
    /// NB: This is not always that of the shared resource request, as the list of available images can have it from an
    ///     earlier one.
    #[snapshot("image data")]
    pub(super) image_data: Option<DecodedImageDataRef>,
    #[snapshot("current pixel density")]
    pub(super) current_pixel_density: f32,
    #[snapshot("shared resource request")]
    pub(super) shared_resource_request: Option<SharedResourceRequestRef>,
    #[snapshot("was aborted")]
    pub(super) was_aborted: bool,
}

#[derive(SnapshotFlags)]
#[repr(u8)]
pub(super) enum ImageFlags {
    #[snapshot("has resumed lazy loading")]
    HasResumedLazyLoading = IMAGE_HAS_RESUMED_LAZY_LOADING,
    #[snapshot(waits_for = "an image that is to load")]
    IsRetiringLazyLoadContinuation = IMAGE_IS_RETIRING_LAZY_LOAD_CONTINUATION,
    #[snapshot(waits_for = "an image that is to load")]
    UpdateQueued = IMAGE_UPDATE_QUEUED,
    #[snapshot(made_again = "never set, as the document of an image is not saved")]
    ShowsAtNaturalSize = IMAGE_SHOWS_AT_NATURAL_SIZE,
    #[snapshot(refused = "a picture element")]
    IsChildOfPicture = IMAGE_IS_CHILD_OF_PICTURE,
    #[snapshot(waits_for = "a page that is loaded from its file")]
    IsToGetRequestsFromFile = IMAGE_IS_TO_GET_REQUESTS_FROM_FILE,
}

impl SavedImageRequest {
    fn of(request: &ImageRequest) -> Self {
        Self {
            state: request.state(),
            current_url: request.current_url(),
            image_data: request.image_data(),
            current_pixel_density: request.current_pixel_density(),
            shared_resource_request: request.shared_resource_request(),
            was_aborted: request.was_aborted.get(),
        }
    }

    fn make(self, core: &ImageCore) -> Result<Rc<ImageRequest>, Refusal> {
        const STATES: [u8; 4] = [
            IMAGE_REQUEST_STATE_UNAVAILABLE,
            IMAGE_REQUEST_STATE_PARTIALLY_AVAILABLE,
            IMAGE_REQUEST_STATE_COMPLETELY_AVAILABLE,
            IMAGE_REQUEST_STATE_BROKEN,
        ];
        if !STATES.contains(&self.state) {
            return Err(Refusal::damaged("an image request has no such state"));
        }
        let request = core.new_request();
        request.set_state(self.state);
        request.current_url.replace(self.current_url);
        request.set_image_data(self.image_data);
        request.current_pixel_density.set(self.current_pixel_density);
        request.shared_resource_request.set(self.shared_resource_request);
        request.was_aborted.set(self.was_aborted);
        Ok(request)
    }
}

impl ImageCore {
    /// The request that the element made last.
    fn newest_request(&self) -> Option<Rc<ImageRequest>> {
        self.pending_request().or_else(|| self.current_request_if_made())
    }
}

/// Has `element`, which is new, get its attributes and its place in the tree without loading an image.
pub fn expect_requests_from_file(cx: impl OnMainThread, element: &NodeCell) -> Result<(), Refusal> {
    let (_, element) = main_thread_and_node(cx, element);
    if element.class_id() != NodeClassId::HTMLImageElement {
        return Err(Refusal::damaged("a state of an img element in another element"));
    }
    image_core(&element).set(IMAGE_IS_TO_GET_REQUESTS_FROM_FILE, true);
    Ok(())
}

impl SavedImageElement {
    pub(crate) fn of(element: NodeRef) -> Option<Self> {
        if element.class_id() != NodeClassId::HTMLImageElement {
            return None;
        }
        let core = image_core(&element);
        Some(Self {
            flags: SavedFlags::new(core.flags.get()),
            last_selected_source: core.last_selected_source.borrow().clone(),
            current_request: core.current_request_if_made().as_deref().map(SavedImageRequest::of),
            pending_request: core.pending_request().as_deref().map(SavedImageRequest::of),
            waits_to_come_into_view: has_lazy_load_resumption_steps(element),
            last_auto_sizes_width: core.last_auto_sizes_width.get().map(CssPixels::raw_value),
        })
    }

    pub fn waits_to_come_into_view(&self) -> bool {
        self.waits_to_come_into_view
    }

    /// Gives `element`, which has joined its tree, its requests. Runs no script.
    pub fn restore(self, cx: impl OnMainThread, element: &NodeCell) -> Result<(), Refusal> {
        let (mut main_thread, element) = may_run_script_and_node(cx, element);
        let image = image_of(element);
        let core = image.core;
        core.set(IMAGE_IS_TO_GET_REQUESTS_FROM_FILE, false);
        self.flags.put_into(&core.flags);
        core.last_selected_source.replace(self.last_selected_source);
        core.last_auto_sizes_width
            .set(self.last_auto_sizes_width.map(CssPixels::from_raw));
        let make = |request: Option<SavedImageRequest>| request.map(|request| request.make(core)).transpose();
        core.current_request.replace(make(self.current_request)?);
        core.pending_request.replace(make(self.pending_request)?);
        image.register_with_decoded_image_data();
        image.image_data_changed(&mut main_thread);
        Ok(())
    }
}

/// Has the img element of a page that is back load its image once it comes into view, if it waited for that, and choose
/// another source if the page came back to an environment where another one fits better.
pub fn go_on_after_loading_page(
    cx: impl OnMainThread,
    element: &NodeCell,
    waits_to_come_into_view: bool,
) -> Result<(), Refusal> {
    let (mut main_thread, element) = may_run_script_and_node(cx, element);
    let main_thread = &mut main_thread;
    let image = image_of(element);
    note_viewport_size(element);
    if waits_to_come_into_view {
        let Some(request) = image
            .core
            .newest_request()
            .filter(|request| request.shared_resource_request().is_some())
        else {
            return Err(Refusal::damaged("an image that waits to come into view has no request"));
        };
        defer_fetching_the_image_of(main_thread, image, &request);
    }
    if uses_srcset_or_picture(main_thread, element) {
        queue_reaction_to_changes_in_the_environment(main_thread, element);
    }
    Ok(())
}

/// Step 28 of "update the image data", for a request that the element has already.
/// https://html.spec.whatwg.org/multipage/images.html#update-the-image-data
fn defer_fetching_the_image_of(main_thread: &mut MayRunScript<'_>, image: Image<'_>, request: &ImageRequest) {
    let flags = match uses_srcset_or_picture(main_thread, image.img) {
        true => IMAGE_CONTINUATION_INITIATOR_IS_IMAGESET,
        false => 0,
    };
    let mut state = ImageContinuationState::new(image.core.update_the_image_data_count.get(), flags);
    state.image_request = request.serial();
    state.shared_resource_request = request.shared_resource_request();
    state.document = Some(image.img.document());
    state.url = request.current_url();
    // NB: The base URL of the document can have changed since the source was selected.
    state.selected_source = request.current_url();
    state.cors_setting = image.core.cors_setting.get();
    image.queue(main_thread, ImageContinuation::DeferFetchingTheImage, state);
    start_intersection_observing_a_lazy_loading_element(main_thread, image.img);
}
