/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The JavaScript sources of the scripts that a document has run, which DevTools reads, finds the positions to set
//! breakpoints at in, and sets breakpoints in, and the source of the document itself, which inline scripts are part of.

use std::cell::{OnceCell, RefCell};
use std::ffi::c_void;
use std::rc::Rc;

use ak::Utf16String;
use libipc_rust::url::Url as WireUrl;
use libjs_rust::api::{ProgramType, SourceCode, Vm, breakpoint_positions_for_source};
use liburl_rust::{BasicParseOptions, basic_parse};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_directory::unique_id_of;

use crate::bindings::world::on_main_thread;
use crate::dom::document::{CppDocument, document_of};
use crate::ipc_types::web_content_client::messages::DidAddDevtoolsSource;
use crate::ipc_types::{
    Web_HTML_ScriptRegistryContent as ScriptContent, Web_HTML_ScriptRegistryDescription as ScriptDescription,
    Web_HTML_ScriptRegistryIdentifier as ScriptIdentifier, WebView_DebuggerSourcePosition as SourcePosition,
};
use crate::page::state::PageState;

unsafe extern "C" {
    /// The slot of the sources that the document owns, which are null until it has some.
    fn web_dom_document_script_sources(document: *mut c_void) -> *mut *mut c_void;
}

struct RegisteredScript {
    source_code: Rc<SourceCode>,
    program_type: ProgramType,
    /// Whether the script is part of the source of the document.
    is_inline: bool,
    first_line: usize,
    /// Found the first time that DevTools asks for them, see breakpoint_positions().
    breakpoint_positions: OnceCell<Vec<SourcePosition>>,
}

/// The sources of a document.
#[derive(Default)]
pub struct ScriptSources {
    /// The scripts, whose IDs count from 1 in this order.
    scripts: RefCell<Vec<RegisteredScript>>,
    /// The source of the document, as source code, which LibJS compresses while nothing reads it.
    document_source: RefCell<Option<Rc<SourceCode>>>,
}

fn index_of_script(script_id: u64) -> Option<usize> {
    usize::try_from(script_id).ok()?.checked_sub(1)
}

impl ScriptSources {
    fn document_source(&self) -> Option<Rc<SourceCode>> {
        self.document_source.borrow().clone()
    }

    /// The source code of the script, if there is such a script.
    pub(crate) fn source_code(&self, script_id: u64) -> Option<Rc<SourceCode>> {
        let scripts = self.scripts.borrow();
        Some(Rc::clone(&scripts.get(index_of_script(script_id)?)?.source_code))
    }

    /// The source that holds the script, which is that of the document for an inline script.
    pub(crate) fn content(&self, script_id: u64) -> Option<ScriptContent> {
        let scripts = self.scripts.borrow();
        let script = scripts.get(index_of_script(script_id)?)?;
        let source = self
            .document_source()
            .filter(|_| script.is_inline)
            .unwrap_or_else(|| Rc::clone(&script.source_code));
        Some(ScriptContent {
            content_type: script.content_type().into(),
            text: (&source.code()).into(),
        })
    }

    /// The positions that a breakpoint can be set at in the script, sorted and without repeats.
    pub(crate) fn breakpoint_positions(&self, script_id: u64) -> Option<Vec<SourcePosition>> {
        let scripts = self.scripts.borrow();
        let script = scripts.get(index_of_script(script_id)?)?;
        // NB: Function bodies are compiled lazily, so the live executables do not necessarily contain every breakpoint
        //     position. This compiles a copy of the source that needs no VM, once, when DevTools first asks.
        let positions = script.breakpoint_positions.get_or_init(|| {
            breakpoint_positions_for_source(&script.source_code.code(), script.program_type, script.first_line)
                .into_iter()
                // NB: DevTools counts columns from 0.
                .map(|position| SourcePosition {
                    line: position.line,
                    column: position.column.saturating_sub(1),
                })
                .collect()
        });
        Some(positions.clone())
    }
}

impl RegisteredScript {
    fn content_type(&self) -> &'static str {
        if self.is_inline { "text/html" } else { "text/javascript" }
    }

    fn describe(&self, document: &CppDocument, index: usize) -> ScriptDescription {
        let filename = self.source_code.filename();
        let source_length = if self.is_inline {
            let document_source = document.script_sources().document_source();
            document_source.map_or(0, |source| source.length_in_code_units())
        } else {
            self.source_code.length_in_code_units()
        };
        ScriptDescription {
            id: ScriptIdentifier {
                document_id: unique_id_of(on_main_thread(Vm::of_this_thread()), document.cell()),
                script_id: index as u64 + 1,
            },
            url: basic_parse(filename.as_units(), BasicParseOptions::new())
                .map(|url| WireUrl::from_serialization(url.as_str())),
            display_url: filename.into(),
            introduction_type: "scriptElement".into(),
            content_type: self.content_type().into(),
            is_inline_source: self.is_inline,
            source_start_line: self.first_line as u32,
            source_start_column: 0,
            source_length,
        }
    }
}

impl CppDocument {
    pub(crate) fn script_sources(&self) -> &ScriptSources {
        // SAFETY: The document is live, and owns the sources that its slot holds, which only this function sets, and
        //         which it frees when it is destroyed.
        unsafe {
            let slot = web_dom_document_script_sources(self.as_ptr()).cast::<*mut ScriptSources>();
            if (*slot).is_null() {
                *slot = Box::into_raw(Box::default());
            }
            &**slot
        }
    }

    /// The text that the document was parsed from.
    pub(crate) fn source(&self) -> Utf16String {
        let source = self.script_sources().document_source();
        source.map_or_else(Utf16String::default, |source| source.code())
    }

    /// Registers the source code of a script that the document runs, for DevTools.
    // FIXME: Support WebAssembly sources once WebAssembly modules retain their original binary module bytes.
    pub(crate) fn register_script(
        &self,
        source_code: &Rc<SourceCode>,
        program_type: ProgramType,
        is_inline: bool,
        first_line: usize,
    ) {
        let script = RegisteredScript {
            source_code: Rc::clone(source_code),
            program_type,
            is_inline,
            first_line,
            breakpoint_positions: OnceCell::new(),
        };
        let scripts = &self.script_sources().scripts;
        let client = &PageState::of_document(self).client;
        if client.has_active_devtools_client() {
            client.post_to_browser(DidAddDevtoolsSource {
                page_id: client.id(),
                source: script.describe(self, scripts.borrow().len()),
            });
        }
        scripts.borrow_mut().push(script);
    }

    pub(crate) fn descriptions_of_scripts(&self) -> Vec<ScriptDescription> {
        let scripts = self.script_sources().scripts.borrow();
        let describe = |(index, script): (usize, &RegisteredScript)| script.describe(self, index);
        scripts.iter().enumerate().map(describe).collect()
    }

    /// The script whose source code this is, if the document has such a script.
    pub(crate) fn description_of_script(&self, source_code: &Rc<SourceCode>) -> Option<ScriptDescription> {
        let scripts = self.script_sources().scripts.borrow();
        let index = scripts
            .iter()
            .position(|script| Rc::ptr_eq(&script.source_code, source_code))?;
        Some(scripts[index].describe(self, index))
    }
}

/// Records the text that the document was parsed from.
pub(crate) fn set_document_source(document: &NodeCell, source: &Utf16String) {
    let document = document_of(Vm::of_this_thread(), document);
    let source = (!source.is_empty()).then(|| SourceCode::create(Utf16String::default(), source.clone()));
    *document.script_sources().document_source.borrow_mut() = source;
}

/// Frees the sources of a document.
///
/// # Safety
///
/// The sources must be ones that CppDocument::script_sources() made, which nothing uses after this.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn web_html_destroy_script_sources(sources: *mut ScriptSources) {
    // SAFETY: The caller passes sources that were boxed, which it gives up.
    drop(unsafe { Box::from_raw(sources) });
}
