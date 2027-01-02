/*
 * Copyright (c) 2018-2025, Andreas Kling <andreas@ladybird.org>
 * Copyright (c) 2022, Adam Hodgen <ant1441@gmail.com>
 * Copyright (c) 2022, Andrew Kaster <akaster@serenityos.org>
 * Copyright (c) 2023-2026, Shannon Booth <shannon@serenityos.org>
 * Copyright (c) 2023, Bastiaan van der Plaat <bastiaan.v.d.plaat@gmail.com>
 * Copyright (c) 2024-2026, Jelle Raaijmakers <jelle@ladybird.org>
 * Copyright (c) 2024, Fernando Kiotheka <fer@k6a.dev>
 * Copyright (c) 2025, Felipe Muñoz Mazur <felipe.munoz.mazur@protonmail.com>
 * Copyright (c) 2025, Glenn Skrzypczak <glenn.skrzypczak@gmail.com>
 * Copyright (c) 2026, Michiel Nijenhuis <michielmitsjol@gmail.com>
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <LibUnicode/DateTimeFormat.h>
#include <LibUnicode/Locale.h>
#include <LibWeb/FileAPI/FileList.h>
#include <LibWeb/HTML/HTMLInputElement.h>

namespace Web::HTML {

// NB: libweb_rust updates the selection, see Rust/src/html/file_input.rs.
void append_selected_files(HTMLInputElement& input, FileAPI::FileList& files)
{
    DOM::RustFFI::rust_html_input_append_selected_files(&input, &files);
}

void format_date_time_parts(u8 pattern_components, double const* epoch_milliseconds, size_t sample_count, void* context, void (*on_part)(void*, size_t, DOM::RustFFI::DateTimePartKind, size_t))
{
    Unicode::CalendarPattern pattern;
    if (pattern_components & DOM::RustFFI::DATE_TIME_PATTERN_YEAR)
        pattern.year = Unicode::CalendarPatternStyle::Numeric;
    if (pattern_components & DOM::RustFFI::DATE_TIME_PATTERN_MONTH)
        pattern.month = Unicode::CalendarPatternStyle::TwoDigit;
    if (pattern_components & DOM::RustFFI::DATE_TIME_PATTERN_DAY)
        pattern.day = Unicode::CalendarPatternStyle::TwoDigit;
    if (pattern_components & DOM::RustFFI::DATE_TIME_PATTERN_HOUR)
        pattern.hour = Unicode::CalendarPatternStyle::TwoDigit;
    if (pattern_components & DOM::RustFFI::DATE_TIME_PATTERN_MINUTE)
        pattern.minute = Unicode::CalendarPatternStyle::TwoDigit;
    if (pattern_components & DOM::RustFFI::DATE_TIME_PATTERN_SECOND)
        pattern.second = Unicode::CalendarPatternStyle::TwoDigit;

    using Kind = DOM::RustFFI::DateTimePartKind;
    auto formatter = Unicode::DateTimeFormat::create_for_pattern_options(Unicode::default_locale(), u"UTC"sv, pattern);
    for (size_t sample = 0; sample < sample_count; ++sample) {
        for (auto const& part : formatter->format_to_parts(epoch_milliseconds[sample])) {
            Optional<Kind> kind;
            if (part.type == u"literal"sv)
                kind = Kind::Literal;
            else if (part.type == u"year"sv)
                kind = Kind::Year;
            else if (part.type == u"month"sv)
                kind = Kind::Month;
            else if (part.type == u"day"sv)
                kind = Kind::Day;
            else if (part.type == u"hour"sv)
                kind = Kind::Hour;
            else if (part.type == u"minute"sv)
                kind = Kind::Minute;
            else if (part.type == u"second"sv)
                kind = Kind::Second;
            else if (part.type == u"dayPeriod"sv)
                kind = Kind::DayPeriod;
            if (kind.has_value())
                on_part(context, sample, *kind, Utf16String(part.value).into_raw());
        }
    }
}

}

// NB: What the steps of the input element, which libweb_rust runs, ask of C++.
namespace Web::DOM::RustFFI {

size_t web_html_to_casefold(size_t string)
{
    return Utf16String::adopt_raw(string).to_casefold().into_raw();
}

}
