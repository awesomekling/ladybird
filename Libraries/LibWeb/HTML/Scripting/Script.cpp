/*
 * Copyright (c) 2021-2023, Andreas Kling <andreas@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibWeb/DOM/Document.h>
#include <LibWeb/HTML/Scripting/ClassicScript.h>
#include <LibWeb/HTML/Scripting/Environments.h>
#include <LibWeb/HTML/Scripting/Script.h>
#include <LibWeb/Page/Page.h>

namespace Web::HTML {

GC_DEFINE_ALLOCATOR(Script);

extern "C" {
// Defined in Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs.
bool web_html_script_has_error_to_rethrow(Script const&);
FlatPtr web_html_script_error_to_rethrow_description(Script const&);

// Called by the Rust bindings, in Libraries/LibWeb/Bindings/Rust/src/html/scripts.rs and
// Libraries/LibWeb/Bindings/Rust/src/html/exception_reporting.rs.
GC::Cell* web_html_script_javascript_state(Script&);
void web_html_script_set_javascript_state(Script&, GC::Cell&);
bool web_html_script_has_muted_errors(Script&);
FlatPtr web_html_script_filename(Script&);
}

Script::Script(Optional<URL::URL> base_url, Utf16String filename, EnvironmentSettingsObject& settings)
    : m_base_url(move(base_url))
    , m_filename(filename.to_byte_string())
    , m_settings(settings)
{
}

Script::~Script() = default;

EnvironmentSettingsObject& Script::settings_object()
{
    return m_settings;
}

bool Script::has_error_to_rethrow() const
{
    return web_html_script_has_error_to_rethrow(*this);
}

Utf16String Script::error_to_rethrow_description() const
{
    return Utf16String::adopt_raw(web_html_script_error_to_rethrow_description(*this));
}

void Script::visit_edges(Visitor& visitor)
{
    Base::visit_edges(visitor);
    visitor.visit(m_settings);
    visitor.visit(m_javascript_state);
}

GC::Cell* web_html_script_javascript_state(Script& script)
{
    return script.javascript_state().ptr();
}

void web_html_script_set_javascript_state(Script& script, GC::Cell& javascript_state)
{
    script.set_javascript_state(javascript_state);
}

// Whether the script is a classic script whose muted errors is true.
bool web_html_script_has_muted_errors(Script& script)
{
    auto const* classic_script = as_if<ClassicScript>(script);
    return classic_script && classic_script->muted_errors() == ClassicScript::MutedErrors::Yes;
}

// The filename of the script, as a string that the caller owns.
FlatPtr web_html_script_filename(Script& script)
{
    return Utf16String::from_utf8(script.filename()).into_raw();
}

}
