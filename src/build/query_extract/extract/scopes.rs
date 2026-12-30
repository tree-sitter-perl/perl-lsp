//! `@scope`, `@context.*`, `@parent`: the lexical tree, the sticky
//! container context, and the inheritance edges declared with a class.

use super::*;
use crate::model::file_analysis::{OpenSections, SectionKind};
use crate::build::query_extract::{ParentEdge, SkelParent};
use std::collections::HashMap;

#[derive(Default)]
pub(super) struct State {
    /// A context whose same-match `@scope` starts AFTER it (C++ namespace:
    /// `@context` is on the name, `@scope` on the body `{`) must be
    /// registered at the BODY depth, not the file depth — else it goes
    /// sticky and leaks past the closing brace; it waits here for the
    /// scope push.
    pending_context: HashMap<usize, (ContextKind, String)>,
    /// Parent edges whose parent is still the written spelling: its index
    /// in `out.parents`, where it was written, and the scope it is written
    /// in. Resolved through the use-map once every import row and class is
    /// in.
    written_parents: Vec<(usize, Point, ScopeId)>,
    /// Each `@scope.header` scope, and the def scope whose header it is:
    /// the scope a name the header declares binds in.
    pub(super) headed: HashMap<ScopeId, ScopeId>,
    /// The scopes that are a class's own, opened by the match whose
    /// `@context.class` names it, and the class's identity.
    class_scopes: HashMap<ScopeId, String>,
    /// Statement-form namespace sections still running, by the scope
    /// depth they were declared at.
    open_sections: OpenSections,
}

impl State {
    /// The class `scope` is the own scope of, by the identity its def
    /// minted: the owner of every member declared directly in it.
    pub(super) fn class_of(&self, scope: ScopeId) -> Option<&str> {
        self.class_scopes.get(&scope).map(String::as_str)
    }
}

/// Record a namespace section under a use-map: a braced one is its body,
/// a statement-form one runs to the end of the enclosing scope until the
/// next one at its depth cuts it short.
pub(super) fn open_section(st: &mut ExtractState, namespace: &str, span: Span, kind: SectionKind) {
    if st.pack.names.use_map_sep().is_none() {
        return;
    }
    let lane = &mut st.out.namespace_ranges;
    match kind {
        SectionKind::Statement => {
            let depth = st.scope_stack.len();
            st.scopes.open_sections.open_statement(lane, namespace.to_string(), span.start, span.end, depth);
        }
        SectionKind::Block => OpenSections::push_block(lane, namespace.to_string(), span),
    }
}

/// The home a declaration in `from` at `at` joins: the class whose own
/// scope is on its `callable_reach`, else the namespace in force there. A
/// class declared in `class Outer:`'s body is `Outer.Inner`; one declared
/// in a method of `Outer` joins the namespace.
pub(super) fn home_of<'s>(st: &'s ExtractState, from: ScopeId, at: Point) -> Option<&'s str> {
    crate::model::file_analysis::callable_reach(&st.out.scopes, from)
        .find_map(|id| st.scopes.class_scopes.get(&id))
        .map(String::as_str)
        .or_else(|| st.namespace_at(at))
}

/// The class whose body the current event is written in, through every
/// callable between: the class a relative mark (`self`, `parent`) names
/// there. Code outside every class body has none, whatever namespace it is
/// in.
pub(super) fn enclosing_class<'s>(st: &'s ExtractState) -> Option<&'s str> {
    st.scope_stack.iter().rev().find_map(|&(_, id)| st.scopes.class_of(id))
}

/// Every scope a class declared in this file opened as its own (a class
/// that reopens has several), by the class's identity, in the order they
/// were opened.
pub(super) fn class_scope_rows(st: &ExtractState) -> Vec<(String, ScopeId)> {
    let mut rows: Vec<(String, ScopeId)> =
        st.scopes.class_scopes.iter().map(|(&id, class)| (class.clone(), id)).collect();
    rows.sort_by_key(|&(_, id)| id);
    rows
}

pub(super) fn handle(st: &mut ExtractState, ix: usize, e: &Event) {
    let pack = st.pack;
    match e.cap {
        // `@scope` = a plain lexical Block; `@scope.sub` = sub-body
        // content (function bodies, prototype signatures, explicit
        // instantiations, requires-expressions) — the kind
        // `scope_within_sub_body` reads to shield params/locals from the
        // outline and the class-content lane. Pack subs carry no name on
        // the scope (the Symbol holds identity); the callable it is the body
        // of names it (`SkelSymbol::body`).
        Capture::Scope(scope_cap) => {
            let id = ScopeId(st.out.scopes.len() as u32);
            st.minted[ix].opens = Some(id);
            // A header is code of the scope around its def's own (the file,
            // for a header the file scope holds).
            let around = match scope_cap {
                ScopeCap::Header => st.out.scopes[st.cur_scope.0 as usize].parent,
                _ => None,
            };
            let (parent, package) = match around {
                Some(around) => {
                    st.scopes.headed.insert(id, st.cur_scope);
                    (around, st.out.scopes[around.0 as usize].package.clone())
                }
                None => (st.cur_scope, st.package.clone()),
            };
            // So does a class's scope and its def, where both are the class's
            // node.
            for on in st.adorned.on_ixs(e) {
                if let Some(doc) = st.minted[on].def_name.and_then(|n| st.minted[n].doc.clone()) {
                    super::docs::name_parameters(st, on, id);
                    super::docs::declare_members(st, on, id);
                    st.docs.insert(id, doc);
                }
            }
            // A callable's body scope and its def are captured on one node:
            // the def names the scope it opens.
            if matches!(scope_cap, ScopeCap::Sub | ScopeCap::SubImplicitReceiver | ScopeCap::SubClosed) {
                for on in st.adorned.on_ixs(e) {
                    if let Some(row) = st.minted[on].def_row {
                        st.out.symbols[row].body = Some(id);
                    }
                }
            }
            st.out.scopes.push(Scope {
                id,
                parent: Some(parent),
                kind: match scope_cap {
                    ScopeCap::Sub | ScopeCap::SubImplicitReceiver | ScopeCap::SubClosed => {
                        ScopeKind::Sub { name: String::new() }
                    }
                    ScopeCap::Block | ScopeCap::Direct | ScopeCap::Header => ScopeKind::Block,
                },
                span: e.span(),
                package,
                owner: None,
                implicit_receiver: scope_cap == ScopeCap::SubImplicitReceiver,
                runs_on: None,
                closed: scope_cap == ScopeCap::SubClosed,
                in_place: false,
                captures: Vec::new(),
                direct: scope_cap == ScopeCap::Direct,
                hints: Vec::new(),
            });
            st.scope_stack.push((st.adorned.end_byte(e), id));
            st.out.scope_count += 1;
            // a context deferred to THIS scope (C++ namespace) →
            // register at the body depth so it pops with the block.
            if let Some((kind, text)) = st.scopes.pending_context.remove(&e.match_id) {
                while st.context_stack.last().is_some_and(|&(d, ..)| d >= st.scope_stack.len()) {
                    st.context_stack.pop();
                }
                match kind {
                    ContextKind::Namespace => open_section(st, &text, e.span(), SectionKind::Block),
                    ContextKind::Class => {
                        st.scopes.class_scopes.insert(id, text.clone());
                    }
                    _ => {}
                }
                st.context_stack.push((st.scope_stack.len(), kind, text));
            }
        }
        Capture::Context(kind) => {
            // Shape the context like a def name (cpp canonicalizes a
            // spec's template spelling) so members' `package` matches
            // the container Symbol's identity exactly. A def named from its
            // anchor is the context its anchor opens.
            let anchored = super::defs::anchored_name(st, e.match_id);
            let text = (pack.shape_name)(anchored.as_deref().unwrap_or(&e.text));
            // A class body's members file under the class's identity, as
            // the class's def minted it.
            let identity = (kind == ContextKind::Class && pack.names.use_map_sep().is_some()).then(|| {
                super::defs::class_of_match(st, e.match_id)
                    .map(str::to_string)
                    .unwrap_or_else(|| st.class_identity(&text, st.cur_scope, e.start))
            });
            // If this match's `@scope` starts AFTER this context, the
            // context belongs to that (not-yet-pushed) body — defer it
            // so it registers at the body depth and pops with the block.
            let own_scope = st.adorned.of_match(e.match_id).find(|t| matches!(t.cap, Capture::Scope(_)));
            if own_scope.is_some_and(|s| st.adorned.start_byte(s) > st.adorned.start_byte(e)) {
                st.scopes.pending_context.insert(e.match_id, (kind, identity.unwrap_or(text)));
            } else {
                // Replace any context at the same depth; deeper ones
                // were already popped with their scopes.
                while st.context_stack.last().is_some_and(|&(d, ..)| d >= st.scope_stack.len()) {
                    st.context_stack.pop();
                }
                let value = identity
                    .unwrap_or_else(|| anchored.unwrap_or_else(|| e.text.to_string()));
                if kind == ContextKind::Namespace {
                    let end = st.out.scopes[st.cur_scope.0 as usize].span.end;
                    open_section(st, &value, Span { start: e.span().start, end }, SectionKind::Statement);
                }
                // A scope opened by this same match is the container the
                // context names (php's class node), so a point anywhere in
                // it, header included, is in that package.
                if own_scope.is_some() {
                    if let Some(&(_, id)) = st.scope_stack.last() {
                        st.out.scopes.edit(id.0 as usize, |s| s.package = Some(value.clone()));
                        if kind == ContextKind::Class {
                            st.scopes.class_scopes.insert(id, value.clone());
                        }
                    }
                }
                st.context_stack.push((st.scope_stack.len(), kind, value));
            }
        }
        Capture::ClosureCapture(from, by) => {
            // The statement may sit in a block of the body; the body takes it.
            let body = crate::model::file_analysis::callable_reach(&st.out.scopes, st.cur_scope).last().unwrap_or(st.cur_scope);
            let name = (pack.shape_name)(&e.text);
            let global = st.docs.get(&body).filter(|_| from == crate::model::file_analysis::CaptureFrom::Module).cloned();
            let said = global.as_ref().and_then(|d| d.globals.iter().find(|c| c.name.as_ref().is_some_and(|(n, _)| (pack.shape_name)(n) == name)));
            if let Some(said) = said {
                super::flow::claim(st, name.clone(), said, super::flow::handed(e), e.span(), e.end);
            }
            st.out.scopes.edit(body.0 as usize, |s| {
                if !s.captures.iter().any(|c| c.name == name) {
                    s.captures.push(crate::model::file_analysis::Capture { name, from, by });
                }
            });
        }
        Capture::Parent | Capture::ParentSuper | Capture::ParentMixin => {
            // `@parent` (a base class) pairs with the `@def.class.name`
            // in the same match — record the inheritance edge from the
            // class as its def minted it. The base is shaped like a def
            // name (cpp canonicalizes a template-spelled base) so the edge
            // joins the identity the target class was filed under.
            if let Some(child) = super::defs::class_of_match(st, e.match_id).map(str::to_string) {
                if pack.names.use_map_sep().is_some() {
                    st.scopes.written_parents.push((st.out.parents.len(), e.span().start, st.cur_scope));
                }
                let edge = match e.cap {
                    Capture::ParentSuper => ParentEdge::Super,
                    Capture::ParentMixin => ParentEdge::Mixin,
                    _ => ParentEdge::Base,
                };
                st.out.parents.push(SkelParent { child, parent: (pack.shape_name)(&e.text), edge });
            }
        }
        // A parent the language adds is said by identity, so nothing of the
        // file's imports reads it.
        Capture::ParentClass => {
            if let Some(child) = super::defs::class_of_match(st, e.match_id).map(str::to_string) {
                st.out.parents.push(SkelParent { child, parent: e.text.to_string(), edge: ParentEdge::Base });
            }
        }
        _ => {}
    }
}

/// Resolve each written parent spelling to the identity it names, through
/// the file's use-map where it was written, from the scope it is written
/// in (a header's, where the document marks one): `extends Model` after `use
/// Illuminate\Database\Eloquent\Model;` is that class, an unimported leaf
/// is the namespace's own, a sibling the enclosing class body declares is
/// that nested class. Runs after every class is minted.
pub(super) fn resolve_parents(st: &mut ExtractState) {
    let out = &st.out;
    let resolved: Vec<(usize, String)> = std::mem::take(&mut st.scopes.written_parents)
        .into_iter()
        .filter_map(|(i, site, from)| {
            let map = crate::model::file_analysis::UseMap::in_scope(&out.use_rows, &out.namespace_ranges, &out.scopes, &st.pack.names, site, from, &out.symbols)?;
            Some((i, map.resolve(&out.parents[i].parent).identity(map.sep)))
        })
        .collect();
    for (i, parent) in resolved {
        st.out.parents[i].parent = parent;
    }
}
