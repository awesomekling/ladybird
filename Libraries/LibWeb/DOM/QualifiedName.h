/*
 * Copyright (c) 2020, the SerenityOS developers.
 * Copyright (c) 2022, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2023, Shannon Booth <shannon@serenityos.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Noncopyable.h>
#include <AK/Optional.h>
#include <AK/Utf16FlyString.h>

namespace Web::DOM {

// The name of an element or an attribute, which only libweb_rust makes, interns and frees, and whose layout it defines,
// see Rust/src/dom/qualified_name.rs. C++ only reads it.
class QualifiedName {
    AK_MAKE_NONCOPYABLE(QualifiedName);
    AK_MAKE_NONMOVABLE(QualifiedName);

public:
    QualifiedName() = delete;

    Utf16FlyString const& local_name() const { return m_impl->local_name; }
    Optional<Utf16FlyString> const& prefix() const { return m_impl->prefix; }
    Optional<Utf16FlyString> const& namespace_() const { return m_impl->namespace_; }

    Utf16FlyString const& lowercased_local_name() const { return m_impl->lowercased_local_name; }

    Utf16FlyString const& as_string() const { return m_impl->as_string; }

private:
    struct Impl {
        Impl() = delete;
        ~Impl() = delete;

        u32 reference_count;
        // The index of the bit of the subtree name filters for the local name.
        u8 local_name_filter_bit_index;
        u8 padding;
        // What the steps that act on an attribute by its name need to know of the name, which libweb_rust works out.
        u16 local_name_facts;
        Utf16FlyString local_name;
        Utf16FlyString lowercased_local_name;
        Optional<Utf16FlyString> prefix;
        Optional<Utf16FlyString> namespace_;
        Utf16FlyString as_string;
        Optional<Utf16FlyString> ascii_uppercased_as_string;
    };

    static_assert(sizeof(Impl) == 56 && alignof(Impl) == 8);
    static_assert(offsetof(Impl, local_name) == 8);
    static_assert(offsetof(Impl, lowercased_local_name) == 16);
    static_assert(offsetof(Impl, prefix) == 24);
    static_assert(offsetof(Impl, namespace_) == 32);
    static_assert(offsetof(Impl, as_string) == 40);

    Impl const* m_impl;
};

static_assert(sizeof(QualifiedName) == sizeof(void*));

}
