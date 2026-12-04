/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Array.h>
#include <AK/ByteString.h>
#include <AK/Diagnostics.h>
#include <AK/HashMap.h>
#include <LibUnicode/ICU.h>
#include <LibUnicode/TextMapping.h>
#include <unicode/brkiter.h>
#include <unicode/casemap.h>
#include <unicode/edits.h>
#include <unicode/stringoptions.h>

namespace Unicode {

// OPTIMIZATION: Without an iterator of its own, icu::CaseMap::toTitle() builds a word break iterator for the locale on
//               every call, which costs far more than mapping a short text. This is the iterator it would build.
static icu::BreakIterator& title_break_iterator_for(char const* locale_name)
{
    using Cache = HashMap<ByteString, NonnullOwnPtr<icu::BreakIterator>>;
    // NB: Destroy each thread's ICU objects when that thread exits.
#ifdef AK_COMPILER_CLANG
    AK_IGNORE_DIAGNOSTIC("-Wexit-time-destructors", static thread_local Cache s_iterators)
#else
    static thread_local Cache s_iterators;
#endif

    StringView key { locale_name, __builtin_strlen(locale_name) };
    if (auto iterator = s_iterators.get(key); iterator.has_value())
        return **iterator;

    UErrorCode status = U_ZERO_ERROR;
    auto iterator = adopt_own_if_nonnull(icu::BreakIterator::createWordInstance(icu::Locale { locale_name }, status));
    verify_icu_success(status);
    auto& result = *iterator;
    s_iterators.set(key, iterator.release_nonnull());
    return result;
}

static void apply_case_mapping_to(Utf16View const& string, CaseMapping mapping, Optional<Utf16View> const& locale, bool preserve_existing, UnicodeTextMappingOutput output)
{
    auto icu_source = icu_string(string);
    auto const* source = reinterpret_cast<char16_t const*>(icu_source.getBuffer());
    auto const source_length = icu_source.length();

    // NB: An empty name is ICU's root locale, which no language tailors. A null name would be the default locale of the
    //     process, which maps an English i to a dotted capital I on a Turkish system.
    char const* locale_name = "";
    if (locale.has_value()) {
        auto locale_string = MUST(locale->to_utf8(AllowLonelySurrogates::Yes));
        if (auto locale_data = LocaleData::for_locale(locale_string.bytes_as_string_view()); locale_data.has_value())
            locale_name = locale_data->locale().getName();
    }

    auto map = [&](char16_t* destination, i32 destination_capacity, icu::Edits* edits, UErrorCode& status) {
        switch (mapping) {
        case CaseMapping::Lowercase:
            return icu::CaseMap::toLower(locale_name, 0, source, source_length, destination, destination_capacity, edits, status);
        case CaseMapping::Uppercase:
            return icu::CaseMap::toUpper(locale_name, 0, source, source_length, destination, destination_capacity, edits, status);
        case CaseMapping::Titlecase: {
            u32 options = 0;
            if (preserve_existing)
                options |= U_TITLECASE_NO_LOWERCASE;
            return icu::CaseMap::toTitle(locale_name, options, &title_break_iterator_for(locale_name), source, source_length, destination, destination_capacity, edits, status);
        }
        }
        VERIFY_NOT_REACHED();
    };

    // OPTIMIZATION: A short text is mapped once, into a buffer on the stack. Only a text whose mapping does not fit there
    //               is mapped twice: once to learn the length of the mapping, and once to fill it.
    Array<char16_t, 256> inline_destination;
    icu::Edits icu_edits;
    UErrorCode status = U_ZERO_ERROR;
    auto const destination_length = map(inline_destination.data(), static_cast<i32>(inline_destination.size()), &icu_edits, status);
    if (status == U_BUFFER_OVERFLOW_ERROR) {
        status = U_ZERO_ERROR;
        icu_edits.reset();
        auto* destination = reinterpret_cast<char16_t*>(output.allocate_text(output.context, destination_length));
        VERIFY(map(destination, destination_length, &icu_edits, status) == destination_length);
        verify_icu_success(status);
    } else {
        verify_icu_success(status);
        auto* destination = reinterpret_cast<char16_t*>(output.allocate_text(output.context, destination_length));
        __builtin_memcpy(destination, inline_destination.data(), static_cast<size_t>(destination_length) * sizeof(char16_t));
    }

    auto iterator = icu_edits.getFineChangesIterator();
    while (iterator.next(status)) {
        if (iterator.oldLength() == iterator.newLength())
            continue;
        output.append_edit(output.context,
            static_cast<size_t>(iterator.sourceIndex()),
            static_cast<size_t>(iterator.oldLength()),
            static_cast<size_t>(iterator.destinationIndex()),
            static_cast<size_t>(iterator.newLength()));
    }
    verify_icu_success(status);
}

}

extern "C" void unicode_apply_case_mapping(u16 const* text, size_t length, u8 mapping, u16 const* locale, size_t locale_length, bool preserve_existing, UnicodeTextMappingOutput output)
{
    VERIFY(mapping <= to_underlying(Unicode::CaseMapping::Titlecase));
    auto locale_view = locale ? Optional<Utf16View> { Utf16View { reinterpret_cast<char16_t const*>(locale), locale_length } } : Optional<Utf16View> {};
    Unicode::apply_case_mapping_to({ reinterpret_cast<char16_t const*>(text), length }, static_cast<Unicode::CaseMapping>(mapping), locale_view,
        preserve_existing, output);
}
