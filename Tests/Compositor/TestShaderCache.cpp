/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/LexicalPath.h>
#include <AK/Time.h>
#include <Compositor/PaintingSurface.h>
#include <Compositor/ShaderCache.h>
#include <Compositor/ShaderWarmUp.h>
#include <Compositor/SkiaBackendContext.h>
#include <LibCore/File.h>
#include <LibCore/System.h>
#include <LibGfx/Bitmap.h>
#include <LibTest/TemporaryDirectory.h>
#include <LibTest/TestCase.h>
#include <LibThreading/Thread.h>

#include <core/SkCanvas.h>
#include <core/SkPaint.h>
#include <core/SkRRect.h>
#include <core/SkString.h>

static sk_sp<SkData> data_of(StringView string)
{
    return SkData::MakeWithCopy(string.characters_without_null_termination(), string.length());
}

static sk_sp<SkData> shader_key(StringView source)
{
    return data_of(ByteString::formatted("CBXD{}", source));
}

static void store(Compositor::ShaderCache& cache, StringView source, StringView shader)
{
    cache.store(*shader_key(source), *data_of(shader), SkString {});
}

static ByteString load(Compositor::ShaderCache& cache, StringView source)
{
    auto shader = cache.load(*shader_key(source));
    if (!shader)
        return "(none)";
    return StringView { reinterpret_cast<char const*>(shader->bytes()), shader->size() };
}

static ByteString path_in(Test::TemporaryDirectory const& directory)
{
    return LexicalPath::join(directory.path().string(), "Cache"sv, "Shaders"sv).string();
}

TEST_CASE(only_compiled_shaders_are_kept)
{
    Compositor::ShaderCache cache;
    auto key_of_program = data_of("a program"sv);
    cache.store(*key_of_program, *data_of("HLSL"sv), SkString {});
    EXPECT(!cache.load(*key_of_program));
    EXPECT(!cache.load(*data_of(""sv)));

    store(cache, "a"sv, "compiled a"sv);
    EXPECT_EQ(load(cache, "a"sv), "compiled a"sv);
    EXPECT_EQ(load(cache, "b"sv), "(none)"sv);
    EXPECT_EQ(cache.statistics().shaders, 1u);
    EXPECT_EQ(cache.statistics().compiled, 1u);
    EXPECT_EQ(cache.statistics().compiled_on_painting_thread, 1u);
    EXPECT_EQ(cache.statistics().found, 1u);
}

TEST_CASE(shaders_survive_in_the_file)
{
    Test::TemporaryDirectory directory { "TestShaderCache"sv };
    auto path = path_in(directory);

    Compositor::ShaderCache written;
    TRY_OR_FAIL(written.read_from(path));
    store(written, "a"sv, "compiled a"sv);
    store(written, "b"sv, "compiled b"sv);
    TRY_OR_FAIL(written.write_to(path));

    Compositor::ShaderCache read;
    TRY_OR_FAIL(read.read_from(path));
    EXPECT_EQ(load(read, "a"sv), "compiled a"sv);
    EXPECT_EQ(load(read, "b"sv), "compiled b"sv);
    EXPECT(!read.is_warmed_up());
    EXPECT_EQ(read.statistics().compiled, 0u);

    // The file is replaced as a whole.
    read.set_warmed_up();
    TRY_OR_FAIL(read.write_to(path));
    Compositor::ShaderCache read_again;
    TRY_OR_FAIL(read_again.read_from(path));
    EXPECT(read_again.is_warmed_up());
    EXPECT_EQ(read_again.statistics().shaders, 2u);
}

TEST_CASE(the_file_is_replaced_once_no_one_has_it_open)
{
    Test::TemporaryDirectory directory { "TestShaderCache"sv };
    auto path = path_in(directory);

    Compositor::ShaderCache cache;
    TRY_OR_FAIL(cache.write_to(path));
    store(cache, "a"sv, "compiled a"sv);

    auto open_file = TRY_OR_FAIL(Core::File::open(path, Core::File::OpenMode::Read));
    auto thread = TRY_OR_FAIL(Threading::Thread::try_create("Closer"sv, [&]() -> intptr_t {
        (void)Core::System::sleep_ms(150);
        open_file->close();
        return 0;
    }));
    TRY_OR_FAIL(thread->try_start());
    auto result = cache.write_to(path);
    EXPECT(!thread->join().is_error());
    TRY_OR_FAIL(move(result));

    Compositor::ShaderCache read;
    TRY_OR_FAIL(read.read_from(path));
    EXPECT_EQ(load(read, "a"sv), "compiled a"sv);
}

TEST_CASE(nothing_is_taken_from_a_damaged_file)
{
    Test::TemporaryDirectory directory { "TestShaderCache"sv };
    auto path = path_in(directory);

    Compositor::ShaderCache written;
    store(written, "a"sv, "compiled a"sv);
    store(written, "b"sv, "compiled b"sv);
    TRY_OR_FAIL(written.write_to(path));

    auto file = TRY_OR_FAIL(Core::File::open(path, Core::File::OpenMode::Read));
    auto contents = TRY_OR_FAIL(file->read_until_eof());
    file->close();

    auto expect_nothing_is_taken_from = [&](ReadonlyBytes damaged) {
        auto file = TRY_OR_FAIL(Core::File::open(path, Core::File::OpenMode::Write | Core::File::OpenMode::Truncate));
        TRY_OR_FAIL(file->write_until_depleted(damaged));
        file->close();

        Compositor::ShaderCache read;
        EXPECT(read.read_from(path).is_error());
        EXPECT_EQ(read.statistics().shaders, 0u);
    };

    for (size_t length = 0; length < contents.size(); ++length)
        expect_nothing_is_taken_from(contents.bytes().trim(length));
    for (size_t i = 0; i < contents.size(); ++i) {
        contents[i] ^= 1;
        expect_nothing_is_taken_from(contents);
        contents[i] ^= 1;
    }
}

TEST_CASE(the_least_recently_used_shader_goes_first)
{
    Compositor::ShaderCache cache { 30 };
    store(cache, "a"sv, "0123456789"sv);
    store(cache, "b"sv, "0123456789"sv);
    store(cache, "c"sv, "0123456789"sv);
    EXPECT_EQ(load(cache, "a"sv), "0123456789"sv);
    store(cache, "d"sv, "0123456789"sv);

    EXPECT_EQ(cache.statistics().bytes, 30u);
    EXPECT_EQ(load(cache, "a"sv), "0123456789"sv);
    EXPECT_EQ(load(cache, "b"sv), "(none)"sv);
    EXPECT_EQ(load(cache, "c"sv), "0123456789"sv);
    EXPECT_EQ(load(cache, "d"sv), "0123456789"sv);

    // Storing a shader once more does not count it twice, and one that is too large leaves none.
    store(cache, "d"sv, "01234"sv);
    EXPECT_EQ(cache.statistics().bytes, 25u);
    store(cache, "e"sv, "0123456789012345678901234567890"sv);
    EXPECT_EQ(cache.statistics().bytes, 0u);
    EXPECT_EQ(cache.statistics().shaders, 0u);
}

TEST_CASE(another_context_compiles_nothing_again)
{
    auto draw = [] {
        auto context = Gfx::SkiaBackendContext::create_independent_gpu_backend();
        if (!context)
            return false;
        auto surface = Gfx::PaintingSurface::create_with_size({ 100, 100 }, Gfx::BitmapFormat::BGRA8888, Gfx::AlphaType::Premultiplied, context);
        SkPaint paint;
        paint.setAntiAlias(true);
        surface->canvas().drawRRect(SkRRect::MakeRectXY(SkRect::MakeXYWH(10, 10, 50, 50), 5, 5), paint);
        surface->flush_and_submit();
        return true;
    };

    if (!draw()) {
        warnln("No GPU backend available, skipping");
        return;
    }
    auto before = Compositor::ShaderCache::the().statistics();
    EXPECT(before.shaders > 0);

    EXPECT(draw());
    auto after = Compositor::ShaderCache::the().statistics();
    EXPECT_EQ(after.compiled, before.compiled);
    EXPECT(after.found > before.found);
}

TEST_CASE(warming_up_fills_the_cache_from_another_thread)
{
    if (!Gfx::SkiaBackendContext::create_independent_gpu_backend()) {
        warnln("No GPU backend available, skipping");
        return;
    }

    auto& cache = Compositor::ShaderCache::the();
    auto before = cache.statistics();
    auto start = MonotonicTime::now();
    auto warm_up = Compositor::ShaderWarmUp::start();
    EXPECT(warm_up);
    while (!cache.is_warmed_up() && MonotonicTime::now() - start < AK::Duration::from_seconds(120))
        MUST(Core::System::sleep_ms(10));

    EXPECT(cache.is_warmed_up());
    auto after = cache.statistics();
    EXPECT(after.compiled > before.compiled);
    EXPECT_EQ(after.compiled_on_painting_thread, before.compiled_on_painting_thread);
    outln("Compiled {} shaders ahead in {} ms, {} bytes in the cache", after.shaders - before.shaders, (MonotonicTime::now() - start).to_milliseconds(), after.bytes);

    EXPECT(!Compositor::ShaderWarmUp::start());
}
