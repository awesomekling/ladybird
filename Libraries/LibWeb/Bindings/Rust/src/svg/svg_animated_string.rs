/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedString, https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedString

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::Trace;
use libweb_rust::dom::node_class::NodeClassId;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate};
use crate::bindings::world::BrandedCallContext;
use crate::dom::element::CppElement;
use crate::svg::reflection::reflected_object;
use crate::trusted_types::trusted_script_url::TrustedScriptURL;
use crate::trusted_types::trusted_type_policy::{
    TrustedType, TrustedTypeName, TrustedTypeOrString, get_trusted_type_compliant_string_for_script,
};

/// (DOMString or TrustedScriptURL), the value that baseVal takes and returns.
pub(crate) enum DOMStringOrTrustedScriptURL {
    DOMString(Utf16String),
    TrustedScriptURL(Ref<TrustedScriptURL>),
}

impl From<DOMStringOrTrustedScriptURL> for TrustedTypeOrString {
    fn from(value: DOMStringOrTrustedScriptURL) -> Self {
        match value {
            DOMStringOrTrustedScriptURL::DOMString(value) => Self::String(value),
            DOMStringOrTrustedScriptURL::TrustedScriptURL(value) => {
                Self::TrustedType(TrustedType::TrustedScriptURL(value))
            }
        }
    }
}

/// The deprecated attribute that an SVGAnimatedString additionally reflects: ‘xlink:href’, the only one there is.
#[derive(Clone)]
struct DeprecatedReflectedAttribute {
    local_name: Utf16FlyString,
    prefix: Utf16FlyString,
    namespace: Utf16FlyString,
}

impl DeprecatedReflectedAttribute {
    fn xlink_href() -> Self {
        Self {
            local_name: ak::fly_string!("href"),
            prefix: ak::fly_string!("xlink"),
            namespace: ak::fly_string!("http://www.w3.org/1999/xlink"),
        }
    }

    fn value(&self, element: &CppElement) -> Option<Utf16String> {
        element.get_attribute_ns(Some(&self.namespace), &self.local_name)
    }
}

// https://svgwg.org/svg2-draft/types.html#InterfaceSVGAnimatedString
#[derive(Trace)]
pub(crate) struct SVGAnimatedString {
    element: CppElement,
    #[gc(untraced)]
    reflected_attribute: Utf16FlyString,
    #[gc(untraced)]
    deprecated_reflected_attribute: Option<DeprecatedReflectedAttribute>,
}

impl Wrappable for SVGAnimatedString {}

impl SVGAnimatedString {
    /// The SVGAnimatedString of the reflecting IDL attribute of `this` that reflects `attribute`, which additionally
    /// reflects the deprecated ‘xlink:href’ attribute if `reflects_xlink_href` is true.
    pub(crate) fn reflect(this: &DomNode, attribute: &'static str, reflects_xlink_href: bool) -> Ref<Self> {
        reflected_object(this, attribute, 0, None, |vm, element, reflected_attribute| {
            allocate(vm, |_| Self {
                element,
                reflected_attribute,
                deprecated_reflected_attribute: reflects_xlink_href.then(DeprecatedReflectedAttribute::xlink_href),
            })
        })
    }
}

impl SVGAnimatedString {
    fn reflected_attribute_value(&self) -> Option<Utf16String> {
        self.element.get_attribute_ns(None, &self.reflected_attribute)
    }

    fn value(&self) -> Utf16String {
        // On getting baseVal or animVal, the following steps are run:
        // 1. If the reflected attribute is not present, then:
        let Some(value) = self.reflected_attribute_value() else {
            // 1. If the SVGAnimatedString object is defined to additionally reflect a second, deprecated attribute,
            //    and that attribute is present, then return its value.
            if let Some(value) = self
                .deprecated_reflected_attribute
                .as_ref()
                .and_then(|attribute| attribute.value(&self.element))
            {
                return value;
            }

            // 2. Otherwise, if the reflected attribute has an initial value, then return it.
            // NB: None of the attributes reflected this way has an initial value.

            // 3. Otherwise, return the empty string.
            return Utf16String::default();
        };

        // 2. Otherwise, the reflected attribute is present. Return its value.
        value
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedString__baseVal
    pub(crate) fn base_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<DOMStringOrTrustedScriptURL> {
        Ok(DOMStringOrTrustedScriptURL::DOMString(self.value()))
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedString__baseVal
    pub(crate) fn set_base_val(
        &self,
        cx: &BrandedCallContext<'_>,
        base_val: DOMStringOrTrustedScriptURL,
    ) -> WebIdlResult<()> {
        let base_val = TrustedTypeOrString::from(base_val);

        // 1. If the reflected attribute’s element is an SVGScriptElement, let value be the result of executing the Get
        //    Trusted Type compliant string algorithm, with TrustedScriptURL, reflected attribute’s Document’s relevant
        //    global object, 'SVGScriptElement href', and 'script'.
        // AD-HOC: Only the href of the element is a script URL, not its className, which the steps would check too.
        let element: DomNode = self.element.cell().into();
        let value = if element.class_id() == NodeClassId::SVGScriptElement
            && self.reflected_attribute == ak::fly_string!("href")
        {
            get_trusted_type_compliant_string_for_script(
                &element,
                cx,
                TrustedTypeName::TrustedScriptURL,
                base_val,
                "SVGScriptElement href",
            )?
        }
        // 2. Otherwise, let value be the specified value.
        else {
            base_val.stringified()
        };

        // 3. If the reflected attribute is not present, the SVGAnimatedString object is defined to additionally reflect
        //    a second, deprecated attribute, and that deprecated attribute is present, then set that deprecated
        //    attribute to value.
        if self.reflected_attribute_value().is_none()
            && let Some(attribute) = &self.deprecated_reflected_attribute
            && attribute.value(&self.element).is_some()
        {
            self.element
                .set_attribute_value_ns(&attribute.local_name, value, &attribute.prefix, &attribute.namespace);
            return Ok(());
        }

        // 4. Otherwise, set the reflected attribute to value.
        self.element.set_attribute_value(&self.reflected_attribute, value);
        Ok(())
    }

    // https://svgwg.org/svg2-draft/types.html#__svg__SVGAnimatedString__animVal
    pub(crate) fn anim_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Utf16String> {
        Ok(self.value())
    }
}
