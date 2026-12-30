//! Arena-backed DOM tree.

use std::collections::HashMap;

use veyra_common::Url;

use crate::selector::{MatchContext, Selector};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct NodeId(pub u32);

/// A hasher for maps keyed by `NodeId`. Node ids are small dense integers
/// chosen by the engine, so SipHash's flooding resistance buys nothing and
/// cost ~9% of a table-heavy page's load (selector matching and layout look
/// nodes up millions of times).
#[derive(Default, Clone, Copy)]
pub struct NodeHasher(u64);

impl std::hash::Hasher for NodeHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }
    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for b in bytes {
            self.0 = (self.0.rotate_left(8) ^ *b as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        }
    }
    #[inline]
    fn write_u32(&mut self, v: u32) {
        self.0 = (self.0 ^ v as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
    #[inline]
    fn write_usize(&mut self, v: usize) {
        self.0 = (self.0 ^ v as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
    }
}

pub type NodeBuildHasher = std::hash::BuildHasherDefault<NodeHasher>;
pub type NodeMap<V> = std::collections::HashMap<NodeId, V, NodeBuildHasher>;
pub type NodeSet = std::collections::HashSet<NodeId, NodeBuildHasher>;

impl NodeId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeType {
    Document,
    Doctype(String),
    Element(String),
    Text(String),
    Comment(String),
}

#[derive(Debug, Clone)]
pub struct Node {
    pub node_type: NodeType,
    pub parent: Option<NodeId>,
    pub children: Vec<NodeId>,
    pub attrs: Vec<(String, String)>,
    pub source_line: u32,
    /// Set when the HTML parser inserts nodes; used by the inspector.
    pub generated: bool,
    /// Version of child-list mutations inside this node's subtree.
    subtree_epoch: u64,
    /// Version of attribute writes and child-list mutations inside this
    /// node's subtree. A style subtree cache stores this to prove that no
    /// element below it changed without walking the subtree.
    style_epoch: u64,
}

impl Node {
    pub fn is_element(&self) -> bool {
        matches!(self.node_type, NodeType::Element(_))
    }
    pub fn is_text(&self) -> bool {
        matches!(self.node_type, NodeType::Text(_))
    }
    pub fn tag(&self) -> &str {
        match &self.node_type {
            NodeType::Element(t) => t,
            _ => "",
        }
    }
    pub fn node_value(&self) -> Option<&str> {
        match &self.node_type {
            NodeType::Text(t) | NodeType::Comment(t) => Some(t),
            NodeType::Doctype(t) => Some(t),
            _ => None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Document {
    nodes: Vec<Node>,
    pub root: NodeId,
    pub base_url: Url,
    pub url: Url,
    pub quirks_mode: bool,
    pub title: String,
    pub content_type: String,
    pub ready_state: String,
    /// Document element cache maintained by the parser.
    pub html: Option<NodeId>,
    pub head: Option<NodeId>,
    pub body: Option<NodeId>,
    /// Shadow trees: host element -> shadow root node.
    pub shadow_roots: NodeMap<NodeId>,
    /// Host -> ShadyDOM root fragment. These roots emulate shadow trees in the
    /// light tree, so layout and `shadow_root()` keep ignoring them; lifecycle
    /// walks use this map to reach their children.
    pub shady_roots: NodeMap<NodeId>,
    /// Reverse map: shadow root -> host element.
    pub shadow_hosts: NodeMap<NodeId>,
    /// Slot element -> assigned light-DOM nodes.
    pub slot_assignments: NodeMap<Vec<NodeId>>,
    /// Light-DOM node -> the slot it is assigned to (the reverse of
    /// `slot_assignments`), so style matching can ask "which slot is this
    /// node in" without scanning every slot on the page per element.
    pub assigned_slot: NodeMap<NodeId>,
    /// `<template>` -> its content DocumentFragment. A template element has
    /// no children of its own: what the parser reads between its tags
    /// lives in this inert fragment, out of reach of queries and scripts.
    pub template_contents: HashMap<NodeId, NodeId>,
    /// Per-element version of its tag and attribute set. Every `set_attr` and
    /// `remove_attr` bumps it, so a style memo can keep a fact hash for a node
    /// and know when it is stale without re-reading the strings.
    attr_epochs: NodeMap<u64>,
    next_attr_epoch: u64,
    /// Bumped on every change to a child list, shadow tree or slot
    /// assignment. Layout caches keyed by child lists store this value and
    /// drop their entries when it changes.
    child_epoch: u64,
    /// Bumped only on shadow-tree, slot and reset changes, which can change
    /// child-derived lists without a direct local child-list mutation.
    shadow_epoch: u64,
}

impl Document {
    pub fn new(url: Url) -> Document {
        let mut doc = Document {
            nodes: Vec::new(),
            root: NodeId(0),
            base_url: url.clone(),
            url,
            quirks_mode: false,
            title: String::new(),
            content_type: "text/html".into(),
            ready_state: "loading".into(),
            html: None,
            head: None,
            body: None,
            shadow_roots: Default::default(),
            shady_roots: Default::default(),
            shadow_hosts: Default::default(),
            template_contents: Default::default(),
            slot_assignments: Default::default(),
            assigned_slot: Default::default(),
            attr_epochs: Default::default(),
            next_attr_epoch: 0,
            child_epoch: 0,
            shadow_epoch: 0,
        };
        let root = doc.alloc(NodeType::Document);
        doc.root = root;
        doc
    }

    /// Releases spare capacity in the node vector and per-node child/attribute
    /// vectors after a load has settled.
    pub fn shrink_to_fit(&mut self) {
        self.nodes.shrink_to_fit();
        for n in &mut self.nodes {
            n.children.shrink_to_fit();
            n.attrs.shrink_to_fit();
        }
        self.shadow_roots.shrink_to_fit();
        self.shady_roots.shrink_to_fit();
        self.shadow_hosts.shrink_to_fit();
        self.slot_assignments.shrink_to_fit();
        self.assigned_slot.shrink_to_fit();
        self.template_contents.shrink_to_fit();
    }

    /// Live allocated bytes held by the node store and its id maps.
    pub fn memory_bytes(&self) -> (usize, usize) {
        let mut store = self.nodes.capacity() * std::mem::size_of::<Node>();
        for n in &self.nodes {
            store += n.children.capacity() * std::mem::size_of::<NodeId>();
            store += n.attrs.capacity() * std::mem::size_of::<(String, String)>();
        }
        let mut maps = self.shadow_roots.capacity() * std::mem::size_of::<(NodeId, NodeId)>();
        maps += self.shady_roots.capacity() * std::mem::size_of::<(NodeId, NodeId)>();
        maps += self.shadow_hosts.capacity() * std::mem::size_of::<(NodeId, NodeId)>();
        maps += self.slot_assignments.capacity() * std::mem::size_of::<(NodeId, Vec<NodeId>)>();
        maps += self.assigned_slot.capacity() * std::mem::size_of::<(NodeId, NodeId)>();
        maps += self.template_contents.capacity() * std::mem::size_of::<(NodeId, NodeId)>();
        (store, maps)
    }

    pub fn alloc(&mut self, node_type: NodeType) -> NodeId {
        let id = NodeId(self.nodes.len() as u32);
        self.nodes.push(Node {
            node_type,
            parent: None,
            children: Vec::new(),
            attrs: Vec::new(),
            source_line: 0,
            generated: false,
            subtree_epoch: 0,
            style_epoch: 0,
        });
        id
    }

    pub fn node(&self, id: NodeId) -> Option<&Node> {
        self.nodes.get(id.index())
    }

    pub fn node_mut(&mut self, id: NodeId) -> Option<&mut Node> {
        self.nodes.get_mut(id.index())
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn create_element(&mut self, tag: &str) -> NodeId {
        self.alloc(NodeType::Element(tag.to_ascii_lowercase()))
    }

    pub fn create_text(&mut self, text: &str) -> NodeId {
        self.alloc(NodeType::Text(text.to_string()))
    }

    pub fn create_comment(&mut self, text: &str) -> NodeId {
        self.alloc(NodeType::Comment(text.to_string()))
    }

    // ---- tree mutation ---------------------------------------------------

    fn bump_child_epoch(&mut self) {
        self.child_epoch = self.child_epoch.wrapping_add(1);
        self.shadow_epoch = self.shadow_epoch.wrapping_add(1);
    }

    /// Records a child-list change at `parent` and every ancestor whose
    /// subtree contains that list.
    fn bump_child_epoch_at(&mut self, parent: NodeId) {
        self.child_epoch = self.child_epoch.wrapping_add(1);
        let mut cur = Some(parent);
        while let Some(n) = cur {
            let Some(node) = self.nodes.get_mut(n.index()) else { break };
            node.subtree_epoch = node.subtree_epoch.wrapping_add(1);
            node.style_epoch = node.style_epoch.wrapping_add(1);
            cur = node.parent;
        }
    }

    /// Records an attribute write at `node` and every ancestor whose subtree
    /// contains it.
    fn bump_style_epoch_at(&mut self, node: NodeId) {
        let mut cur = Some(node);
        while let Some(n) = cur {
            let Some(node) = self.nodes.get_mut(n.index()) else { break };
            node.style_epoch = node.style_epoch.wrapping_add(1);
            cur = node.parent;
        }
    }

    /// Version of attribute writes and child-list mutations inside `node`'s
    /// DOM subtree.
    pub fn style_epoch(&self, node: NodeId) -> u64 {
        self.node(node).map_or(0, |n| n.style_epoch)
    }

    /// Changes whenever any node's child list, shadow tree or slot assignment
    /// changes. A cache of child-derived lists stores this and invalidates on
    /// a mismatch.
    pub fn child_epoch(&self) -> u64 {
        self.child_epoch
    }

    /// Version of child-list mutations inside `node`'s DOM subtree.
    pub fn subtree_epoch(&self, node: NodeId) -> u64 {
        self.node(node).map_or(0, |n| n.subtree_epoch)
    }

    /// Version of shadow-tree, slot and reset changes.
    pub fn shadow_epoch(&self) -> u64 {
        self.shadow_epoch
    }

    pub fn append(&mut self, parent: NodeId, child: NodeId) {
        if parent == child || self.is_ancestor(child, parent) {
            return;
        }
        self.detach(child);
        if let Some(n) = self.node_mut(child) {
            n.parent = Some(parent);
        }
        if let Some(p) = self.node_mut(parent) {
            p.children.push(child);
        }
        self.bump_child_epoch_at(parent);
        self.refresh_caches();
    }

    pub fn insert_before(&mut self, parent: NodeId, child: NodeId, reference: Option<NodeId>) {
        if parent == child || self.is_ancestor(child, parent) {
            return;
        }
        self.detach(child);
        let ref_idx = reference.and_then(|r| {
            self.node(parent).and_then(|p| p.children.iter().position(|c| *c == r))
        });
        if let Some(n) = self.node_mut(child) {
            n.parent = Some(parent);
        }
        if let Some(p) = self.node_mut(parent) {
            match ref_idx {
                Some(i) => p.children.insert(i, child),
                None => p.children.push(child),
            }
        }
        self.bump_child_epoch_at(parent);
        self.refresh_caches();
    }

    pub fn detach(&mut self, node: NodeId) {
        let parent = self.node(node).and_then(|n| n.parent);
        if let Some(p) = parent {
            if let Some(pn) = self.node_mut(p) {
                pn.children.retain(|c| *c != node);
            }
            if let Some(n) = self.node_mut(node) {
                n.parent = None;
            }
            self.bump_child_epoch_at(p);
        }
    }

    pub fn remove(&mut self, node: NodeId) {
        self.detach(node);
        self.refresh_caches();
    }

    pub fn replace_child(&mut self, parent: NodeId, new_child: NodeId, old_child: NodeId) {
        if let Some(p) = self.node(parent) {
            if let Some(idx) = p.children.iter().position(|c| *c == old_child) {
                self.detach(old_child);
                self.detach(new_child);
                if let Some(n) = self.node_mut(new_child) {
                    n.parent = Some(parent);
                }
                if let Some(p) = self.node_mut(parent) {
                    let idx = idx.min(p.children.len());
                    p.children.insert(idx, new_child);
                }
            }
        }
        self.bump_child_epoch_at(parent);
        self.refresh_caches();
    }

    pub fn is_ancestor(&self, maybe_ancestor: NodeId, node: NodeId) -> bool {
        let mut cur = self.parent(node);
        while let Some(n) = cur {
            if n == maybe_ancestor {
                return true;
            }
            cur = self.parent(n);
        }
        false
    }

    /// Drops every node and cached reference.
    ///
    /// A page that is being torn down can still be reachable from a leaked JS
    /// object graph (the interpreter has no tracing collector); keeping the
    /// whole arena alive for it would keep the page's DOM, attributes and text
    /// in memory for the life of the process. Nothing can execute against a
    /// finished page, so the contents are released instead.
    pub fn reset(&mut self) {
        self.nodes.clear();
        self.nodes.shrink_to_fit();
        self.shadow_roots.clear();
        self.shady_roots.clear();
        self.shadow_hosts.clear();
        self.slot_assignments.clear();
        self.assigned_slot.clear();
        self.html = None;
        self.head = None;
        self.body = None;
        self.title.clear();
        self.bump_child_epoch();
    }

    pub fn is_in_document(&self, node: NodeId) -> bool {
        let mut cur = Some(node);
        while let Some(n) = cur {
            if n == self.root {
                return true;
            }
            // A shadow root is not in the light tree; continue through its host.
            cur = match self.parent(n) {
                Some(p) => Some(p),
                None => self.shadow_hosts.get(&n).copied(),
            };
        }
        false
    }

    /// Records the host of a shadow root created outside `attach_shadow`
    /// (the ShadyDOM compatibility layer builds its own fragment).
    pub fn set_shadow_host(&mut self, root: NodeId, host: NodeId) {
        self.shadow_hosts.insert(root, host);
        self.shady_roots.insert(host, root);
        self.bump_child_epoch();
    }

    pub fn shady_root(&self, host: NodeId) -> Option<NodeId> {
        self.shady_roots.get(&host).copied()
    }

    /// Attaches a shadow root to `host`, or returns the existing one.
    pub fn attach_shadow(&mut self, host: NodeId) -> NodeId {
        if let Some(root) = self.shadow_roots.get(&host) {
            return *root;
        }
        let root = self.create_element("#shadow-root");
        self.shadow_roots.insert(host, root);
        self.shadow_hosts.insert(root, host);
        self.bump_child_epoch();
        root
    }

    pub fn shadow_root(&self, host: NodeId) -> Option<NodeId> {
        self.shadow_roots.get(&host).copied()
    }

    pub fn host_of(&self, root: NodeId) -> Option<NodeId> {
        self.shadow_hosts.get(&root).copied()
    }

    pub fn is_shadow_root(&self, node: NodeId) -> bool {
        self.shadow_hosts.contains_key(&node)
    }

    /// True when `node` is a shadow-tree descendant of `root` (not slotted
    /// light content, which belongs to the outer tree).
    pub fn in_shadow_tree(&self, node: NodeId, root: NodeId) -> bool {
        let mut cur = Some(node);
        while let Some(n) = cur {
            if n == root {
                return true;
            }
            cur = self.parent(n);
        }
        false
    }

    /// True when the node lives inside any shadow tree.
    pub fn is_in_shadow(&self, node: NodeId) -> bool {
        let mut cur = Some(node);
        while let Some(n) = cur {
            if self.shadow_hosts.contains_key(&n) {
                return true;
            }
            cur = self.parent(n);
        }
        false
    }

    /// True when `node` is assigned to a slot inside `root`'s shadow tree.
    pub fn assigned_in_shadow(&self, node: NodeId, root: NodeId) -> bool {
        self.assigned_slot
            .get(&node)
            .map(|slot| self.in_shadow_tree(*slot, root))
            .unwrap_or(false)
    }

    /// The name of the slot a light-DOM child is assigned to.
    pub fn slot_name(&self, node: NodeId) -> &str {
        self.attr(node, "slot").unwrap_or("")
    }

    /// Recomputes slot assignment for every shadow host.
    pub fn distribute_slots(&mut self) {
        let any_live = self
            .shadow_roots
            .keys()
            .any(|host| self.is_in_document(*host));
        if !any_live {
            if !self.slot_assignments.is_empty() || !self.assigned_slot.is_empty() {
                self.slot_assignments.clear();
                self.assigned_slot.clear();
                self.bump_child_epoch();
            }
            return;
        }
        self.slot_assignments.clear();
        self.assigned_slot.clear();
        self.bump_child_epoch();
        let hosts: Vec<(NodeId, NodeId)> = self
            .shadow_roots
            .iter()
            .filter(|(h, _)| self.is_in_document(**h))
            .map(|(h, r)| (*h, *r))
            .collect();
        for (host, root) in hosts {
            let light: Vec<NodeId> = self.children(host).to_vec();
            // Slots in tree order: when two slots share a name, the first one
            // gets the light children and the second shows its fallback.
            let mut stack = vec![root];
            let mut slots = Vec::new();
            while let Some(n) = stack.pop() {
                if n != root && self.tag_name(n) == "slot" {
                    slots.push(n);
                }
                stack.extend(self.children(n).iter().rev().copied());
            }
            let mut taken: std::collections::HashSet<String> = std::collections::HashSet::new();
            for slot in slots {
                let name = self.attr(slot, "name").unwrap_or("").to_string();
                let name = name.as_str();
                if !taken.insert(name.to_string()) {
                    self.slot_assignments.insert(slot, Vec::new());
                    continue;
                }
                // Text nodes have no `slot` attribute, so only the default
                // slot can take them.
                let assigned: Vec<NodeId> = light
                    .iter()
                    .copied()
                    .filter(|c| match self.node(*c) {
                        Some(n) if n.is_element() => self.slot_name(*c) == name,
                        Some(n) if n.is_text() => name.is_empty(),
                        _ => false,
                    })
                    .collect();
                for n in &assigned {
                    self.assigned_slot.insert(*n, slot);
                }
                self.slot_assignments.insert(slot, assigned);
            }
        }
    }

    /// Children used for layout/painting, borrowed in place. A shadow host
    /// renders its shadow tree; a slot renders its assigned light children (or
    /// its fallback). Layout uses this slice instead of cloning the list.
    pub fn rendered_children_slice(&self, node: NodeId) -> &[NodeId] {
        if let Some(assigned) = self.slot_assignments.get(&node) {
            if !assigned.is_empty() {
                return assigned.as_slice();
            }
        }
        if let Some(root) = self.shadow_roots.get(&node) {
            return self.children(*root);
        }
        self.children(node)
    }

    /// Children used for layout/painting. A shadow host renders its shadow
    /// tree; a slot renders its assigned light children (or its fallback).
    pub fn rendered_children(&self, node: NodeId) -> Vec<NodeId> {
        self.rendered_children_slice(node).to_vec()
    }

    fn refresh_caches(&mut self) {
        if let Some(html) = self.html {
            if self.parent(html) != Some(self.root) {
                self.html = None;
                self.head = None;
                self.body = None;
            }
        }
        if self.html.is_none() {
            self.html = self
                .node(self.root)
                .and_then(|r| r.children.iter().copied().find(|c| self.tag_name(*c) == "html"));
        }
        if self.head.is_none() {
            self.head = self.html.and_then(|h| {
                self.node(h).and_then(|n| n.children.iter().copied().find(|c| self.tag_name(*c) == "head"))
            });
        }
        if self.body.is_none() {
            self.body = self.html.and_then(|h| {
                self.node(h).and_then(|n| n.children.iter().copied().find(|c| self.tag_name(*c) == "body"))
            });
        }
    }

    pub fn document_element(&self) -> Option<NodeId> {
        self.html.or_else(|| {
            self.node(self.root)
                .and_then(|r| r.children.iter().copied().find(|c| self.node(*c).map(|n| n.is_element()).unwrap_or(false)))
        })
    }

    pub fn head(&self) -> Option<NodeId> {
        self.head
    }

    pub fn body(&self) -> Option<NodeId> {
        self.body
    }

    pub fn parent(&self, node: NodeId) -> Option<NodeId> {
        self.node(node).and_then(|n| n.parent)
    }

    pub fn children(&self, node: NodeId) -> &[NodeId] {
        self.node(node).map(|n| n.children.as_slice()).unwrap_or(&[])
    }

    pub fn attrs(&self, node: NodeId) -> &[(String, String)] {
        self.node(node).map(|n| n.attrs.as_slice()).unwrap_or(&[])
    }

    pub fn element_children(&self, node: NodeId) -> Vec<NodeId> {
        self.children(node)
            .iter()
            .copied()
            .filter(|c| self.node(*c).map(|n| n.is_element()).unwrap_or(false))
            .collect()
    }

    pub fn element_siblings(&self, node: NodeId) -> Vec<NodeId> {
        match self.parent(node) {
            Some(p) => self.element_children(p),
            None => vec![node],
        }
    }

    /// Sibling nodes of `node` (itself included), without allocating. A
    /// parentless node has none; callers treat it as its own only sibling.
    fn sibling_slice(&self, node: NodeId) -> &[NodeId] {
        match self.parent(node) {
            Some(p) => self.children(p),
            None => &[],
        }
    }

    pub fn prev_element_sibling(&self, node: NodeId) -> Option<NodeId> {
        let sibs = self.sibling_slice(node);
        let idx = sibs.iter().position(|c| *c == node)?;
        sibs[..idx].iter().rev().copied().find(|c| self.is_element(*c))
    }

    pub fn next_element_sibling(&self, node: NodeId) -> Option<NodeId> {
        let sibs = self.sibling_slice(node);
        let idx = sibs.iter().position(|c| *c == node)?;
        sibs[idx + 1..].iter().copied().find(|c| self.is_element(*c))
    }

    /// 1-based position among element siblings (from the end when asked).
    /// Selector matching calls this for every `:nth-child`/`:first-child`/
    /// `:last-child` test, so it counts in place: building a sibling vector
    /// per call made restyling a long list quadratic in allocations.
    pub fn element_index(&self, node: NodeId, from_end: bool) -> usize {
        let sibs = self.sibling_slice(node);
        let Some(pos) = sibs.iter().position(|c| *c == node) else { return 1 };
        let range: &[NodeId] = if from_end { &sibs[pos + 1..] } else { &sibs[..pos] };
        1 + range.iter().filter(|c| self.is_element(**c)).count()
    }

    pub fn element_index_of_type(&self, node: NodeId, from_end: bool) -> usize {
        let tag = self.tag_name(node);
        let sibs = self.sibling_slice(node);
        let Some(pos) = sibs.iter().position(|c| *c == node) else { return 1 };
        let range: &[NodeId] = if from_end { &sibs[pos + 1..] } else { &sibs[..pos] };
        1 + range.iter().filter(|c| self.is_element(**c) && self.tag_name(**c) == tag).count()
    }

    pub fn tag_name(&self, node: NodeId) -> &str {
        self.node(node).map(|n| n.tag()).unwrap_or("")
    }

    pub fn node_name(&self, node: NodeId) -> String {
        match self.node(node).map(|n| &n.node_type) {
            Some(NodeType::Element(t)) => t.to_ascii_uppercase(),
            Some(NodeType::Text(_)) => "#text".into(),
            Some(NodeType::Comment(_)) => "#comment".into(),
            Some(NodeType::Document) => "#document".into(),
            Some(NodeType::Doctype(_)) => "#doctype".into(),
            None => String::new(),
        }
    }

    pub fn is_element(&self, node: NodeId) -> bool {
        self.node(node).map(|n| n.is_element()).unwrap_or(false)
    }

    // ---- attributes ------------------------------------------------------

    pub fn attr(&self, node: NodeId, name: &str) -> Option<&str> {
        self.node(node)
            .and_then(|n| n.attrs.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str()))
    }

    pub fn attr_pairs(&self, node: NodeId) -> &[(String, String)] {
        self.node(node).map(|n| n.attrs.as_slice()).unwrap_or(&[])
    }

    /// The resource an `<img>`/`<source>` should load: `src` when it is a real
    /// URL, otherwise the widest `srcset` candidate. Chromium chooses between
    /// candidates by `sizes` and pixel density; at desktop width the widest
    /// one is what the page ends up showing, so taking it keeps both the
    /// detail and the intrinsic aspect ratio.
    pub fn image_source(&self, node: NodeId) -> Option<String> {
        if let Some(src) = self.attr(node, "src") {
            let src = src.trim();
            if !src.is_empty() {
                return Some(src.to_string());
            }
        }
        let srcset = self.attr(node, "srcset")?;
        let mut best: Option<(f32, String)> = None;
        for part in srcset.split(',') {
            let mut words = part.split_whitespace();
            let Some(url) = words.next() else { continue };
            if url.is_empty() {
                continue;
            }
            let weight = words.next().and_then(parse_srcset_descriptor).unwrap_or(1.0);
            if best.as_ref().map(|(w, _)| weight > *w).unwrap_or(true) {
                best = Some((weight, url.to_string()));
            }
        }
        best.map(|(_, url)| url)
    }

    pub fn set_attr(&mut self, node: NodeId, name: &str, value: &str) {
        if let Some(n) = self.node_mut(node) {
            let lower = name.to_ascii_lowercase();
            if let Some(slot) = n.attrs.iter_mut().find(|(k, _)| *k == lower) {
                slot.1 = value.to_string();
            } else {
                n.attrs.push((lower, value.to_string()));
            }
        }
        self.next_attr_epoch = self.next_attr_epoch.wrapping_add(1);
        self.attr_epochs.insert(node, self.next_attr_epoch);
        self.bump_style_epoch_at(node);
    }

    pub fn remove_attr(&mut self, node: NodeId, name: &str) {
        if let Some(n) = self.node_mut(node) {
            n.attrs.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        }
        self.next_attr_epoch = self.next_attr_epoch.wrapping_add(1);
        self.attr_epochs.insert(node, self.next_attr_epoch);
        self.bump_style_epoch_at(node);
    }

    /// Version of `node`'s tag and attribute set. Changes on every attribute
    /// write, so a cached hash of those facts can be trusted while it matches.
    pub fn attr_epoch(&self, node: NodeId) -> u64 {
        self.attr_epochs.get(&node).copied().unwrap_or(0)
    }

    pub fn has_class(&self, node: NodeId, class: &str) -> bool {
        self.attr(node, "class")
            .map(|c| c.split_ascii_whitespace().any(|x| x == class))
            .unwrap_or(false)
    }

    pub fn classes(&self, node: NodeId) -> Vec<String> {
        self.attr(node, "class")
            .map(|c| c.split_ascii_whitespace().map(|s| s.to_string()).collect())
            .unwrap_or_default()
    }

    pub fn add_class(&mut self, node: NodeId, class: &str) {
        let mut classes = self.classes(node);
        if !classes.iter().any(|c| c == class) {
            classes.push(class.to_string());
            self.set_attr(node, "class", &classes.join(" "));
        }
    }

    pub fn remove_class(&mut self, node: NodeId, class: &str) {
        let mut classes = self.classes(node);
        classes.retain(|c| c != class);
        self.set_attr(node, "class", &classes.join(" "));
    }

    pub fn toggle_class(&mut self, node: NodeId, class: &str, force: Option<bool>) -> bool {
        let has = self.has_class(node, class);
        let next = force.unwrap_or(!has);
        if next && !has {
            self.add_class(node, class);
        } else if !next && has {
            self.remove_class(node, class);
        }
        next
    }

    pub fn id(&self, node: NodeId) -> Option<&str> {
        self.attr(node, "id")
    }

    // ---- content ---------------------------------------------------------

    /// Every non-ASCII code point the document's text could render (text
    /// nodes, shadow trees and detached nodes included, plus form values,
    /// placeholders and alt text), sorted. ASCII is always assumed present.
    /// Used to skip `@font-face` subsets whose `unicode-range` no text
    /// needs, as browsers do.
    pub fn used_code_points(&self) -> Vec<u32> {
        let mut set: std::collections::HashSet<u32> = std::collections::HashSet::new();
        let mut add = |s: &str| {
            for c in s.chars() {
                if !c.is_ascii() {
                    set.insert(c as u32);
                }
            }
        };
        for n in &self.nodes {
            match &n.node_type {
                NodeType::Text(t) => add(t),
                NodeType::Element(_) => {
                    for (k, v) in &n.attrs {
                        if matches!(k.as_str(), "value" | "placeholder" | "alt" | "label") {
                            add(v);
                        }
                    }
                }
                _ => {}
            }
        }
        let mut out: Vec<u32> = set.into_iter().collect();
        out.sort_unstable();
        out
    }

    pub fn text_content(&self, node: NodeId) -> String {
        let mut out = String::new();
        self.collect_text(node, &mut out);
        out
    }

    fn collect_text(&self, node: NodeId, out: &mut String) {
        match self.node(node).map(|n| &n.node_type) {
            Some(NodeType::Text(t)) => out.push_str(t),
            Some(NodeType::Element(_)) | Some(NodeType::Document) => {
                for c in self.children(node) {
                    self.collect_text(*c, out);
                }
            }
            _ => {}
        }
    }

    /// Text used for rendering and find-in-page; omits scripts, styles and
    /// the document head.
    pub fn visible_text(&self) -> String {
        let mut out = String::new();
        let start = self.body().or_else(|| self.document_element()).unwrap_or(self.root);
        self.collect_visible_text(start, &mut out);
        out
    }

    fn collect_visible_text(&self, node: NodeId, out: &mut String) {
        if self.is_skipped_for_rendering(node) {
            return;
        }
        match self.node(node).map(|n| &n.node_type) {
            Some(NodeType::Text(t)) => out.push_str(t),
            _ => {
                for c in self.children(node) {
                    self.collect_visible_text(*c, out);
                    let tag = self.tag_name(*c);
                    if matches!(tag, "p" | "div" | "br" | "li" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "tr" | "section") {
                        out.push('\n');
                    }
                }
            }
        }
    }

    pub fn is_skipped_for_rendering(&self, node: NodeId) -> bool {
        matches!(self.tag_name(node), "script" | "style" | "head" | "title" | "meta" | "link" | "template" | "noscript")
    }

    pub fn set_text_content(&mut self, node: NodeId, text: &str) {
        // Character data nodes hold their value directly; replacing their
        // textContent must not append a child to a leaf node.
        match self.node(node).map(|n| n.node_type.clone()) {
            Some(NodeType::Text(_)) => {
                if let Some(n) = self.node_mut(node) {
                    n.node_type = NodeType::Text(text.to_string());
                }
                return;
            }
            Some(NodeType::Comment(_)) => {
                if let Some(n) = self.node_mut(node) {
                    n.node_type = NodeType::Comment(text.to_string());
                }
                return;
            }
            _ => {}
        }
        // Remove existing children.
        let children = self.children(node).to_vec();
        for c in children {
            self.detach(c);
        }
        if !text.is_empty() {
            let t = self.create_text(text);
            self.append(node, t);
        }
    }

    pub fn inner_html(&self, node: NodeId) -> String {
        let mut out = String::new();
        for c in self.children(self.serialized_children_of(node)) {
            self.serialize(*c, &mut out);
        }
        out
    }

    /// Whose children serialize as `node`'s: a template's content fragment.
    fn serialized_children_of(&self, node: NodeId) -> NodeId {
        self.template_contents.get(&node).copied().unwrap_or(node)
    }

    /// The content fragment of a `<template>`, created empty when missing.
    pub fn template_content(&mut self, template: NodeId) -> NodeId {
        if let Some(f) = self.template_contents.get(&template) {
            return *f;
        }
        let frag = self.create_element("fragment");
        self.template_contents.insert(template, frag);
        frag
    }

    /// Moves the children the parser put inside each `<template>` under
    /// `root` (shadow trees and nested templates included) into the
    /// template's content fragment.
    pub fn adopt_template_contents(&mut self, root: NodeId) {
        let mut stack = vec![root];
        let mut guard = 0usize;
        while let Some(n) = stack.pop() {
            guard += 1;
            if guard > 5_000_000 {
                break;
            }
            if self.tag_name(n) == "template" && !self.children(n).is_empty() {
                let content = self.template_content(n);
                for kid in self.children(n).to_vec() {
                    self.detach(kid);
                    self.append(content, kid);
                }
            }
            if let Some(content) = self.template_contents.get(&n).copied() {
                stack.push(content);
            }
            if let Some(shadow) = self.shadow_roots.get(&n).copied() {
                stack.push(shadow);
            }
            stack.extend(self.children(n).iter().rev().copied());
        }
    }

    pub fn outer_html(&self, node: NodeId) -> String {
        let mut out = String::new();
        self.serialize(node, &mut out);
        out
    }

    pub fn serialize(&self, node: NodeId, out: &mut String) {
        match self.node(node).map(|n| &n.node_type) {
            Some(NodeType::Text(t)) => {
                // Text inside raw-text elements is serialized literally so
                // `el.innerHTML = other.innerHTML` round-trips script source.
                let raw = self.parent(node).map_or(false, |p| {
                    matches!(
                        self.tag_name(p),
                        "script" | "style" | "xmp" | "iframe" | "noembed" | "noframes" | "plaintext" | "noscript"
                    )
                });
                if raw {
                    out.push_str(t);
                } else {
                    escape_serialized(t, false, out);
                }
            }
            Some(NodeType::Comment(t)) => {
                out.push_str("<!--");
                out.push_str(t);
                out.push_str("-->");
            }
            Some(NodeType::Doctype(name)) => {
                out.push_str("<!DOCTYPE ");
                out.push_str(name);
                out.push('>');
            }
            Some(NodeType::Element(tag)) => {
                // SVG's camel-case element names (`linearGradient`) are
                // stored lower-case by the parser; serialize them as written.
                let tag = svg_camel_name(tag).unwrap_or(tag);
                out.push('<');
                out.push_str(tag);
                for (k, v) in self.attr_pairs(node) {
                    out.push(' ');
                    out.push_str(k);
                    out.push_str("=\"");
                    escape_serialized(v, true, out);
                    out.push('"');
                }
                out.push('>');
                if is_void_element(tag) {
                    return;
                }
                for c in self.children(self.serialized_children_of(node)) {
                    self.serialize(*c, out);
                }
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
            Some(NodeType::Document) => {
                for c in self.children(node) {
                    self.serialize(*c, out);
                }
            }
            None => {}
        }
    }

    pub fn clone_node(&mut self, node: NodeId, deep: bool) -> NodeId {
        let new_id = match self.node(node).map(|n| n.node_type.clone()) {
            Some(nt) => {
                let id = self.alloc(nt);
                for (k, v) in self.attr_pairs(node).to_vec() {
                    self.set_attr(id, &k, &v);
                }
                id
            }
            None => return self.alloc(NodeType::Comment(String::new())),
        };
        if deep {
            for c in self.children(node).to_vec() {
                let cloned = self.clone_node(c, true);
                self.append(new_id, cloned);
            }
        }
        new_id
    }

    // ---- queries ---------------------------------------------------------

    pub fn get_element_by_id(&self, id: &str) -> Option<NodeId> {
        self.walk::<NodeId, _>(self.root, &mut |doc, n| {
            if doc.is_element(n) && doc.attr(n, "id") == Some(id) {
                Some(n)
            } else {
                None
            }
        })
    }

    pub fn get_elements_by_tag_name(&self, tag: &str) -> Vec<NodeId> {
        let mut out = Vec::new();
        self.walk::<NodeId, _>(self.root, &mut |doc, n| {
            if doc.is_element(n) && (tag == "*" || doc.tag_name(n).eq_ignore_ascii_case(tag)) {
                out.push(n);
            }
            None
        });
        out
    }

    pub fn get_elements_by_class_name(&self, class: &str) -> Vec<NodeId> {
        let mut out = Vec::new();
        self.walk::<NodeId, _>(self.root, &mut |doc, n| {
            if doc.has_class(n, class) {
                out.push(n);
            }
            None
        });
        out
    }

    pub fn query_selector(&self, scope: NodeId, selector: &str) -> Option<NodeId> {
        let list = Selector::parse_list(selector)?;
        let ctx = MatchContext { scope: Some(scope), ..Default::default() };
        // `querySelector` only inspects descendants; the scope node itself is
        // never a candidate even when it matches the selector (CSSOM).
        self.walk_including::<NodeId, _>(scope, &mut |doc, n| {
            if n != scope && doc.is_element(n) && crate::selector::matches_selector_list(doc, n, &list, &ctx) {
                Some(n)
            } else {
                None
            }
        })
    }

    pub fn query_selector_all(&self, scope: NodeId, selector: &str) -> Vec<NodeId> {
        let mut out = Vec::new();
        if let Some(list) = Selector::parse_list(selector) {
            let ctx = MatchContext { scope: Some(scope), ..Default::default() };
            // Descendants only: an element never matches its own scoped query.
            // ShadyCSS walks `el.querySelectorAll('*')` recursively, so
            // including the scope turns that walk into an infinite loop.
            self.walk_including::<NodeId, _>(scope, &mut |doc, n| {
                if n != scope && doc.is_element(n) && crate::selector::matches_selector_list(doc, n, &list, &ctx) {
                    out.push(n);
                }
                None
            });
        }
        out
    }

    pub fn matches(&self, node: NodeId, selector: &str) -> bool {
        match Selector::parse_list(selector) {
            Some(list) => crate::selector::matches_selector_list(self, node, &list, &MatchContext::default()),
            None => false,
        }
    }

    pub fn closest(&self, node: NodeId, selector: &str) -> Option<NodeId> {
        let list = Selector::parse_list(selector)?;
        let ctx = MatchContext::default();
        let mut cur = Some(node);
        while let Some(n) = cur {
            if self.is_element(n) && crate::selector::matches_selector_list(self, n, &list, &ctx) {
                return Some(n);
            }
            cur = self.parent(n);
        }
        None
    }

    /// Depth-first pre-order walk of the whole document.
    pub fn walk<T, F>(&self, node: NodeId, f: &mut F) -> Option<T>
    where
        F: FnMut(&Document, NodeId) -> Option<T>,
    {
        if let Some(found) = f(self, node) {
            return Some(found);
        }
        for c in self.children(node) {
            if let Some(found) = self.walk(*c, f) {
                return Some(found);
            }
        }
        None
    }

    pub fn walk_including<T, F>(&self, start: NodeId, f: &mut F) -> Option<T>
    where
        F: FnMut(&Document, NodeId) -> Option<T>,
    {
        self.walk(start, f)
    }

    pub fn elements_in_document_order(&self) -> Vec<NodeId> {
        let mut out = Vec::new();
        self.walk::<NodeId, _>(self.root, &mut |doc, n| {
            if doc.is_element(n) {
                out.push(n);
            }
            None
        });
        out
    }

    /// Effective base URL, honouring `<base href>`.
    pub fn effective_base(&self) -> Url {
        self.walk::<Url, _>(self.root, &mut |doc, n| {
            if doc.tag_name(n) == "base" {
                doc.attr(n, "href").map(|h| doc.base_url.resolve(h))
            } else {
                None
            }
        })
        .unwrap_or_else(|| self.base_url.clone())
    }

    pub fn set_title(&mut self) {
        let title = self.walk::<String, _>(self.root, &mut |doc, n| {
            if doc.tag_name(n) == "title" {
                Some(doc.text_content(n))
            } else {
                None
            }
        });
        if let Some(t) = title {
            self.title = t.split_whitespace().collect::<Vec<_>>().join(" ");
        }
    }
}

pub fn is_void_element(tag: &str) -> bool {
    matches!(
        tag,
        "area" | "base" | "br" | "col" | "embed" | "hr" | "img" | "input" | "link" | "meta" | "param" | "source" | "track" | "wbr"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn doc() -> Document {
        Document::new(Url::parse("https://example.com/").unwrap())
    }

    #[test]
    fn tree_operations() {
        let mut d = doc();
        let html = d.create_element("html");
        let body = d.create_element("body");
        let p = d.create_element("p");
        let t = d.create_text("hello");
        d.append(d.root, html);
        d.append(html, body);
        d.append(body, p);
        d.append(p, t);
        assert_eq!(d.body(), Some(body));
        assert_eq!(d.text_content(body), "hello");
        assert_eq!(d.inner_html(body), "<p>hello</p>");
        assert!(d.is_in_document(t));
        d.remove(p);
        assert_eq!(d.inner_html(body), "");
        assert!(!d.is_in_document(p));
    }

    #[test]
    fn class_and_query() {
        let mut d = doc();
        let html = d.create_element("html");
        let body = d.create_element("body");
        let a = d.create_element("a");
        d.append(d.root, html);
        d.append(html, body);
        d.append(body, a);
        d.set_attr(a, "class", "btn primary");
        d.set_attr(a, "id", "go");
        assert!(d.has_class(a, "primary"));
        assert_eq!(d.get_element_by_id("go"), Some(a));
        assert_eq!(d.query_selector(d.root, "body > a.btn"), Some(a));
        assert_eq!(d.query_selector_all(d.root, ".btn").len(), 1);
        assert!(d.matches(a, "a[href], a.primary"));
        d.toggle_class(a, "primary", None);
        assert!(!d.has_class(a, "primary"));
    }

    #[test]
    fn serialisation_escapes() {
        let mut d = doc();
        let p = d.create_element("p");
        d.set_attr(p, "title", "a<b");
        let t = d.create_text("<hi> & bye");
        d.append(p, t);
        // HTML fragment serialization: `<` stays literal in attribute values,
        // quotes stay literal in text.
        assert_eq!(d.outer_html(p), "<p title=\"a<b\">&lt;hi&gt; &amp; bye</p>");
        let q = d.create_text("\"q\" \u{a0}");
        d.append(p, q);
        assert!(d.outer_html(p).ends_with("\"q\" &nbsp;</p>"));
        // Raw-text elements serialize their text literally; RCDATA escapes it.
        let script = d.create_element("script");
        let code = d.create_text("if (a < b && c > d) {}");
        d.append(script, code);
        assert_eq!(d.outer_html(script), "<script>if (a < b && c > d) {}</script>");
        let title = d.create_element("title");
        let tt = d.create_text("a < b");
        d.append(title, tt);
        assert_eq!(d.outer_html(title), "<title>a &lt; b</title>");
    }

    #[test]
    fn prevents_cycles() {
        let mut d = doc();
        let a = d.create_element("div");
        let b = d.create_element("span");
        d.append(d.root, a);
        d.append(a, b);
        d.append(b, a);
        assert_eq!(d.parent(a), Some(d.root));
    }
}

/// Turns a `srcset` descriptor (`640w`, `2x`, or absent) into a comparable
/// weight. Widths are scaled so a `w` candidate outranks the same number of
/// `x` descriptors, which is what a desktop viewport resolves to.
fn parse_srcset_descriptor(text: &str) -> Option<f32> {
    let t = text.trim();
    if let Some(w) = t.strip_suffix('w') {
        return w.trim().parse::<f32>().ok();
    }
    if let Some(x) = t.strip_suffix('x') {
        return x.trim().parse::<f32>().ok().map(|d| d * 1000.0);
    }
    None
}

/// The HTML fragment serialization escapes: `&`, NBSP, and `<`/`>` in text or
/// `"` in attribute values. Quotes in text and `<` in attributes stay literal,
/// as in every browser's `innerHTML`.
fn escape_serialized(s: &str, attribute: bool, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '"' if attribute => out.push_str("&quot;"),
            '<' if !attribute => out.push_str("&lt;"),
            '>' if !attribute => out.push_str("&gt;"),
            _ => out.push(c),
        }
    }
}

/// The SVG element names whose case the HTML parser restores
/// (`lineargradient` → `linearGradient`).
pub fn svg_camel_name(name: &str) -> Option<&'static str> {
    const NAMES: &[&str] = &[
        "altGlyph", "altGlyphDef", "altGlyphItem", "animateColor", "animateMotion", "animateTransform", "clipPath",
        "feBlend", "feColorMatrix", "feComponentTransfer", "feComposite", "feConvolveMatrix", "feDiffuseLighting",
        "feDisplacementMap", "feDistantLight", "feDropShadow", "feFlood", "feFuncA", "feFuncB", "feFuncG", "feFuncR",
        "feGaussianBlur", "feImage", "feMerge", "feMergeNode", "feMorphology", "feOffset", "fePointLight",
        "feSpecularLighting", "feSpotLight", "feTile", "feTurbulence", "foreignObject", "glyphRef", "linearGradient",
        "radialGradient", "textPath",
    ];
    NAMES.iter().copied().find(|n| n.eq_ignore_ascii_case(name))
}
