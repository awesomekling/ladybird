/*
 * Copyright (c) 2024, Sam Atkins <sam@ladybird.org>
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

#include <AK/Utf16String.h>
#include <LibWebCommon/CSS/StyleSheetIdentifier.h>

namespace Web::CSS {

StringView style_sheet_identifier_type_to_string(StyleSheetIdentifier::Type type)
{
    switch (type) {
    case StyleSheetIdentifier::Type::StyleElement:
        return "StyleElement"sv;
    case StyleSheetIdentifier::Type::LinkElement:
        return "LinkElement"sv;
    case StyleSheetIdentifier::Type::ImportRule:
        return "ImportRule"sv;
    case StyleSheetIdentifier::Type::UserAgent:
        return "UserAgent"sv;
    case StyleSheetIdentifier::Type::UserStyle:
        return "UserStyle"sv;
    }
    VERIFY_NOT_REACHED();
}

Optional<StyleSheetIdentifier::Type> style_sheet_identifier_type_from_string(StringView string)
{
    if (string == "StyleElement"sv)
        return StyleSheetIdentifier::Type::StyleElement;
    if (string == "LinkElement"sv)
        return StyleSheetIdentifier::Type::LinkElement;
    if (string == "ImportRule"sv)
        return StyleSheetIdentifier::Type::ImportRule;
    if (string == "UserAgent"sv)
        return StyleSheetIdentifier::Type::UserAgent;
    if (string == "UserStyle"sv)
        return StyleSheetIdentifier::Type::UserStyle;
    return {};
}

}
