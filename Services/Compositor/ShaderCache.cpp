/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/ByteBuffer.h>
#include <AK/LexicalPath.h>
#include <AK/MemoryStream.h>
#include <AK/NeverDestroyed.h>
#include <Compositor/ShaderCache.h>
#include <LibCore/Directory.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibCrypto/Hash/Hash.h>
#include <LibFileSystem/FileSystem.h>
#include <LibThreading/Thread.h>

#include <core/SkMilestone.h>
#include <core/SkString.h>

namespace Compositor {

// What our patch of Skia puts ahead of the HLSL in the key of a compiled shader.
static constexpr u32 compiled_shader_tag = 0x44584243; // "DXBC"

static constexpr u64 file_magic = 0x5244485344424c00;
// The first part must change with the layout of the file, with what a key stands for, and when our patches of Skia change
// its shaders or ShaderWarmUp draws something else. Otherwise the shaders that this asks for are not compiled ahead.
static constexpr u32 file_version = (1 << 16) | SK_MILESTONE;

// Shaders tend to be compiled many at a time, as a page first shows. One write is enough for them.
static constexpr u32 delay_before_writing_in_milliseconds = 2000;

// Windows does not let a file be replaced while other software has it open, which virus scanners do with a file that was
// just written.
static constexpr u32 delay_before_trying_again_in_milliseconds = 100;
static constexpr size_t maximum_number_of_tries = 20;

static constexpr size_t digest_size = 32;

static Array<u8, digest_size> sha256(ReadonlyBytes bytes)
{
    auto digest = Crypto::Hash::digest(Crypto::Hash::HashKind::SHA256, bytes);
    VERIFY(digest.size == digest_size);
    Array<u8, digest_size> result;
    digest.bytes().copy_to(result);
    return result;
}

template<typename Callback>
static auto try_until_no_one_has_file_open(Callback callback)
{
    for (size_t tries = 1;; ++tries) {
        auto result = callback();
        if (!result.is_error() || !result.error().is_errno() || result.error().code() != EACCES || tries == maximum_number_of_tries)
            return result;
        (void)Core::System::sleep_ms(delay_before_trying_again_in_milliseconds);
    }
}

ShaderCache& ShaderCache::the()
{
    // NB: Never destroyed, as a thread may still be writing the file while the process exits.
    static NeverDestroyed<ShaderCache> cache;
    return *cache;
}

ShaderCache::ShaderCache(size_t capacity_in_bytes)
    : m_capacity_in_bytes(capacity_in_bytes)
    , m_painting_thread(AK::ThreadID::current())
{
}

ShaderCache::Key ShaderCache::key_of(SkData const& data)
{
    return { sha256({ data.bytes(), data.size() }) };
}

static bool is_key_of_compiled_shader(SkData const& key)
{
    u32 tag = 0;
    if (key.size() < sizeof(tag))
        return false;
    memcpy(&tag, key.data(), sizeof(tag));
    return tag == compiled_shader_tag;
}

sk_sp<SkData> ShaderCache::load(SkData const& key_data)
{
    if (!is_key_of_compiled_shader(key_data))
        return nullptr;
    auto key = key_of(key_data);

    MutexLocker locker { m_mutex };
    auto shader = m_shaders.take(key);
    if (!shader.has_value())
        return nullptr;
    m_shaders.set(key, *shader);
    ++m_statistics.found;
    return shader.release_value();
}

void ShaderCache::store(SkData const& key_data, SkData const& data, SkString const&)
{
    if (!is_key_of_compiled_shader(key_data))
        return;
    auto key = key_of(key_data);
    auto shader = SkData::MakeWithCopy(data.data(), data.size());

    MutexLocker locker { m_mutex };
    ++m_statistics.compiled;
    if (AK::ThreadID::current() == m_painting_thread)
        ++m_statistics.compiled_on_painting_thread;
    add(key, move(shader));
    write_soon();
}

void ShaderCache::add(Key const& key, sk_sp<SkData> shader)
{
    if (auto replaced = m_shaders.take(key); replaced.has_value())
        m_statistics.bytes -= (*replaced)->size();
    m_statistics.bytes += shader->size();
    m_shaders.set(key, move(shader));

    while (m_statistics.bytes > m_capacity_in_bytes) {
        auto oldest = m_shaders.begin();
        m_statistics.bytes -= oldest->value->size();
        m_shaders.remove(oldest);
    }
    m_statistics.shaders = m_shaders.size();
}

bool ShaderCache::is_warmed_up() const
{
    MutexLocker locker { m_mutex };
    return m_is_warmed_up;
}

void ShaderCache::set_warmed_up()
{
    MutexLocker locker { m_mutex };
    m_is_warmed_up = true;
    write_soon();
}

ShaderCache::Statistics ShaderCache::statistics() const
{
    MutexLocker locker { m_mutex };
    return m_statistics;
}

void ShaderCache::persist_in(ByteString path)
{
    if (auto result = read_from(path); result.is_error())
        dbgln("Not using the cached shaders: {}", result.error());

    MutexLocker locker { m_mutex };
    m_path = move(path);
}

void ShaderCache::write_soon()
{
    if (m_path.is_empty() || m_will_write_soon)
        return;

    auto thread = Threading::Thread::try_create("ShaderCache"sv, [this, path = m_path] -> intptr_t {
        (void)Core::System::sleep_ms(delay_before_writing_in_milliseconds);
        {
            MutexLocker locker { m_mutex };
            m_will_write_soon = false;
        }
        if (auto result = write_to(path); result.is_error())
            dbgln("Could not write the shader cache: {}", result.error());
        return 0;
    });
    if (thread.is_error())
        return;
    thread.value()->set_qos(Core::Platform::ThreadQoS::Utility);
    if (thread.value()->try_start().is_error())
        return;
    thread.value()->detach();
    m_will_write_soon = true;
}

ErrorOr<void> ShaderCache::read_from(ByteString const& path)
{
    auto file_or_error = Core::File::open(path, Core::File::OpenMode::Read);
    if (file_or_error.is_error()) {
        // The first session has no file.
        if (file_or_error.error().is_errno() && file_or_error.error().code() == ENOENT)
            return {};
        return file_or_error.release_error();
    }
    auto contents = TRY(file_or_error.value()->read_until_eof(64 * KiB));

    FixedMemoryStream stream { contents.bytes() };
    if (TRY(stream.read_value<LittleEndian<u64>>()) != file_magic)
        return Error::from_string_literal("The file is no shader cache");
    if (TRY(stream.read_value<LittleEndian<u32>>()) != file_version)
        return Error::from_string_literal("The file was written by another version");
    Array<u8, digest_size> digest_of_rest;
    TRY(stream.read_until_filled(digest_of_rest));
    if (sha256(contents.bytes().slice(stream.offset())) != digest_of_rest)
        return Error::from_string_literal("The file is damaged");

    bool is_warmed_up = TRY(stream.read_value<u8>()) != 0;
    struct Entry {
        Key key;
        sk_sp<SkData> shader;
    };
    Vector<Entry> entries;
    while (!stream.is_eof()) {
        Key key;
        TRY(stream.read_until_filled(key.digest));
        size_t size = TRY(stream.read_value<LittleEndian<u32>>());
        if (size > stream.remaining())
            return Error::from_string_literal("A shader is cut off");
        auto shader = SkData::MakeUninitialized(size);
        TRY(stream.read_until_filled({ shader->writable_data(), size }));
        TRY(entries.try_append({ key, move(shader) }));
    }

    MutexLocker locker { m_mutex };
    m_is_warmed_up |= is_warmed_up;
    for (auto& entry : entries)
        add(entry.key, move(entry.shader));
    return {};
}

ErrorOr<void> ShaderCache::write_to(ByteString const& path)
{
    MutexLocker file_locker { m_file_mutex };

    AllocatingMemoryStream stream;
    {
        MutexLocker locker { m_mutex };
        TRY(stream.write_value<u8>(m_is_warmed_up ? 1 : 0));
        for (auto const& [key, shader] : m_shaders) {
            TRY(stream.write_until_depleted(key.digest.span()));
            TRY(stream.write_value<LittleEndian<u32>>(shader->size()));
            TRY(stream.write_until_depleted({ shader->bytes(), shader->size() }));
        }
    }
    auto contents = TRY(stream.read_until_eof());

    TRY(Core::Directory::create(LexicalPath { path }.parent(), Core::Directory::CreateDirectories::Yes));

    // The file is replaced whole, so that a process which stops while writing cannot leave half of it behind.
    auto temporary_path = ByteString::formatted("{}.new", path);
    auto file = TRY(try_until_no_one_has_file_open([&] {
        return Core::File::open(temporary_path, Core::File::OpenMode::Write | Core::File::OpenMode::Truncate);
    }));
    TRY(file->write_value<LittleEndian<u64>>(file_magic));
    TRY(file->write_value<LittleEndian<u32>>(file_version));
    TRY(file->write_until_depleted(sha256(contents).span()));
    TRY(file->write_until_depleted(contents));
    file->close();
    return try_until_no_one_has_file_open([&] { return FileSystem::move_file(path, temporary_path); });
}

}
