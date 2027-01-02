/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The classic scripts and module scripts of the page, see
//! https://html.spec.whatwg.org/multipage/webappapis.html#concept-script. None of them runs again, but a later import()
//! can be the first to run a module that was only preloaded.

use core::ffi::c_void;
use core::ptr::NonNull;

use ak::Utf16String;
use libjs_rust::api::snapshot::{KindWithHead, header, next_cell};
use libjs_rust::api::{CellHeader, Gc, ScriptOrModule};
use libsnapshot_rust::{
    AnyCell, Kind, Loader, Refusal, Rule, Snapshot, SnapshotField, SnapshotInParts, StandsFor, Wire, Writer,
};
use liburl_rust::{BasicParseOptions, Url, basic_parse};

use super::{PageLoader, PageWriter, SavedCell, is_cpp_cell, kind_of, name_of_cell, write_reference};
use crate::bindings::cpp_cell::CppCell;
use crate::bindings::world::StoredValue;
use crate::fetch::infrastructure::http::requests::ParserMetadata;
use crate::fetch::request::{ReferrerPolicy, RequestCredentials, RequestPriority};
use crate::html::exception_reporting::{script_filename, script_has_muted_errors};
use crate::html::fetching::{base_url_of_script, settings_object_of_script};
use crate::html::script_fetch_options::ScriptFetchOptions;
use crate::html::scripts::{allocate_a_classic_script, allocate_a_module_script, javascript_state_of};

static CLASSIC_SCRIPT: Kind = kind_of::<SavedScript>();
static MODULE_SCRIPT: Kind = Kind {
    name: "ModuleScript",
    make: |loader| next_cell(loader, &MODULE_SCRIPT),
    ..kind_of::<SavedScript>()
};

/// NB: These are what C++ has of a script, which it gets as it is made.
pub(super) const CLASSIC_SCRIPT_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &CLASSIC_SCRIPT,
    write_head: |cell, _, output| {
        let script = SavedScript::cell_from(cell.as_non_null().cast());
        let base_url = base_url_of_script(script).expect("a classic script has a base URL");
        output.name(base_url.as_str());
        output.text(script_filename(script).as_units());
        output.boolean(script_has_muted_errors(script));
    },
    make: |loader, input| {
        let page = PageLoader::of_realm_loader(loader);
        let base_url = base_url_from(input.name()?)?;
        let (filename, muted_errors) = (input.text()?, input.boolean()?);
        let settings = page.document.relevant_settings_object();
        let script = allocate_a_classic_script(&settings, &base_url, &filename, muted_errors);
        Ok(header(script.non_null().cast()))
    },
};

pub(super) const MODULE_SCRIPT_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &MODULE_SCRIPT,
    write_head: |cell, _, output| {
        let script = SavedScript::cell_from(cell.as_non_null().cast());
        let base_url = base_url_of_script(script);
        output.boolean(base_url.is_some());
        if let Some(base_url) = base_url {
            output.name(base_url.as_str());
        }
        output.text(script_filename(script).as_units());
    },
    make: |loader, input| {
        let page = PageLoader::of_realm_loader(loader);
        let base_url = match input.boolean()? {
            true => Some(base_url_from(input.name()?)?),
            false => None,
        };
        let settings = page.document.relevant_settings_object();
        let script = allocate_a_module_script(&settings, base_url.as_ref(), &input.text()?);
        Ok(header(script.non_null().cast()))
    },
};

fn base_url_from(serialization: &str) -> Result<Url, Refusal> {
    basic_parse(serialization, BasicParseOptions::new())
        .ok_or_else(|| Refusal::damaged("the base URL of a script is none"))
}

/// The kind of the script, or none for any other cell.
fn kind_of_script(cell: Gc<CellHeader>) -> Option<&'static Kind> {
    if !is_cpp_cell(cell) {
        return None;
    }
    let name = name_of_cell(cell);
    [&CLASSIC_SCRIPT, &MODULE_SCRIPT]
        .into_iter()
        .find(|kind| kind.name == name)
}

pub(super) fn is_script(cell: Gc<CellHeader>) -> bool {
    kind_of_script(cell).is_some()
}

pub(super) fn rule_of(page: &PageWriter<'_>, script: Gc<CellHeader>) -> Rule {
    match settings_object_of_script(script.as_non_null().cast()).realm() == page.realm {
        true => Rule::Written(kind_of_script(script).expect("the cell is a script")),
        false => Rule::Refused("a script of another window"),
    }
}

#[derive(Snapshot)]
pub(crate) struct SavedScript {
    #[snapshot("record")]
    pub(crate) record: ScriptOrModule,
    #[snapshot("parse error")]
    pub(crate) parse_error: StoredValue,
    #[snapshot("position of the parse error")]
    pub(crate) parse_error_position: Option<(u32, u32)>,
    #[snapshot("error to rethrow")]
    pub(crate) error_to_rethrow: StoredValue,
    #[snapshot("fetch options")]
    pub(crate) fetch_options: SavedScriptFetchOptions,
}

/// https://html.spec.whatwg.org/multipage/webappapis.html#script-fetch-options
#[derive(Snapshot)]
pub(crate) struct SavedScriptFetchOptions {
    #[snapshot("cryptographic nonce")]
    pub(crate) cryptographic_nonce: Utf16String,
    #[snapshot("integrity metadata")]
    pub(crate) integrity_metadata: Utf16String,
    #[snapshot("parser-inserted")]
    pub(crate) is_parser_inserted: bool,
    #[snapshot("credentials mode")]
    pub(crate) credentials_mode: RequestCredentials,
    #[snapshot("referrer policy")]
    pub(crate) referrer_policy: ReferrerPolicy,
    #[snapshot("render-blocking")]
    pub(crate) render_blocking: bool,
    #[snapshot("fetch priority")]
    pub(crate) fetch_priority: RequestPriority,
}

impl SavedScriptFetchOptions {
    pub(crate) fn of(options: &ScriptFetchOptions) -> Self {
        Self {
            cryptographic_nonce: options.cryptographic_nonce.clone(),
            integrity_metadata: options.integrity_metadata.clone(),
            is_parser_inserted: options.parser_metadata == ParserMetadata::ParserInserted,
            credentials_mode: options.credentials_mode,
            referrer_policy: options.referrer_policy,
            render_blocking: options.render_blocking,
            fetch_priority: options.fetch_priority,
        }
    }

    pub(crate) fn to_options(&self) -> ScriptFetchOptions {
        ScriptFetchOptions {
            cryptographic_nonce: self.cryptographic_nonce.clone(),
            integrity_metadata: self.integrity_metadata.clone(),
            parser_metadata: match self.is_parser_inserted {
                true => ParserMetadata::ParserInserted,
                false => ParserMetadata::NotParserInserted,
            },
            credentials_mode: self.credentials_mode,
            referrer_policy: self.referrer_policy,
            render_blocking: self.render_blocking,
            fetch_priority: self.fetch_priority,
        }
    }
}

impl SavedCell for SavedScript {
    const NAME: &'static str = "ClassicScript";
    type Cell = NonNull<c_void>;

    fn cell_from(cell: AnyCell) -> Self::Cell {
        cell.cast()
    }

    fn refuse_what_files_lack(script: Self::Cell, _: &PageWriter<'_>, writer: &mut Writer<'_>) {
        javascript_state_of(script).refuse_what_files_lack(writer);
    }

    fn of(script: Self::Cell, _: &PageWriter<'_>) -> Self {
        Self::of(script)
    }

    fn make(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
        next_cell(loader, &CLASSIC_SCRIPT)
    }

    fn restore(self, script: Self::Cell, page: &PageLoader<'_>) -> Result<(), Refusal> {
        let kind_with_record = match self.record {
            ScriptOrModule::Empty => None,
            ScriptOrModule::Script(_) => Some(&CLASSIC_SCRIPT),
            ScriptOrModule::Module(_) => Some(&MODULE_SCRIPT),
        };
        if kind_with_record.is_some_and(|kind| Some(kind) != kind_of_script(header(script.cast()))) {
            return Err(Refusal::damaged("a script has the record of another kind of script"));
        }
        self.restore(page.vm, script);
        Ok(())
    }
}

/// A script, in place of its cell.
pub(crate) struct ReferenceToScript(pub(crate) CppCell);

impl StandsFor<CppCell> for ReferenceToScript {
    fn of(script: &CppCell, _: &mut Writer<'_>) -> Self {
        Self(script.clone())
    }

    fn into_field(self, _: &mut Loader<'_>) -> Result<CppCell, Refusal> {
        Ok(self.0)
    }
}

impl SnapshotField for ReferenceToScript {
    fn wire() -> Wire {
        Wire::Reference
    }

    fn write(&self, writer: &mut Writer<'_>) {
        write_reference(header(self.0.non_null().cast()), writer);
    }

    fn read(loader: &mut Loader<'_>) -> Result<Self, Refusal> {
        let (script, _) = loader.read_reference()?;
        if !is_script(header(script)) {
            return Err(Refusal::damaged("a reference to a script leads to something else"));
        }
        // SAFETY: The script is a live cell of C++.
        Ok(Self(unsafe { CppCell::from_raw(script.as_ptr().cast()) }))
    }
}
