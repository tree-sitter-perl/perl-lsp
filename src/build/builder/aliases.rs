//! Alias groups: lexicals that hold the same containers because one is a
//! plain copy of another (`my $r = $h`), closed when nothing else ever
//! takes their value. A group is a union over the file's copies (a parse
//! fact, whatever runs first), so it holds every name that may hold any of
//! its containers; a write through one member may land on what any other
//! holds, and lands on each of them weakly (the key may now hold the value,
//! or what it held). A copy inside a closed group then hands the container
//! to no one the file cannot see, so it records no escape.
//!
//! A member handed anywhere else (a call, a store, `\$h`, a string eval,
//! a closure that names it) leaves the group open, and every copy in it
//! escapes as before. Lean's name-group review (2026-12-17) holds this
//! sound: every read of a member takes the others' writes (they are laid
//! on its place, so whole reads, deep reads and iteration see them), and
//! the guards and joins on its parts are cut by them as by its own.

use super::Builder;
use crate::cst::{NodeExt, Field, Kind};
use crate::model::file_analysis::{owning_callable, Binding, SymbolId};
use crate::model::file_analysis::{KeyWrite, WriteKey};
use tree_sitter::Node;

/// `my $o = $args{options}` / `my $o = $h->{a}{b}`: the value at a place
/// under a lexical held by a second name.
pub(super) struct PlaceCopy<'a> {
    /// The name written (its variable node).
    pub to: Node<'a>,
    /// The lexical the place is under, as the read spells it.
    pub root: Binding,
    pub var_text: String,
    /// The place's keys below the root, outward; each a literal key or index.
    pub hops: Vec<WriteKey>,
    /// The copy-out escape the read recorded (`key_writes` index), if any.
    pub escape: Option<usize>,
}

/// What a write at `hops` on a group's root does to the value the group
/// copied out of `place`. `Some(rest)`: it lands below that value at `rest`
/// (empty only for an escape of it). `None`: it lands elsewhere, or
/// replaces the value at or above the place, which leaves the copy holding
/// the value it took.
fn below_place(place: &[WriteKey], hops: &[WriteKey], replaces: bool) -> Option<Vec<WriteKey>> {
    let overlaps = |p: &WriteKey, h: &WriteKey| {
        p == h
            || matches!(h, WriteKey::Unknown)
            || matches!((p, h), (WriteKey::Hash(_), WriteKey::AnyKey) | (WriteKey::Index(_), WriteKey::AnyIndex))
    };
    for (i, h) in hops.iter().enumerate() {
        match place.get(i) {
            // An escape at or above the place hands the copied value on too.
            Some(_) if matches!(h, WriteKey::Unknown) => return Some(Vec::new()),
            Some(p) if !overlaps(p, h) => return None,
            Some(_) => {}
            None => return Some(hops[i..].to_vec()),
        }
    }
    // A write at or above the place that is no escape and keeps what it
    // finds (`$h{k}++`) may still change the copied value: open it.
    (!replaces).then(Vec::new)
}

/// `my $r = $h` / `$r = $h`: the value of `$h` held by a second name.
pub(super) struct LexicalCopy<'a> {
    /// The name written (its variable node).
    pub to: Node<'a>,
    pub from: Binding,
    /// The escape the read recorded (`key_writes` index), if it was the first.
    pub escape: Option<usize>,
}

impl<'a> Builder<'a> {
    /// The variable a whole scalar read is copied into, when the read is the
    /// right side of a plain `=` whose left is one scalar.
    pub(super) fn lexical_copy_target(&self, read: Node<'a>) -> Option<Node<'a>> {
        let assign = self.syntax.parent(read).filter(|p| p.is(Kind::AssignmentExpression))?;
        if assign.field(Field::Right) != Some(read) || crate::cst::assign_op(assign) != Some(crate::cst::AssignOp::Plain) {
            return None;
        }
        let left = assign.field(Field::Left)?;
        let var = match left.kind_of() {
            Kind::Scalar => left,
            Kind::VariableDeclaration => left.field(Field::Variable).filter(|v| v.is(Kind::Scalar))?,
            _ => return None,
        };
        Some(var)
    }

    /// Close the file's name groups, then its place groups.
    pub(super) fn close_alias_groups(&mut self) {
        let named: std::collections::HashSet<SymbolId> = self
            .lexical_copies
            .iter()
            .filter_map(|c| {
                let to = c.to.utf8_text(self.source).ok().map(|t| self.binding_key_here(t, c.to.end_position()));
                [to, Some(c.from.clone())].into_iter().flatten().find_map(|b| match b {
                    Binding::Lexical(s) => Some(s),
                    _ => None,
                })
            })
            .collect();
        self.close_name_groups();
        self.close_place_groups(&named);
    }

    /// Union the file's lexical copies into groups, keep the closed ones,
    /// drop their copies' escapes and lay each member's part writes on the
    /// others.
    fn close_name_groups(&mut self) {
        let copies = std::mem::take(&mut self.lexical_copies);
        if copies.is_empty() {
            return;
        }
        let mut parent: std::collections::HashMap<SymbolId, SymbolId> = std::collections::HashMap::new();
        fn find(parent: &mut std::collections::HashMap<SymbolId, SymbolId>, x: SymbolId) -> SymbolId {
            let p = *parent.entry(x).or_insert(x);
            if p == x {
                return x;
            }
            let root = find(parent, p);
            parent.insert(x, root);
            root
        }
        let mut open: std::collections::HashSet<SymbolId> = std::collections::HashSet::new();
        let mut edges: Vec<(SymbolId, Option<usize>)> = Vec::new();
        for c in &copies {
            let Ok(text) = c.to.utf8_text(self.source) else { continue };
            let to = self.binding_key_here(text, c.to.end_position());
            match (to, c.from.clone()) {
                (Binding::Lexical(a), Binding::Lexical(b)) => {
                    let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                    parent.insert(ra, rb);
                    edges.push((a, c.escape));
                }
                // A copy into or out of a package variable hands the value
                // to every file that names it.
                (Binding::Lexical(a), _) => {
                    open.insert(a);
                }
                (_, Binding::Lexical(b)) => {
                    open.insert(b);
                }
                _ => {}
            }
        }
        for b in &self.whole_escapes {
            if let Binding::Lexical(s) = b {
                open.insert(*s);
            }
        }
        // A closure naming a member may write through it whenever it runs.
        for r in self.refs.iter() {
            let Some(sid) = r.resolved_symbol() else { continue };
            if !parent.contains_key(&sid) {
                continue;
            }
            let home = owning_callable(&self.scopes, Some(self.symbols[sid.0 as usize].scope));
            if owning_callable(&self.scopes, Some(r.scope)) != home {
                open.insert(sid);
            }
        }
        let members: Vec<SymbolId> = parent.keys().copied().collect();
        let mut groups: std::collections::HashMap<SymbolId, Vec<SymbolId>> = std::collections::HashMap::new();
        for m in members {
            let root = find(&mut parent, m);
            groups.entry(root).or_default().push(m);
        }
        let mut closed: std::collections::HashMap<SymbolId, std::rc::Rc<Vec<SymbolId>>> = std::collections::HashMap::new();
        for (_, mut g) in groups {
            if g.len() < 2 || g.iter().any(|m| open.contains(m)) {
                continue;
            }
            g.sort();
            let g = std::rc::Rc::new(g);
            for m in g.iter() {
                closed.insert(*m, std::rc::Rc::clone(&g));
            }
        }
        crate::util::ghost_stats::count_by("alias.copies", copies.len() as u64);
        crate::util::ghost_stats::count_by("alias.members.closed", closed.len() as u64);
        if closed.is_empty() {
            return;
        }
        // A copy within a closed group hands the container to no one else.
        let dropped: std::collections::HashSet<usize> =
            edges.iter().filter(|(a, _)| closed.contains_key(a)).filter_map(|(_, e)| *e).collect();
        if !dropped.is_empty() {
            let mut i = 0;
            self.key_writes.retain(|_| {
                let keep = !dropped.contains(&i);
                i += 1;
                keep
            });
        }
        // A write lands on the other members that exist when it runs: one
        // declared later copies the container with the write in it.
        let declared = |b: &Self, m: SymbolId| b.symbols[m.0 as usize].selection_span.start;
        let mut laid = Vec::new();
        for w in &self.key_writes {
            let Binding::Lexical(sid) = self.binding_of(&w.var_text, w.span.start, w.scope).0 else { continue };
            let Some(g) = closed.get(&sid) else { continue };
            for &m in g.iter().filter(|&&m| m != sid && declared(self, m) <= w.span.start) {
                let mut mirror = w.clone();
                mirror.var_text = self.symbols[m.0 as usize].name.clone();
                mirror.replaces = false;
                laid.push((mirror, Binding::Lexical(m)));
            }
        }
        self.alias_writes = laid;
        let mut parts = Vec::new();
        for (n, var) in &self.part_writes {
            let at = n.start_position();
            let Binding::Lexical(sid) = self.binding_key_in(var, at, self.scope_at_point(at)) else { continue };
            let Some(g) = closed.get(&sid) else { continue };
            for &m in g.iter().filter(|&&m| m != sid && declared(self, m) <= at) {
                parts.push((*n, self.symbols[m.0 as usize].name.clone(), Binding::Lexical(m)));
            }
        }
        self.alias_part_writes = parts;
        self.alias_groups = closed;
    }

    /// Place groups (Lean, 2026-12-17: field-sensitive unification): a
    /// lexical copied out of a place under another lexical holds the value
    /// at that place, so a write through either lands, weakly, on the
    /// other. Each copy of a place joins the group of `(root, place)`; it
    /// closes when nothing else moves the value: the root and every member
    /// never handed on whole, given another value, nor named by a closure,
    /// no copy of the place to anything but a group member, and no member
    /// in a name group.
    /// Then the copies' escapes go, and every write is mirrored: one on
    /// the root at or below the place lands below each member (an escape
    /// at or above it escapes each member), one through a member lands
    /// below the place and below every other member.
    fn close_place_groups(&mut self, named: &std::collections::HashSet<SymbolId>) {
        let copies = std::mem::take(&mut self.place_copies);
        if copies.is_empty() {
            return;
        }
        type Group = (Binding, String, Vec<WriteKey>, Vec<(SymbolId, Option<usize>)>);
        let mut groups: Vec<Group> = Vec::new();
        for c in &copies {
            let Ok(text) = c.to.utf8_text(self.source) else { continue };
            let Binding::Lexical(to) = self.binding_key_here(text, c.to.end_position()) else { continue };
            match groups.iter_mut().find(|g| g.0 == c.root && g.2 == c.hops) {
                Some(g) => g.3.push((to, c.escape)),
                None => groups.push((c.root.clone(), c.var_text.clone(), c.hops.clone(), vec![(to, c.escape)])),
            }
        }
        // One name copying out of two places holds either: it stays open.
        let mut seen_twice: std::collections::HashMap<SymbolId, usize> = std::collections::HashMap::new();
        for g in &groups {
            for (m, _) in &g.3 {
                *seen_twice.entry(*m).or_default() += 1;
            }
        }
        let captured = |b: &Self, sid: SymbolId| {
            let home = owning_callable(&b.scopes, Some(b.symbols[sid.0 as usize].scope));
            b.refs.iter().any(|r| r.resolved_symbol() == Some(sid) && owning_callable(&b.scopes, Some(r.scope)) != home)
        };
        // A name given another value holds the group's value only on some
        // paths to a write: kept open rather than cut by order.
        let reassigned: std::collections::HashSet<SymbolId> =
            self.reassigning_refs.iter().filter_map(|&i| self.refs[i].resolved_symbol()).collect();
        let closed: Vec<Group> = groups
            .into_iter()
            .filter(|(root, _, hops, members)| {
                let Binding::Lexical(r) = root else { return false };
                let mut escaped_place = hops.clone();
                escaped_place.push(WriteKey::Unknown);
                !self.whole_escapes.contains(root)
                    && !reassigned.contains(r)
                    && !named.contains(r)
                    && !captured(self, *r)
                    && !self.other_copy_outs.contains(&(root.clone(), hops.clone()))
                    && !self.other_copy_outs.contains(&(root.clone(), escaped_place))
                    && members.iter().all(|(m, _)| {
                        seen_twice.get(m) == Some(&1)
                            && m != r
                            && !named.contains(m)
                            && !reassigned.contains(m)
                            && !self.whole_escapes.contains(&Binding::Lexical(*m))
                            && !captured(self, *m)
                    })
            })
            .collect();
        crate::util::ghost_stats::count_by("alias.place_copies", copies.len() as u64);
        crate::util::ghost_stats::count_by("alias.place_groups.closed", closed.len() as u64);
        if closed.is_empty() {
            return;
        }
        let dropped: std::collections::HashSet<usize> = closed.iter().flat_map(|g| g.3.iter().filter_map(|(_, e)| *e)).collect();
        let mut i = 0;
        self.key_writes.retain(|_| {
            let keep = !dropped.contains(&i);
            i += 1;
            keep
        });
        let declared = |b: &Self, m: SymbolId| b.symbols[m.0 as usize].selection_span.start;
        let name = |b: &Self, m: SymbolId| b.symbols[m.0 as usize].name.clone();
        let lay = |w: &KeyWrite, var_text: String, hops: Vec<WriteKey>| -> Option<KeyWrite> {
            let mut hops = hops.into_iter();
            let key = hops.next()?;
            Some(KeyWrite { var_text, key, path: hops.collect(), replaces: false, ..w.clone() })
        };
        let mut laid = Vec::new();
        for w in &self.key_writes {
            let written = self.binding_of(&w.var_text, w.span.start, w.scope).0;
            let mut hops = vec![w.key.clone()];
            hops.extend(w.path.iter().cloned());
            for (root, root_text, place, members) in &closed {
                let live = |b: &Self, m: SymbolId| declared(b, m) <= w.span.start;
                if &written == root {
                    let Some(rest) = below_place(place, &hops, w.replaces) else { continue };
                    let rest = if rest.is_empty() { vec![WriteKey::Unknown] } else { rest };
                    for &(m, _) in members.iter().filter(|(m, _)| live(self, *m)) {
                        laid.extend(lay(w, name(self, m), rest.clone()).map(|w| (w, Binding::Lexical(m))));
                    }
                } else if let Binding::Lexical(from) = written {
                    if !members.iter().any(|(m, _)| *m == from) {
                        continue;
                    }
                    let mut under = place.clone();
                    under.extend(hops.iter().cloned());
                    laid.extend(lay(w, root_text.clone(), under).map(|w| (w, root.clone())));
                    for &(m, _) in members.iter().filter(|(m, _)| *m != from && live(self, *m)) {
                        laid.extend(lay(w, name(self, m), hops.clone()).map(|w| (w, Binding::Lexical(m))));
                    }
                }
            }
        }
        let mut parts = Vec::new();
        for (n, var) in &self.part_writes {
            let at = n.start_position();
            let written = self.binding_key_in(var, at, self.scope_at_point(at));
            for (root, root_text, _, members) in &closed {
                if &written == root {
                    for &(m, _) in members.iter().filter(|(m, _)| declared(self, *m) <= at) {
                        parts.push((*n, name(self, m), Binding::Lexical(m)));
                    }
                } else if let Binding::Lexical(from) = written {
                    if members.iter().any(|(m, _)| *m == from) {
                        parts.push((*n, root_text.clone(), root.clone()));
                        for &(m, _) in members.iter().filter(|(m, _)| *m != from && declared(self, *m) <= at) {
                            parts.push((*n, name(self, m), Binding::Lexical(m)));
                        }
                    }
                }
            }
        }
        self.alias_writes.extend(laid);
        self.alias_part_writes.extend(parts);
    }
}
