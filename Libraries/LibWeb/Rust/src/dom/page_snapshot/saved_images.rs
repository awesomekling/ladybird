/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! References to the images of a page, which are cells of the bindings, and the list of available images of its document.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libsnapshot_rust::{Loader, Refusal, Snapshot, SnapshotField, Wire, Writer};

use crate::dom::bindings::node;
use crate::dom::node::NodeCell;
use crate::html::decoded_image::DecodedImageDataRef;
use crate::html::image::available_image_key;
use crate::html::image_provider::SharedResourceRequestRef;
use crate::stage::OnMainThread;

/// What files call the two kinds of cells.
pub const DECODED_IMAGE_DATA: &str = "DecodedImageData";
pub const SHARED_RESOURCE_REQUEST: &str = "SharedResourceRequest";

fn read_reference_to(kind: &str, loader: &mut Loader<'_>) -> Result<NonNull<c_void>, Refusal> {
    let (cell, kind_of_cell) = loader.read_reference()?;
    match kind_of_cell.name == kind {
        true => Ok(cell.cast()),
        false => Err(Refusal::damaged("a reference to an image leads to something else")),
    }
}

impl SnapshotField for DecodedImageDataRef {
    fn wire() -> Wire {
        Wire::Reference
    }

    fn write(&self, writer: &mut Writer<'_>) {
        // SAFETY: The image data is live.
        unsafe { writer.write_reference(self.cell().cast()) };
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let cell = read_reference_to(DECODED_IMAGE_DATA, loader)?;
        // SAFETY: The cell is live image data, and pages are loaded on the main thread.
        Ok(unsafe { Self::from_cell(cell) })
    }
}

impl SnapshotField for SharedResourceRequestRef {
    fn wire() -> Wire {
        Wire::Reference
    }

    fn write(&self, writer: &mut Writer<'_>) {
        // SAFETY: The request is live.
        unsafe { writer.write_reference(self.cell().cast()) };
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let cell = read_reference_to(SHARED_RESOURCE_REQUEST, loader)?;
        // SAFETY: The cell is a live request.
        Ok(unsafe { Self::from_cell(cell) })
    }
}

/// https://html.spec.whatwg.org/multipage/images.html#list-of-available-images
#[derive(Snapshot)]
pub struct SavedListOfAvailableImages {
    /// The one that was used last comes last.
    #[snapshot("images")]
    pub(crate) images: Vec<SavedAvailableImage>,
}

/// An image in the list. Its key also has the origin of the document, if the request had a CORS mode.
#[derive(Snapshot)]
pub(crate) struct SavedAvailableImage {
    #[snapshot("URL")]
    pub(crate) url: Utf16String,
    #[snapshot("crossorigin state")]
    pub(crate) cors_setting: u8,
    #[snapshot("image")]
    pub(crate) image_data: DecodedImageDataRef,
    #[snapshot("ignores higher-layer caching")]
    pub(crate) ignores_higher_layer_caching: bool,
}

impl SavedListOfAvailableImages {
    pub fn of(cx: impl OnMainThread, document: &NodeCell) -> Self {
        let document = node(cx, document);
        let images = document.document_core().available_images();
        Self {
            images: images.with(|images| images.in_order_of_last_use()),
        }
    }

    pub fn restore(self, cx: impl OnMainThread, document: &NodeCell) {
        let document = node(cx, document);
        for image in self.images {
            let key = available_image_key(image.url, image.cors_setting, document);
            let images = document.document_core().available_images();
            images.with(|images| images.add(key, image.image_data, image.ignores_higher_layer_caching));
        }
    }
}
