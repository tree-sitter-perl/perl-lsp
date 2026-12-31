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

use super::extract::HeldBefore;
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

/// The places under one root that groups copied out, by their keys, each
/// with its group: a write reaches only the ones on its path, so a file
/// copying thousands of keys out of one hash costs each write a step per
/// key it names.
#[derive(Default)]
struct CopiedPlaces {
    group: Option<usize>,
    below: std::collections::HashMap<WriteKey, CopiedPlaces>,
}

impl CopiedPlaces {
    fn file(&mut self, place: &[WriteKey], group: usize) {
        match place.split_first() {
            Some((key, rest)) => self.below.entry(key.clone()).or_default().file(rest, group),
            None => self.group = Some(group),
        }
    }

    /// The groups whose place a write at `hops` may reach (`below_place`
    /// decides), in group order.
    fn reached(&self, hops: &[WriteKey]) -> Vec<usize> {
        let mut out = Vec::new();
        let mut node = self;
        for key in hops {
            if matches!(key, WriteKey::Unknown | WriteKey::AnyKey | WriteKey::AnyIndex) {
                break;
            }
            out.extend(node.group);
            match node.below.get(key) {
                Some(next) => node = next,
                None => return out,
            }
        }
        out.extend(node.all());
        out.sort_unstable();
        out
    }

    /// Every group at or below this place, in group order.
    fn all(&self) -> Vec<usize> {
        let mut out: Vec<usize> = self.group.into_iter().chain(self.below.values().flat_map(CopiedPlaces::all)).collect();
        out.sort_unstable();
        out
    }
}

/// `my $r = $h` / `$r = $h`: the value of `$h` held by a second name.
pub(super) struct LexicalCopy<'a> {
    /// The name written (its variable node).
    pub to: Node<'a>,
    pub from: Binding,
}

/// A write a second name makes of a scalar.
pub(super) struct NameWrite<'a> {
    pub site: Node<'a>,
    pub var_text: String,
    pub binding: Binding,
    /// What it may hold past `site`, besides what it held.
    pub written: crate::model::witnesses::WitnessPayload,
    /// `site` writes it as it ends (`Written::closing`), not as it opens.
    pub closing: bool,
}

/// A site past which the file cannot say what a stored place holds.
struct Untraced<'a> {
    site: Node<'a>,
    sets: Sets,
    when: When,
}

/// When an [`Untraced`] site sets what it sets.
#[derive(Clone, Copy, PartialEq, Eq)]
enum When {
    /// As a block opens, before anything in it runs.
    Opening,
    Done,
}

impl Untraced<'_> {
    /// From where the place is still as it stood to where it is set.
    fn span(&self) -> crate::model::file_analysis::Span {
        let site = crate::cst::node_to_span(self.site);
        match self.when {
            When::Opening => crate::model::file_analysis::Span { start: site.start, end: opened(self.site) },
            When::Done => site,
        }
    }
}

/// Past the brace that opens `block`: a write as it opens is read before the
/// brace and lands here, since a read where it lands would read the write.
fn opened(block: Node<'_>) -> tree_sitter::Point {
    block.child(0).map_or(block.start_position(), |brace| brace.end_position())
}

/// The places an [`Untraced`] site may set.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sets {
    /// Any the code it runs can name.
    Anything,
    /// The status variables Perl sets there.
    Status(crate::model::conventions::StatusSetter),
}

impl Sets {
    fn reaches(self, name: &str) -> bool {
        match self {
            Sets::Anything => true,
            Sets::Status(by) => crate::model::conventions::status_set_by(name) == Some(by),
        }
    }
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
        // The copies name their escapes by position in `key_writes`, so
        // nothing leaves it until both passes have chosen what to drop.
        let mut dropped = std::collections::HashSet::new();
        self.close_name_groups(&mut dropped);
        self.close_place_groups(&named, &mut dropped);
        if !dropped.is_empty() {
            let mut i = 0;
            self.key_writes.retain(|_| {
                let keep = !dropped.contains(&i);
                i += 1;
                keep
            });
        }
    }

    /// Union the file's lexical copies into groups, keep the closed ones,
    /// add their copies' escapes to `dropped` and lay each member's part writes
    /// on the others.
    fn close_name_groups(&mut self, dropped: &mut std::collections::HashSet<usize>) {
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
        let mut edges: Vec<(SymbolId, &[usize])> = Vec::new();
        for c in &copies {
            let Ok(text) = c.to.utf8_text(self.source) else { continue };
            let to = self.binding_key_here(text, c.to.end_position());
            match (to, c.from.clone()) {
                (Binding::Lexical(a), Binding::Lexical(b)) => {
                    let (ra, rb) = (find(&mut parent, a), find(&mut parent, b));
                    parent.insert(ra, rb);
                    edges.push((a, self.escapes_of(c.to)));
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
        open.extend(self.captured_among(parent.keys().copied().collect()));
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
        dropped.extend(edges.iter().filter(|(a, _)| closed.contains_key(a)).flat_map(|(_, e)| e.iter().copied()));
        // A write lands on the other members that exist when it runs: one
        // declared later copies the container with the write in it.
        let declared = |b: &Self, m: SymbolId| b.symbols[m.0 as usize].selection_span.start;
        let mut laid = Vec::new();
        for w in self.key_writes.iter().enumerate().filter(|(i, _)| !dropped.contains(i)).map(|(_, w)| w) {
            let Binding::Lexical(sid) = self.binding_of(&w.var_text, w.span.start, w.scope).0 else { continue };
            let Some(g) = closed.get(&sid) else { continue };
            for &m in g.iter().filter(|&&m| m != sid && declared(self, m) <= w.span.start) {
                let mut mirror = w.clone();
                mirror.var_text = self.symbols[m.0 as usize].name.clone();
                mirror.replaces = false;
                laid.push((mirror, Binding::Lexical(m)));
            }
        }
        self.alias_writes.extend(laid);
        let mut parts = Vec::new();
        for p in &self.part_writes {
            let at = p.node.start_position();
            let Binding::Lexical(sid) = self.binding_key_in(&p.var_text, at, self.scope_at_point(at)) else { continue };
            let Some(g) = closed.get(&sid) else { continue };
            for &m in g.iter().filter(|&&m| m != sid && declared(self, m) <= at) {
                parts.push((p.node, self.symbols[m.0 as usize].name.clone(), Binding::Lexical(m)));
            }
        }
        self.alias_part_writes.extend(parts);
        self.alias_groups = closed;
    }

    fn escapes_of(&self, copied_to: Node<'a>) -> &[usize] {
        self.copy_escapes.get(&copied_to.id()).map_or(&[], Vec::as_slice)
    }

    /// The lexicals of `among` a closure names: it may write through one
    /// whenever it runs.
    fn captured_among(&self, among: std::collections::HashSet<SymbolId>) -> std::collections::HashSet<SymbolId> {
        let callable = |scope| owning_callable(&self.scopes, Some(scope));
        self.refs
            .every()
            .filter_map(|r| Some((r.resolved_symbol().filter(|sid| among.contains(sid))?, r.scope)))
            .filter(|(sid, scope)| callable(*scope) != callable(self.symbols[sid.0 as usize].scope))
            .map(|(sid, _)| sid)
            .collect()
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
    fn close_place_groups(&mut self, named: &std::collections::HashSet<SymbolId>, dropped: &mut std::collections::HashSet<usize>) {
        let copies = std::mem::take(&mut self.place_copies);
        if copies.is_empty() {
            return;
        }
        type Group = (Binding, String, Vec<WriteKey>, Vec<(SymbolId, Vec<usize>)>);
        let mut groups: Vec<Group> = Vec::new();
        let mut group_of: std::collections::HashMap<(Binding, Vec<WriteKey>), usize> = std::collections::HashMap::new();
        for c in &copies {
            let Ok(text) = c.to.utf8_text(self.source) else { continue };
            let Binding::Lexical(to) = self.binding_key_here(text, c.to.end_position()) else { continue };
            let group = *group_of.entry((c.root.clone(), c.hops.clone())).or_insert_with(|| {
                groups.push((c.root.clone(), c.var_text.clone(), c.hops.clone(), Vec::new()));
                groups.len() - 1
            });
            groups[group].3.push((to, self.escapes_of(c.to).to_vec()));
        }
        // One name copying out of two places holds either: it stays open.
        let mut seen_twice: std::collections::HashMap<SymbolId, usize> = std::collections::HashMap::new();
        for g in &groups {
            for (m, _) in &g.3 {
                *seen_twice.entry(*m).or_default() += 1;
            }
        }
        let named_here = seen_twice.keys().copied().chain(groups.iter().filter_map(|g| g.0.lexical()));
        let captured = self.captured_among(named_here.collect());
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
                    && !captured.contains(r)
                    && !self.other_copy_outs.contains(&(root.clone(), hops.clone()))
                    && !self.other_copy_outs.contains(&(root.clone(), escaped_place))
                    && members.iter().all(|(m, _)| {
                        seen_twice.get(m) == Some(&1)
                            && m != r
                            && !named.contains(m)
                            && !reassigned.contains(m)
                            && !self.whole_escapes.contains(&Binding::Lexical(*m))
                            && !captured.contains(m)
                    })
            })
            .collect();
        crate::util::ghost_stats::count_by("alias.place_copies", copies.len() as u64);
        crate::util::ghost_stats::count_by("alias.place_groups.closed", closed.len() as u64);
        if closed.is_empty() {
            return;
        }
        dropped.extend(closed.iter().flat_map(|g| g.3.iter().flat_map(|(_, e)| e.iter().copied())));
        let declared = |b: &Self, m: SymbolId| b.symbols[m.0 as usize].selection_span.start;
        let name = |b: &Self, m: SymbolId| b.symbols[m.0 as usize].name.clone();
        let lay = |w: &KeyWrite, var_text: String, hops: Vec<WriteKey>| -> Option<KeyWrite> {
            let mut hops = hops.into_iter();
            let key = hops.next()?;
            Some(KeyWrite { var_text, key, path: hops.collect(), replaces: false, ..w.clone() })
        };
        let mut copied: std::collections::HashMap<&Binding, CopiedPlaces> = std::collections::HashMap::new();
        let mut holds: std::collections::HashMap<SymbolId, usize> = std::collections::HashMap::new();
        for (i, (root, _, place, members)) in closed.iter().enumerate() {
            copied.entry(root).or_default().file(place, i);
            holds.extend(members.iter().map(|(m, _)| (*m, i)));
        }
        let mut laid: Vec<(KeyWrite, Binding)> = Vec::new();
        // Where in `laid` what each write lays starts.
        let mut laid_by = Vec::with_capacity(self.key_writes.len() + 1);
        for (i, w) in self.key_writes.iter().enumerate() {
            laid_by.push(laid.len());
            if dropped.contains(&i) {
                continue;
            }
            let written = self.binding_of(&w.var_text, w.span.start, w.scope).0;
            let mut hops = vec![w.key.clone()];
            hops.extend(w.path.iter().cloned());
            let live = |b: &Self, m: SymbolId| declared(b, m) <= w.span.start;
            if let Some((root, root_text, place, members)) = written.lexical().and_then(|from| holds.get(&from)).map(|&i| &closed[i]) {
                let mut under = place.clone();
                under.extend(hops.iter().cloned());
                laid.extend(lay(w, root_text.clone(), under).map(|w| (w, root.clone())));
                for m in members.iter().map(|(m, _)| *m).filter(|&m| Some(m) != written.lexical() && live(self, m)) {
                    laid.extend(lay(w, name(self, m), hops.clone()).map(|w| (w, Binding::Lexical(m))));
                }
            }
            for i in copied.get(&written).map_or(Vec::new(), |places| places.reached(&hops)) {
                let (_, _, place, members) = &closed[i];
                let Some(rest) = below_place(place, &hops, w.replaces) else { continue };
                let rest = if rest.is_empty() { vec![WriteKey::Unknown] } else { rest };
                for m in members.iter().map(|(m, _)| *m).filter(|&m| live(self, m)) {
                    laid.extend(lay(w, name(self, m), rest.clone()).map(|w| (w, Binding::Lexical(m))));
                }
            }
        }
        laid_by.push(laid.len());
        // A write joins on each name it was laid on, and on no other: most
        // of a hash's writes reach none of the places copied out of it.
        let mut parts = Vec::new();
        for p in &self.part_writes {
            let mut on: std::collections::HashSet<&Binding> = std::collections::HashSet::new();
            for (w, binding) in p.writes.clone().flat_map(|i| &laid[laid_by[i]..laid_by[i + 1]]) {
                if on.insert(binding) {
                    parts.push((p.node, w.var_text.clone(), binding.clone()));
                }
            }
        }
        self.alias_writes.extend(laid);
        self.alias_part_writes.extend(parts);
    }
}

/// A place a second name reaches: a scalar itself, or a part below a
/// variable (an element, every element of an array, every value of a hash).
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) enum NamedPlace {
    /// The scalar as written, and the assignment to it where the list hands
    /// that on (`\(my $x = 1)`): it holds what that stored.
    Whole { var_text: String, binding: Binding, stored: Option<crate::model::file_analysis::Span> },
    /// A part below the variable written `var_text`.
    Part { var_text: String, binding: Binding, key: WriteKey, path: Vec<WriteKey> },
}

/// A second name of the places `operand` hands on that the file stops
/// following at `site`: a reference taken (`\$x`).
pub(super) struct Escape<'a> {
    pub(super) operand: Node<'a>,
    pub(super) site: Node<'a>,
}

/// A loop or a `map`/`grep` pass whose variable or topic `name` is, in
/// `region`, each element of `list` itself: a write to it writes the
/// element (`for my $y ($x) { $y = … }`, `$_ = … for @a`).
pub(super) struct ElementAlias<'a> {
    pub name: String,
    pub list: Node<'a>,
    pub region: Node<'a>,
}

impl<'a> Builder<'a> {
    /// The places a list hands on by alias: each scalar, element and
    /// container value it flattens to. A value a call or a literal makes is
    /// nobody else's, and `@_` is the caller's (`record_argument_aliases`).
    pub(super) fn named_places(&self, list: Node<'a>) -> Vec<NamedPlace> {
        let mut out = Vec::new();
        let mut stack = vec![list];
        // A name declared in place (`\my $v`, `tie my %h, …`) binds from its
        // own token on.
        let bound = |var_text: &str, n: Node<'a>| self.binding_key_in(var_text, n.start_position(), self.scope_at_point(n.start_position()));
        while let Some(n) = stack.pop() {
            match n.kind_of() {
                _ if crate::cst::is_list_literal(n) => stack.extend(crate::cst::list_elements(n)),
                // `\my $x`, `\my ($a, $b)`.
                Kind::VariableDeclaration => stack.extend(n.field(Field::Variable).into_iter().chain(n.fields(Field::Variables))),
                Kind::LocalizationExpression => stack.extend(n.elements()),
                Kind::HashElementExpression | Kind::ArrayElementExpression => {
                    if let super::extract::ElementPlace::Variable { var_text, key, path, typed: true } = self.element_place(n) {
                        out.push(NamedPlace::Part { binding: bound(&var_text, n), var_text, key, path });
                    }
                }
                // `@h{qw(a b)}`, `@$r[0, 1]`: each element it names.
                Kind::SliceExpression | Kind::KeyvalExpression => {
                    let Some((var_text, above)) = self.sliced_place(n) else { continue };
                    let binding = bound(&var_text, n);
                    for key in self.slice_keys(n) {
                        let mut hops = above.iter().cloned().chain([key]);
                        let Some(key) = hops.next() else { continue };
                        out.push(NamedPlace::Part { binding: binding.clone(), var_text: var_text.clone(), key, path: hops.collect() });
                    }
                }
                Kind::Scalar | Kind::Array | Kind::Hash => {
                    let every = |sigil| match sigil {
                        crate::model::conventions::Sigil::Array => Some(WriteKey::AnyIndex),
                        crate::model::conventions::Sigil::Hash => Some(WriteKey::AnyKey),
                        _ => None,
                    };
                    match crate::cst::deref_operand_expr(n) {
                        // `@$r`, `@{ $h->{l} }`: every element below the
                        // reference.
                        Some(operand) => {
                            let Some(each) = crate::cst::deref_sigil(self.syntax, n).and_then(every) else { continue };
                            match operand.kind_of() {
                                Kind::Scalar => {
                                    if let Ok(t) = operand.utf8_text(self.source) {
                                        out.push(NamedPlace::Part { binding: bound(t, n), var_text: t.to_string(), key: each, path: Vec::new() });
                                    }
                                }
                                Kind::HashElementExpression | Kind::ArrayElementExpression => {
                                    if let super::extract::ElementPlace::Variable { var_text, key, mut path, typed: true } = self.element_place(operand) {
                                        path.push(each);
                                        out.push(NamedPlace::Part { binding: bound(&var_text, n), var_text, key, path });
                                    }
                                }
                                _ => {}
                            }
                        }
                        None => {
                            let Ok(t) = n.utf8_text(self.source) else { continue };
                            if crate::model::conventions::is_argument_array(t) {
                                continue;
                            }
                            let (var_text, binding) = (t.to_string(), bound(t, n));
                            out.push(match crate::cst::deref_sigil(self.syntax, n).and_then(every) {
                                Some(key) => NamedPlace::Part { var_text, binding, key, path: Vec::new() },
                                None => NamedPlace::Whole { var_text, binding, stored: None },
                            });
                        }
                    }
                }
                // An assignment is the scalar it stores into, handed on.
                Kind::AssignmentExpression => {
                    let Some(target) = crate::cst::scalar_assign_target(n) else { continue };
                    out.extend(self.named_places(target).into_iter().map(|place| match place {
                        NamedPlace::Whole { var_text, binding, .. } => NamedPlace::Whole { var_text, binding, stored: Some(crate::cst::node_to_span(n)) },
                        part => part,
                    }));
                }
                // `values %h` hands on the values themselves.
                _
                    if crate::cst::callee_word(n, self.source).and_then(crate::model::builtins::builtin_list_op)
                        == Some(crate::model::file_analysis::ListOp::Values) =>
                {
                    stack.extend(crate::cst::call_args(n));
                }
                _ => {}
            }
        }
        out
    }

    /// A second name of `place` written at `site`: past it the place holds
    /// what it held or `written`, joined, as past a call handed it. A part
    /// takes an untyped write, laid weakly beside the place's own.
    /// `written_by`: the call whose callee writes through the name, which
    /// writes only where that callee may write its arguments.
    pub(super) fn lay_second_name_write(
        &mut self,
        place: NamedPlace,
        site: Node<'a>,
        written: &crate::model::witnesses::WitnessPayload,
        written_by: Option<crate::model::witnesses::WitnessAttachment>,
    ) {
        let at = site.start_position();
        match place {
            NamedPlace::Whole { var_text, binding, stored } => {
                let span = crate::cst::node_to_span(site);
                let written = match written_by {
                    Some(call) => crate::model::witnesses::WitnessPayload::ArgWritten { call, arm: Box::new(written.clone()) },
                    None => written.clone(),
                };
                self.lay_weak_write(binding.clone(), site, stored.map_or(HeldBefore::Read(at), HeldBefore::Stored), span.end, &written);
                self.name_writes.push(NameWrite { site, var_text, binding, written, closing: true });
            }
            NamedPlace::Part { var_text, binding, key, path } => {
                use crate::model::witnesses::{JoinRole, Witness, WitnessAttachment, WitnessSource};
                let scope = self.scope_at_point(at);
                let lands = site.end_position();
                let span = crate::model::file_analysis::Span { start: lands, end: lands };
                // What the second name stored in the part, read where the
                // write folds: the part's own fact, since a call handed the
                // variable too (`f($h, $h->{k})`) writes the whole here.
                let part = crate::model::file_analysis::Place {
                    root: binding.clone(),
                    path: std::iter::once(&key).chain(&path).map(WriteKey::step).collect(),
                };
                let stored = WitnessAttachment::Join {
                    place: Box::new(part),
                    of: crate::cst::node_to_span(site),
                    role: JoinRole::Writes,
                };
                self.push_witness(Witness {
                    attachment: stored.clone(),
                    source: WitnessSource::Builder("second_name_write".into()),
                    payload: written.clone(),
                    span,
                });
                let write = KeyWrite {
                    var_text: var_text.clone(),
                    key,
                    path,
                    scope,
                    span,
                    rhs: Some(crate::model::witnesses::WrittenValue::Of(stored)),
                    replaces: true,
                    written_by,
                };
                self.alias_writes.push((write, binding.clone()));
                self.alias_part_writes.push((site, var_text, binding));
            }
        }
    }

    /// Each loop and `map`/`grep` pass whose alias is written lays that
    /// write on every place its list hands on: the place holds what the
    /// alias holds once written. A write the file cannot follow (an
    /// alias's reference taken, handed to a call) leaves the alias open,
    /// and so the place.
    pub(super) fn lay_element_alias_writes(&mut self) {
        use crate::model::file_analysis::Place;
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let aliases = std::mem::take(&mut self.element_aliases);
        if aliases.is_empty() {
            return;
        }
        let top = WitnessPayload::from(crate::model::witnesses::StatedType::unknown());
        // Each write of a name, and whether the file follows what it wrote:
        // an assignment does, and an edit whose value is known; a call or a
        // second name handed it writes what it held or anything.
        let mut sites: std::collections::HashMap<Binding, Vec<(Node<'a>, bool)>> = std::collections::HashMap::new();
        for (node, var) in self.variable_write_sites() {
            let at = crate::cst::assignment_write_point(self.syntax, node);
            let binding = self.binding_key_in(&var, at, self.scope_at_point(node.start_position()));
            sites.entry(binding).or_default().push((node, true));
        }
        let named = self.name_writes.iter().map(|w| (w.site, &w.binding, !matches!(w.written, WitnessPayload::ArgWritten { .. }) && w.written != top));
        for (node, binding, followed) in self.call_writes.iter().map(|(n, _, b, _)| (*n, b, false)).chain(named) {
            sites.entry(binding.clone()).or_default().push((node, followed));
        }
        for alias in aliases {
            let at = alias.region.start_position();
            let binding = self.binding_key_in(&alias.name, at, self.scope_at_point(at));
            let within = |n: &Node<'a>| alias.region.start_byte() <= n.start_byte() && n.end_byte() <= alias.region.end_byte();
            let written: Vec<(Node<'a>, bool)> = sites.get(&binding).into_iter().flatten().copied().filter(|(n, _)| within(n)).collect();
            if written.is_empty() {
                continue;
            }
            // A followed write leaves each place the alias names holding
            // what the alias holds once written. An untraced one leaves the
            // alias holding the element or anything, which is the top laid
            // weakly over the place: the same answer without a read of the
            // alias at every such site.
            let held = WitnessPayload::Edge(WitnessAttachment::Place(Box::new(Place::variable(binding.clone()))));
            for (site, followed) in written {
                let value = if followed { &held } else { &top };
                for place in self.named_places(alias.list) {
                    self.lay_second_name_write(place, site, value, None);
                }
            }
        }
    }

    /// An element or a flattened container handed to a call is aliased
    /// (`f($h{k})`, `f(@a)`): a write through `$_[0]` lands in it. A
    /// builtin writes what its row says; a sub, untyped, where its body may
    /// write the arguments it is handed — the scalar's rule
    /// (`record_call_out_write`). A reference is `lay_reference_writes`'.
    pub(super) fn lay_call_argument_part_writes(&mut self) {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let top = WitnessPayload::from(crate::model::witnesses::StatedType::unknown());
        for call in self.syntax.file_nodes_of_kind(&crate::cst::ARGUMENT_TAKERS) {
            let call = call.ts();
            let args = crate::cst::call_args(call);
            if args.is_empty() || self.only_asks(call) {
                continue;
            }
            for (pos, arg) in args.into_iter().enumerate() {
                if arg.is(Kind::Scalar) && crate::cst::deref_operand_expr(arg).is_none() || arg.is(Kind::RefgenExpression) {
                    continue;
                }
                let name = self.argument_of(arg).and_then(|(_, _, name, _)| name);
                // `tie my %h, …` hands over the container it declares.
                let handed = arg.field(Field::Variable).filter(|_| arg.is(Kind::VariableDeclaration)).unwrap_or(arg);
                let flattened = matches!(handed.kind_of(), Kind::Array | Kind::Hash | Kind::SliceExpression | Kind::KeyvalExpression);
                let mut written = top.clone();
                let written_by = match name.filter(|n| crate::model::builtins::is_builtin(n)) {
                    Some(n) if flattened => match crate::model::builtins::assigns_a_flattened_argument(n, pos) {
                        true => {
                            if crate::model::builtins::fills_with_text(n) {
                                written = crate::model::witnesses::StatedType::string().into();
                            }
                            None
                        }
                        false => continue,
                    },
                    Some(n) => match self.builtin_writes(call, n, pos) {
                        Some(w) => {
                            written = w.into();
                            None
                        }
                        None => continue,
                    },
                    None => Some(WitnessAttachment::Expr(crate::cst::node_to_span(call))),
                };
                for place in self.named_places(arg) {
                    if matches!(place, NamedPlace::Part { .. }) {
                        self.lay_second_name_write(place, call, &written, written_by.clone());
                    }
                }
            }
        }
    }

    /// A reference is a second name of each place it is taken to: past
    /// it the place holds what it held or anything. A container's own
    /// (`\@a`, `\%h`) opens what it holds instead.
    pub(super) fn lay_reference_writes(&mut self) {
        let top = crate::model::witnesses::WitnessPayload::from(crate::model::witnesses::StatedType::unknown());
        for node in std::mem::take(&mut self.references) {
            let Some(operand) = node.elements().next() else { continue };
            if matches!(operand.kind_of(), Kind::Array | Kind::Hash) && crate::cst::deref_operand_expr(operand).is_none() {
                continue;
            }
            for place in self.named_places(operand) {
                self.lay_second_name_write(place, node, &top, None);
            }
            self.escapes.push(Escape { operand, site: node });
        }
    }

    /// A place whose second name the file stops following holds what it
    /// held or anything past each later write the file cannot trace: a
    /// call into code (a sub may run whatever holds the name) and a write
    /// through a reference (`$$r = …`, which may be that name). Later is
    /// past the escape in the place's own callable, or anywhere in a loop
    /// that holds both, where the next pass runs it after. A write the
    /// file follows (`$x = 1`) still replaces what came before; one of
    /// these laid past it opens the place again.
    pub(super) fn lay_untraced_writes(&mut self) {
        use crate::model::witnesses::WitnessPayload;
        let untraced = self.untraced_write_sites();
        let sites: Vec<Node<'a>> = untraced.iter().filter(|u| u.sets == Sets::Anything).map(|u| u.site).collect();
        let rights = self.assigned_rights();
        let replaced = |binding: &Binding, u: Node<'a>| rights.get(binding).is_some_and(|r| r.iter().any(|&(s, e)| s <= u.start_byte() && u.end_byte() <= e));
        self.lay_package_untraced_writes(&untraced, &replaced);
        let mut escapes = std::mem::take(&mut self.escapes);
        if escapes.is_empty() {
            return;
        }
        escapes.sort_by_key(|e| e.site.start_byte());
        let loops: Vec<Node<'a>> = self
            .syntax
            .file_nodes_of_kind(&[
                Kind::ForStatement,
                Kind::CstyleForStatement,
                Kind::LoopStatement,
                Kind::PostfixForExpression,
                Kind::PostfixLoopExpression,
                Kind::MapGrepExpression,
            ])
            .into_iter()
            .map(|n| n.ts())
            .collect();
        let holds = |outer: Node<'a>, inner: Node<'a>| outer.start_byte() <= inner.start_byte() && inner.end_byte() <= outer.end_byte();
        let top = WitnessPayload::from(crate::model::witnesses::StatedType::unknown());
        let mut laid: std::collections::HashSet<(NamedPlace, usize, usize)> = std::collections::HashSet::new();
        for escape in escapes {
            for place in self.named_places(escape.operand) {
                // A later write finds what the place holds by then.
                let place = match place {
                    NamedPlace::Whole { var_text, binding, .. } => NamedPlace::Whole { var_text, binding, stored: None },
                    part => part,
                };
                let (binding, whole) = match &place {
                    NamedPlace::Whole { binding, .. } => (binding, Some(binding)),
                    NamedPlace::Part { binding, .. } => (binding, None),
                };
                let named = escape.site.start_position();
                let home_span = self.scopes[self.home_of(binding, self.scope_at_point(named)).0 as usize].span;
                let callable = self.enclosing_callable(named);
                let in_loop = |u: Node<'a>| loops.iter().any(|l| holds(*l, u) && holds(*l, escape.site) && home_span.start <= l.start_position() && l.end_position() <= home_span.end);
                for &u in &sites {
                    let later = u.end_byte() > escape.site.end_byte() || in_loop(u);
                    let reaches = home_span.start <= u.start_position() && u.end_position() <= home_span.end && self.enclosing_callable(u.start_position()) == callable;
                    let stored_over = whole.is_some_and(|b| replaced(b, u));
                    if !later || !reaches || stored_over || !laid.insert((place.clone(), u.start_byte(), u.end_byte())) {
                        continue;
                    }
                    self.lay_second_name_write(place.clone(), u, &top, None);
                }
            }
        }
    }

    /// Each whole place an assignment stores, with the right sides that
    /// store it. A call inside a right side runs before the store lands, so
    /// the store replaces whatever the call did to the place.
    fn assigned_rights(&self) -> std::collections::HashMap<Binding, Vec<(usize, usize)>> {
        let mut out: std::collections::HashMap<Binding, Vec<(usize, usize)>> = std::collections::HashMap::new();
        for n in self.syntax.file_nodes_of_kind(&[Kind::AssignmentExpression]) {
            let n = n.ts();
            let (Some(left), Some(right)) = (n.field(Field::Left), n.field(Field::Right)) else { continue };
            for place in self.named_places(left) {
                if let NamedPlace::Whole { binding, .. } = place {
                    out.entry(binding).or_default().push((right.start_byte(), right.end_byte()));
                }
            }
        }
        out
    }

    /// Whether an assignment around `node` stores the whole of `binding` at
    /// `lands`, where a write made by `node` would land too.
    pub(super) fn stored_over_at(&self, binding: &Binding, node: Node<'a>, lands: tree_sitter::Point) -> bool {
        self.syntax
            .around(node, crate::cst::GrammarKind::id(Kind::AssignmentExpression))
            .map(|p| (p, crate::cst::assignment_write_point(self.syntax, p)))
            // One further out ends no earlier; only a declaration stores where
            // it starts.
            .take_while(|(p, at)| *at <= lands || p.field(Field::Left).is_some_and(|l| l.is(Kind::VariableDeclaration)))
            .filter(|(_, at)| *at == lands)
            .map(|(p, _)| p)
            .filter_map(|p| p.field(Field::Left))
            .any(|left| {
                self.named_places(left).into_iter().any(|place| match place {
                    NamedPlace::Whole { binding: b, .. } => b == *binding,
                    NamedPlace::Part { .. } => false,
                })
            })
    }

    /// A package variable is a place every file names: escaped from the
    /// start, so in each callable that reads it the value holds what it held
    /// or anything past the callable's entry (whatever ran before it) and
    /// past each untraced write (`lay_untraced_writes`'s sites). A write the
    /// body follows still replaces what came before, so a read between it
    /// and the next such site sees what was written. File-level code has no
    /// entry: it runs once, from the top, before anything that loads it
    /// can reach in.
    // TODO(closed-stored-reads): a package variable stays closed past these
    // points once the whole program vouches for every file naming it.
    fn lay_package_untraced_writes(&mut self, untraced: &[Untraced<'a>], replaced: &dyn Fn(&Binding, Node<'a>) -> bool) {
        use crate::model::file_analysis::{AccessKind, RefKind, Span};
        use tree_sitter::Point;
        use std::collections::{HashMap, HashSet};
        // What other code leaves there: any value, or in a variable of the
        // language's own the kind it keeps (`%ENV` stays strings).
        let left = |binding: &Binding| {
            use crate::model::witnesses::StatedType;
            let held = binding.runtime_name().and_then(crate::model::builtins::variable_holds);
            crate::model::witnesses::WitnessPayload::from(held.map_or_else(StatedType::unknown, |h| h.kind.into()))
        };
        // Each package place: a spelling that names it, and per callable
        // that reads it, where the callable writes it.
        let mut places: Vec<(Binding, String, Point)> = Vec::new();
        let mut index: HashMap<Binding, usize> = HashMap::new();
        let mut reads: HashSet<(usize, Option<SymbolId>)> = HashSet::new();
        let mut writes: HashMap<(usize, Option<SymbolId>), Vec<Point>> = HashMap::new();
        for r in self.refs.every() {
            if !matches!(r.kind, RefKind::Variable | RefKind::ContainerAccess) {
                continue;
            }
            let binding = self.binding_key_in(&r.target_name, r.span.start, r.scope);
            if !matches!(binding, Binding::Package(..)) {
                continue;
            }
            let i = *index.entry(binding.clone()).or_insert_with(|| {
                places.push((binding, r.target_name.clone(), r.span.start));
                places.len() - 1
            });
            let callable = self.enclosing_callable(r.span.start);
            match r.access {
                AccessKind::Read | AccessKind::Test | AccessKind::Mention => {
                    reads.insert((i, callable));
                }
                _ => writes.entry((i, callable)).or_default().push(r.span.start),
            }
        }
        if reads.is_empty() {
            return;
        }
        let mut sites: HashMap<Option<SymbolId>, Vec<(&Untraced<'a>, Span)>> = HashMap::new();
        for u in untraced {
            sites.entry(self.enclosing_callable(u.site.start_position())).or_default().push((u, self.untraced_holds_over(u)));
        }
        let mut reads: Vec<(usize, Option<SymbolId>)> = reads.into_iter().collect();
        reads.sort_by_key(|(i, c)| (*i, c.map(|s| s.0)));
        for (i, callable) in reads {
            let (binding, var_text, named) = places[i].clone();
            let top = left(&binding);
            let own_name = self.imported_variable(&var_text, named).unwrap_or_else(|| var_text.clone());
            let written = writes.get(&(i, callable)).cloned().unwrap_or_default();
            let body = callable.and_then(|c| self.owner_scope.get(&c)).and_then(|(_, decl)| decl.field(Field::Body));
            let own: Vec<(&Untraced<'a>, Span)> =
                sites.get(&callable).into_iter().flatten().copied().filter(|(u, _)| u.sets.reaches(&own_name) && !replaced(&binding, u.site)).collect();
            let spans: Vec<(Span, Span)> = own.iter().map(|&(u, holds)| (u.span(), holds)).collect();
            let opening = |b: &mut Self, block: Node<'a>| {
                b.lay_weak_write(binding.clone(), block, HeldBefore::Read(block.start_position()), opened(block), &top);
                b.name_writes.push(NameWrite { site: block, var_text: var_text.clone(), binding: binding.clone(), written: top.clone(), closing: false });
            };
            for at in crate::model::file_analysis::untraced_points(body.map(crate::cst::node_to_span), &spans, &written) {
                match at {
                    crate::model::file_analysis::UntracedAt::Entry => {
                        opening(self, body.expect("an entry is laid only for a body"));
                    }
                    crate::model::file_analysis::UntracedAt::Site(k) => match own[k].0.when {
                        When::Opening => opening(self, own[k].0.site),
                        When::Done => self.lay_second_name_write(NamedPlace::Whole { var_text: var_text.clone(), binding: binding.clone(), stored: None }, own[k].0.site, &top, None),
                    },
                }
            }
        }
    }

    /// The variable `name` is another name of at `at`, where an import binds
    /// it to one (`use English`: `$EVAL_ERROR` is `$@`), itself or through
    /// its glob.
    // TODO(imported-variable-binding): the two names still bind apart, so a
    // write through one is not seen through the other (`$@ = Foo->new;
    // $EVAL_ERROR->m`). Rule: `binding_key_in` and `variable_binding_of`
    // both bind an imported name to the variable the row names.
    fn imported_variable(&self, name: &str, at: tree_sitter::Point) -> Option<String> {
        let scope = self.import_scope_at(at);
        let named = |n: &str| self.imports.binding(scope, n).and_then(|(_, sym)| sym.remote_name.clone());
        named(name).or_else(|| {
            let glob = named(&crate::model::conventions::glob_of_variable(name))?;
            Some(crate::model::conventions::variable_of_glob(name, &glob))
        })
    }

    /// The code after `u` that sees what it set: the rest of the scope it is
    /// in, or of the `eval` block, whose end is reached from any call in it
    /// that dies, before `u` as well as after.
    fn untraced_holds_over(&self, u: &Untraced<'a>) -> crate::model::file_analysis::Span {
        let block = match u.when {
            When::Opening => Some(u.site),
            When::Done => self.syntax.around(u.site, crate::cst::GrammarKind::id(Kind::EvalExpression)).next().and_then(|n| n.elements().next()),
        };
        let scope = self.scopes[self.scope_at_point(u.site.start_position()).0 as usize].span;
        match block.map(crate::cst::node_to_span) {
            // A scope inside the block (a `sub` in it) is the nearer end.
            Some(b) if scope.start <= b.start && b.end <= scope.end => b,
            _ => scope,
        }
    }

    /// Every write the file cannot trace to a place: a call into code that
    /// is not a builtin's (a `sort` by a named sub among them), a file or text
    /// run as code, and a write through a scalar reference; and what sets a
    /// status variable, which no code spells.
    fn untraced_write_sites(&self) -> Vec<Untraced<'a>> {
        use crate::model::conventions::StatusSetter;
        let mut out = Vec::new();
        let text_runs: std::collections::HashSet<usize> = self.text_runs.iter().map(|n| n.id()).collect();
        let mut lay = |site: Node<'a>, sets: Sets, when: When| out.push(Untraced { site, sets, when });
        let mut push = |site: Node<'a>, sets: Sets| lay(site, sets, When::Done);
        for &run in &self.text_runs {
            push(run, Sets::Anything);
        }
        for call in self.syntax.file_nodes_of_kind(&crate::cst::ARGUMENT_TAKERS) {
            let call = call.ts();
            let word = crate::cst::callee_word(call, self.source).filter(|w| crate::model::builtins::is_builtin(w));
            match word {
                _ if text_runs.contains(&call.id()) => {}
                Some(w) if crate::model::builtins::asks_of_operand(w).is_none() => push(call, Sets::Status(StatusSetter::Operation)),
                Some(_) => {}
                // A question of a value writes nothing.
                None if self.only_asks(call) => {}
                None => push(call, Sets::Anything),
            }
        }
        for op in
            self.syntax.file_nodes_of_kind(&[Kind::Func0opCallExpression, Kind::CommandString, Kind::ReadlineExpression, Kind::FileglobExpression])
        {
            push(op.ts(), Sets::Status(StatusSetter::Operation));
        }
        for file in self.syntax.file_nodes_of_kind(&[Kind::RequireExpression]) {
            push(file.ts(), Sets::Anything);
        }
        for file in self.syntax.file_nodes_of_kind(&[Kind::EvalExpression]) {
            if crate::cst::do_file_path(file.ts()).is_some() {
                push(file.ts(), Sets::Anything);
            }
        }
        for sort in self.syntax.file_nodes_of_kind(&[Kind::SortExpression]) {
            // A block's own statements are the file's to follow.
            if sort.ts().field(Field::Callback).is_some_and(|by| !by.is(Kind::Block)) {
                push(sort.ts(), Sets::Anything);
            }
        }
        for eval in self.syntax.file_nodes_of_kind(&[Kind::EvalExpression]) {
            if let Some(block) = eval.ts().elements().next().filter(|o| o.is(Kind::Block)) {
                lay(block, Sets::Status(StatusSetter::Eval), When::Opening);
                lay(eval.ts(), Sets::Status(StatusSetter::Eval), When::Done);
            }
        }
        let mut push = |site: Node<'a>, sets: Sets| lay(site, sets, When::Done);
        let through_reference = |n: Node<'a>| n.is(Kind::ScalarDerefExpression) || n.is(Kind::Scalar) && crate::cst::deref_operand_expr(n).is_some();
        for write in self.syntax.file_nodes_of_kind(&[Kind::AssignmentExpression, Kind::PostincExpression, Kind::PreincExpression]) {
            let write = write.ts();
            let Some(target) = write.field(Field::Left).or_else(|| crate::cst::scalar_edit_target(write)) else { continue };
            let mut stack = vec![target];
            while let Some(t) = stack.pop() {
                if crate::cst::is_list_literal(t) {
                    stack.extend(crate::cst::list_elements(t));
                } else if through_reference(t) {
                    push(write, Sets::Anything);
                    break;
                }
            }
        }
        out
    }

    /// `(c ? $x : $o) = v`: each arm the write may land in holds what it
    /// held or `v`.
    pub(super) fn lay_conditional_target_writes(&mut self) {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        for n in self.syntax.file_nodes_of_kind(&[Kind::AssignmentExpression]) {
            let n = n.ts();
            let (Some(left), Some(right)) = (n.field(Field::Left), n.field(Field::Right)) else { continue };
            let mut target = left;
            while target.is(Kind::ParenthesizedExpression) {
                let mut inner = target.elements();
                match (inner.next(), inner.next()) {
                    (Some(only), None) => target = only,
                    _ => break,
                }
            }
            if !target.is(Kind::ConditionalExpression) {
                continue;
            }
            let written = WitnessPayload::Edge(WitnessAttachment::Expr(crate::cst::node_to_span(right)));
            let arms: Vec<Node<'a>> = [Field::Consequent, Field::Alternative].into_iter().filter_map(|f| target.field(f)).collect();
            for arm in arms {
                for place in self.named_places(arm) {
                    self.lay_second_name_write(place, n, &written, None);
                }
            }
        }
    }

    /// Each edit of a string where it stands: `$x =~ s///` and `$x =~ tr///`
    /// write `$x`, and one that names nothing writes `$_`, as a `chomp` or
    /// `chop` handed nothing does. A match that fails leaves the string as it
    /// was, so past the edit the place holds what it held or the string made.
    pub(super) fn lay_string_edits(&mut self) {
        use crate::model::witnesses::{StatedType, WitnessPayload};
        let made = WitnessPayload::from(StatedType::string());
        for node in self.syntax.file_nodes_of_kind(&[
            Kind::SubstitutionRegexp,
            Kind::TransliterationExpression,
            Kind::Func1opCallExpression,
            Kind::FunctionCallExpression,
        ]) {
            let node = node.ts();
            let regex = matches!(node.kind_of(), Kind::SubstitutionRegexp | Kind::TransliterationExpression);
            if regex && !crate::cst::edits_its_target(node, self.source) || !regex && !self.edits_the_topic(node) {
                continue;
            }
            let bound = self.syntax.parent(node).filter(|p| regex && p.is(Kind::BinaryExpression) && p.field(Field::Right) == Some(node));
            match bound {
                Some(matched) => {
                    let Some(target) = matched.field(Field::Left) else { continue };
                    for place in self.named_places(target) {
                        self.lay_second_name_write(place, matched, &made, None);
                    }
                }
                None => {
                    let var_text = crate::model::conventions::TOPIC_VARIABLE.to_string();
                    let at = node.start_position();
                    let binding = self.binding_key_in(&var_text, at, self.scope_at_point(at));
                    self.lay_second_name_write(NamedPlace::Whole { var_text, binding, stored: None }, node, &made, None);
                }
            }
        }
    }

    /// Whether `call` is a `chomp` or `chop` handed nothing.
    fn edits_the_topic(&self, call: Node<'a>) -> bool {
        let name = match call.kind_of() {
            Kind::Func1opCallExpression => call.child(0),
            _ => call.field(Field::Function),
        };
        name.and_then(|k| k.utf8_text(self.source).ok()).is_some_and(crate::model::builtins::assigns_every_argument)
            && call.field(Field::Arguments).is_none()
            && crate::cst::nth_element(call, 0).is_none()
    }
}
