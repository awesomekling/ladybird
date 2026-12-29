/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <Compositor/FontSkia.h>
#include <Compositor/ShaderCache.h>
#include <Compositor/ShaderWarmUp.h>
#include <Compositor/SkiaBackendContext.h>
#include <LibCore/System.h>

#include <core/SkBitmap.h>
#include <core/SkBlurTypes.h>
#include <core/SkCanvas.h>
#include <core/SkColorSpace.h>
#include <core/SkFont.h>
#include <core/SkFontMetrics.h>
#include <core/SkImage.h>
#include <core/SkMaskFilter.h>
#include <core/SkPath.h>
#include <core/SkPathBuilder.h>
#include <core/SkRRect.h>
#include <core/SkSurface.h>
#include <core/SkSurfaceProps.h>
#include <core/SkTypeface.h>
#include <effects/SkGradient.h>
#include <effects/SkImageFilters.h>
#include <gpu/ganesh/GrDirectContext.h>
#include <gpu/ganesh/SkSurfaceGanesh.h>
#include <utils/SkCustomTypeface.h>

namespace Compositor {

static constexpr int surface_size = 256;

namespace {

struct Ingredients {
    sk_sp<SkTypeface> typeface;
    sk_sp<SkImage> opaque_image;
    sk_sp<SkImage> translucent_image;
    // Another surface, as a layer or a raster is.
    sk_sp<SkImage> texture;
};

using Drawing = void (*)(SkCanvas&, Ingredients const&);

}

static SkRect const s_aligned_rect = SkRect::MakeXYWH(20, 20, 120, 80);
static SkRect const s_unaligned_rect = SkRect::MakeXYWH(20.3f, 20.6f, 120.5f, 80.2f);

static SkPaint paint_with(SkColor color, bool anti_aliased = true)
{
    SkPaint paint;
    paint.setColor(color);
    paint.setAntiAlias(anti_aliased);
    return paint;
}

static SkRRect rrect_with_different_corners()
{
    SkVector const radii[4] = { { 4, 4 }, { 12, 12 }, { 0, 0 }, { 20, 10 } };
    SkRRect rrect;
    rrect.setRectRadii(s_aligned_rect, radii);
    return rrect;
}

static SkPath concave_path()
{
    return SkPathBuilder().moveTo(20, 20).lineTo(130, 40).quadTo(60, 60, 140, 120).cubicTo(100, 40, 60, 150, 30, 110).close().detach();
}

// The glyphs are paths of ours, as the shaders depend on how glyphs get to the GPU rather than on what they look like.
static sk_sp<SkTypeface> create_typeface()
{
    SkCustomTypefaceBuilder builder;
    SkFontMetrics metrics {};
    metrics.fAscent = -0.8f;
    metrics.fDescent = 0.2f;
    builder.setMetrics(metrics);
    builder.setGlyph(0, 0.6f, SkPath::Rect(SkRect::MakeXYWH(0, -0.7f, 0.5f, 0.7f)));
    builder.setGlyph(1, 0.6f, SkPathBuilder().moveTo(0, 0).lineTo(0.25f, -0.7f).lineTo(0.5f, 0).lineTo(0.25f, -0.2f).close().detach());
    return builder.detach();
}

static sk_sp<SkImage> create_image(SkAlphaType alpha_type)
{
    SkBitmap bitmap;
    if (!bitmap.tryAllocPixels(SkImageInfo::Make(64, 64, kBGRA_8888_SkColorType, alpha_type, SkColorSpace::MakeSRGB())))
        return nullptr;
    bitmap.eraseColor(alpha_type == kOpaque_SkAlphaType ? SK_ColorGREEN : SkColorSetARGB(128, 0, 128, 0));
    bitmap.setImmutable();
    return bitmap.asImage();
}

static void draw_glyphs(SkCanvas& canvas, Ingredients const& ingredients, SkPaint const& paint, float size, SkFont::Edging edging = SkFont::Edging::kAntiAlias)
{
    SkFont font { ingredients.typeface, size };
    font.setSubpixel(true);
    font.setEdging(edging);
    SkGlyphID const glyphs[] = { 0, 1 };
    SkPoint const positions[] = { { 0, 0 }, { size, 0 } };
    canvas.drawGlyphs(glyphs, positions, { 20, 100 }, font, paint);
}

static void draw_image(SkCanvas& canvas, sk_sp<SkImage> const& image, SkRect const& destination, SkSamplingOptions const& sampling, float opacity = 1, SkCanvas::SrcRectConstraint constraint = SkCanvas::kFast_SrcRectConstraint)
{
    SkPaint paint;
    paint.setAlphaf(opacity);
    auto source = constraint == SkCanvas::kFast_SrcRectConstraint ? SkRect::Make(image->bounds()) : SkRect::MakeXYWH(4, 4, 40, 40);
    canvas.drawImageRect(image.get(), source, destination, sampling, &paint, constraint);
}

static void with_clip(SkCanvas& canvas, auto clip, auto draw)
{
    canvas.save();
    clip();
    draw();
    canvas.restore();
}

enum class GradientKind {
    Linear,
    Radial,
    Conic,
};

template<GradientKind kind, size_t stop_count>
static void draw_gradient(SkCanvas& canvas, Ingredients const&)
{
    Array<SkColor4f, stop_count> colors;
    Array<float, stop_count> positions;
    for (size_t i = 0; i < stop_count; ++i) {
        auto fraction = static_cast<float>(i) / static_cast<float>(stop_count - 1);
        colors[i] = { fraction, 1 - fraction, i % 2 ? 0.2f : 0.8f, 0.5f + fraction / 2 };
        // Unevenly spaced stops, as evenly spaced ones are a case of their own to Skia.
        positions[i] = fraction * fraction;
    }
    SkGradient::Interpolation interpolation;
    interpolation.fInPremul = SkGradient::Interpolation::InPremul::kYes;
    SkGradient gradient { SkGradient::Colors { { colors.data(), colors.size() }, { positions.data(), positions.size() }, SkTileMode::kClamp }, interpolation };

    SkPaint paint;
    SkPoint const center { 80, 60 };
    if constexpr (kind == GradientKind::Linear) {
        Array<SkPoint, 2> points { SkPoint { 20, 20 }, SkPoint { 140, 100 } };
        paint.setShader(SkShaders::LinearGradient(points.data(), gradient));
    } else if constexpr (kind == GradientKind::Radial) {
        paint.setShader(SkShaders::TwoPointConicalGradient(center, 0, center, 60, gradient));
    } else {
        paint.setShader(SkShaders::SweepGradient(center, 0, 360, gradient));
    }
    canvas.drawRect(s_aligned_rect, paint);
    paint.setAntiAlias(true);
    canvas.drawRRect(SkRRect::MakeRectXY(s_aligned_rect, 8, 8), paint);
}

// Roughly in the order in which pages come to need them.
static constexpr Drawing s_drawings[] = {
    // Backgrounds and borders.
    [](SkCanvas& canvas, Ingredients const&) { canvas.drawRect(s_aligned_rect, paint_with(SK_ColorRED, false)); },
    [](SkCanvas& canvas, Ingredients const&) { canvas.drawRect(s_unaligned_rect, paint_with(SkColorSetARGB(100, 255, 0, 0))); },
    [](SkCanvas& canvas, Ingredients const&) { canvas.drawRRect(SkRRect::MakeRectXY(s_aligned_rect, 8, 8), paint_with(SK_ColorRED)); },
    [](SkCanvas& canvas, Ingredients const&) { canvas.drawRRect(rrect_with_different_corners(), paint_with(SK_ColorRED)); },
    [](SkCanvas& canvas, Ingredients const&) { canvas.drawDRRect(SkRRect::MakeRectXY(s_aligned_rect, 8, 8), SkRRect::MakeRectXY(s_aligned_rect.makeInset(1, 1), 7, 7), paint_with(SK_ColorRED)); },
    [](SkCanvas& canvas, Ingredients const&) { canvas.drawOval(s_aligned_rect, paint_with(SK_ColorRED)); },

    // Text. Glyphs over some size are not drawn from masks.
    [](SkCanvas& canvas, Ingredients const& ingredients) { draw_glyphs(canvas, ingredients, paint_with(SK_ColorBLACK, false), 16); },
    [](SkCanvas& canvas, Ingredients const& ingredients) { draw_glyphs(canvas, ingredients, paint_with(SK_ColorBLACK, false), 16, SkFont::Edging::kSubpixelAntiAlias); },
    [](SkCanvas& canvas, Ingredients const& ingredients) { draw_glyphs(canvas, ingredients, paint_with(SK_ColorBLACK, false), 90); },
    [](SkCanvas& canvas, Ingredients const& ingredients) { draw_glyphs(canvas, ingredients, paint_with(SK_ColorBLACK, false), 400); },

    // Images, and the surfaces that a page is put together from.
    [](SkCanvas& canvas, Ingredients const& ingredients) { draw_image(canvas, ingredients.opaque_image, s_aligned_rect, SkSamplingOptions(SkFilterMode::kLinear, SkMipmapMode::kLinear)); },
    [](SkCanvas& canvas, Ingredients const& ingredients) { draw_image(canvas, ingredients.translucent_image, SkRect::MakeXYWH(10, 10, 20, 20), SkSamplingOptions(SkFilterMode::kLinear, SkMipmapMode::kLinear), 0.5f); },
    [](SkCanvas& canvas, Ingredients const& ingredients) { draw_image(canvas, ingredients.translucent_image, s_unaligned_rect, SkSamplingOptions(SkFilterMode::kLinear), 1, SkCanvas::kStrict_SrcRectConstraint); },
    [](SkCanvas& canvas, Ingredients const& ingredients) { draw_image(canvas, ingredients.texture, SkRect::MakeXYWH(4, 4, 40, 40), SkSamplingOptions(), 1, SkCanvas::kStrict_SrcRectConstraint); },
    [](SkCanvas& canvas, Ingredients const& ingredients) { draw_image(canvas, ingredients.texture, s_aligned_rect, SkSamplingOptions(SkFilterMode::kLinear), 0.5f); },

    // Rounded corners that clip.
    [](SkCanvas& canvas, Ingredients const& ingredients) {
        with_clip(
            canvas, [&] { canvas.clipRRect(SkRRect::MakeRectXY(s_aligned_rect, 8, 8), true); },
            [&] {
                canvas.drawRect(s_aligned_rect.makeOutset(10, 10), paint_with(SK_ColorRED, false));
                draw_image(canvas, ingredients.opaque_image, s_aligned_rect, SkSamplingOptions(SkFilterMode::kLinear, SkMipmapMode::kLinear));
            });
    },
    [](SkCanvas& canvas, Ingredients const& ingredients) {
        with_clip(
            canvas, [&] { canvas.clipRRect(SkRRect::MakeRectXY(s_aligned_rect, 8, 8), true); },
            [&] { draw_glyphs(canvas, ingredients, paint_with(SK_ColorBLACK, false), 16); });
    },
    [](SkCanvas& canvas, Ingredients const&) {
        with_clip(
            canvas, [&] { canvas.clipRRect(rrect_with_different_corners(), SkClipOp::kDifference, true); },
            [&] { canvas.drawRect(s_aligned_rect.makeOutset(10, 10), paint_with(SK_ColorRED, false)); });
    },

    // Icons.
    [](SkCanvas& canvas, Ingredients const&) { canvas.drawPath(concave_path(), paint_with(SK_ColorRED)); },
    [](SkCanvas& canvas, Ingredients const&) { canvas.drawPath(SkPath::Circle(60, 60, 12), paint_with(SK_ColorRED)); },
    [](SkCanvas& canvas, Ingredients const&) {
        auto paint = paint_with(SK_ColorRED);
        paint.setStyle(SkPaint::kStroke_Style);
        paint.setStrokeWidth(2);
        canvas.drawPath(concave_path(), paint);
        canvas.drawLine(10, 10, 100, 60, paint);
        canvas.drawRect(s_unaligned_rect, paint);
    },

    // Gradients.
    draw_gradient<GradientKind::Linear, 2>,
    draw_gradient<GradientKind::Linear, 3>,
    draw_gradient<GradientKind::Linear, 6>,
    draw_gradient<GradientKind::Linear, 12>,
    draw_gradient<GradientKind::Radial, 2>,
    draw_gradient<GradientKind::Radial, 3>,

    // Shadows.
    [](SkCanvas& canvas, Ingredients const&) {
        auto paint = paint_with(SkColorSetARGB(80, 0, 0, 0));
        paint.setMaskFilter(SkMaskFilter::MakeBlur(kNormal_SkBlurStyle, 6));
        canvas.drawRect(s_aligned_rect, paint);
    },
    [](SkCanvas& canvas, Ingredients const&) {
        auto paint = paint_with(SkColorSetARGB(80, 0, 0, 0));
        paint.setMaskFilter(SkMaskFilter::MakeBlur(kNormal_SkBlurStyle, 6));
        canvas.drawRRect(SkRRect::MakeRectXY(s_aligned_rect, 8, 8), paint);
    },
    [](SkCanvas& canvas, Ingredients const&) {
        auto paint = paint_with(SkColorSetARGB(80, 0, 0, 0));
        paint.setMaskFilter(SkMaskFilter::MakeBlur(kNormal_SkBlurStyle, 6));
        canvas.drawPath(SkPathBuilder(SkPathFillType::kEvenOdd).addRRect(SkRRect::MakeRectXY(s_aligned_rect.makeOutset(20, 20), 8, 8)).addRRect(rrect_with_different_corners()).detach(), paint);
    },
    [](SkCanvas& canvas, Ingredients const&) {
        auto paint = paint_with(SkColorSetARGB(80, 0, 0, 0));
        paint.setMaskFilter(SkMaskFilter::MakeBlur(kNormal_SkBlurStyle, 6));
        canvas.drawOval(SkRect::MakeXYWH(20, 20, 60, 60), paint);
    },

    // Layers and filters. Skia has blurs of several widths.
    [](SkCanvas& canvas, Ingredients const&) {
        SkPaint paint;
        paint.setBlendMode(SkBlendMode::kMultiply);
        canvas.saveLayer(nullptr, &paint);
        canvas.drawRect(s_aligned_rect, paint_with(SK_ColorRED));
        canvas.restore();
    },
    [](SkCanvas& canvas, Ingredients const&) {
        for (auto sigma : { 1.5f, 3.0f, 8.0f, 20.0f }) {
            SkPaint paint;
            paint.setImageFilter(SkImageFilters::Blur(sigma, sigma, nullptr));
            canvas.saveLayer(nullptr, &paint);
            canvas.drawRect(s_aligned_rect, paint_with(SK_ColorRED));
            canvas.restore();
        }
    },
    [](SkCanvas& canvas, Ingredients const&) {
        SkPaint paint;
        paint.setImageFilter(SkImageFilters::DropShadow(2, 2, 4, 4, SkColorSetARGB(80, 0, 0, 0), nullptr));
        canvas.saveLayer(nullptr, &paint);
        canvas.drawPath(concave_path(), paint_with(SK_ColorRED));
        canvas.restore();
    },
    [](SkCanvas& canvas, Ingredients const&) {
        with_clip(
            canvas, [&] { canvas.clipRect(s_aligned_rect); },
            [&] {
                auto backdrop_filter = SkImageFilters::Blur(12, 12, SkTileMode::kMirror, nullptr);
                canvas.saveLayer(SkCanvas::SaveLayerRec(nullptr, nullptr, backdrop_filter.get(), 0));
                canvas.restore();
            });
    },
    draw_gradient<GradientKind::Conic, 3>,
};

static sk_sp<SkSurface> create_surface(GrDirectContext& context, u32 flags)
{
    auto properties = skia_text_surface_properties(flags, true);
    auto info = SkImageInfo::Make(surface_size, surface_size, kBGRA_8888_SkColorType, kPremul_SkAlphaType, SkColorSpace::MakeSRGB());
    return SkSurfaces::RenderTarget(&context, skgpu::Budgeted::kNo, info, 0, &properties);
}

static constexpr size_t drawing_count = array_size(s_drawings);

// The first is what most of the painting goes to, the second is like the surfaces that are shared with the browser.
static constexpr Array<u32, 2> s_surface_flags { SkSurfaceProps::kDynamicMSAA_Flag, SkSurfaceProps::kDefault_Flag };

// A step makes Skia compile the shaders of one drawing. The threads take the steps in this order: each drawing on each
// surface, then each drawing in one render pass with a path. That makes Skia draw all of the pass with shaders for
// multisampling, on the surfaces that allow it.
static constexpr size_t steps_without_path = s_surface_flags.size() * drawing_count;
static constexpr size_t step_count = steps_without_path + drawing_count;

static size_t thread_count_for(unsigned processor_count)
{
    // More threads than this hardly help, as each has to make a context first. The first page is likely to be on its way,
    // so at least half of the processors are left to it.
    return clamp(processor_count / 2, 1u, 6u);
}

OwnPtr<ShaderWarmUp> ShaderWarmUp::start()
{
    if (ShaderCache::the().is_warmed_up())
        return {};
    auto warm_up = adopt_own(*new ShaderWarmUp);
    for (auto& thread : warm_up->m_threads) {
        if (auto result = thread->try_start(); result.is_error()) {
            dbgln("Could not start a thread that compiles shaders ahead: {}", result.error());
            break;
        }
    }
    return warm_up;
}

ShaderWarmUp::ShaderWarmUp()
{
    auto thread_count = thread_count_for(Core::System::hardware_concurrency());
    for (size_t i = 0; i < thread_count; ++i) {
        auto thread = Threading::Thread::construct("ShaderWarmUp"sv, [this] -> intptr_t {
            run();
            return 0;
        });
        // One thread makes progress however busy the machine is. The others only take processors that nobody wants, so
        // that they do not hold up the first page.
        thread->set_qos(i == 0 ? Core::Platform::ThreadQoS::Default : Core::Platform::ThreadQoS::Utility);
        m_threads.append(move(thread));
    }
}

ShaderWarmUp::~ShaderWarmUp()
{
    m_should_stop.store(true);
    for (auto& thread : m_threads) {
        if (thread->needs_to_be_joined())
            (void)thread->join();
    }
}

void ShaderWarmUp::run()
{
    // Every thread has a context of its own, as a context belongs to one thread. The shaders all go to the one cache.
    auto backend = Gfx::SkiaBackendContext::create_gpu_backend_for_compiling_shaders();
    if (!backend)
        return;
    auto& context = *backend->sk_context();

    Array surfaces { create_surface(context, s_surface_flags[0]), create_surface(context, s_surface_flags[1]) };
    auto source = create_surface(context, SkSurfaceProps::kDefault_Flag);
    if (!surfaces[0] || !surfaces[1] || !source)
        return;
    source->getCanvas()->clear(SK_ColorTRANSPARENT);

    Ingredients ingredients {
        .typeface = create_typeface(),
        .opaque_image = create_image(kOpaque_SkAlphaType),
        .translucent_image = create_image(kPremul_SkAlphaType),
        .texture = source->makeImageSnapshot(),
    };
    if (!ingredients.typeface || !ingredients.opaque_image || !ingredients.translucent_image || !ingredients.texture)
        return;
    for (auto& surface : surfaces) {
        surface->getCanvas()->clear(SK_ColorWHITE);
        context.flush(surface.get());
    }

    while (!m_should_stop.load()) {
        auto step = m_next_step.fetch_add(1);
        if (step >= step_count)
            break;
        auto has_path = step >= steps_without_path;
        auto& surface = has_path ? surfaces[0] : surfaces[step / drawing_count];
        auto& canvas = *surface->getCanvas();
        if (has_path)
            canvas.drawPath(concave_path(), paint_with(SK_ColorRED));
        s_drawings[step % drawing_count](canvas, ingredients);
        // Skia compiles what the drawing needs here.
        context.flush(surface.get());

        if (m_finished_steps.fetch_add(1) + 1 == step_count)
            ShaderCache::the().set_warmed_up();
    }
    context.submit(GrSyncCpu::kYes);
}

}
