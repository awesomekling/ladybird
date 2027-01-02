/*
 * Copyright (c) 2026-present, the Ladybird developers.
 *
 * SPDX-License-Identifier: BSD-2-Clause
 */

//! The nodes of a page but for its document, and the trees that they are in. The root of a tree has the whole tree in its
//! record, and any other node only refers to its root.

use core::ptr::NonNull;

use ak::{Utf16FlyString, Utf16String};
use libjs_rust::api::snapshot::{KindWithHead, header, next_cell};
use libjs_rust::api::{CellHeader, Gc, block_class_pointer_at};
use libsnapshot_rust::stream::{ByteReader, ByteWriter};
use libsnapshot_rust::{AnyCell, Kind, Loader, Refusal, Rule, Snapshot, Writer};
use libweb_rust::dom::loaded_page::{
    append_attributes, append_child, insert_children, set_style_attribute_awaits_check,
};
use libweb_rust::dom::node::NodeCell;
use libweb_rust::dom::node_core::NodeType;
use libweb_rust::dom::node_ref::NodeRef;
use libweb_rust::dom::page_snapshot::reference_to_node::{KIND_OF_OTHER_NODES, ReferenceToNode};
use libweb_rust::dom::page_snapshot::saved_node::{NodeToMake, SavedElement};
use libweb_rust::dom::page_snapshot::{node_of_cell, refuse_what_files_lack_of_node};
use libweb_rust::html::image::saved_image_element::{
    SavedImageElement, expect_requests_from_file, go_on_after_loading_page,
};

use super::document::DOCUMENT;
use super::listeners::SavedListeners;
use super::observers::SavedRegisteredObservers;
use super::policies::refuse_style_attribute_that_violates_a_policy;
use super::wrappers::ReferenceToWrapper;
use super::{PageLoader, PageWriter, SavedCell, Stage, kind_of};
use crate::bindings::world::on_main_thread;
use crate::bindings::wrapper::preserve_wrapper_and_allow_cached_additions;
use crate::html::favicon::SavedFavicon;

pub(super) fn cell_of(node: &NodeCell) -> Gc<CellHeader> {
    // SAFETY: The node is a live cell.
    unsafe { Gc::from_non_null(NonNull::from(node).cast()) }
}

pub(super) fn as_node(cell: Gc<CellHeader>) -> Option<NodeRef> {
    let cell = cell.as_non_null().cast();
    // SAFETY: The cell is live.
    unsafe { node_of_cell(cell, block_class_pointer_at(cell.as_ptr().cast()).cast()) }
}

pub(super) fn rule_of(page: &PageWriter<'_>, node: NodeRef) -> Rule {
    if core::ptr::eq(node.cell(), page.document.cell()) {
        return Rule::Written(&DOCUMENT);
    }
    if node.is_document() || !core::ptr::eq(node.document().cell(), page.document.cell()) {
        return Rule::Refused("a node of another document, or that document");
    }
    match NodeToMake::of(on_main_thread(page.vm), node.cell()) {
        Some(_) => {
            page.nodes.add(cell_of(node.cell()));
            Rule::Written(&NODE)
        }
        None => Rule::Refused("a shadow root, or an Attr node"),
    }
}

static NODE: Kind = kind_of::<SavedNode>();

pub(super) const NODE_WITH_HEAD: KindWithHead = KindWithHead {
    kind: &NODE,
    write_head: |cell, writer, output| {
        let node = as_node(cell).expect("it is a node");
        output.byte(node.node_type().value() as u8);
        let node = NodeToMake::of(on_main_thread(writer.vm), node.cell());
        write_head(&node.expect("rule_of() refuses any other"), output);
    },
    make: |loader, input| {
        let page = PageLoader::of_realm_loader(loader);
        let node = read_head(input)?.make(on_main_thread(page.vm), page.document.cell());
        let node = cell_of(node.cell());
        page.nodes.add(node);
        Ok(node)
    },
};

#[derive(Snapshot)]
struct SavedNode {
    #[snapshot("element")]
    element: Option<SavedElement>,
    #[snapshot("icon")]
    icon: Option<SavedFavicon>,
    #[snapshot("tree")]
    tree: PlaceInTree,
    #[snapshot("wrapper")]
    wrapper: Option<ReferenceToWrapper>,
    #[snapshot("wrappers of what attributes return")]
    wrappers_of_attributes: Vec<ReferenceToWrapper>,
    #[snapshot("listeners")]
    listeners: SavedListeners,
    #[snapshot("observers")]
    registered_observers: SavedRegisteredObservers,
}

impl SavedCell for SavedNode {
    const NAME: &'static str = KIND_OF_OTHER_NODES;
    type Cell = NodeRef;

    fn cell_from(cell: AnyCell) -> NodeRef {
        as_node(header(cell)).expect("rule_of() gives this kind to nodes")
    }

    fn refuse_what_files_lack(node: NodeRef, _: &PageWriter<'_>, writer: &mut Writer<'_>) {
        refuse_what_files_lack_of_node(node, writer);
        if node.is_element() {
            refuse_style_attribute_that_violates_a_policy(node.cell(), writer);
        }
    }

    fn of(node: NodeRef, page: &PageWriter<'_>) -> Self {
        Self {
            element: SavedElement::of(on_main_thread(page.vm), node.cell()),
            icon: SavedFavicon::of_node(node),
            tree: PlaceInTree::of(node),
            wrapper: ReferenceToWrapper::of_preserving_node(page, node),
            wrappers_of_attributes: ReferenceToWrapper::of_attributes_of_node(page, node),
            listeners: SavedListeners::of(NonNull::from(node.cell()).cast()),
            registered_observers: SavedRegisteredObservers::of(page, node.cell()),
        }
    }

    fn make(loader: &mut Loader<'_>) -> Result<AnyCell, Refusal> {
        next_cell(loader, &NODE)
    }

    fn restore(self, node: NodeRef, page: &PageLoader<'_>) -> Result<(), Refusal> {
        if let Some(element) = self.element {
            if !element.attributes.is_empty() {
                page.in_stage(Stage::Attributes, move |page| {
                    let cx = on_main_thread(page.vm);
                    if !append_attributes(cx, node.cell(), &element.attributes) {
                        return Err(Refusal::damaged("no page has an element with these attributes"));
                    }
                    set_style_attribute_awaits_check(cx, node.cell(), element.style_attribute_awaits_check);
                    Ok(())
                });
            }
            if let Some(inline_style) = element.inline_style {
                page.in_stage(Stage::Attributes, move |page| {
                    inline_style.restore(on_main_thread(page.vm), node.cell())
                });
            }
            if let Some(image) = element.image {
                restore_image(page, node, image);
            }
            if let Some(link) = element.link {
                page.in_stage(Stage::StyleSheets, move |page| {
                    link.restore(on_main_thread(page.vm), node.cell())
                });
            }
            if let Some(script) = element.script {
                page.in_stage(Stage::Elements, move |page| {
                    script.restore(on_main_thread(page.vm), node.cell())
                });
            }
            if let Some(dialog) = element.dialog {
                dialog.restore(on_main_thread(page.vm), node.cell())?;
            }
            if let Some(form_control) = element.form_control {
                page.in_stage(Stage::Attributes, move |page| {
                    form_control.restore_before_insertion(on_main_thread(page.vm), node.cell())?;
                    page.in_stage(Stage::Elements, move |page| {
                        form_control.restore_after_insertion(on_main_thread(page.vm), node.cell())
                    });
                    Ok(())
                });
            }
            if let Some(scroll_position) = element.scroll_position {
                page.in_stage(Stage::Interaction, move |page| {
                    scroll_position.restore(on_main_thread(page.vm), node.cell());
                    Ok(())
                });
            }
            if let Some(timeline) = element.svg_timeline {
                timeline.restore(on_main_thread(page.vm), node.cell())?;
            }
            if let Some(style_sheet) = element.style_sheet {
                page.in_stage(Stage::StyleSheets, move |page| {
                    style_sheet.restore(on_main_thread(page.vm), node.cell())
                });
            }
        }
        if let Some(icon) = self.icon {
            page.in_stage(Stage::OnceLoaded, move |page| {
                icon.restore_of_node(page.vm, &page.document, node)
            });
        }
        self.tree.restore(page, node);
        if let Some(wrapper) = self.wrapper {
            preserve_wrapper_and_allow_cached_additions(page.vm, wrapper.object());
        }
        self.listeners.restore(page, NonNull::from(node.cell()).cast());
        self.registered_observers.restore(page, node);
        Ok(())
    }
}

fn restore_image(page: &PageLoader<'_>, element: NodeRef, image: SavedImageElement) {
    page.in_stage(Stage::BeforeInsertion, move |page| {
        expect_requests_from_file(on_main_thread(page.vm), element.cell())
    });
    let waits_to_come_into_view = image.waits_to_come_into_view();
    page.in_stage(Stage::Elements, move |page| {
        image.restore(on_main_thread(page.vm), element.cell())
    });
    page.in_stage(Stage::OnceLoaded, move |page| {
        go_on_after_loading_page(on_main_thread(page.vm), element.cell(), waits_to_come_into_view)
    });
}

#[derive(Snapshot)]
enum PlaceInTree {
    #[snapshot("in the tree of")]
    Inside(ReferenceToNode),
    #[snapshot("root of")]
    Root(SavedTree),
}

impl PlaceInTree {
    fn of(node: NodeRef) -> Self {
        match node.parent() {
            Some(_) => Self::Inside(ReferenceToNode(node.root())),
            None => Self::Root(SavedTree::of(node)),
        }
    }

    fn restore(self, page: &PageLoader<'_>, node: NodeRef) {
        match self {
            Self::Root(tree) => tree.restore(page, node),
            Self::Inside(ReferenceToNode(root)) => page.in_stage(Stage::Elements, move |_| match node.root() == root {
                true => Ok(()),
                false => Err(Refusal::damaged("a node is not in the tree that it says")),
            }),
        }
    }
}

/// The descendants of a root in tree order, and how many children each of the nodes has.
#[derive(Snapshot)]
pub(super) struct SavedTree {
    #[snapshot("number of children of the root")]
    number_of_children: u32,
    #[snapshot("descendants")]
    descendants: Vec<(ReferenceToNode, u32)>,
}

pub(super) struct TreeToPutTogether {
    root: NodeRef,
    tree: SavedTree,
}

impl SavedTree {
    pub(super) fn of(root: NodeRef) -> Self {
        let number_of_children = |node: NodeRef| node.children().count() as u32;
        let descendants = root.descendants();
        Self {
            number_of_children: number_of_children(root),
            descendants: descendants
                .map(|node| (ReferenceToNode(node), number_of_children(node)))
                .collect(),
        }
    }

    pub(super) fn restore(self, page: &PageLoader<'_>, root: NodeRef) {
        page.trees.borrow_mut().push(TreeToPutTogether { root, tree: self });
    }
}

pub(super) fn put_trees_together(page: &PageLoader<'_>) -> Result<(), Refusal> {
    let is_page_like_that = page.trees.take().into_iter().all(|tree| put_together(page, tree));
    match is_page_like_that {
        true => Ok(()),
        false => Err(Refusal::damaged("no page has a tree like that")),
    }
}

/// Appends the nodes to each other, and then has the children of the root join it with all that they have by then.
#[must_use]
fn put_together(page: &PageLoader<'_>, TreeToPutTogether { root, tree }: TreeToPutTogether) -> bool {
    let cx = || on_main_thread(page.vm);
    let mut children_of_root = Vec::new();
    let mut ancestors = vec![(root, tree.number_of_children)];
    for (ReferenceToNode(node), number_of_children) in tree.descendants {
        while ancestors.pop_if(|(_, missing)| *missing == 0).is_some() {}
        let Some((parent, missing)) = ancestors.last_mut() else {
            return false;
        };
        *missing -= 1;
        let parent = *parent;
        if ancestors.len() == 1 {
            children_of_root.push(node);
        } else if !append_child(cx(), parent.cell(), node.cell()) {
            return false;
        }
        ancestors.push((node, number_of_children));
    }
    let is_complete = ancestors.iter().all(|(_, missing)| *missing == 0);
    is_complete && (children_of_root.is_empty() || insert_children(cx(), root.cell(), &children_of_root))
}

fn write_head(node: &NodeToMake, output: &mut ByteWriter) {
    let text = |output: &mut ByteWriter, text: &Utf16String| output.text(text.as_units());
    let name = |output: &mut ByteWriter, name: &Utf16FlyString| output.text(name.as_units());
    let name_or_none = |output: &mut ByteWriter, value: &Option<Utf16FlyString>| {
        output.boolean(value.is_some());
        if let Some(value) = value {
            name(output, value);
        }
    };
    match node {
        NodeToMake::Element {
            namespace,
            prefix,
            local_name,
        } => {
            name_or_none(output, namespace);
            name_or_none(output, prefix);
            name(output, local_name);
        }
        NodeToMake::Text(data) | NodeToMake::CDATASection(data) | NodeToMake::Comment(data) => text(output, data),
        NodeToMake::ProcessingInstruction { target, data } => {
            name(output, target);
            text(output, data);
        }
        NodeToMake::DocumentType {
            name: name_of_type,
            public_id,
            system_id,
        } => {
            name(output, name_of_type);
            text(output, public_id);
            text(output, system_id);
        }
        NodeToMake::DocumentFragment => {}
    }
}

fn read_head(input: &mut ByteReader<'_>) -> Result<NodeToMake, Refusal> {
    let name = |input: &mut ByteReader<'_>| input.text().map(|name| Utf16FlyString::from_utf16_string(&name));
    let name_or_none = |input: &mut ByteReader<'_>| input.boolean()?.then(|| name(input)).transpose();
    Ok(match NodeType::from_value(input.byte()?.into()) {
        NodeType::ELEMENT_NODE => NodeToMake::Element {
            namespace: name_or_none(input)?,
            prefix: name_or_none(input)?,
            local_name: name(input)?,
        },
        NodeType::TEXT_NODE => NodeToMake::Text(input.text()?),
        NodeType::CDATA_SECTION_NODE => NodeToMake::CDATASection(input.text()?),
        NodeType::COMMENT_NODE => NodeToMake::Comment(input.text()?),
        NodeType::PROCESSING_INSTRUCTION_NODE => NodeToMake::ProcessingInstruction {
            target: name(input)?,
            data: input.text()?,
        },
        NodeType::DOCUMENT_TYPE_NODE => NodeToMake::DocumentType {
            name: name(input)?,
            public_id: input.text()?,
            system_id: input.text()?,
        },
        NodeType::DOCUMENT_FRAGMENT_NODE => NodeToMake::DocumentFragment,
        _ => return Err(Refusal::damaged("a node has no type")),
    })
}
