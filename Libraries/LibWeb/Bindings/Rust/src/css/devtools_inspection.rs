/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The rules that apply to an element, its computed style, its box and its fonts, in the form the DevTools protocol
//! describes them in.

use ak::Utf16String;
use libcompositing_rust::css_pixels::CssPixels;
use libipc_rust::wire::{Decode, Encode};
use libjs_rust::api::Vm;
use libweb_rust::applied_rules::{
    AppliedDeclaration, AppliedRule, AppliedRuleOrigin, AppliedRulesOptions, StyleSheetIdentifier, StyleSheetOwnerType,
    applied_rules,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::inspected_style::{
    InspectedBox, InspectedLayout, UsedFont, inspected_computed_style, inspected_layout, prepare_to_inspect, used_fonts,
};
use libweb_rust::{NativeRuleType, NativeStyleSheet};
use serde_json::{Map, Value, json};

use super::css_rule::on_main_thread;
use super::css_style_sheet::CSSStyleSheet;

fn json_of_declaration(declaration: &AppliedDeclaration) -> Value {
    json!({
        "name": declaration.name.to_utf8(),
        "value": declaration.value.to_utf8(),
        "priority": if declaration.important { "important" } else { "" },
        "isCustomProperty": declaration.is_custom_property,
        "inherits": declaration.inherits,
        "isNameValid": declaration.is_name_valid,
        "isValid": declaration.is_valid,
    })
}

fn json_of_style_sheet_identifier(identifier: &StyleSheetIdentifier) -> Value {
    let mut object = json!({
        "type": match identifier.owner_type {
            StyleSheetOwnerType::StyleElement => "StyleElement",
            StyleSheetOwnerType::LinkElement => "LinkElement",
            StyleSheetOwnerType::ImportRule => "ImportRule",
        },
    });
    if let Some(id) = identifier.dom_element_unique_id {
        object["domElementUniqueId"] = id.into();
    }
    if let Some(url) = &identifier.url {
        object["url"] = url.to_utf8().into();
    }
    object["ruleCount"] = identifier.rule_count.into();
    object
}

/// The cssText of the rule that `path` leads to from `sheet`, as script reads it.
fn css_text(vm: &Vm, sheet: &NativeStyleSheet, path: &[usize]) -> Utf16String {
    let (&index, path) = path.split_first().expect("a path leads to a rule");
    let mut rule = CSSStyleSheet::of_native(vm, sheet).rule_list(vm).rule_at(vm, index);
    for &index in path {
        rule = rule
            .child_rules(vm)
            .expect("a path goes through rules with child rules")
            .rule_at(vm, index);
    }
    rule.serialized(vm)
}

fn json_of_rule(vm: &Vm, rule: &AppliedRule) -> Value {
    /// The type that stands for a style attribute, which is no rule of CSSOM.
    const STYLE_ATTRIBUTE: i64 = 100;

    let mut matched_selector_indexes = Vec::new();
    let mut object = match &rule.origin {
        AppliedRuleOrigin::StyleAttribute { css_text, .. } => json!({
            "type": STYLE_ATTRIBUTE,
            "className": STYLE_ATTRIBUTE,
            "cssText": css_text.to_utf8(),
        }),
        AppliedRuleOrigin::StyleRule {
            sheet,
            path,
            rule_type,
            selectors,
            ..
        } => {
            matched_selector_indexes = (0..selectors.len()).filter(|&index| selectors[index].matches).collect();
            json!({
                "type": *rule_type as i64,
                "className": if *rule_type == NativeRuleType::Style { "CSSStyleRule" } else { "CSSNestedDeclarations" },
                "selectors": selectors.iter().map(|selector| selector.text.to_utf8()).collect::<Vec<_>>(),
                "selectorsSpecificity": selectors.iter().map(|selector| selector.specificity).collect::<Vec<_>>(),
                "cssText": css_text(vm, sheet, path).to_utf8(),
            })
        }
    };
    object["authoredText"] = rule.authored_text.to_utf8().into();
    object["declarations"] = rule.declarations.iter().map(json_of_declaration).collect();
    match &rule.origin {
        AppliedRuleOrigin::StyleAttribute { node_id, .. } => {
            object["isSystem"] = false.into();
            object["nodeId"] = (*node_id).into();
        }
        AppliedRuleOrigin::StyleRule { sheet_identifier, .. } => {
            if let Some(identifier) = sheet_identifier {
                object["ruleId"] = json_of_style_sheet_identifier(identifier);
            }
        }
    }

    let mut entry = json!({
        "rule": object,
        "isSystem": false,
        "matchedSelectorIndexes": matched_selector_indexes,
    });
    match rule.inherited_node_id {
        Some(node_id) => entry["inheritedNodeId"] = node_id.into(),
        None => entry["inherited"] = Value::Null,
    }
    entry
}

fn json_of_applied_rules(element: &NodeCell, pseudo_element: Option<u8>, options: AppliedRulesOptions) -> Value {
    let vm = Vm::of_this_thread();
    #[cfg_attr(
        ladybird_gc_lints,
        expect(
            gc_container_on_stack,
            reason = "the scopes that match the element, which is live, hold the sheets"
        )
    )]
    let rules = applied_rules(on_main_thread(), element, pseudo_element, options);
    rules.iter().map(|rule| json_of_rule(vm, rule)).collect()
}

fn json_of_box(inspected: InspectedBox) -> Value {
    let mut object = Map::new();
    let mut set = |key: &str, value: CssPixels| object.insert(key.to_owned(), value.to_double().into());
    set("width", inspected.content_width);
    set("height", inspected.content_height);
    for (prefix, suffix, sides) in [
        ("padding", "", &inspected.padding),
        ("margin", "", &inspected.margin),
        ("border", "-width", &inspected.border),
    ] {
        set(&format!("{prefix}-top{suffix}"), sides.top);
        set(&format!("{prefix}-right{suffix}"), sides.right);
        set(&format!("{prefix}-bottom{suffix}"), sides.bottom);
        set(&format!("{prefix}-left{suffix}"), sides.left);
    }
    object.extend(
        inspected
            .properties
            .into_iter()
            .map(|(name, value)| (name, value.into())),
    );
    object.into()
}

fn json_of_font(font: UsedFont) -> Value {
    json!({ "name": font.family, "size": font.point_size, "weight": font.weight })
}

/// What DevTools asks about an element. Laid out as WebView::DOMNodeProperties::Type.
#[derive(Clone, Copy, Debug, Encode, Decode, PartialEq)]
#[repr(u8)]
pub enum InspectedProperties {
    AppliedStyleRules,
    ComputedStyle,
    Layout,
    UsedFonts,
}

/// What is asked about the element, or about its pseudo-element: null for one without what is asked.
pub(crate) fn inspect_element(
    element: &NodeCell,
    pseudo_element: Option<u8>,
    asked: InspectedProperties,
    rules: AppliedRulesOptions,
) -> Value {
    let cx = on_main_thread();
    if !prepare_to_inspect(cx, element, pseudo_element) {
        return Value::Null;
    }
    match asked {
        InspectedProperties::AppliedStyleRules => json_of_applied_rules(element, pseudo_element, rules),
        InspectedProperties::ComputedStyle => inspected_computed_style(cx, element, pseudo_element)
            .map(|properties| properties.into_iter().collect())
            .unwrap_or_default(),
        // Nodes without layout (aka non-visible nodes) do not have box metrics, but DevTools can still ask for
        // their style rules and computed properties.
        InspectedProperties::Layout => match inspected_layout(cx, element, pseudo_element) {
            None => Value::Null,
            Some(InspectedLayout::NoBox) => json!({}),
            Some(InspectedLayout::Box(inspected)) => json_of_box(inspected),
        },
        InspectedProperties::UsedFonts => used_fonts(cx, element, pseudo_element)
            .into_iter()
            .map(json_of_font)
            .collect(),
    }
}
