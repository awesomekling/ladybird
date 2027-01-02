/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The images of a page. Whatever shows an image shares its decoded data and the request that got it with all others that
//! show it, so a file has each of them once. An image is in the file as the file that it was decoded from.

use ak::Utf16String;
use libjs_rust::api::snapshot::{KindWithHead, header, next_cell};
use libjs_rust::api::{CellHeader, Gc};
use libsnapshot_rust::stream::{ByteReader, ByteWriter};
use libsnapshot_rust::{AnyCell, Kind, Loader, Refusal, Rule, Snapshot, SnapshotInParts, Writer};
use liburl_rust::url::{BasicParseOptions, basic_parse};
use libweb_rust::dom::page_snapshot::saved_images::{DECODED_IMAGE_DATA, SHARED_RESOURCE_REQUEST};
use libweb_rust::html::decoded_image::DecodedImageDataRef;

use super::{PageLoader, PageWriter, SavedCell, kind_of};
use crate::html::decoded_image_data::{DataRef, ImageToDecode, as_image_data};
use crate::html::shared_resource_request::{RequestRef, SharedResourceRequest, State, as_shared_resource_request};

static IMAGE_DATA: Kind = kind_of::<SavedImageData>();
static IMAGE_REQUEST: Kind = kind_of::<SavedSharedResourceRequest>();

pub(super) fn rule_of(page: &PageWriter<'_>, cell: Gc<CellHeader>) -> Option<Rule> {
    if as_image_data(cell).is_some() {
        return Some(Rule::Written(&IMAGE_DATA));
    }
    let request = as_shared_resource_request(cell)?;
    Some(match request.document().as_ptr() == page.document.as_ptr() {
        true => Rule::Written(&IMAGE_REQUEST),
        false => Rule::Refused("an image that another document asked for"),
    })
}

pub(super) const IMAGE_DATA_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &IMAGE_DATA,
    write_head: |cell, _, output| {
        let image = as_image_data(cell).expect("rule_of() gives this kind to no other cell");
        // NB: The record refuses the page if there is none.
        write_image(image.image_to_decode(), output);
    },
    make: |loader, input| {
        let page = PageLoader::of_realm_loader(loader);
        let image = read_image(input)?;
        let image = page.beside_the_page(|| image.decode(page.vm, &page.document));
        let image = image.ok_or_else(|| Refusal::damaged("an image that can't be decoded"))?;
        Ok(header(image.cell().cast()))
    },
};

pub(super) const IMAGE_REQUEST_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &IMAGE_REQUEST,
    write_head: |cell, _, output| {
        let request = as_shared_resource_request(cell).expect("rule_of() gives this kind to no other cell");
        request.write_key(output);
    },
    make: |loader, input| {
        let page = PageLoader::of_realm_loader(loader);
        Ok(SharedResourceRequest::create_with_key_from(page.vm, &page.document, input)?.upcast())
    },
};

mod type_of_image {
    pub(super) const NONE: u8 = 0;
    pub(super) const STILL: u8 = 1;
    pub(super) const ANIMATED: u8 = 2;
    pub(super) const SVG: u8 = 3;
}

fn write_image(image: Option<ImageToDecode>, output: &mut ByteWriter) {
    match image {
        None => output.byte(type_of_image::NONE),
        Some(ImageToDecode::Still {
            file,
            natural_size: (width, height),
            can_decode_at_reduced_sizes,
        }) => {
            output.byte(type_of_image::STILL);
            output.signed(width.into());
            output.signed(height.into());
            output.boolean(can_decode_at_reduced_sizes);
            output.length_and_bytes(&file);
        }
        Some(ImageToDecode::Animated {
            file,
            frame_durations,
            loop_count,
        }) => {
            output.byte(type_of_image::ANIMATED);
            output.unsigned(frame_durations.len() as u64);
            frame_durations
                .iter()
                .for_each(|&duration| output.unsigned(duration.into()));
            output.unsigned(loop_count.into());
            output.length_and_bytes(&file);
        }
        Some(ImageToDecode::Svg { file, url }) => {
            output.byte(type_of_image::SVG);
            output.name(url.as_str());
            output.length_and_bytes(&file);
        }
    }
}

fn read_image(input: &mut ByteReader<'_>) -> Result<ImageToDecode, Refusal> {
    let size = |input: &mut ByteReader<'_>| {
        let size = i32::try_from(input.signed()?).ok().filter(|size| *size > 0);
        size.ok_or_else(|| Refusal::damaged("no image has such a size"))
    };
    Ok(match input.byte()? {
        type_of_image::STILL => ImageToDecode::Still {
            natural_size: (size(input)?, size(input)?),
            can_decode_at_reduced_sizes: input.boolean()?,
            file: input.length_and_bytes()?.to_vec(),
        },
        type_of_image::ANIMATED => ImageToDecode::Animated {
            frame_durations: (0..input.count()?).map(|_| input.index()).collect::<Result<_, _>>()?,
            loop_count: input.index()?,
            file: input.length_and_bytes()?.to_vec(),
        },
        type_of_image::SVG => ImageToDecode::Svg {
            url: basic_parse(input.name()?, BasicParseOptions::new())
                .ok_or_else(|| Refusal::damaged("the URL of an image is none"))?,
            file: input.length_and_bytes()?.to_vec(),
        },
        _ => return Err(Refusal::damaged("an image has no type")),
    })
}

/// What a file has of image data besides the image.
#[derive(Snapshot)]
struct SavedImageData {
    #[snapshot("is CORS-cross-origin")]
    is_cors_cross_origin: bool,
}

impl SavedCell for SavedImageData {
    const NAME: &'static str = DECODED_IMAGE_DATA;
    type Cell = DataRef;

    fn cell_from(cell: AnyCell) -> DataRef {
        as_image_data(header(cell)).expect("rule_of() gives this kind to no other cell")
    }

    fn refuse_what_files_lack(image: DataRef, _: &PageWriter<'_>, writer: &mut Writer<'_>) {
        if image.image_to_decode().is_none() {
            writer.refuse("an image whose file is gone");
        }
    }

    fn of(image: DataRef, _: &PageWriter<'_>) -> Self {
        Self {
            is_cors_cross_origin: image.is_cors_cross_origin(),
        }
    }

    fn make(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
        next_cell(loader, &IMAGE_DATA)
    }

    fn restore(self, image: DataRef, _: &PageLoader<'_>) -> Result<(), Refusal> {
        image.set_is_cors_cross_origin(self.is_cors_cross_origin);
        Ok(())
    }
}

/// What a file has of a request besides its key. One that fetches makes the page wait.
#[derive(Snapshot)]
pub(crate) struct SavedSharedResourceRequest {
    #[snapshot("state")]
    pub(crate) state: State,
    #[snapshot("image data")]
    pub(crate) image_data: Option<DecodedImageDataRef>,
    #[snapshot("MIME type of the image")]
    pub(crate) image_mime_type: Option<Utf16String>,
}

impl SavedCell for SavedSharedResourceRequest {
    const NAME: &'static str = SHARED_RESOURCE_REQUEST;
    type Cell = RequestRef;

    fn cell_from(cell: AnyCell) -> RequestRef {
        as_shared_resource_request(header(cell)).expect("rule_of() gives this kind to no other cell")
    }

    fn refuse_what_files_lack(request: RequestRef, _: &PageWriter<'_>, writer: &mut Writer<'_>) {
        (**request).refuse_what_files_lack(writer);
    }

    fn of(request: RequestRef, _: &PageWriter<'_>) -> Self {
        Self::of(request)
    }

    fn make(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
        next_cell(loader, &IMAGE_REQUEST)
    }

    fn restore(self, request: RequestRef, _: &PageLoader<'_>) -> Result<(), Refusal> {
        self.restore(request)
    }
}
