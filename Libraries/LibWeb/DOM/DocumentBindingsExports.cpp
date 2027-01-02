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

GC::ForeignCell* web_dom_document_font_computer(Document* document)
{
    return &document->font_computer();
}
}

}
