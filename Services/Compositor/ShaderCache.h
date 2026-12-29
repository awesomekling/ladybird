/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#pragma once

#include <AK/Array.h>
#include <AK/ByteString.h>
#include <AK/Error.h>
#include <AK/HashMap.h>
#include <AK/Mutex.h>
#include <AK/StringHash.h>
#include <AK/ThreadID.h>
#include <AK/Types.h>

#include <core/SkData.h>
#include <gpu/ganesh/GrContextOptions.h>

namespace Compositor {

// Keeps the shaders that Skia compiled for Direct3D, for every context of the process and for the next session.
//
// Compiling one can take tens of milliseconds, in which the painting thread answers nobody. Our port of Skia is patched to
// offer compiled shaders to this cache. It also offers the HLSL of whole programs, which is not worth keeping.
//
// Every member function can be called from any thread.
class ShaderCache final : public GrContextOptions::PersistentCache {
public:
    // What shaders of the last few browsed sites take is far below this.
    static constexpr size_t default_capacity_in_bytes = 16 * MiB;

    static ShaderCache& the();

    explicit ShaderCache(size_t capacity_in_bytes = default_capacity_in_bytes);

    // Takes in the shaders of the file, and writes the file anew a moment after a shader was added from here on.
    void persist_in(ByteString path);

    // Fails without taking in anything if any of the file is damaged, or was written by another version.
    ErrorOr<void> read_from(ByteString const& path);
    ErrorOr<void> write_to(ByteString const& path);

    // Whether the shaders that most pages need were compiled ahead of the first page, in this session or an earlier one.
    bool is_warmed_up() const;
    void set_warmed_up();

    struct Statistics {
        size_t shaders { 0 };
        size_t bytes { 0 };
        size_t found { 0 };
        size_t compiled { 0 };
        // The part of the compiled ones that held up the thread which the cache was created on.
        size_t compiled_on_painting_thread { 0 };
    };
    Statistics statistics() const;

    virtual sk_sp<SkData> load(SkData const& key) override;
    virtual void store(SkData const& key, SkData const& data, SkString const& description) override;

private:
    // The digest of what the shader was compiled from.
    struct Key {
        Array<u8, 32> digest {};

        bool operator==(Key const&) const = default;
    };
    struct KeyTraits : public DefaultTraits<Key> {
        static unsigned hash(Key const& key) { return string_hash(reinterpret_cast<char const*>(key.digest.data()), key.digest.size()); }
    };

    static Key key_of(SkData const&);

    void add(Key const&, sk_sp<SkData>);
    void write_soon();

    size_t const m_capacity_in_bytes;
    AK::ThreadID const m_painting_thread;

    mutable Mutex m_mutex;
    // The least recently used shader comes first.
    OrderedHashMap<Key, sk_sp<SkData>, KeyTraits> m_shaders;
    ByteString m_path;
    Statistics m_statistics;
    bool m_is_warmed_up { false };
    bool m_will_write_soon { false };

    Mutex m_file_mutex;
};

}
