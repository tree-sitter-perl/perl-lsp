//! Tree-reading extraction: LHS/variable/key/name extraction, access
//! classification, and the hash-key def/access emission built directly on
//! those readings. Charter: a helper belongs here only when it READS a
//! common CST shape into a value for several visitors — anything owning a
//! verb family's semantics lives with that family's part (visit_bless,
//! visit_method, docs, pipeline, …).

use super::control::ReturnsFrom;
use super::*;
use crate::cst::LiteralShape;

/// One target of a list-assignment LHS.
pub(super) enum ListSlot<'a> {
    /// A written variable: its name, the token it is written as, and what of
    /// the list it takes.
    Var(String, Node<'a>, crate::model::file_analysis::Extraction),
    /// A written element and its position, `None` past a slurpy target.
    Element(Node<'a>, Option<usize>),
    /// A whole array or hash written through a reference (`(…, @$r) = f()`).
    Referent(Node<'a>),
}

/// Where what `node` stores lands: past everything `node` evaluates, where a
/// construct ending with it lands too (`control::landing`), so what holds
/// after the construct is joined with the store in it, however the stored
/// value is grouped.
pub(super) fn past_node<'t>(syntax: &crate::cst::SyntaxForest<'t>, node: Node<'t>) -> Span {
    let at = syntax.value_end(node);
    Span { start: at, end: at }
}

/// A place's value handed to whatever holds it: by a read of the place, or
/// by an assignment whose own value is taken (`f($c = {})`).
#[derive(Clone, Copy)]
pub(super) struct Handed<'a> {
    /// The scalar or element naming the place.
    pub place: Node<'a>,
    /// The expression whose value is handed on: the place itself, or the
    /// assignment that stores into it.
    pub value: Node<'a>,
    /// The site of the hand-over: the read, or the point the store is done
    /// and a use of the name sees it ([`Builder::stored_by`]).
    pub span: Span,
}

/// What a place holds before a write that may not happen.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum HeldBefore {
    /// What a read of it here finds.
    Read(Point),
    /// The value of the assignment here, which stores into it. No read says
    /// this: the store may land where the write does (`ok my $x = f()`), and
    /// a read there finds the write.
    Stored(Span),
}

impl<'a> Handed<'a> {
    pub(super) fn read(place: Node<'a>) -> Self {
        Handed { place, value: place, span: node_to_span(place) }
    }

    /// What the place holds as it is handed on.
    fn held(&self) -> HeldBefore {
        match self.reads() {
            true => HeldBefore::Read(self.place.start_position()),
            false => HeldBefore::Stored(node_to_span(self.value)),
        }
    }

    fn reads(&self) -> bool {
        self.place == self.value
    }
}

/// The arguments of `elements` at `place`, each with its index.
pub(super) fn args_at<'e, 't>(
    elements: &'e [Node<'t>],
    place: crate::model::file_analysis::SlotPlace,
) -> impl Iterator<Item = (usize, Node<'t>)> + 'e {
    // A slot asks where an argument sits, never what an arrow leads to.
    let places = places_among(elements, |_| false);
    elements.iter().copied().enumerate().filter(move |(i, _)| place.admits(&places[*i]))
}

impl<'a> Builder<'a> {
    pub(super) fn get_decl_keyword(&self, var_decl: Node<'a>) -> Option<String> {
        for i in 0..var_decl.child_count() {
            if let Some(child) = var_decl.child(i) {
                let k = child.kind();
                if matches!(k, "my" | "our" | "state" | "field") {
                    return Some(k.to_string());
                }
            }
        }
        None
    }

    pub(super) fn collect_vars_from_decl(&self, node: Node<'a>) -> Vec<(String, Span)> {
        let mut vars = Vec::new();
        self.collect_vars_walk(node, &mut vars);
        vars
    }

    pub(super) fn collect_vars_walk(&self, node: Node<'a>, out: &mut Vec<(String, Span)>) {
        match node.kind_of() {
            Kind::Scalar | Kind::Array | Kind::Hash => {
                if let Some(name) = self.build_var_name(node) {
                    out.push((name, node_to_span(node)));
                }
            }
            _ => {
                for i in 0..node.child_count() {
                    if let Some(child) = node.child(i) {
                        self.collect_vars_walk(child, out);
                    }
                }
            }
        }
    }

    /// Build a variable's canonical name by reading the tree: sigil
    /// comes from the node kind (`scalar` → `$`, `array` → `@`, `hash`
    /// → `%`), bare name comes from the `varname` child. This keeps us
    /// correct for edge cases where the full node text isn't just
    /// `sigil + identifier` — e.g. `${foo}` (text `${foo}`, varname
    /// `foo`), `$:field` (whatever TSP aliases into varname), or any
    /// future TSP-added sigil-bearing syntax. The previous
    /// `node.utf8_text()` + caller-side sigil-stripping broke on every
    /// one of those shapes (`{foo}`, `:field`, etc.).
    ///
    /// Falls back to the full node text when the varname child is
    /// missing (ERROR recovery, partial parses).
    pub(super) fn build_var_name(&self, node: Node<'a>) -> Option<String> {
        let sigil = match node.kind_of() {
            Kind::Scalar => '$',
            Kind::Array => '@',
            Kind::Hash => '%',
            _ => return node.utf8_text(self.source).ok().map(|s| s.to_string()),
        };
        let varname = find_varname_child(node).and_then(|v| v.utf8_text(self.source).ok());
        match varname {
            Some(name) => Some(format!("{}{}", sigil, name)),
            None => node.utf8_text(self.source).ok().map(|s| s.to_string()),
        }
    }

    pub(super) fn first_var_child(&self, node: Node<'a>) -> Option<String> {
        for i in 0..node.named_child_count() {
            if let Some(child) = node.named_child(i) {
                if matches!(child.kind_of(), Kind::Scalar | Kind::Array | Kind::Hash) {
                    return self.build_var_name(child);
                }
            }
        }
        None
    }

    /// Whether `elem`, the outermost hop of an element chain, is written in
    /// place by something other than a plain `elem = …` (which the
    /// assignment visitor records with its RHS): `++`/`--`, a list
    /// assignment target, or a container deref Perl autovivifies through
    /// (`push @{$h->{k}}, …`, `@{$h->{k}} = …`).
    pub(super) fn element_written_in_place(&self, elem: Node<'a>) -> bool {
        if crate::cst::is_element_access_base(self.syntax, elem) {
            return false;
        }
        if self.syntax.parent(elem).is_some_and(|p| matches!(p.kind_of(), Kind::PostincExpression | Kind::PreincExpression)) {
            return true;
        }
        if crate::cst::list_assignment_target_of(self.syntax, elem).is_some() {
            return true;
        }
        let Some(container) = crate::cst::deref_container_of(self.syntax, elem) else { return false };
        if crate::cst::assignment_targeting(self.syntax, container).is_some() {
            return true;
        }
        if crate::cst::list_assignment_target_of(self.syntax, container).is_some() {
            return true;
        }
        self.builtin_editing(container).is_some_and(crate::model::builtins::modifies_its_array_argument)
    }

    /// The builtin handed `container` first (`push @{$h->{k}}, …`).
    fn builtin_editing(&self, container: Node<'a>) -> Option<&'a str> {
        self.edit_call(container).map(|(_, name)| name)
    }

    /// The builtin call handed `container` first, and its name.
    pub(super) fn edit_call(&self, container: Node<'a>) -> Option<(Node<'a>, &'a str)> {
        let call = match self.syntax.parent(container) {
            Some(list) if crate::cst::is_list_literal(list) => self.syntax.parent(list),
            other => other,
        }?;
        self.first_handed(call).filter(|(first, _)| *first == container).map(|(_, name)| (call, name))
    }

    /// What builtin `call` is handed first, and the builtin's name.
    pub(super) fn first_handed(&self, call: Node<'a>) -> Option<(Node<'a>, &'a str)> {
        let name = crate::cst::callee_word(call, self.source)?;
        crate::cst::call_arg(call, 0).map(|first| (first, name))
    }

    /// An element whose array a builtin edits at an end (`push @{$h->{k}},
    /// v`): the edit records itself (`record_list_edit`).
    fn edited_at_an_end(&self, elem: Node<'a>) -> bool {
        crate::cst::deref_container_of(self.syntax, elem)
            .and_then(|c| self.builtin_editing(c))
            .and_then(crate::model::builtins::list_end_edit)
            .is_some()
    }

    /// Record a `$var->{key} = …` write for the mutation-extension
    /// pass. Walks subscript chains down to the scalar base: the FIRST
    /// hop's key is the one the write autovivifies onto the variable's
    /// own shape (`$v->{a}{b} = …` adds `a`), the hops below it ride
    /// `path`, and the RHS types the key the path ends at. Plain `%foo`
    /// elements (`$foo{k}`, no arrow) are a different variable — skipped.
    /// Record an escape as an open-switching `KeyWrite` (`key: None`)
    /// at the escape span — the modeled form of escape widening: once
    /// the reference is out of our sight, any key may have been
    /// written, which is exactly what a dynamic-key write claims.
    /// Whether an escape of `binding` at `node` must be recorded, noting it.
    /// A recorded escape stands for every later one in its scope and the
    /// scopes nested in it: past its scope it holds only where a join
    /// carries it out, so an escape in another branch is a write of its own.
    pub(super) fn first_escape_of(&mut self, binding: crate::model::file_analysis::Binding, node: Node<'a>) -> bool {
        self.first_escape_at(binding, vec![crate::model::file_analysis::WriteKey::Unknown], node)
    }

    /// [`Self::first_escape_of`] for a place below a variable.
    fn first_escape_at(&mut self, binding: crate::model::file_analysis::Binding, hops: Vec<crate::model::file_analysis::WriteKey>, node: Node<'a>) -> bool {
        let scope = self.escape_scope(node);
        let span = |s: crate::model::file_analysis::ScopeId| self.scopes[s.0 as usize].span;
        let here = span(scope);
        let recorded = self.escape_recorded.entry(binding).or_default().entry(hops).or_default();
        let covered = recorded.iter().any(|&r| span(r).start <= here.start && here.end <= span(r).end);
        if !covered {
            recorded.push(scope);
        }
        !covered
    }

    /// The place `hops` below `var_text` holds a new value from `at` on,
    /// written by `write`. An escape recorded of it, or of a place below it,
    /// opened the value that is gone, so the next one is recorded again. A
    /// container written `in_place` (`%h = …`, `@$r = …`) is still what
    /// whoever holds a reference to it holds: its own escape is laid again
    /// past the write.
    pub(super) fn place_rewritten(&mut self, var_text: &str, hops: &[crate::model::file_analysis::WriteKey], in_place: bool, write: Node<'a>, at: Point) {
        use crate::model::file_analysis::WriteKey;
        let binding = self.binding_key_here(var_text, at);
        let Some(recorded) = self.escape_recorded.get_mut(&binding) else { return };
        let named = |k: &WriteKey| matches!(k, WriteKey::Hash(_) | WriteKey::Index(_));
        let below = |e: &[WriteKey]| e.len() > hops.len() && e.iter().zip(hops).all(|(a, b)| a == b || !named(a) || !named(b));
        let whole: Vec<WriteKey> = hops.iter().cloned().chain([WriteKey::Unknown]).collect();
        let held = in_place && recorded.contains_key(&whole);
        recorded.retain(|e, _| held && *e == whole || !below(e));
        if held {
            self.first_escape_at(binding, whole.clone(), write);
            self.push_escape_write(var_text.to_string(), whole, write, Span { start: at, end: at });
        }
    }

    /// The scope an escape at `node` is made in: the innermost one holding
    /// it, not the walk's, which for a loop's list is already the body's.
    pub(super) fn escape_scope(&self, node: Node<'a>) -> crate::model::file_analysis::ScopeId {
        self.scope_at_point(node.start_position())
    }

    /// An escape in a block nested in the variable's own, in the same
    /// callable, holds to the block's end: the joins past every construct
    /// holding it carry it out. Anywhere else it stands from its site on
    /// (`emit_mutation_extension_witnesses`). Its write is the last recorded.
    /// Whether joins carry it.
    fn escape_joins(&mut self, node: Node<'a>, var_text: String) -> bool {
        let scope = self.escape_scope(node);
        let (_, home) = self.binding_of(&var_text, node.start_position(), scope);
        let owner = |s| crate::model::file_analysis::owning_callable(&self.scopes, Some(s));
        let joins = scope != home && owner(scope) == owner(home);
        if joins {
            self.escape_writes.insert(node.id());
            self.note_part_write(node, var_text, self.key_writes.len() - 1);
        }
        joins
    }

    /// A read that copies a value out of a container (`my $x = $h->{inner}`,
    /// `for (@rows)`, `shift @q`) hands it to a second name, which may write
    /// it: an escape of what it copies, `key` and `path` below `var_text`.
    /// It holds from the start of the read, so the copy itself reads the
    /// opened value, as a variable's copy does; a read that runs before a
    /// write holding it (`push @a, [@a]`) copies before that write, so its
    /// escape lands where the write's expression starts.
    pub(super) fn record_copy_out(
        &mut self,
        var_text: String,
        key: crate::model::file_analysis::WriteKey,
        path: Vec<crate::model::file_analysis::WriteKey>,
        h: Handed<'a>,
    ) {
        // `@_` holds the caller's arguments, which escaped at the call; its
        // reads are the argument window's (`push_arg_window`).
        if var_text == "@_" {
            return;
        }
        let binding = self.binding_key_here(&var_text, h.place.start_position());
        // A return moves what it reads out of the callable's own lexical:
        // nothing here holds the container past it.
        if self.moves_out(&binding, h.value) {
            return;
        }
        let mut hops = vec![key.clone()];
        hops.extend(path.iter().cloned());
        if !self.first_escape_at(binding, hops, h.place) {
            return;
        }
        let at = h.span.start;
        self.key_writes.push(crate::model::file_analysis::KeyWrite {
            var_text: var_text.clone(),
            key,
            path,
            scope: self.escape_scope(h.place),
            span: Span { start: at, end: at },
            rhs: None,
            replaces: false,
            written_by: None,
        });
        self.escape_joins(h.place, var_text);
    }

    /// Whether reading `container` (a whole array or hash, or a deref of
    /// one) copies its values out: anywhere but as what an assignment or a
    /// list assignment writes, or what a builtin only adds to (`push`).
    pub(super) fn copies_values_out(&self, container: Node<'a>) -> bool {
        if crate::cst::assignment_targeting(self.syntax, container).is_some() {
            return false;
        }
        if crate::cst::list_assignment_target_of(self.syntax, container).is_some() {
            return false;
        }
        // Read as one value, a container is its count (`if (@rows)`,
        // `scalar @a`), and `keys %h` lists only names: no value leaves.
        match self.builtin_editing(container) {
            Some(name) => {
                crate::model::builtins::hands_on_operand_values(name)
                    && !(crate::model::builtins::list_end_edit(name).is_some() && crate::model::builtins::takes_list_end(name).is_none())
            }
            None => !matches!(
                self.call_demand(container),
                Some(crate::model::witnesses::SiteDemand::Is(crate::model::witnesses::CallDemand::Scalar | crate::model::witnesses::CallDemand::Void))
            ),
        }
    }

    /// The hops below a deref's operand its read copies out: each value of
    /// the array or hash it flattens (`@{$h->{l}}`), or the container itself
    /// when a reference to it is taken (`\@{$h->{l}}`). `None`: it copies
    /// nothing out (`push @{$h->{l}}, …`), or is no container deref.
    pub(super) fn deref_copies(&self, deref: Node<'a>) -> Option<Vec<crate::model::file_analysis::WriteKey>> {
        use crate::model::file_analysis::WriteKey;
        if self.syntax.parent(deref).is_some_and(|p| p.is(Kind::RefgenExpression)) {
            return Some(vec![WriteKey::Unknown]);
        }
        let each = match deref.kind_of() {
            Kind::Array | Kind::ArrayDerefExpression => WriteKey::AnyIndex,
            Kind::Hash | Kind::HashDerefExpression => WriteKey::AnyKey,
            _ => return None,
        };
        self.copies_values_out(deref).then(|| vec![each, WriteKey::Unknown])
    }

    /// The value of the scalar `text` handed on to whatever holds it: an
    /// escape, and where a lexical takes it whole, a copy a name group may
    /// close over (`aliases.rs`). A returned owned lexical is moved, not
    /// shared (`moves_out`).
    pub(super) fn hand_on_scalar(&mut self, text: &str, h: Handed<'a>) {
        let binding = self.binding_key_here(text, h.place.start_position());
        if self.moves_out(&binding, h.value) {
            return;
        }
        let copy = self.lexical_copy_target(h.value);
        let at = self.key_writes.len();
        if self.first_escape_of(binding.clone(), h.place) {
            self.escape_scalar(text, h);
        }
        match copy {
            Some(to) => {
                self.copy_escapes.insert(to.id(), (at..self.key_writes.len()).collect());
                self.lexical_copies.push(super::aliases::LexicalCopy { to, from: binding });
            }
            None => {
                self.whole_escapes.insert(binding);
            }
        }
    }

    /// What `assign` stores into the scalar place `place`, handed on. A name
    /// the assignment declares is seen only past the statement, so the store
    /// is its from there on.
    fn stored_by(&self, assign: Node<'a>, place: Node<'a>) -> Handed<'a> {
        let end = self.syntax.value_end(assign);
        let declared = place.is(Kind::Scalar) && self.syntax.parent(place).is_some_and(|p| p.is(Kind::VariableDeclaration));
        let seen = declared
            .then(|| crate::cst::canonical_var_name(place, self.source))
            .flatten()
            .and_then(|text| match self.binding_key_here(&text, place.start_position()) {
                crate::model::file_analysis::Binding::Lexical(sid) => Some(self.symbols[sid.0 as usize].in_force_from()),
                _ => None,
            });
        let at = seen.map_or(end, |seen| seen.max(end));
        Handed { place, value: assign, span: Span { start: at, end: at } }
    }

    fn escape_scalar(&mut self, text: &str, h: Handed<'a>) {
        self.push_escape_write(text.to_string(), vec![crate::model::file_analysis::WriteKey::Unknown], h.place, h.span);
        self.escape_joins(h.place, text.to_string());
    }

    /// An assignment whose value something else takes (`$c = $d = {}`,
    /// `f($c = {})`, `push @k, $h{k} = []`) hands on what its target now
    /// holds, as a read of the target right after the store does. A lexical
    /// taking it is a second name of it; anything else holds the
    /// assignment's own value, open from the start.
    pub(super) fn hand_on_assignment(&mut self, assign: Node<'a>) {
        use crate::model::file_analysis::WriteKey;
        self.escape_second_name(assign);
        let Some(h) = crate::cst::scalar_assign_target(assign).map(|place| self.stored_by(assign, place)) else { return };
        let tail = match crate::cst::deref_of(self.syntax, assign) {
            Some(d) => self.deref_copies(d),
            None => self.value_is_held(assign).then(|| vec![WriteKey::Unknown]),
        };
        let Some(tail) = tail else { return };
        let whole = tail == [WriteKey::Unknown];
        let mut moved = false;
        if h.place.is(Kind::Scalar) {
            let Some(text) = crate::cst::canonical_var_name(h.place, self.source) else { return };
            moved = self.moves_out(&self.binding_key_here(&text, h.place.start_position()), assign);
            if whole {
                self.hand_on_scalar(&text, h);
                self.record_call_out_write(&text, h, |b| b.binding_key_here(&text, h.place.start_position()));
            } else if let Some((key, path)) = tail.split_first() {
                self.record_copy_out(text, key.clone(), path.to_vec(), h);
            }
        } else {
            if let ElementPlace::Variable { var_text, .. } = self.element_place(h.place) {
                moved = self.moves_out(&self.binding_key_here(&var_text, h.place.start_position()), assign);
            }
            self.hand_on_element(h, tail.clone());
        }
        if !moved && self.lexical_copy_target(assign).is_none() {
            self.open_expression(assign, tail);
        }
    }

    /// `$c = $d = …`: what `$c` now holds, `$d` holds too, so it is escaped
    /// from the store on. The copy of `$d` takes the escape with it.
    fn escape_second_name(&mut self, assign: Node<'a>) {
        let Some(right) = assign.field(Field::Right).filter(|r| crate::cst::scalar_assign_target(*r).is_some()) else { return };
        let Some(to) = self.lexical_copy_target(right) else { return };
        let Some(text) = crate::cst::canonical_var_name(to, self.source) else { return };
        let binding = self.binding_key_here(&text, to.start_position());
        if !self.first_escape_of(binding, to) {
            return;
        }
        let at = self.key_writes.len();
        self.escape_scalar(&text, self.stored_by(assign, to));
        if let Some(escapes) = self.copy_escapes.get_mut(&to.id()) {
            escapes.push(at);
        }
    }

    /// The value of the expression `node` is held elsewhere as well: at
    /// `hops` it may hold anything the other holder writes.
    fn open_expression(&mut self, node: Node<'a>, hops: Vec<crate::model::file_analysis::WriteKey>) {
        use crate::model::witnesses::{KeyExtension, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let span = node_to_span(node);
        self.push_witness(Witness {
            attachment: WitnessAttachment::Expr(span),
            source: WitnessSource::Builder("held_elsewhere".into()),
            payload: WitnessPayload::Extend(KeyExtension { hops, value: None, how: Default::default(), weak: false, written_by: None }),
            span,
        });
    }

    /// An element read that copies its value out to a second name records
    /// the escape of that value ([`Self::record_copy_out`]); a read through
    /// it to a deeper element copies nothing yet.
    pub(super) fn record_element_copy_out(&mut self, elem: Node<'a>) {
        use crate::model::file_analysis::WriteKey;
        if crate::cst::is_element_access_base(self.syntax, elem) || self.on_write_path(elem) || self.determine_access(elem) != AccessKind::Read {
            return;
        }
        let tail = match crate::cst::deref_of(self.syntax, elem) {
            None => vec![WriteKey::Unknown],
            Some(d) => match self.deref_copies(d) {
                Some(tail) => tail,
                None => return,
            },
        };
        self.hand_on_element(Handed::read(elem), tail);
    }

    /// A slice reads each element it names, so each one's value is copied
    /// out as a single element's is (`my ($e, $w) = @$s{qw(errors warnings)}`).
    pub(super) fn record_slice_copy_out(&mut self, slice: Node<'a>) {
        use crate::model::file_analysis::WriteKey;
        if self.on_write_path(slice) || !self.copies_values_out(slice) {
            return;
        }
        let Some((var_text, above)) = self.sliced_place(slice) else { return };
        for key in self.slice_keys(slice) {
            let hops = above.iter().cloned().chain([key]).collect();
            self.hand_on_slot(&var_text, hops, Handed::read(slice), vec![WriteKey::Unknown], None);
        }
    }

    /// The variable a slice is of, or goes through, and the hops from it to
    /// the container sliced (`{a}` in `@{$h->{a}}{qw(b c)}`); `None` where a
    /// hop is computed or no variable is reached.
    pub(super) fn sliced_place(&self, slice: Node<'a>) -> Option<(String, Vec<crate::model::file_analysis::WriteKey>)> {
        match crate::cst::container_reference(slice) {
            None => {
                let named = slice.field(Field::Hash).or_else(|| slice.field(Field::Array))?;
                Some((crate::cst::canonical_container_name(self.syntax, named, self.source)?, Vec::new()))
            }
            Some(r) if crate::cst::is_plain_scalar(r) => Some((crate::cst::canonical_var_name(r, self.source)?, Vec::new())),
            Some(r) if matches!(r.kind_of(), Kind::HashElementExpression | Kind::ArrayElementExpression) => match self.element_place(r) {
                ElementPlace::Variable { var_text, key, path, typed: true } => Some((var_text, std::iter::once(key).chain(path).collect())),
                _ => None,
            },
            Some(_) => None,
        }
    }

    /// The hop each key of a slice is, one a computed key or list among them
    /// leaves unnamed once.
    pub(super) fn slice_keys(&self, slice: Node<'a>) -> Vec<crate::model::file_analysis::WriteKey> {
        use crate::cst::SliceKey;
        use crate::model::file_analysis::WriteKey;
        let mut hops: Vec<WriteKey> = match crate::cst::slice_slots(slice, self.source) {
            crate::cst::SliceSlots::Hash(keys) => keys
                .into_iter()
                .map(|k| match k {
                    SliceKey::Named(key, _) => WriteKey::Hash(key),
                    SliceKey::Computed(_) => WriteKey::AnyKey,
                })
                .collect(),
            crate::cst::SliceSlots::Array(at) => at
                .into_iter()
                .map(|k| match k {
                    SliceKey::Named(i, _) => WriteKey::Index(i),
                    SliceKey::Computed(_) => WriteKey::AnyIndex,
                })
                .collect(),
        };
        let mut unnamed = false;
        hops.retain(|h| h.is_static() || !std::mem::replace(&mut unnamed, true));
        hops
    }

    /// `local $h{k}` gives the element back what it held where the block it
    /// runs in is left: at the block's end, and at each jump out of it.
    /// Nothing reads the element between a sub's end and its caller but a
    /// holder of the container, whose reads take every write there is, so a
    /// sub's own body needs none.
    pub(super) fn lay_restored_elements(&mut self) {
        use crate::model::file_analysis::KeyWrite;
        use crate::model::witnesses::{WitnessAttachment, WrittenValue};
        let localized: Vec<Node<'a>> = self.syntax.file_nodes_of_kind(&[Kind::LocalizationExpression]).into_iter().map(|n| n.ts()).collect();
        if localized.is_empty() {
            return;
        }
        let jumps: std::collections::BTreeMap<crate::cst::NodeId, Node<'a>> =
            self.syntax.file_nodes_of_kind(&[Kind::LoopexExpression]).into_iter().map(|n| (n.id(), n.ts())).collect();
        for local in localized {
            let Some((block, always)) = self.block_localizing(local) else { continue };
            let mut restored: Vec<(String, Vec<crate::model::file_analysis::WriteKey>, Option<WrittenValue>)> = Vec::new();
            for target in local.elements().flat_map(crate::cst::list_elements_or_self) {
                match target.kind_of() {
                    Kind::HashElementExpression | Kind::ArrayElementExpression => {
                        if let ElementPlace::Variable { var_text, key, path, typed } = self.element_place(target) {
                            let held = (typed && always).then(|| {
                                self.emit_expr_witness(target);
                                WrittenValue::Of(WitnessAttachment::Expr(node_to_span(target)))
                            });
                            restored.push((var_text, std::iter::once(key).chain(path).collect(), held));
                        }
                    }
                    Kind::SliceExpression => {
                        let Some((var_text, above)) = self.sliced_place(target) else { continue };
                        restored.extend(self.slice_keys(target).into_iter().map(|key| (var_text.clone(), above.iter().cloned().chain([key]).collect(), None)));
                    }
                    _ => {}
                }
            }
            if restored.is_empty() {
                continue;
            }
            let closed = self.syntax.block_tail(block);
            let past_local = self.syntax.lift(local).map(|l| l.subtree_ids().end);
            let left: Vec<(Node<'a>, Point)> = past_local
                .and_then(|past| Some(jumps.range(past..self.syntax.lift(block)?.subtree_ids().end)))
                .into_iter()
                .flatten()
                .map(|(_, j)| j)
                .filter(|j| self.jumps_out_of(**j, block))
                .map(|j| (*j, j.start_position()))
                .chain([(local, closed)])
                .collect();
            for (at, lands) in left {
                for (var_text, hops, held) in &restored {
                    let mut hops = hops.iter().cloned();
                    let Some(key) = hops.next() else { continue };
                    self.key_writes.push(KeyWrite {
                        var_text: var_text.clone(),
                        key,
                        path: hops.collect(),
                        scope: self.scope_of(at),
                        span: Span { start: lands, end: lands },
                        rhs: held.clone(),
                        replaces: true,
                        written_by: None,
                    });
                    self.given_back.push((at, var_text.clone(), lands));
                }
            }
        }
    }

    /// The block a `local` lasts to the end of, and whether the block always
    /// runs it; `None` for a callable's body or the file.
    fn block_localizing(&self, local: Node<'a>) -> Option<(Node<'a>, bool)> {
        let ends = |p: crate::cst::SyntaxNode<'_, 'a>| {
            matches!(p.kind_of(), Kind::Block | Kind::BlockStatement | Kind::SourceFile) || crate::cst::is_callable_boundary(p.kind_of())
        };
        self.control_roles().kept.run_in.from(self.syntax.lift(local)?, ends, |n, above| {
            let p = n.up()?;
            match p.kind_of() {
                Kind::Block | Kind::BlockStatement => {
                    let body = p.up().is_some_and(|up| crate::cst::is_callable_boundary(up.kind_of()));
                    (!body).then_some((p.ts(), true))
                }
                Kind::ExpressionStatement | Kind::AssignmentExpression => above.flatten(),
                _ => above.flatten().map(|(block, _)| (block, false)),
            }
        })
    }

    /// Whether the `last`/`next`/`redo` at `jump` leaves `block`: it is in
    /// no loop or callable inside it, or names a label.
    fn jumps_out_of(&self, jump: Node<'a>, block: Node<'a>) -> bool {
        let labelled = jump.elements().any(|c| c.is(Kind::Label));
        let (Some(at), Some(block)) = (self.syntax.lift(jump), self.syntax.lift(block)) else { return false };
        let ends = self.control_roles().kept.turned_by.from(
            at,
            |p| crate::cst::is_callable_boundary(p.kind_of()),
            |n, above| {
                let Some(p) = n.up() else { return [None; 2] };
                if crate::cst::is_callable_boundary(p.kind_of()) {
                    return [Some(p.id()); 2];
                }
                let [with_label, without] = above.unwrap_or_default();
                let turns = matches!(
                    p.kind_of(),
                    Kind::ForStatement | Kind::CstyleForStatement | Kind::LoopStatement | Kind::BlockStatement | Kind::PostfixForExpression
                );
                [with_label, if turns { Some(p.id()) } else { without }]
            },
        )[usize::from(!labelled)];
        // Of two nodes around one, the later id is the inner.
        block.subtree_ids().contains(&at.id()) && ends.is_none_or(|turned| turned <= block.id())
    }

    /// The value of the element `h` names is handed on at the hops `tail`.
    fn hand_on_element(&mut self, h: Handed<'a>, tail: Vec<crate::model::file_analysis::WriteKey>) {
        use crate::model::file_analysis::WriteKey;
        if let ElementPlace::Variable { var_text, key, path, typed: true } = self.element_place(h.place) {
            let hops: Vec<_> = std::iter::once(key).chain(path).collect();
            let plain = tail == [WriteKey::Unknown] && hops.iter().all(|h| matches!(h, WriteKey::Hash(_) | WriteKey::Index(_)));
            let copy = plain.then(|| self.lexical_copy_target(h.value)).flatten();
            self.hand_on_slot(&var_text, hops, h, tail, copy);
        }
    }

    /// The value at `hops` below the variable `var_text` names is handed on
    /// at the hops `tail`, to the lexical `copy` where one takes it whole.
    fn hand_on_slot(
        &mut self,
        var_text: &str,
        hops: Vec<crate::model::file_analysis::WriteKey>,
        h: Handed<'a>,
        tail: Vec<crate::model::file_analysis::WriteKey>,
        copy: Option<Node<'a>>,
    ) {
        let binding = self.binding_key_here(var_text, h.place.start_position());
        let mut below = hops.iter().cloned().chain(tail);
        let Some(key) = below.next() else { return };
        let at = self.key_writes.len();
        self.record_copy_out(var_text.to_string(), key, below.collect(), h);
        match copy {
            Some(to) => {
                self.copy_escapes.insert(to.id(), (at..self.key_writes.len()).collect());
                self.place_copies.push(super::aliases::PlaceCopy { to, root: binding, var_text: var_text.to_string(), hops });
            }
            None => {
                self.other_copy_outs.insert((binding, hops));
            }
        }
    }

    /// Whether the read of `binding` at `node` hands its value out of the
    /// frame that owns it: a lexical this callable declared, returned. The
    /// frame ends there, so nothing is left to write the value later — a
    /// move, no escape. A captured or package name is still held outside
    /// the frame, so returning it is a copy and escapes; a value stored
    /// somewhere first already escaped at the store.
    pub(super) fn moves_out(&self, binding: &crate::model::file_analysis::Binding, node: Node<'a>) -> bool {
        use crate::model::file_analysis::{owning_callable, Binding};
        let Binding::Lexical(sid) = binding else { return false };
        let Some(callable) = owning_callable(&self.scopes, self.scope_stack.last().copied()) else { return false };
        self.symbols.get(sid.0 as usize).is_some_and(|s| owning_callable(&self.scopes, Some(s.scope)) == Some(callable))
            && self.is_returned_value(node)
    }

    /// `node` is a value its callable hands to the caller: the operand of a
    /// `return` from it, or the value of the body's last statement, itself, a
    /// reference to it (`return \%h`), one of a returned list's values, or a
    /// value of a literal the return builds (`return [$n->{a}, $n->{b}]`).
    /// The frame ends there, so nothing in it holds the value afterwards.
    fn is_returned_value(&self, node: Node<'a>) -> bool {
        let hands_on = |k: Kind| {
            matches!(k, Kind::RefgenExpression | Kind::ListExpression | Kind::AnonymousArrayExpression | Kind::AnonymousHashExpression)
        };
        let Some(at) = self.syntax.lift(node) else { return false };
        self.control_roles().kept.returned.from(at, |p| !hands_on(p.kind_of()), |n, above| {
            let Some(p) = n.up() else { return false };
            match p.kind_of() {
                Kind::ReturnExpression => matches!(self.returns_from(p.ts()), Some(ReturnsFrom::Callable(_))),
                Kind::ExpressionStatement => p.up().is_some_and(|body| {
                    body.kind_of::<Kind>() == Kind::Block
                        && self.syntax.is_last_element(body.ts(), p.ts())
                        && body.up().is_some_and(|c| crate::cst::is_callable_boundary(c.kind_of()))
                }),
                k => hands_on(k) && above.unwrap_or(false),
            }
        })
    }

    /// The call `node` is handed to as an argument, with its position among
    /// the arguments as written and the builtin it may name. Reached
    /// through the declaration (`read($fh, my $buf, 10)`) or the reference
    /// (`f(\$x)`, `true` here) wrapping the variable.
    pub(super) fn argument_of(&self, node: Node<'a>) -> Option<(Node<'a>, usize, Option<&'a str>, bool)> {
        let mut arg = node;
        if let Some(p) = self.syntax.parent(arg).filter(|p| p.is(Kind::VariableDeclaration)) {
            arg = p;
        }
        let by_ref = match self.syntax.parent(arg).filter(|p| p.is(Kind::RefgenExpression)) {
            Some(p) => {
                arg = p;
                true
            }
            None => false,
        };
        let (call, pos) = match self.syntax.parent(arg)? {
            list if crate::cst::is_list_literal(list) => {
                let pos = self.syntax.element_index(list, arg)?;
                (self.syntax.parent(list)?, pos)
            }
            other => (other, 0),
        };
        let held = |args: Node<'a>| args == arg || crate::cst::is_list_literal(args) && self.syntax.parent(arg).is_some_and(|l| l == args);
        if !crate::cst::ARGUMENT_TAKERS.contains(&call.kind_of()) {
            return None;
        }
        let name = crate::cst::callee_word(call, self.source);
        let args = crate::cst::argument_list(call)?;
        held(args).then_some((call, pos, name, by_ref))
    }

    // TODO(tied-variables): `tie $v, 'T'; $v = undef; $v->hi` warns, though
    // reading a tied variable calls its class's FETCH, which may give
    // anything. Rule: past a `tie` of a place, and until its `untie`, every
    // read of the place is open, whatever was stored since. The `tie` row
    // (`builtins`) says only that the call itself writes the place.
    /// What the builtin `call` names may write to its argument `pos`, `None`
    /// where its row says it writes nothing there.
    pub(super) fn builtin_writes(&self, call: Node<'a>, name: &str, pos: usize) -> Option<StatedType> {
        use crate::model::builtins::{assigns_argument, writes_the_string_it_parts};
        if assigns_argument(Some(name), pos) {
            return Some(match crate::model::builtins::fills_with_text(name) {
                true => StatedType::string(),
                false => StatedType::unknown(),
            });
        }
        let writes = pos == 0
            && writes_the_string_it_parts(name, |at| crate::cst::call_arg(call, at).is_some(), crate::cst::is_written_through(self.syntax, call, self.source));
        writes.then(StatedType::string)
    }

    /// A scalar variable handed to a call may come back written: a sub gets
    /// its arguments by alias (`$_[0] = …`), or a reference to it, and a
    /// builtin writes the positions its row names (`read($fh, $buf, 10)`).
    /// The call is a write of the variable: past it the variable holds what
    /// it held or anything, the `Writes` join of the two, until the next
    /// write.
    pub(super) fn record_call_out_write(&mut self, var_text: &str, h: Handed<'a>, binding: impl FnOnce(&Self) -> crate::model::file_analysis::Binding) {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        if !var_text.starts_with('$') {
            return;
        }
        // A reference handed on is a second name the reference took
        // (`visit_refgen`), wherever it goes.
        let Some((call, pos, name, false)) = self.argument_of(h.value) else { return };
        let builtin = name.filter(|n| crate::model::builtins::is_builtin(n));
        let written = match builtin {
            Some(name) => self.builtin_writes(call, name, pos),
            None => Some(StatedType::unknown()),
        };
        let Some(written) = written.map(WitnessPayload::from) else { return };
        if self.only_asks(call) {
            return;
        }
        let binding = binding(self);
        let span = node_to_span(call);
        // A builtin writes what its row says; a sub handed the variable
        // itself, what its body states (`record_argument_aliases`).
        let written = match builtin {
            Some(_) => written,
            None => WitnessPayload::ArgWritten { call: WitnessAttachment::Expr(span), arm: Box::new(written) },
        };
        // Untouched, it holds what it held as the call read it: an escape
        // the read made (at its start) stands. Read at the start, so a call
        // the argument ends (`chomp $x`) never reads its own write.
        self.lay_weak_write(binding.clone(), call, h.held(), span.end, &written);
        self.call_writes.push((call, var_text.to_string(), binding, written));
        // TODO(kept-arguments): a sub that keeps a reference to what it
        // was handed (`push @kept, \$_[0]`) lets every later untraced write
        // reach the caller's scalar. Rule: such a body states it on its
        // effect lane, and the call is an escape (`lay_untraced_writes`)
        // gated on it, laid where a read asks, not per call at build.
    }

    /// A node that runs text (`super::eval_text::runs_text`: `eval '$x = f()'`,
    /// `evalbytes $code`, a bare `eval`, `s/…/…/ee`) runs code in the lexical scope it is written in, so it may write any
    /// lexical visible there: a scalar comes back holding what it held or
    /// anything, as a call that was handed it does, and a container escapes.
    /// Text that is all there reaches only the variables its own tree names
    /// (`super::eval_text`); anything else reaches every lexical in view.
    pub(super) fn record_run_text_writes(&mut self, eval: Node<'a>) {
        let operand = match eval.kind_of() {
            Kind::EvalExpression => eval.elements().next(),
            _ => crate::cst::call_arg(eval, 0),
        };
        let named = operand
            .and_then(|o| KnownText::quoted(o, self.source))
            .and_then(|text| super::eval_text::reach_of(text.into(), self.patterns_run_text_at(eval)))
            .map(|r| r.names);
        self.text_runs.push(eval);
        self.lay_run_text_writes(eval, named);
    }

    /// An `s///e`'s replacement is code the grammar reads as a string: it
    /// writes what it names to write (`s/x/push @l, $1; ''/ge`), and what the
    /// code it calls can reach.
    pub(super) fn record_replacement_writes(&mut self, subst: Node<'a>) {
        let Some(code) = crate::cst::eval_replacement(subst, self.source).and_then(|c| c.text(self.source)) else { return };
        let reach = super::eval_text::reach_of(code.to_string(), self.patterns_run_text_at(subst));
        if reach.as_ref().is_none_or(|r| r.calls) {
            self.text_runs.push(subst);
        }
        self.lay_run_text_writes(subst, reach.map(|r| r.written_for_its_string));
    }

    /// `eval` runs text that may write any lexical in view, or any of
    /// `named` where that is all it can reach.
    fn lay_run_text_writes(&mut self, eval: Node<'a>, named: Option<std::collections::HashSet<String>>) {
        use crate::model::witnesses::WitnessPayload;
        let at = eval.start_position();
        let mut names: Vec<String> = self
            .symbols
            .variable_names()
            .filter(|name| named.as_ref().is_none_or(|n| n.contains(*name)))
            .map(str::to_string)
            .collect();
        // One order for the witnesses whatever the map's.
        names.sort_unstable();
        let span = node_to_span(eval);
        let written = WitnessPayload::from(StatedType::unknown());
        for name in names {
            let binding = self.binding_key_here(&name, at);
            if !matches!(binding, crate::model::file_analysis::Binding::Lexical(_)) {
                continue;
            }
            if name.starts_with('$') {
                self.whole_escapes.insert(binding.clone());
                self.lay_weak_write(binding.clone(), eval, HeldBefore::Read(at), span.end, &written);
                self.call_writes.push((eval, name, binding, written.clone()));
            } else if self.first_escape_of(binding, eval) {
                self.record_escape_write(name, eval);
            }
        }
    }

    /// A write that may not happen: from `lands` on, `binding` holds what
    /// it `held` joined with `written`. The join is the call's own
    /// (`of`), so a `written` that answers nothing leaves it that value
    /// alone.
    /// A write that lands where an assignment around it stores the same
    /// place is none: the store runs last there (`$t = clean($t)`), and
    /// nothing reads the place between the two.
    /// The write stands as an assignment's does, to the end of the scope it
    /// runs in when the variable lives further out, so the arm around it
    /// bounds it and the branch joins carry it on.
    pub(super) fn lay_weak_write(
        &mut self,
        binding: crate::model::file_analysis::Binding,
        of: Node<'a>,
        held: HeldBefore,
        lands: Point,
        written: &crate::model::witnesses::WitnessPayload,
    ) {
        use crate::model::witnesses::{JoinRole, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        if self.stored_over_at(&binding, of, lands) {
            return;
        }
        let at = |p: Point| Span { start: p, end: p };
        let runs_in = self.scope_of(of);
        let of = node_to_span(of);
        let stands = match self.home_of(&binding, runs_in) == runs_in {
            true => at(lands),
            false => Span { start: lands, end: self.scopes[runs_in.0 as usize].span.end },
        };
        let place = crate::model::file_analysis::Place::variable(binding);
        let whole = WitnessAttachment::Place(Box::new(place.clone()));
        let join = WitnessAttachment::Join { place: Box::new(place), of, role: JoinRole::Writes };
        let w = |attachment: &WitnessAttachment, payload, s: Span| Witness { attachment: attachment.clone(), source: WitnessSource::Builder("call_out_write".into()), payload, span: s };
        let (before, from) = match held {
            HeldBefore::Read(point) => (whole.clone(), point),
            HeldBefore::Stored(by) => (WitnessAttachment::Expr(by), by.end),
        };
        self.push_witness(w(&join, WitnessPayload::Edge(before), at(from)));
        self.push_witness(w(&join, written.clone(), at(lands)));
        // It replaces what came before as any write does, with that and the
        // write joined: an untyped arm alone would leave the old value
        // standing.
        self.push_witness(w(&whole, WitnessPayload::Reset, stands));
        self.push_witness(w(&whole, WitnessPayload::Edge(join), stands));
    }

    /// A callable that may assign the scalars its caller handed it states
    /// so on its effect lane (`Ends::WRITES_ARGS`), which a call's
    /// `ArgWritten` arm reads: a write through `$_[0]`, an alias of `@_`'s
    /// elements (`for (@_)`, `map`/`grep` over it, a reference to it), or
    /// `@_` handed on to a call (`f(@_)`, `&f;`, `goto &f`), whose callee
    /// may write them, a slice of `@_` written (`@_[0, 1] = …`), a
    /// reference to the element `shift`/`pop` takes off (`\shift`), or a
    /// prototype that hands it a reference to what the call names
    /// (`sub fill(\@@)`), which a call in another file does not show. A copy
    /// writes nothing back: `my (...) = @_`, `shift`, a count, an element
    /// read.
    pub(super) fn record_argument_aliases(&mut self) {
        use crate::model::witnesses::{Ends, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        let mut writers: std::collections::BTreeSet<SymbolId> = std::collections::BTreeSet::new();
        let nodes = self.syntax.file_nodes_of_kind(&[
            Kind::Array,
            Kind::ArrayElementExpression,
            Kind::SliceExpression,
            Kind::Func1opCallExpression,
            Kind::FunctionCallExpression,
        ]);
        for n in nodes {
            let n = n.ts();
            let aliases = match n.kind_of() {
                Kind::Array => n.utf8_text(self.source).ok() == Some("@_") && self.aliases_arguments(n),
                Kind::ArrayElementExpression => {
                    n.field(Field::Array).and_then(|a| a.utf8_text(self.source).ok()) == Some("$_") && self.writes_element(n)
                }
                // `@_[0, 1] = …`: the slice is the elements themselves,
                // written as `$_[n]` is or handed on as `@_` is.
                Kind::SliceExpression => {
                    n.field(Field::Array).and_then(|a| a.utf8_text(self.source).ok()) == Some("@_")
                        && (crate::cst::is_assignment_target(self.syntax, n)
                            || crate::cst::list_assignment_target_of(self.syntax, n).is_some()
                            || self.aliases_arguments(n))
                }
                // `\shift`, `\pop @_`: the element taken off is the caller's
                // value itself, and a reference to it writes it.
                _ if crate::cst::callee_word(n, self.source).and_then(crate::model::builtins::takes_list_end).is_some() => {
                    crate::cst::call_arg(n, 0).is_none_or(|a| a.utf8_text(self.source).ok() == Some("@_"))
                        && self.syntax.parent(n).is_some_and(|p| p.is(Kind::RefgenExpression))
                }
                // `&f;`: the call hands the caller's `@_` on as it is.
                _ => crate::cst::hands_args_on(self.syntax, n, self.source),
            };
            if let Some(sid) = aliases.then(|| self.enclosing_callable(n.start_position())).flatten() {
                writers.insert(sid);
            }
        }
        for n in self.syntax.file_nodes_of_kind(&[Kind::SubroutineDeclarationStatement]) {
            let n = n.ts();
            if super::prototypes::declared_prototypes(n, self.source).iter().any(|(_, p)| crate::model::conventions::takes_by_reference(p)) {
                writers.extend(n.field(Field::Body).and_then(|b| self.enclosing_callable(b.start_position())));
            }
        }
        for sid in writers {
            // The flag is what the index reads of a copy whose bag is gone;
            // the effect arm, what a query in this file reads.
            self.symbols.edit(sid, |s| *s.flags |= crate::model::file_analysis::SymbolFlags::WRITES_ARGS);
            let span = self.symbols[sid.0 as usize].span;
            self.push_witness(Witness {
                attachment: WitnessAttachment::SymbolEffects(sid),
                source: WitnessSource::Builder("argument_alias".into()),
                // Joined into the arms of how it ends, it adds the write and
                // nothing about ending.
                payload: WitnessPayload::Effect(crate::model::witnesses::Effect::Ends(Ends::WRITES_ARGS)),
                span: Span { start: span.start, end: span.start },
            });
        }
    }

    /// Whether this read of `@_` hands its elements on by alias rather than
    /// copying them out.
    fn aliases_arguments(&self, n: Node<'a>) -> bool {
        let Some(p) = self.syntax.parent(n) else { return false };
        if p.is(Kind::AssignmentExpression) && p.field(Field::Right) == Some(n) {
            return false;
        }
        if crate::cst::list_assignment_target_of(self.syntax, n).is_some() {
            return false;
        }
        // A builtin handed `@_` among its arguments writes only what its
        // row names (`chomp(@_)`); `die @_`, `join(',', @_)` copy.
        if let Some((_, pos, Some(name), _)) = self.argument_of(n) {
            if crate::model::builtins::is_builtin(name) {
                return crate::model::builtins::assigns_a_flattened_argument(name, pos);
            }
        }
        match self.builtin_editing(n) {
            Some(name) => crate::model::builtins::hands_on_operand_values(name) && crate::model::builtins::list_end_edit(name).is_none(),
            None => !matches!(
                self.call_demand(n),
                Some(crate::model::witnesses::SiteDemand::Is(crate::model::witnesses::CallDemand::Scalar | crate::model::witnesses::CallDemand::Void))
            ) && !p.is(Kind::ReturnExpression),
        }
    }

    /// Whether `$_[n]` is written as a scalar: assigned, edited in place
    /// (`=~ s///`, `++`), referenced or handed to a call by alias.
    fn writes_element(&self, n: Node<'a>) -> bool {
        crate::cst::is_written_through(self.syntax, n, self.source) || self.argument_of(n).is_some()
    }

    /// A reference to the array or hash `var_text` itself, taken at `node`:
    /// its holder may write the variable from there on.
    pub(super) fn record_escape_write(&mut self, var_text: String, node: Node<'a>) {
        self.push_escape_write(var_text.clone(), vec![crate::model::file_analysis::WriteKey::Unknown], node, node_to_span(node));
        if !self.escape_joins(node, var_text.clone()) {
            self.handed_on.push((node, var_text));
        }
    }

    /// The write an escape of the place at `hops` is, each ending in
    /// `WriteKey::Unknown`.
    fn push_escape_write(&mut self, var_text: String, hops: Vec<crate::model::file_analysis::WriteKey>, node: Node<'a>, span: Span) {
        let mut path = hops.into_iter();
        let Some(key) = path.next() else { return };
        self.key_writes.push(crate::model::file_analysis::KeyWrite {
            var_text,
            key,
            path: path.collect(),
            scope: self.escape_scope(node),
            span,
            rhs: None,
            replaces: false,
            written_by: None,
        });
    }

    /// An element on the path of an element written in place, below it:
    /// `$m{a}{b}` in `$m{a}{b}{c}{d} = 1`, in `@{$m{a}{b}}{'c', 'd'} = (1, 2)`
    /// and in `${$m{a}{b}}[0] = 1`. Perl autovivifies these levels; they are
    /// the write's path, not reads of keys the shape must have.
    pub(super) fn on_write_path(&self, elem: Node<'a>) -> bool {
        let mut top = elem;
        while let Some(p) = crate::cst::subscript_of(self.syntax, top) {
            top = p;
        }
        match top.kind_of() {
            _ if top == elem => false,
            // A slice is written by an assignment alone.
            Kind::SliceExpression | Kind::KeyvalExpression => crate::cst::assignment_targeting(self.syntax, top).is_some(),
            _ => self.element_write_kind(top).is_some(),
        }
    }

    /// Whether `elem` is read before what writes it: `delete $h{k}` and
    /// `pop @{ $h{l} }` give what they take out, reading through every level
    /// above it.
    pub(super) fn read_as_it_is_taken(&self, elem: Node<'a>) -> bool {
        let mut top = elem;
        while let Some(p) = crate::cst::subscript_of(self.syntax, top).filter(|p| matches!(p.kind_of(), Kind::HashElementExpression | Kind::ArrayElementExpression)) {
            top = p;
        }
        self.deleted(top)
            || crate::cst::deref_container_of(self.syntax, top)
                .and_then(|c| self.builtin_editing(c))
                .is_some_and(crate::model::builtins::gives_what_it_takes_out)
    }

    /// How a write targets `elem`, if one does.
    pub(super) fn element_write_kind(&self, elem: Node<'a>) -> Option<ElementWrite> {
        if let Some(p) = crate::cst::assignment_targeting(self.syntax, elem) {
            // An operator `assign_op` doesn't know still writes; reading
            // first is the safe side.
            return Some(match crate::cst::assign_op(p) {
                Some(crate::cst::AssignOp::Plain) => ElementWrite::Plain,
                _ => ElementWrite::Compound,
            });
        }
        if self.element_written_in_place(elem) {
            return Some(ElementWrite::InPlace);
        }
        if crate::cst::is_value_reset_target(self.syntax, elem, self.source) {
            return Some(ElementWrite::Reset);
        }
        self.element_escaped(elem).then_some(ElementWrite::Escaped)
    }

    /// Record the write an element's own position makes — every write but
    /// an assignment's, which records with its right-hand side. Whether one
    /// was made.
    pub(super) fn record_positional_element_write(&mut self, elem: Node<'a>) -> bool {
        match self.element_write_kind(elem) {
            Some(ElementWrite::InPlace) => self.record_in_place_write(elem),
            // `f($h{n}{m})` hands `m` over and reads through `n` on the
            // way, which vivifies it: only the place handed over escapes.
            Some(ElementWrite::Escaped) => {
                self.record_read_vivify(elem);
                self.record_place_escape(elem);
            }
            // `delete $h{n}{m}` takes `m` out, and reads through `n` on the
            // way, which vivifies it.
            Some(ElementWrite::Reset) if self.deleted(elem) => {
                self.record_read_vivify(elem);
                self.record_key_write_through(elem, None, false, self.current_scope(), Some(ContainerEdit { key: Some(crate::model::file_analysis::WriteKey::Remove), write: elem }));
            }
            // Stores no value, as `$h{k} = undef` stores none a type names.
            Some(ElementWrite::Reset) => self.record_key_write(elem, None, true, self.current_scope()),
            Some(ElementWrite::Plain | ElementWrite::Compound) => return false,
            None => {
                self.record_read_vivify(elem);
                self.record_element_copy_out(elem);
                return false;
            }
        }
        true
    }

    /// A read through a level vivifies it (`exists $h{n}{m}` leaves `n` a
    /// hash, `$x->[0]` leaves `$x` an array), laid at the outermost access:
    /// the levels above it are the write's path. A write vivifies its own.
    fn record_read_vivify(&mut self, elem: Node<'a>) {
        use crate::model::witnesses::RefRep;
        if crate::cst::is_element_access_base(self.syntax, elem) {
            return;
        }
        let Some(level) = crate::cst::element_deref_base(elem) else { return };
        let rep = match elem.kind_of() {
            Kind::HashElementExpression => RefRep::Hash,
            _ => RefRep::Array,
        };
        self.lay_vivify(level, rep, elem);
    }

    /// A deref that takes `operand` as a `rep` reference at `at` and makes
    /// one where there is none: the place becomes what the use admits of it
    /// (`WriteKey::Admits`), a container of the kind staying as it is.
    /// Nothing under `no autovivification`, where the use may leave undef.
    pub(super) fn lay_vivify(&mut self, operand: Node<'a>, rep: crate::model::witnesses::RefRep, at: Node<'a>) {
        use crate::model::file_analysis::{hint_in, KeyWrite, LexicalHint, WriteKey};
        use crate::model::witnesses::{UndefAtUse, UseNeeds};
        let level = crate::cst::peel_groups(operand);
        let point = at.start_position();
        let scope = self.current_scope();
        if self.vivify_off_at(scope, point) {
            return;
        }
        let needs = UseNeeds { rep, strings: hint_in(&self.scopes, scope, point, LexicalHint::SymbolicRefs), undef: UndefAtUse::Vivifies, objects: true };
        let (var_text, key, path) = if crate::cst::is_plain_scalar(level) {
            let Ok(name) = level.utf8_text(self.source) else { return };
            (name.to_string(), WriteKey::Admits(needs), Vec::new())
        } else if matches!(level.kind_of(), Kind::HashElementExpression | Kind::ArrayElementExpression) {
            let ElementPlace::Variable { var_text, key, mut path, .. } = self.element_place(level) else { return };
            // Past a second computed hop the place names no position.
            if 1 + path.len() != crate::cst::element_chain_depth(level) {
                return;
            }
            path.push(WriteKey::Admits(needs));
            (var_text, key, path)
        } else {
            return;
        };
        // A vivify is idempotent: past one of the same place, with no write
        // to the variable between, on every path that reaches this one, it
        // changes nothing. Laid again, it would be one more write every read
        // of a shared lexical folds (stress/shapes SharedLexical).
        let sub = self.enclosing_sub_scope();
        let mark_key = (var_text.clone(), key.clone(), path.clone());
        if let Some(mark) = self.vivified.get(&mark_key) {
            let within = mark.arm.map_or(true, |a| a.start <= point && point <= a.end);
            if mark.sub == sub && within && !self.key_writes[mark.writes_at..].iter().any(|w| w.var_text == var_text) {
                let len = self.key_writes.len();
                if let Some(mark) = self.vivified.get_mut(&mark_key) {
                    mark.writes_at = len;
                }
                return;
            }
        }
        let arm = super::control::arm_around(self.syntax, self.control_roles(), at).map(node_to_span);
        // An element access vivifies its level once its subscript is read
        // (perl's op order): reads inside the access, and a rebind the
        // access feeds (`$n = $n->[0]`), stand on either side of it.
        let lands = [Field::Key, Field::Index].into_iter().find_map(|f| at.field(f)).map_or(level.end_position(), |s| s.end_position());
        self.key_writes.push(KeyWrite {
            var_text: var_text.clone(),
            key,
            path,
            scope,
            span: Span { start: lands, end: lands },
            rhs: None,
            replaces: false,
            written_by: None,
        });
        self.vivified.insert(mark_key, VivifyMark { writes_at: self.key_writes.len(), arm, sub });
        self.note_part_write(level, var_text, self.key_writes.len() - 1);
    }

    /// Whether a whole deref (`@{$h{n}}`, `$h{n}->%*`) makes the reference
    /// it reads where there is none: where it is subscripted or sliced, or
    /// taken as an lvalue (a `foreach` or `map` list, an assignment's
    /// target, a reference taken, a sub's arguments, a builtin that writes
    /// or walks the container). An rvalue read (`join ',', @{$h{n}}`) dies
    /// instead. A list edit (`push @{$h{n}}, 1`) vivifies through its own
    /// write.
    pub(super) fn deref_vivifies(&self, deref: Node<'a>) -> bool {
        if matches!(
            deref.kind_of(),
            Kind::ContainerVariable | Kind::SliceContainerVariable | Kind::KeyvalContainerVariable | Kind::Arraylen | Kind::ArraylenDerefExpression
                | Kind::SliceExpression | Kind::KeyvalExpression
        ) {
            return true;
        }
        let Some(mut p) = self.syntax.parent(deref) else { return false };
        let mut held = deref;
        if crate::cst::is_list_literal(p) {
            held = p;
            match self.syntax.parent(p) {
                Some(up) => p = up,
                None => return false,
            }
        }
        if crate::cst::assignment_targeting(self.syntax, held).is_some() {
            return true;
        }
        match p.kind_of() {
            Kind::ForStatement | Kind::PostfixForExpression | Kind::MapGrepExpression if p.field(Field::List) == Some(held) => true,
            Kind::RefgenExpression => true,
            _ => match self.argument_of(deref) {
                Some((_, pos, Some(name), _)) => crate::model::builtins::takes_its_container(name, pos),
                Some((_, _, None, _)) => true,
                None => false,
            },
        }
    }

    /// Whether `elem` is what a builtin takes out of its container.
    fn deleted(&self, elem: Node<'a>) -> bool {
        self.syntax.parent(elem).is_some_and(|p| {
            crate::cst::callee_word(p, self.source).is_some_and(crate::model::builtins::removes_its_element_argument)
        })
    }

    /// A reference to the element is taken (`\$opt{help}`, `\$v->{k}`):
    /// the element's place escapes. Taking the reference vivifies the slot,
    /// and whoever holds it may store anything there; every other key of the
    /// container stays as it was (`GetOptions('help' => \$opt{'help'})`).
    pub(super) fn element_escaped(&self, elem: Node<'a>) -> bool {
        self.syntax.parent(elem).is_some_and(|p| p.is(Kind::RefgenExpression))
    }

    /// Record an escaped element place for the mutation-extension pass: its
    /// key joins the container's shape with an unknown value, so the slot
    /// exists and nothing below it is closed. The place-scoped form of
    /// `record_escape_write`, whose place is the whole root.
    pub(super) fn record_place_escape(&mut self, elem: Node<'a>) {
        self.record_key_write(elem, None, false, self.current_scope());
    }

    /// An element written in place. A list-assignment target's write is the
    /// list binder's (`mint_flow_edges_via_query`), which gives it its slot's
    /// value the way it does a variable target's.
    pub(super) fn record_in_place_write(&mut self, elem: Node<'a>) {
        if crate::cst::list_assignment_target_of(self.syntax, elem).is_none() && !self.edited_at_an_end(elem) {
            self.record_key_write(elem, None, false, self.current_scope());
        }
    }

    pub(super) fn record_key_write(
        &mut self,
        left: Node<'a>,
        rhs: Option<crate::model::witnesses::WrittenValue>,
        replaces: bool,
        scope: crate::model::file_analysis::ScopeId,
    ) {
        self.record_key_write_through(left, rhs, replaces, scope, None);
    }

    /// [`Self::record_key_write`] made by `edit`'s expression instead of the
    /// element's own assignment, with the hop past the element it writes, if
    /// any (`push @{$h->{k}}, v` appends below `k`; `bless $h->{k}, $c`
    /// gives `k` itself a new object).
    pub(super) fn record_key_write_through(
        &mut self,
        left: Node<'a>,
        rhs: Option<crate::model::witnesses::WrittenValue>,
        replaces: bool,
        scope: crate::model::file_analysis::ScopeId,
        edit: Option<ContainerEdit<'a>>,
    ) {
        use crate::model::file_analysis::{KeyWrite, WriteKey};
        let (tail, write) = match edit {
            Some(ContainerEdit { key, write }) => (key, write),
            // The CFG joins past every construct holding the write: the
            // assignment that makes it, alone or as one of a list's targets,
            // or the element expression itself.
            None => {
                let assigned = crate::cst::assignment_targeting(self.syntax, left).or_else(|| crate::cst::list_assignment_target_of(self.syntax, left));
                (None, assigned.unwrap_or(left))
            }
        };
        // It lands once its target and the value it stores are evaluated.
        let lands = past_node(self.syntax, write);
        let (var_text, key, mut path, typed) = match self.element_place(left) {
            ElementPlace::Variable { var_text, key, path, typed } => (var_text, key, path, typed),
            ElementPlace::Store => {
                self.record_write_through_store(left, rhs, replaces, tail, lands);
                return;
            }
            ElementPlace::Unknown => return,
        };
        let place: Vec<WriteKey> = std::iter::once(key.clone()).chain(path.iter().cloned()).collect();
        let in_place = tail == Some(WriteKey::Clear);
        if let Some(tail) = tail.filter(|_| typed) {
            path.push(tail);
        }
        self.key_writes.push(KeyWrite {
            var_text,
            key,
            path,
            scope,
            span: lands,
            rhs: rhs.filter(|_| typed),
            replaces: replaces && typed,
            written_by: None,
        });
        let var = self.key_writes.last().expect("pushed above").var_text.clone();
        self.place_rewritten(&var, &place, in_place, write, lands.start);
        self.note_part_write(write, var, self.key_writes.len() - 1);
    }

    /// `node` writes parts of the variable `var_text`: every key write
    /// recorded from `since` on.
    pub(super) fn note_part_write(&mut self, node: Node<'a>, var_text: String, since: usize) {
        self.part_writes.push(super::PartSite { node, var_text, writes: since..self.key_writes.len() });
    }

    /// The place an element expression names: the variable it goes through,
    /// the first hop's key and the hops below it, outward. The path stops at
    /// the first dynamic hop, the last thing it knows; `typed` says it
    /// reached the element itself.
    pub(super) fn element_place(&self, left: Node<'a>) -> ElementPlace {
        use crate::model::file_analysis::WriteKey;
        let mut innermost = left;
        // The hops above the innermost, innermost-first.
        let mut outer_hops: Vec<Node<'a>> = Vec::new();
        loop {
            let Some(c) = innermost.named_child(0) else { return ElementPlace::Unknown };
            match c.kind_of() {
                Kind::HashElementExpression | Kind::ArrayElementExpression => {
                    outer_hops.push(innermost);
                    innermost = c;
                }
                Kind::Scalar | Kind::ContainerVariable => break,
                // Through a value read out of storage with no variable
                // between (`$self->items->[0] = …`): a write on the slot.
                _ => return ElementPlace::Store,
            }
        }
        outer_hops.reverse();
        let Some(container) = innermost.named_child(0) else { return ElementPlace::Unknown };
        // Container form `$h{k}` / `$a[N]` writes `%h` / `@a` (canonical
        // name); deref form `$v->{k}` / `$v->[N]` writes through scalar `$v`,
        // arrow required (`$foo{k}` without one would be `%foo` mis-keyed to
        // `$foo`).
        let var_text: String = match (innermost.kind_of(), container.kind_of()) {
            (Kind::HashElementExpression | Kind::ArrayElementExpression, Kind::ContainerVariable) => {
                match crate::cst::canonical_container_name(self.syntax, container, self.source) {
                    Some(n) => n,
                    None => return ElementPlace::Unknown,
                }
            }
            _ => {
                if !crate::cst::element_arrow_deref(innermost, self.source) {
                    return ElementPlace::Unknown;
                }
                let Ok(t) = container.utf8_text(self.source) else { return ElementPlace::Unknown };
                if !t.starts_with('$') {
                    return ElementPlace::Unknown;
                }
                t.to_string()
            }
        };
        let (key, _) = self.write_key_of(innermost);
        let mut path = Vec::new();
        for hop in &outer_hops {
            let (k, _) = self.write_key_of(*hop);
            let last = !k.is_static();
            path.push(k);
            if last {
                break;
            }
        }
        let typed = path.len() == outer_hops.len() && path.last().map_or(true, WriteKey::is_static);
        ElementPlace::Variable { var_text, key, path, typed }
    }

    /// The object an element or member access goes through, as the edge a
    /// positionless read of it takes: a variable's value where its binding's
    /// scope ends (a hash written and then blessed is the object it
    /// becomes), anything else the value of the expression.
    pub(super) fn object_edge(&mut self, base: Node<'a>) -> crate::model::witnesses::WitnessAttachment {
        let plain = crate::cst::is_plain_scalar(base).then(|| base.utf8_text(self.source).ok()).flatten();
        match plain.map(|name| self.binding_key_here(name, base.start_position())) {
            Some(root @ crate::model::file_analysis::Binding::Lexical(_)) => {
                crate::model::witnesses::WitnessAttachment::Place(Box::new(crate::model::file_analysis::Place {
                    root,
                    path: Vec::new(),
                }))
            }
            _ => {
                let att = crate::model::witnesses::WitnessAttachment::Expr(node_to_span(base));
                // After the walk every expression it reached has stated
                // its value; one it did not states none.
                if self.bag.for_attachment(&att).is_empty() && !self.scope_stack.is_empty() {
                    self.emit_expr_witness(base);
                }
                att
            }
        }
    }

    /// Where `expr`'s value is stored, when it is read out of an object: a
    /// slot (`$o->{s}`, `$o->{s}{k}`) or an accessor's result (`$o->items`,
    /// `$o->items->[0]`), whose slot is the accessor's name. Every hop below
    /// the slot is static; a computed one says nothing about where it lands.
    pub(super) fn stored_root(&mut self, expr: Node<'a>) -> Option<super::StoredRoot> {
        use crate::model::file_analysis::WriteKey;
        // The element hops, outermost first, down to their base.
        let mut elems: Vec<Node<'a>> = Vec::new();
        let mut base = expr;
        while matches!(base.kind_of(), Kind::HashElementExpression | Kind::ArrayElementExpression) {
            elems.push(base);
            base = base.elements().next()?;
        }
        elems.reverse();
        let mut hops: Vec<WriteKey> = Vec::new();
        for e in &elems {
            let (k, _) = self.write_key_of(*e);
            if !k.is_static() {
                return None;
            }
            hops.push(k);
        }
        if base.is(Kind::MethodCallExpression) {
            if elems.first().is_some_and(|e| !crate::cst::element_arrow_deref(*e, self.source)) {
                return None;
            }
            let no_args = base.field(Field::Arguments).map_or(true, |a| a.elements().next().is_none());
            let method = base.field(Field::Method).filter(|m| m.is(Kind::Method) && m.elements().next().is_none())?;
            let invocant = base.field(Field::Invocant)?;
            if !no_args {
                return None;
            }
            let slot = method.utf8_text(self.source).ok()?.to_string();
            let receiver = self.object_edge(invocant);
            return Some(super::StoredRoot { receiver, slot, hops });
        }
        // A slot read: the first hop is the slot, through an arrow.
        let first = *elems.first()?;
        if !first.is(Kind::HashElementExpression) || !crate::cst::element_arrow_deref(first, self.source) {
            return None;
        }
        let WriteKey::Hash(slot) = hops.remove(0) else { return None };
        let receiver = self.object_edge(base);
        Some(super::StoredRoot { receiver, slot, hops })
    }

    /// A write whose element chain is rooted in a value read out of
    /// storage other than through a variable: below the slot when the root
    /// is an accessor's result (`$o->items->{k} = …`), or below a slot read
    /// off any other expression (`shift->{s}{k} = …`). A write replacing a
    /// slot outright is the slot write's (`populate_witness_bag`).
    fn record_write_through_store(
        &mut self,
        left: Node<'a>,
        rhs: Option<crate::model::witnesses::WrittenValue>,
        replaces: bool,
        tail: Option<crate::model::file_analysis::WriteKey>,
        lands: Span,
    ) {
        let Some(root) = self.stored_root(left) else { return };
        let below: Vec<_> = tail.into_iter().collect();
        if root.hops.is_empty() && below.is_empty() {
            return;
        }
        self.record_stored_write(root, below, rhs, replaces, lands);
    }

    /// File a write landing `below` the hops of a value read out of
    /// storage, on the slot.
    pub(super) fn record_stored_write(
        &mut self,
        mut root: super::StoredRoot,
        below: Vec<crate::model::file_analysis::WriteKey>,
        value: Option<crate::model::witnesses::WrittenValue>,
        replaces: bool,
        span: Span,
    ) {
        root.hops.extend(below);
        let ext = crate::model::witnesses::KeyExtension { hops: std::mem::take(&mut root.hops), value, how: crate::model::witnesses::Lands::by_reference(replaces), weak: false, written_by: None };
        self.stored_writes.push(super::StoredWrite { root, ext, span });
    }

    /// What one element hop writes: a static hash key or index, or a
    /// computed one (`AnyKey` / `AnyIndex`); with the key node's span.
    fn write_key_of(&self, elem: Node<'a>) -> (crate::model::file_analysis::WriteKey, Span) {
        use crate::model::file_analysis::WriteKey;
        let (field, key) = if elem.is(Kind::ArrayElementExpression) {
            let idx = elem.field(Field::Index);
            let key = idx
                .and_then(|i| i.utf8_text(self.source).ok())
                .and_then(|t| t.parse::<i32>().ok())
                .map_or(WriteKey::AnyIndex, WriteKey::Index);
            (idx, key)
        } else {
            let k = elem.field(Field::Key);
            let key = k
                .and_then(|k| self.extract_key_text(k))
                .and_then(|(t, dynamic)| (!dynamic).then_some(t))
                .map_or(WriteKey::AnyKey, WriteKey::Hash);
            (k, key)
        };
        (key, node_to_span(field.unwrap_or(elem)))
    }

    pub(super) fn determine_access(&self, node: Node<'a>) -> AccessKind {
        if let Some(parent) = self.syntax.parent(node) {
            match parent.kind_of() {
                Kind::VariableDeclaration => return AccessKind::Declaration,
                Kind::AssignmentExpression => {
                    // Check if we're on the left side
                    if let Some(left) = parent.field(Field::Left) {
                        if node.start_byte() >= left.start_byte()
                            && node.end_byte() <= left.end_byte()
                        {
                            return AccessKind::Write;
                        }
                    }
                }
                _ => {}
            }
            // Check grandparent for assignment
            if let Some(grandparent) = self.syntax.parent(parent) {
                if grandparent.is(Kind::AssignmentExpression) {
                    if let Some(left) = grandparent.field(Field::Left) {
                        if node.start_byte() >= left.start_byte()
                            && node.end_byte() <= left.end_byte()
                        {
                            return AccessKind::Write;
                        }
                    }
                }
            }
        }
        AccessKind::Read
    }

    /// Map a container/slice/keyval access node to the name of the
    /// variable it actually reads. The sigil on the access site is
    /// NOT the declared sigil:
    ///
    ///   $foo[0]         → @foo   (array element, under array_element_expression)
    ///   $foo{hi}        → %foo   (hash element, under hash_element_expression)
    ///   @foo[0..1]      → @foo   (array slice — parent `slice_expression` field `array:`)
    ///   @foo{qw/.../}   → %foo   (hash slice — parent `slice_expression` field `hash:`)
    ///   %foo[0..1]      → @foo   (KV slice of array — `keyval_expression` field `array:`)
    ///   %foo{a}         → %foo   (KV slice of hash — `keyval_expression` field `hash:`)
    ///
    /// For slice/keyval we ask the parent which *field* this node is
    /// filling, because the sigil on the child is always `@` (slice)
    /// or `%` (keyval) regardless of the underlying container. Bare
    /// name comes from the `varname` child so forms like `@{$ref}[0]`
    /// (ERROR/block-varname) don't produce garbage.
    pub(super) fn canonicalize_container(&self, node: Node<'a>, text: &str) -> String {
        crate::cst::canonical_container_name(self.syntax, node, self.source)
            .unwrap_or_else(|| text.to_string())
    }

    pub(super) fn get_var_text_from_lhs(&self, lhs: Node<'a>) -> Option<String> {
        self.lhs_variable(lhs)?.utf8_text(self.source).ok().map(|s| s.to_string())
    }

    /// The token a single-target LHS names its variable by.
    pub(super) fn lhs_variable(&self, lhs: Node<'a>) -> Option<Node<'a>> {
        if lhs.is(Kind::VariableDeclaration) {
            // A paren list (`my ($x) = ...`, the `variables` field) binds in
            // LIST context — its slots are `lhs_list_targets`' job, and
            // handing back the first slot here would type it as the whole
            // RHS.
            return lhs.field(Field::Variable);
        }
        if matches!(lhs.kind_of(), Kind::Scalar | Kind::Array | Kind::Hash) && crate::cst::whole_referent(lhs).is_none() {
            return Some(lhs);
        }
        // `local $x = …` assigns the variable it localizes.
        let target = crate::cst::localized_target(lhs);
        (target != lhs).then(|| self.lhs_variable(target)).flatten()
    }

    /// The targets of a LIST/destructuring assignment LHS (`my ($a, $b) =
    /// …`) with each one's positional extraction — `Some` ONLY for a paren
    /// list (the `variables` field); `None` for a single `my $x`, leaving the
    /// existing single-var path untouched. A scalar at slot N is `Positional(N)`,
    /// a slurpy `@rest`/`%opts` is `Slurpy(N)` (consumes the tail).
    pub(super) fn lhs_list_targets(
        &self,
        lhs: Node<'a>,
    ) -> Option<Vec<(String, crate::model::file_analysis::Extraction)>> {
        let out: Vec<_> = self
            .lhs_list_slots(lhs)?
            .into_iter()
            .filter_map(|slot| match slot {
                ListSlot::Var(name, _, extraction) => Some((name, extraction)),
                ListSlot::Element(..) | ListSlot::Referent(_) => None,
            })
            .collect();
        (!out.is_empty()).then_some(out)
    }

    /// The targets a list-assignment LHS writes, one node per place;
    /// `None` for a single `my $x`.
    pub(super) fn lhs_list_elements(&self, lhs: Node<'a>) -> Option<Vec<Node<'a>>> {
        // `my ($a, $b)` (variable_declaration) OR a bare `($a, $b) = …`
        // reassignment (a grouping container LHS — no `my`).
        match (crate::cst::literal_shape(lhs), lhs.kind_of()) {
            // A single `my $x` uses the `variable` field; a list `my ($a, $b)`
            // uses the (repeated) `variables` field. The former is not a list.
            (None, Kind::VariableDeclaration) => {
                if lhs.field(Field::Variable).is_some() {
                    return None;
                }
                Some(lhs.fields(Field::Variables))
            }
            (Some(LiteralShape::List), _) => Some(crate::cst::list_elements(lhs)),
            _ => None,
        }
    }

    /// Every target slot of a list-assignment LHS, in order: variables and
    /// written elements (`($x, $h->{k}) = …`). An element after a slurpy
    /// target has no slot (`None`) — the slurpy took the rest. `undef` and
    /// other placeholders take a position and yield nothing.
    pub(super) fn lhs_list_slots(&self, lhs: Node<'a>) -> Option<Vec<ListSlot<'a>>> {
        use crate::model::file_analysis::Extraction;
        let elems = self.lhs_list_elements(lhs)?;
        let mut out = Vec::new();
        let mut slurped = false;
        for (pos, child) in elems.into_iter().enumerate() {
            match child.kind_of() {
                _ if crate::cst::whole_referent(child).is_some() => {
                    out.push(ListSlot::Referent(child));
                    slurped = true;
                }
                Kind::Scalar | Kind::Array | Kind::Hash => {
                    let slurpy = !child.is(Kind::Scalar);
                    let extraction =
                        if slurpy { Extraction::Slurpy(pos) } else { Extraction::Positional(pos) };
                    if let Ok(t) = child.utf8_text(self.source) {
                        out.push(ListSlot::Var(t.to_string(), child, extraction));
                    }
                    slurped |= slurpy;
                }
                Kind::HashElementExpression | Kind::ArrayElementExpression => {
                    out.push(ListSlot::Element(child, (!slurped).then_some(pos)));
                }
                Kind::VariableDeclaration => {
                    let inner = child.field(Field::Variable);
                    slurped |= inner.is_some_and(|v| matches!(v.kind_of(), Kind::Array | Kind::Hash));
                }
                _ => {}
            }
        }
        Some(out)
    }

    /// The per-element NODES of a literal-list RHS (`(10, "str")` → [10,
    /// "str"]), so a list assignment can edge each LHS var straight to its
    /// element (emit its witness + use its own span — no container projection).
    /// `None` when the RHS isn't a literal list (`@arr`, a call) — that path
    /// needs the source typed as a Positional container instead.
    pub(super) fn list_element_nodes(&self, node: Node<'a>) -> Option<Vec<Node<'a>>> {
        // A paren group is a literal list whatever it holds — `(5)` is a
        // one-element list, so `my ($x) = (5)` binds `$x` to the `5`. One
        // that holds a single flattening value is that value: `(@_)` is
        // `@_`, whose elements its own type names.
        let elems = crate::cst::is_list_literal(node).then(|| crate::cst::list_elements(node))?;
        match elems.as_slice() {
            [one] if crate::cst::is_flattening(*one) => None,
            _ => Some(elems),
        }
    }

    pub(super) fn get_hash_var_from_element(&self, node: Node<'a>) -> Option<String> {
        // hash_element_expression: first named child is the container variable
        for i in 0..node.named_child_count() {
            if let Some(child) = node.named_child(i) {
                if matches!(child.kind_of(), Kind::ContainerVariable | Kind::KeyvalContainerVariable | Kind::Scalar | Kind::Hash) {
                    return child.utf8_text(self.source).ok().map(|s| s.to_string());
                }
            }
        }
        None
    }

    pub(super) fn extract_key_text(&self, key_node: Node<'a>) -> Option<(String, bool)> {
        match key_node.kind_of() {
            Kind::AutoquotedBareword => {
                key_node.utf8_text(self.source).ok().map(|s| (s.to_string(), false))
            }
            Kind::StringLiteral | Kind::InterpolatedStringLiteral => {
                match KnownText::quoted(key_node, self.source) {
                    Some(key) => Some((key.into(), false)),
                    None => crate::cst::string_content(key_node)?.text(self.source).map(|written| (written.to_string(), true)),
                }
            }
            _ => {
                // Dynamic key (variable, expression)
                key_node.utf8_text(self.source).ok().map(|s| (s.to_string(), true))
            }
        }
    }

    pub(super) fn detect_anon_hash_owner(&self, anon_hash: Node<'a>) -> Option<HashKeyOwner> {
        let mut ancestor = self.syntax.parent(anon_hash)?;
        for _ in 0..5 {
            // A literal held in another is that literal's level
            // (`collect_pair_keys`), never the keys of what holds the outer.
            if ancestor.is(Kind::AnonymousHashExpression) {
                return None;
            }
            // Check if this is inside a bless call
            if self.is_bless_call(ancestor) {
                let pkg = self.current_package.clone()
                    .or_else(|| self.scopes[self.current_scope().0 as usize].package.clone());
                if let Some(pkg) = pkg {
                    // Inside a sub: the keys of what the sub returns,
                    // `Sub{C, sub_name}` — never the keys its callers
                    // pass (`Input`), which a hand-written constructor
                    // reads out of its arguments. Top-level blesses
                    // (rare) keep the coarse `Class(C)` form.
                    return Some(match self.enclosing_sub_name() {
                        Some(name) => HashKeyOwner::Sub { package: Some(pkg), name },
                        None => HashKeyOwner::Class(pkg),
                    });
                }
            }
            // A hash handed to a call is the call's argument: what the sub
            // returns is the call's value, whatever sits above it.
            if matches!(
                ancestor.kind_of(),
                Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression | Kind::MethodCallExpression
            ) {
                return None;
            }
            // Check if this is inside a return expression of a sub
            if ancestor.is(Kind::ReturnExpression) && matches!(self.returns_from(ancestor), Some(ReturnsFrom::Callable(_))) {
                if let Some(name) = self.enclosing_sub_name() {
                    return Some(HashKeyOwner::Sub {
                        package: self.current_package.clone(),
                        name,
                    });
                }
            }
            // Check if this is the last expression in a sub body (implicit return)
            if ancestor.is(Kind::ExpressionStatement) {
                if self.is_last_statement_in_sub(ancestor) {
                    if let Some(name) = self.enclosing_sub_name() {
                        return Some(HashKeyOwner::Sub {
                            package: self.current_package.clone(),
                            name,
                        });
                    }
                }
            }
            ancestor = self.syntax.parent(ancestor)?;
        }
        None
    }

    /// Emit a `HashKeyAccess` ref at every odd-indexed (1st, 3rd, …)
    /// stringy arg inside a call's args node, owned by `owner`. In
    /// Perl, `foo(a => 1, "b", 2, c => 3)` is `foo("a", 1, "b", 2,
    /// "c", 3)` — `=>` is just an autoquoting comma. The keys are
    /// the even-position named args, regardless of which separator
    /// comes after them. Mirrors `collect_pair_keys` (callee
    /// side, emits HashKeyDef symbols); this is the caller side, so
    /// `ref_at` on the key token picks the narrow span over the
    /// broad MethodCall/FunctionCall ref. Without this, cursor on
    /// the key in `MooApp->new(name => 'alice')` lands on the
    /// method ref and rename clobbers the wrong token.
    ///
    /// Gated on a matching HashKeyDef already being registered for
    /// `owner`. Otherwise we'd shadow the broader MethodCall ref
    /// for cases the caller-side has no def to anchor on (`class
    /// Foo { field $x :param }` — Point->new(x => 3, …) needs the
    /// MethodCall ref's `find_param_field` fallback in
    /// `find_definition`).
    /// Emit `HashKeyAccess` refs for the keys of a `my %h = (k => …)` literal,
    /// keyed by the hash variable (`var_text = %h`, `owner: None`). The post-walk
    /// owner fixup resolves them to `Variable{%h, def_scope}` — the same owner
    /// the `$h{k}` accesses get — so they group with the accesses for rename.
    /// The key spelled at `key` is written with the value of the
    /// expression at `value` (`WitnessAttachment::KeyValue`).
    pub(super) fn note_key_value(&mut self, key: Span, value: Span) {
        use crate::model::witnesses::{Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        self.push_witness(Witness {
            attachment: WitnessAttachment::KeyValue(key),
            source: WitnessSource::Builder("key_value".into()),
            payload: WitnessPayload::Edge(WitnessAttachment::Expr(value)),
            span: key,
        });
    }

    /// A pair walk's key when a literal spells it: its text and the span a
    /// rename writes — a quoted key's content (rewriting the quotes turns
    /// `{ "name", 2 }` into a bareword, a `strict subs` error in a
    /// plain-comma list), a bareword or `qw` word itself. `None` for a
    /// dynamic key.
    pub(super) fn literal_key(&self, key: &crate::cst::Element<'a>) -> Option<(String, Span)> {
        let node = match key {
            crate::cst::Element::Word { text, span, .. } => return Some((text.to_string(), *span)),
            crate::cst::Element::Node(n) => *n,
        };
        if !matches!(
            node.kind_of(),
            Kind::Bareword | Kind::AutoquotedBareword | Kind::StringLiteral | Kind::InterpolatedStringLiteral
        ) {
            return None;
        }
        let (text, false) = self.extract_key_text(node)? else { return None };
        let span = if matches!(node.kind_of(), Kind::StringLiteral | Kind::InterpolatedStringLiteral) {
            crate::cst::string_content_span(node)
        } else {
            node_to_span(node)
        };
        Some((text, span))
    }

    /// A hash literal's key as its definition: an autoquoted bareword, a
    /// string or a `qw` word, at its whole span. `None` for any other key
    /// and for a dynamic one.
    pub(super) fn defined_key(&self, key: &crate::cst::Element<'a>) -> Option<(String, Span)> {
        let node = match key {
            crate::cst::Element::Word { text, span, .. } => return Some((text.to_string(), *span)),
            crate::cst::Element::Node(n) => *n,
        };
        if !matches!(node.kind_of(), Kind::AutoquotedBareword | Kind::StringLiteral | Kind::InterpolatedStringLiteral) {
            return None;
        }
        let (text, false) = self.extract_key_text(node)? else { return None };
        Some((text, node_to_span(node)))
    }

    pub(super) fn emit_lexical_hash_literal_keys(&mut self, hash_name: &str, rhs: Node<'a>) {
        for (key_elem, value_elem) in crate::cst::pairs(rhs, self.source) {
            let Some((key, span)) = self.literal_key(&key_elem) else { continue };
            let value = self.element_value_span(&value_elem);
            self.note_key_value(span, value);
            self.hold_literal(Some(&value_elem), super::HoldingKey::Ref(self.refs.len()));
            self.refs.push(Ref {
                kind: RefKind::HashKeyAccess { var_text: hash_name.to_string(), dies_on_undef: false, literal: true },
                span,
                scope: self.scope_of(key_elem.node()),
                target_name: key,
                access: AccessKind::Write,
                binding: None,
                folded_from: None,
                arg_count: None,
                evaluated_before: self.evaluated_before(key_elem.node()),
            });
        }
    }

    /// Note `value` as a hash literal stored under `key`, when it is one.
    pub(super) fn hold_literal(&mut self, value: Option<&crate::cst::Element<'a>>, key: super::HoldingKey) {
        let Some(node) = value.and_then(|v| v.as_node()).map(crate::cst::peel_groups) else { return };
        if node.is(Kind::AnonymousHashExpression) {
            self.held_literals.push((node, key));
        }
    }

    /// The keys of each hash literal stored as a key's value: written keys
    /// of the level under that key, bound to the key that holds them
    /// (`RefBinding::ValueKey`), so whose level it is is read at
    /// query time from the holding key's owners. A literal nested in one
    /// of them is held by its own key, and so on down.
    pub(super) fn emit_held_literal_keys(&mut self) {
        let mut pending = std::mem::take(&mut self.held_literals);
        while let Some((literal, key)) = pending.pop() {
            let holder = match key {
                super::HoldingKey::Ref(i) => i,
                super::HoldingKey::Element(id) => match self.element_key_refs.get(&id) {
                    Some(&i) => i,
                    None => continue,
                },
            };
            // The holding key is written with the literal, whichever
            // producer minted it.
            let at = self.refs[holder].span;
            if !self.bag.iter_attachment(&crate::model::witnesses::WitnessAttachment::KeyValue(at)).any(|_| true) {
                self.note_key_value(at, node_to_span(literal));
            }
            for (key_elem, value_elem) in crate::cst::pairs(literal, self.source) {
                let Some((name, span)) = self.literal_key(&key_elem) else { continue };
                let value = self.element_value_span(&value_elem);
                self.note_key_value(span, value);
                if let Some(node) = value_elem.as_node().map(crate::cst::peel_groups).filter(|n| n.is(Kind::AnonymousHashExpression)) {
                    pending.push((node, super::HoldingKey::Ref(self.refs.len())));
                }
                let node = key_elem.node();
                self.refs.push(Ref {
                    kind: RefKind::HashKeyAccess { var_text: String::new(), dies_on_undef: false, literal: true },
                    span,
                    scope: self.scope_of(node),
                    target_name: name,
                    access: AccessKind::Write,
                    binding: Some(crate::model::file_analysis::RefBinding::ValueKey {
                        of: node_to_span(literal),
                        held_by: Some(crate::model::witnesses::RefIdx(holder as u32)),
                    }),
                    folded_from: None,
                    arg_count: None,
                    evaluated_before: self.evaluated_before(node),
                });
            }
        }
    }

    pub(super) fn emit_call_arg_key_accesses(
        &mut self,
        args_node: Node<'a>,
        gate: Gate,
        receiver: Option<crate::model::file_analysis::ReceiverParam>,
        names_at: Option<u32>,
    ) {
        let elements = if crate::cst::is_list_literal(args_node) {
            crate::cst::list_elements(args_node)
        } else {
            vec![args_node]
        };
        self.emit_arg_elements(&elements, &gate, receiver, names_at);
    }

    /// The keys a call's written arguments pass: each hash literal's,
    /// at its place, and the names its flat pairs pass, from where the
    /// callee's named arguments begin — its parameters say, or `stated`
    /// for a callee no source declares (a plugin places `has`'s names).
    pub(super) fn emit_arg_elements(
        &mut self,
        elements: &[Node<'a>],
        gate: &Gate,
        receiver: Option<crate::model::file_analysis::ReceiverParam>,
        stated: Option<u32>,
    ) {
        use crate::model::file_analysis::slot_at_place;
        let owner = match gate {
            Gate::Strict(o) | Gate::StrictOrDefer(o, _) => Some(o),
            Gate::Deferred(_) | Gate::Region(_) => None,
        };
        let params = owner.and_then(|o| self.local_params_of(o));
        for (i, el) in elements.iter().enumerate() {
            if el.is(Kind::AnonymousHashExpression) && !self.framework_read.contains(&el.id()) {
                let place = i as u32;
                let gate = match (gate, &params) {
                    (Gate::Strict(o), Some(ps)) => Gate::Strict(o.clone().with_slot(slot_at_place(ps, receiver, place))),
                    (Gate::StrictOrDefer(o, c), Some(ps)) => Gate::StrictOrDefer(o.clone().with_slot(slot_at_place(ps, receiver, place)), *c),
                    _ => gate.clone(),
                };
                let pairs = crate::cst::pairs(*el, self.source).into_iter().map(|(k, v)| (k, Some(v))).collect();
                self.emit_arg_keys(pairs, &gate, Some(place));
            }
        }
        // A callee that takes places before its names (`my ($x, %o) = @_`)
        // reads its pairs after them, counted by what each argument adds
        // to the list (`ArgPlace`). Where the build cannot name the
        // callee's parameters and the call decides its keys, every
        // key-shaped argument with a value after it is a candidate, and
        // the callee says at query time which are keys (`passed_key_call`).
        let places = arg_places(self.syntax, elements);
        let deferred_call = match gate {
            Gate::Deferred(call) => Some(*call),
            Gate::StrictOrDefer(_, call) if params.is_none() && stated.is_none() => Some(*call),
            _ => None,
        };
        if let Some(call) = deferred_call {
            for (i, (el, place)) in elements.iter().zip(places).enumerate() {
                // A key has a value after it, and is no argument a framework reads.
                if place.from_end == Some(0)
                    || (place.from_start.is_none() && place.from_end.is_none())
                    || self.framework_read.contains(&el.id())
                {
                    continue;
                }
                let binding = crate::model::file_analysis::RefBinding::CallArgKey { call, place: None, arg: Some(place) };
                if let Some(minted) = self.emit_arg_key(&crate::cst::Element::Node(*el), binding) {
                    let value = elements.get(i + 1).map(|v| crate::cst::Element::Node(*v));
                    self.hold_literal(value.as_ref(), super::HoldingKey::Ref(minted));
                }
            }
            return;
        }
        let names_at = match params.as_deref().map(|ps| crate::model::file_analysis::names_start(ps, receiver)) {
            Some(Some(None)) => return,
            Some(Some(Some(k))) => k as u32,
            _ => stated.unwrap_or(0),
        };
        for (i, (el, place)) in elements.iter().zip(places).enumerate() {
            if place.from_end != Some(0) && place.is_key(names_at) && !self.framework_read.contains(&el.id()) {
                let value = elements.get(i + 1).map(|v| crate::cst::Element::Node(*v));
                self.emit_arg_keys(vec![(crate::cst::Element::Node(*el), value)], gate, None);
            }
        }
    }

    /// The parameters of the callable `owner` is the input of, where this
    /// file declares it and names them all (no guessed head).
    pub(super) fn local_params_of(&self, owner: &HashKeyOwner) -> Option<Vec<crate::model::file_analysis::ParamInfo>> {
        // A guessed head leaves the parameters unnamed here: whether a
        // call's first argument fills it is the read's to say.
        let params = |s: &Symbol| match &s.detail {
            SymbolDetail::Sub { params, .. } | SymbolDetail::Handler { params, .. } => {
                (!params.iter().any(|p| matches!(p.invocant, crate::model::file_analysis::Invocant::Guessed))).then(|| params.clone())
            }
            _ => None,
        };
        match owner {
            HashKeyOwner::AnonInput { callable, .. } => self.symbols.get(callable.0 as usize).and_then(params),
            HashKeyOwner::Input { package, name, .. } => self
                .callables_declared(package.as_deref(), name)
                .into_iter()
                .find_map(|id| params(&self.symbols[id.0 as usize])),
            HashKeyOwner::Handler { owner: o, name, .. } => self
                .symbols
                .named(name)
                .filter(|s| matches!(&s.detail, SymbolDetail::Handler { owner: h, .. } if *h == **o))
                .find_map(params),
            _ => None,
        }
    }

    /// The keys of a pair walk, each bound as `gate` says; `place` is the
    /// written argument whose hash literal they sit in.
    pub(super) fn emit_arg_keys(
        &mut self,
        pairs: Vec<(crate::cst::Element<'a>, Option<crate::cst::Element<'a>>)>,
        gate: &Gate,
        place: Option<u32>,
    ) {
        use crate::model::file_analysis::RefBinding;
        for (child, value) in &pairs {
            // Gate decides whether to emit + what owner to record.
            // Strict checks the local symbol table for a matching
            // HashKeyDef (prevents `Foo::bar(name=>1)` from latching
            // onto unrelated `Sub{Foo,new}` keys). A key whose owner needs
            // other files binds to its call instead (`RefBinding::CallArgKey`).
            let minted = self.emit_arg_key_with(child, |b, key| {
                let owned = |owner: &HashKeyOwner| RefBinding::HashKey { owner: owner.clone(), sym: None };
                match gate {
                    Gate::Strict(owner) => b.has_hash_key_def(key, owner).then(|| owned(owner)),
                    Gate::StrictOrDefer(owner, call) => Some(if b.has_hash_key_def(key, owner) {
                        owned(owner)
                    } else {
                        RefBinding::CallArgKey { call: *call, place, arg: None }
                    }),
                    Gate::Deferred(call) | Gate::Region(call) => Some(RefBinding::CallArgKey { call: *call, place, arg: None }),
                }
            });
            if let Some(minted) = minted {
                self.hold_literal(value.as_ref(), super::HoldingKey::Ref(minted));
            }
        }
    }

    /// A key-shaped argument's ref, bound as given; the ref's index.
    fn emit_arg_key(&mut self, child: &crate::cst::Element<'a>, binding: crate::model::file_analysis::RefBinding) -> Option<usize> {
        self.emit_arg_key_with(child, |_, _| Some(binding))
    }

    /// A key-shaped argument's ref, bound as `bind` says for its key text,
    /// and its index; `None` emits nothing.
    fn emit_arg_key_with(
        &mut self,
        child: &crate::cst::Element<'a>,
        bind: impl FnOnce(&Self, &str) -> Option<crate::model::file_analysis::RefBinding>,
    ) -> Option<usize> {
        let (key, span) = self.literal_key(child)?;
        let binding = bind(self, &key)?;
        // A `qw` word is read where its list is.
        let node = child.node();
        let access = self.determine_access(node);
        // `scope_at_point` instead of `current_scope` so this
        // works both inside the walk (function-call args path)
        // and post-walk (method-call args path; scope_stack is
        // empty by then). Equivalent at walk-time because a
        // node's innermost containing scope IS what
        // current_scope would return.
        self.refs.push(Ref {
            kind: RefKind::HashKeyAccess {
                var_text: String::new(),
                dies_on_undef: false,
                literal: false,
            },
            span,
            scope: self.scope_of(node),
            target_name: key,
            access,
            binding: Some(binding),
            folded_from: None,
            arg_count: None,
            evaluated_before: self.evaluated_before(node),
        });
        Some(self.refs.len() - 1)
    }

    /// The keys a dispatch call passes its handler, from the region the
    /// plugin named by one of the match's captures, each bound to the
    /// dispatch ref at `call` (its owner is the handler's input,
    /// `callee_of`).
    pub(super) fn emit_handler_arg_keys(
        &mut self,
        region: &crate::build::plugin::HandlerArgs,
        caps: &[(u32, Node<'a>)],
        call: usize,
    ) {
        use crate::build::plugin::HandlerArgs;
        let at = |span: &Span| caps.iter().map(|(_, n)| *n).find(|n| node_to_span(*n) == *span);
        let mut elements = Vec::new();
        match region {
            HandlerArgs::Elements(span) => {
                let Some(array) = at(span).filter(|n| n.is(Kind::AnonymousArrayExpression)) else { return };
                // One element is the literal's own child; several sit in a list.
                match crate::cst::literal_body(array) {
                    body if body.id() == array.id() => elements.extend(array.named().filter(|n| !n.is_extra())),
                    body => elements = crate::cst::list_elements(body),
                }
            }
            HandlerArgs::After(span) => {
                let Some(first) = at(span) else { return };
                let Some(list) = self.syntax.parent(first) else { return };
                let all = crate::cst::list_elements(list);
                let Some(i) = all.iter().position(|n| n.id() == first.id()) else { return };
                elements.extend_from_slice(&all[i + 1..]);
            }
        }
        self.emit_arg_elements(&elements, &Gate::Region(crate::model::witnesses::RefIdx(call as u32)), None, None);
    }

    /// Strict (no `found_by` broadening) check: is a HashKeyDef
    /// registered with this exact `owner` and `name`? Used by
    /// `emit_call_arg_key_accesses` to gate emission — broadening
    /// would let `Foo::bar(name => 1)` latch onto `name` keys
    /// registered to `Sub{Foo, new}`, which they don't logically
    /// belong to.
    pub(super) fn has_hash_key_def(&self, name: &str, owner: &HashKeyOwner) -> bool {
        self.input_keys().declares_key(owner, name)
    }

    /// Emit a `HashKeyDef` symbol for every key in a hash literal owned by
    /// `owner` (e.g. a blessed `{ ... }`). Keys are the even-position elements
    /// of the flat pair sequence — `{ a => 1, 'b', 2 }` is `{ 'a', 1, 'b', 2 }`,
    /// so the separator (`,` vs `=>`) is irrelevant; we pair positionally via
    /// the shared walk and take each key, a `qw` word included.
    /// A literal stored as a key's value declares the keys of the level
    /// under that key (`HashKeyOwner::Held`), and so on down.
    pub(super) fn collect_pair_keys(&mut self, node: Node<'a>, owner: &HashKeyOwner) -> Vec<String> {
        let mut defs: Vec<(String, Span)> = Vec::new();
        for (key, val) in crate::cst::pairs(node, self.source) {
            let Some((key, span)) = self.defined_key(&key) else { continue };
            let value = self.element_value_span(&val);
            self.note_key_value(span, value);
            if let Some(held) = val.as_node().map(crate::cst::peel_groups).filter(|n| n.is(Kind::AnonymousHashExpression)) {
                self.collect_pair_keys(held, &owner.held(&key));
            }
            defs.push((key, span));
        }
        let keys: Vec<String> = defs.iter().map(|(k, _)| k.clone()).collect();
        for (key, span) in defs {
            self.add_symbol(
                key,
                SymKind::HashKeyDef,
                span,
                span,
                SymbolDetail::HashKeyDef { owner: owner.clone(), is_dynamic: false },
            );
        }
        keys
    }

    /// Find the nearest enclosing Sub or Method scope from the current scope stack.
    pub(super) fn enclosing_sub_scope(&self) -> Option<ScopeId> {
        for &scope_id in self.scope_stack.iter().rev() {
            match &self.scopes[scope_id.0 as usize].kind {
                ScopeKind::Sub { .. } | ScopeKind::Method { .. } => return Some(scope_id),
                _ => {}
            }
        }
        None
    }

    /// Get the name of the enclosing sub/method, if any.
    pub(super) fn enclosing_sub_name(&self) -> Option<String> {
        let scope_id = self.enclosing_sub_scope()?;
        match &self.scopes[scope_id.0 as usize].kind {
            ScopeKind::Sub { ref name } | ScopeKind::Method { ref name } => Some(name.clone()),
            _ => None,
        }
    }

    /// Check if a node is the last statement in a sub/method body block.
    pub(super) fn is_last_statement_in_sub(&self, node: Node<'a>) -> bool {
        let parent = match self.syntax.parent(node) {
            Some(p) => p,
            None => return false,
        };
        // The parent should be a block that is a sub/method body
        if !parent.is(Kind::Block) {
            return false;
        }
        if let Some(grandparent) = self.syntax.parent(parent) {
            if !matches!(grandparent.kind_of(),
                Kind::SubroutineDeclarationStatement | Kind::MethodDeclarationStatement
                | Kind::AnonymousSubroutineExpression
            ) {
                return false;
            }
        } else {
            return false;
        }
        // Check this is the block's last statement
        self.syntax.is_last_element(parent, node)
    }
}

/// How a write targets an element.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ElementWrite {
    /// `$h{k} = …`.
    Plain,
    /// `$h{k} ||= …`, `$h{k} .= …`: the op reads the element before it
    /// writes it.
    Compound,
    /// `$h{k}++`, a list-assignment target, an autovivified container
    /// (`element_written_in_place`).
    InPlace,
    /// `\$h{k}`: the element's place escapes (`element_escaped`), so its
    /// value may be written by whoever holds the reference.
    Escaped,
    /// `delete $h{k}`, `undef $h{k}`, `local $h{k}`: the element is left
    /// without a value, the write `$h{k} = undef` makes.
    Reset,
}

impl ElementWrite {
    /// Whether the write reads the element's current value, so the element
    /// is a drill into the shape as well as a write extending it.
    pub(super) fn reads_element(self) -> bool {
        matches!(self, ElementWrite::Compound)
    }
}

/// Where each of a call's arguments sits among the values it passes.
pub(super) fn arg_places<'t>(syntax: &crate::cst::SyntaxForest<'t>, elements: &[Node<'t>]) -> Vec<crate::model::file_analysis::ArgPlace> {
    places_among(elements, |call| crate::cst::follows_arrow(syntax, call))
}

fn places_among<'t>(elements: &[Node<'t>], after_arrow: impl Fn(Node<'t>) -> bool) -> Vec<crate::model::file_analysis::ArgPlace> {
    use crate::cst::ListCount;
    use crate::model::file_analysis::{ArgPlace, CountedCall};
    let counts: Vec<ListCount> = elements.iter().map(|el| crate::cst::list_count(*el)).collect();
    // Asked once a call, not once an argument.
    let calls: Vec<(usize, bool)> = (0..elements.len())
        .filter(|&i| counts[i] == ListCount::Call)
        .map(|i| (i, after_arrow(elements[i])))
        .collect();
    let values = |cs: &[ListCount]| {
        cs.iter().try_fold(0u32, |n, c| match c {
            ListCount::Exactly(k) => Some(n + k),
            ListCount::Call => Some(n + 1),
            ListCount::Even => Some(n + 2),
            ListCount::Unknown => None,
        })
    };
    (0..elements.len())
        .map(|i| {
            let from_start = values(&counts[..i]);
            let from_end = values(&counts[i + 1..]);
            let counted = |before: bool| {
                let on_side = move |&&(j, _): &&(usize, bool)| if before { j < i } else { j > i };
                calls.iter().filter(on_side).map(move |&(j, after_arrow)| CountedCall { span: node_to_span(elements[j]), before, after_arrow })
            };
            let mut as_one: Vec<CountedCall> = Vec::new();
            if from_start.is_some() {
                as_one.extend(counted(true));
            }
            if from_end.is_some() {
                as_one.extend(counted(false));
            }
            let as_one = as_one.into_boxed_slice();
            ArgPlace { from_start, from_end, as_one }
        })
        .collect()
}

impl<'a> Builder<'a> {
    /// Read a string-ish arg node's literal value (string content or
    /// bareword/autoquoted key text). `None` for non-literal args.
    pub(super) fn literal_arg_string(&self, arg: Node<'a>) -> Option<String> {
        match arg.kind_of() {
            Kind::StringLiteral | Kind::InterpolatedStringLiteral => {
                crate::cst::string_content_text(arg, self.source).map(String::from)
            }
            Kind::AutoquotedBareword | Kind::Bareword => {
                arg.utf8_text(self.source).ok().map(|s| s.to_string())
            }
            _ => None,
        }
    }

    /// The called function's name when `inv` is a call — the generic
    /// syntax fact the `call_name` projection carries to plugins.
    pub(super) fn invocant_call_name(&self, inv: Node<'a>) -> Option<String> {
        if !matches!(
            inv.kind_of(),
            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression
        ) {
            return None;
        }
        inv.field(Field::Function)?
            .utf8_text(self.source)
            .ok()
            .map(str::to_string)
    }
}

/// One edit of an element's value: what it does below the element (`None`:
/// it gives the element itself a value) and the expression that makes it.
pub(super) struct ContainerEdit<'a> {
    pub(super) key: Option<crate::model::file_analysis::WriteKey>,
    pub(super) write: Node<'a>,
}

/// What an element expression names (`Builder::element_place`).
/// Where a vivify of a place was laid (`Builder::lay_vivify`): the writes
/// recorded by then, the arm that holds it (`None`: its whole sub) and its
/// sub. A vivify of the same place inside that arm and sub, with no write
/// to the variable since, is the same write again.
pub(super) struct VivifyMark {
    pub(super) writes_at: usize,
    pub(super) arm: Option<Span>,
    pub(super) sub: Option<ScopeId>,
}

pub(super) enum ElementPlace {
    /// A place under a variable.
    Variable { var_text: String, key: crate::model::file_analysis::WriteKey, path: Vec<crate::model::file_analysis::WriteKey>, typed: bool },
    /// Under a value read out of storage with no variable between.
    Store,
    /// Nothing the write path can name.
    Unknown,
}
