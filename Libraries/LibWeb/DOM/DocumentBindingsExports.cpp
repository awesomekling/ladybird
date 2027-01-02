/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/DOM/Event.h>
#include <LibWeb/HTML/CustomElements/CustomElementRegistry.h>
#include <LibWeb/HTML/WindowProxy.h>
#include <LibWeb/WebIDL/Promise.h>

// NB: The engine functions that the Rust bindings of the members of Document that read or change the state of the
//     document that C++ keeps call, see Bindings/Rust/src/dom/document.rs.

namespace Web::DOM {

extern "C" {

// Called by Bindings/Rust/src/dom/document.rs.
GC::ForeignCell* web_dom_document_font_computer(Document*);
// Called by Bindings/Rust/src/html/script_registry.rs.
HTML::RustScriptSources** web_dom_document_script_sources(Document*);
// Called by Bindings/Rust/src/html/devtools_console.rs.
GC::ForeignCell* web_dom_document_devtools_console(Document*);
void web_dom_document_set_devtools_console(Document*, GC::ForeignCell&);
// Called by Bindings/Rust/src/clipboard/clipboard.rs.
bool web_clipboard_access_granted_by_embedder(Document*, bool write);

GC::ForeignCell* web_dom_document_font_computer(Document* document)
{
    return &document->font_computer();
}

HTML::RustScriptSources** web_dom_document_script_sources(Document* document)
{
    return &document->script_sources();
}

GC::ForeignCell* web_dom_document_devtools_console(Document* document)
{
    return document->devtools_console().ptr();
}

void web_dom_document_set_devtools_console(Document* document, GC::ForeignCell& devtools_console)
{
    document->set_devtools_console(devtools_console);
}

bool web_clipboard_access_granted_by_embedder(Document* document, bool write)
{
    auto access = document->clipboard_access_granted_by_embedder();
    return write ? access.write : access.read;
}
}

}
