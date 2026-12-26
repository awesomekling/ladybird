/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! SVGAnimatedPreserveAspectRatio,
//! https://svgwg.org/svg2-draft/coords.html#InterfaceSVGAnimatedPreserveAspectRatio

use core::ffi::c_void;
use core::ptr::NonNull;

use libjs_rust::api::Trace;

use crate::bindings::WebIdlResult;
use crate::bindings::dom_node::DomNode;
use crate::bindings::interface::{Ref, Wrappable, allocate, cell_from_abi};
use crate::bindings::world::BrandedCallContext;
use crate::svg::reflection::reflected_object;
use crate::svg::svg_preserve_aspect_ratio::SVGPreserveAspectRatio;

// https://svgwg.org/svg2-draft/coords.html#InterfaceSVGAnimatedPreserveAspectRatio
#[derive(Trace)]
pub(crate) struct SVGAnimatedPreserveAspectRatio {
    base_val: Ref<SVGPreserveAspectRatio>,
    anim_val: Ref<SVGPreserveAspectRatio>,
}

impl Wrappable for SVGAnimatedPreserveAspectRatio {}

impl SVGAnimatedPreserveAspectRatio {
    pub(crate) fn base_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGPreserveAspectRatio>> {
        Ok(self.base_val)
    }

    pub(crate) fn anim_val(&self, _: &BrandedCallContext<'_>) -> WebIdlResult<Ref<SVGPreserveAspectRatio>> {
        Ok(self.anim_val)
    }
}

impl SVGAnimatedPreserveAspectRatio {
    /// The SVGAnimatedPreserveAspectRatio of the reflecting IDL attribute of `this` that reflects its
    /// ‘preserveAspectRatio’ attribute.
    pub(crate) fn reflect(this: &DomNode) -> Ref<Self> {
        reflected_object(
            this,
            "preserveAspectRatio",
            0,
            Some(synchronize_cell),
            |vm, element, _| {
                // On getting baseVal or animVal, an SVGPreserveAspectRatio object is returned that reflects the base value
                // of the ‘preserveAspectRatio’ attribute on the SVG element that the object with the reflecting IDL
                // attribute of type SVGAnimatedPreserveAspectRatio was obtained from.
                let base_val = SVGPreserveAspectRatio::create(vm, element.clone(), None);
                let anim_val = SVGPreserveAspectRatio::create(vm, element, Some(base_val));
                allocate(vm, |_| SVGAnimatedPreserveAspectRatio { base_val, anim_val })
            },
        )
    }
}

fn synchronize_cell(cell: NonNull<c_void>) {
    // SAFETY: The element passes the cell of an SVGAnimatedPreserveAspectRatio that it keeps.
    let aspect_ratio = unsafe { cell_from_abi::<SVGAnimatedPreserveAspectRatio>(cell.as_ptr()) };
    aspect_ratio.base_val.attribute_changed();
}
