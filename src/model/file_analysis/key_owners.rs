//! Whose keys a hash value carries (`docs/adr/structural-shapes.md`,
//! §Whose keys a held value carries).
//!
//! A key's identity is `(owner, name)`, and a value that passes through a
//! second holder has two owners: the one it was written under and the
//! lexical or sub now holding it. The query answers the set, held first and
//! holder last, and every reader states which reading it wants.

use super::*;

mod solve;

pub(crate) use solve::{KeyOwnersEntry, KeyOwnersQuestion};
use solve::{Ask, Asking, Equation, Term, WrittenAt};

/// What an owner is to the value: where its keys came into being, or a
/// holder of a value made elsewhere. A rename reaches every holder of the
/// sources it renames; a second source is a hash it does not reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerRole {
    Source,
    Holder,
}

/// The owners of the keys of one hash value, ordered and deduplicated:
/// the answer of the key-owner query and nothing else, never stored. There
/// is no conversion to a lone owner; a reader says which reading it wants.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct KeyOwners {
    owners: Vec<Held>,
}

/// One owner of a value's keys. `home` is the file a lexical's group or an
/// anonymous sub's input was minted in when that is not the asking file:
/// such an owner names a scope or symbol only its own file can read.
#[derive(Debug, Clone, PartialEq)]
struct Held {
    owner: HashKeyOwner,
    role: OwnerRole,
    home: Option<CanonicalPath>,
}

use crate::util::canonical_path::CanonicalPath;

/// Whether `owner` names something only the file that minted it can read:
/// a level held under a key is as local as the owner it hangs from.
fn file_local(owner: &HashKeyOwner) -> bool {
    matches!(owner.root(), HashKeyOwner::Variable { .. } | HashKeyOwner::AnonInput { .. })
}

impl KeyOwners {
    /// No owner.
    pub fn none() -> Self {
        KeyOwners::default()
    }

    /// One owner, the source of the value's keys.
    pub fn of(owner: HashKeyOwner) -> Self {
        KeyOwners { owners: vec![Held { owner, role: OwnerRole::Source, home: None }] }
    }

    /// Several, each a source of the value's keys.
    pub fn each(owners: impl IntoIterator<Item = HashKeyOwner>) -> Self {
        let mut owners: Vec<Held> = owners.into_iter().map(|owner| Held { owner, role: OwnerRole::Source, home: None }).collect();
        owners.dedup();
        KeyOwners { owners }
    }

    /// The owner, when there is exactly one.
    pub fn single(&self) -> Option<&HashKeyOwner> {
        match self.owners.as_slice() {
            [h] => Some(&h.owner),
            _ => None,
        }
    }

    /// Every owner, held first, holder last.
    pub fn iter(&self) -> impl Iterator<Item = &HashKeyOwner> {
        self.owners.iter().map(|h| &h.owner)
    }

    pub fn any(&self, f: impl FnMut(&HashKeyOwner) -> bool) -> bool {
        self.iter().any(f)
    }

    pub fn contains(&self, owner: &HashKeyOwner) -> bool {
        self.any(|o| o == owner)
    }

    pub fn is_empty(&self) -> bool {
        self.owners.is_empty()
    }

    pub fn len(&self) -> usize {
        self.owners.len()
    }

    /// The owners the value's keys came into being under: a literal's
    /// holder, a class, a stamped owner, a holder nothing reaches.
    pub fn sources(&self) -> impl Iterator<Item = &HashKeyOwner> {
        self.owners.iter().filter(|h| h.role == OwnerRole::Source).map(|h| &h.owner)
    }

    /// The sources, each with the file it was minted in when that is not
    /// the asking file (`None`: the asker's own, or an owner every file
    /// names alike).
    pub fn sources_homed(&self) -> impl Iterator<Item = (&HashKeyOwner, Option<&CanonicalPath>)> {
        self.owners.iter().filter(|h| h.role == OwnerRole::Source).map(|h| (&h.owner, h.home.as_ref()))
    }

    /// The owners, in order, that `declares` says declare the key.
    pub fn declaring<'s>(&'s self, mut declares: impl FnMut(&HashKeyOwner) -> bool + 's) -> impl Iterator<Item = &'s HashKeyOwner> + 's {
        self.iter().filter(move |o| declares(o))
    }
}

impl FileAnalysis {
    /// A key ref's owners: the one the walk stamped (a plugin's, a pack's),
    /// else the ones read with the index (a call's key, the class a
    /// variable's value is an instance of, the owners of the values that
    /// reach the variable, then its group).
    pub fn key_owner(&self, r: &Ref, module_index: Option<&dyn CrossFileLookup>) -> KeyOwners {
        match (r.hash_key_owner(), self.refs.index_of(r)) {
            (Some(o), _) if !matches!(o, HashKeyOwner::Variable { .. }) => KeyOwners::of(o.clone()),
            (_, Some(i)) => solve::ask(self, module_index, Ask::Key(crate::model::witnesses::RefIdx(i as u32))),
            (_, None) => solve::read(self, module_index, |asking| self.key_equation(r, asking)),
        }
    }

    /// The owners of the keys of what the sub `sid` returns.
    pub fn sub_returned_keys_owner(&self, sid: SymbolId, module_index: Option<&dyn CrossFileLookup>) -> KeyOwners {
        solve::ask(self, module_index, Ask::Returned(sid))
    }

    /// The owners of the keys of the hash the expression at `span` yields,
    /// whose last subscript's key, where it is an element, is spelled at
    /// `key`: the completion asker's reading of a hash with no key ref yet.
    pub fn value_keys_owner_at(&self, span: Span, key: Option<Point>, module_index: Option<&dyn CrossFileLookup>) -> KeyOwners {
        let held_by = key
            .and_then(|at| self.ref_at(at))
            .filter(|r| matches!(r.kind, RefKind::HashKeyAccess { .. }))
            .and_then(|r| self.refs.index_of(r))
            .map(|i| crate::model::witnesses::RefIdx(i as u32));
        solve::read(self, module_index, |asking| self.element_equation(span, held_by, asking))
    }

    /// The owners of the keys the variable `var_text` holds at `point`: the
    /// completion asker's reading of a variable with no key ref yet.
    pub fn variable_keys_owner_at(&self, var_text: &str, point: Point, module_index: Option<&dyn CrossFileLookup>) -> KeyOwners {
        let Some(scope) = self.scope_at(point) else { return KeyOwners::none() };
        // `$h{` reads `%h`.
        let names = self.names();
        let hash = format!("%{}", names.strip_sigils(var_text));
        let group = [hash.as_str(), var_text]
            .into_iter()
            .find_map(|n| self.resolve_variable(n, point).map(|s| HashKeyOwner::Variable { name: n.to_string(), def_scope: s.scope }));
        let place = (!var_text.is_empty()).then(|| Place::variable(self.variable_binding_of(var_text, point, scope).0));
        let read = crate::model::witnesses::ReadPoint::position(point);
        solve::read(self, module_index, |asking| self.variable_equation(place, read, group.as_ref(), asking))
    }

    /// Query-time owners for a hash-key access the build couldn't own: a key
    /// bound to its call (`RefBinding::CallArgKey`) takes the callee's input
    /// (or the column owner) read with the index in hand; a key read off
    /// an expression (`RefBinding::ValueKey`) the owners of that
    /// expression's value; a variable's key the owners of the values reaching the variable, then
    /// its group.
    pub fn deferred_hash_key_owner(&self, key_ref: &Ref, module_index: Option<&dyn CrossFileLookup>) -> KeyOwners {
        solve::read(self, module_index, |asking| self.deferred_equation(key_ref, asking))
    }

    /// What `question` rests on in this file: the owners its syntax and
    /// types state, and the questions whose owners it takes. Everything read
    /// from types, flow and the index is read here, once per question; the
    /// solver only moves owners between answers.
    fn key_owner_equation(&self, question: &Ask, asking: &mut Asking) -> Equation {
        match question {
            Ask::Key(key) => match self.refs.get(key.0 as usize) {
                Some(r) => self.key_equation(r, asking),
                None => Equation::default(),
            },
            Ask::Value { value, holder } => self.value_equation(*value, holder, asking),
            Ask::Variable { place, read } => {
                let group = self.lexical_group(place);
                self.variable_equation(Some((**place).clone()), *read, group.as_ref(), asking)
            }
            Ask::Returned(sid) => self.returned_equation(*sid, asking),
            Ask::Held { owner, key } => self.held_equation(owner, key, asking),
            Ask::Written { owner, key } => Equation::terms(vec![Term::Stored { owner: owner.clone(), key: key.clone() }]),
        }
    }

    fn key_equation(&self, r: &Ref, asking: &mut Asking) -> Equation {
        match r.hash_key_owner() {
            Some(o) if !matches!(o, HashKeyOwner::Variable { .. }) => Equation::stated(o.clone()),
            _ => self.deferred_equation(r, asking),
        }
    }

    /// Whose keys an instance carries: its class's alone, or every class's of
    /// one that is several at once. `None` for a value that is no instance.
    fn instance_keys(&self, t: &super::Top, asking: &Asking) -> Option<Equation> {
        let classes = t.dispatch_classes(&self.classes_in_reach(asking.index))?;
        Some(Equation { terms: Vec::new(), group: classes.into_iter().map(HashKeyOwner::Class).collect() })
    }

    /// Whose keys the value of the expression at `of` carries: its class's
    /// alone when it is an instance; else, for a value a key holds, what is
    /// stored under that key, under each owner the key has; else what the
    /// expression yields.
    fn element_equation(&self, of: Span, held_by: Option<crate::model::witnesses::RefIdx>, asking: &mut Asking) -> Equation {
        let Some(holder) = held_by else { return Equation::terms(vec![asking.here(Ask::Value { value: of, holder: Vec::new() })]) };
        if let Some(keys) = self.expr_top(of, asking.index).and_then(|t| self.instance_keys(&t, asking)) {
            return keys;
        }
        let Some(key) = self.refs.get(holder.0 as usize) else { return Equation::default() };
        Equation::terms(vec![Term::Under { of: Ask::Key(holder), key: key.target_name.clone() }])
    }

    fn deferred_equation(&self, key_ref: &Ref, asking: &mut Asking) -> Equation {
        let module_index = asking.index;
        let enclosing_call = match key_ref.arg_key_call() {
            Some(_) => match self.passed_key_call(key_ref, module_index) {
                Some(c) => Some(c),
                None => return Equation::default(),
            },
            None => None,
        };

        // A container's verbs key their arguments by the columns of what is
        // in it (`$artists->search({ name => … })`). This and the next read
        // only the argument the plugin names (`search(\%cond, \%attrs)`):
        // the trailing `\%attrs` keys (`order_by`, `rows`) are the verb's own.
        let column_call = enclosing_call.and_then(|c| {
            let on: Vec<&str> = self.column_keyed_on(c.unqualified_target_name(self.names()), key_ref.arg_key_place()).collect();
            (!on.is_empty()).then_some((c, on))
        });
        if let Some((enclosing, on)) = column_call.as_ref().filter(|(c, _)| matches!(c.kind, RefKind::MethodCall { .. })) {
            let classes = self.contained_column_classes(enclosing, on, module_index);
            if !classes.is_empty() {
                return Equation::terms(classes.into_iter().map(|class| Term::Owner(HashKeyOwner::Bridged { class })).collect());
            }
        }

        // Column-keyed call arg (`$rs->search({ name => … })`, columns
        // cross-file): the key is a COLUMN of the invocant class, not a key of
        // the call's return — mint the column owner so it joins the column group.
        // Checked before the return-deref case below, which would otherwise
        // claim the same span as `Sub{class, verb}`. Gated on the key actually
        // being a column of the class (so `order_by` etc. fall through).
        if let Some((enclosing, on)) = &column_call {
            let verb = enclosing.unqualified_target_name(self.names());
            for class in self.receiver_classes(enclosing, module_index, ReceiverPolicy::Edge).anywhere() {
                // The class's files as a SET, this one first: a shadow in
                // ANY overrides DBIC's verb; the column may be minted by any.
                let mut files: Vec<std::sync::Arc<FileAnalysis>> = Vec::new();
                if let Some(idx) = module_index {
                    files.extend(idx.visible_def_candidates(class, Acquire::Land).iter().map(|c| idx.whole_present(c)));
                }
                let here = std::iter::once(self).chain(files.iter().map(|f| &**f));
                let shadows = here.clone().any(|fa| {
                    fa.symbols.callables_in(verb, Some(class)).next().is_some()
                });
                let is_column = !shadows
                    && here.clone().any(|fa| {
                        fa.field_projections_named(&key_ref.target_name, class)
                            // ONLY a real `Class`-owned column (DBIC /
                            // Class::Accessor). A Moo/Corinna attr is also a
                            // field projection but its ctor key is
                            // `Sub{class,new}`-owned — leave it to the
                            // return-deref case below, which mints that.
                            .is_some_and(|p| p.has_class_key)
                    });
                if is_column && on.iter().any(|c| self.class_isa(class, c, module_index)) {
                    return Equation::stated(HashKeyOwner::Bridged { class: class.to_string() });
                }
            }
        }

        // A key of the call's arguments: the callee's named input.
        if let Some(enclosing) = enclosing_call {
            return match self.callee_of(enclosing, module_index) {
                Some(c) => Equation::stated(c.input_at(self, module_index, key_ref.arg_key_place())),
                None => Equation::default(),
            };
        }
        if let Some((of, held_by)) = key_ref.value_key_of() {
            return self.element_equation(of, held_by, asking);
        }
        let RefKind::HashKeyAccess { var_text, .. } = &key_ref.kind else { return Equation::default() };
        let place = (!var_text.is_empty())
            .then(|| Place::variable(self.variable_binding_of(var_text, key_ref.span.start, key_ref.scope).0));
        self.variable_equation(place, key_ref.read_point(), key_ref.hash_key_owner(), asking)
    }

    /// The owners the syntax names for the key group `group`: a lexical's
    /// roles (input, returned), else the group itself.
    fn group_owners(&self, group: &HashKeyOwner) -> Vec<HashKeyOwner> {
        if let HashKeyOwner::Variable { name, def_scope } = group {
            let roles = self.symbols.keyed_in(name, *def_scope).find_map(|s| match &s.detail {
                SymbolDetail::Variable { keys_of: Some(k), .. } => Some(k),
                _ => None,
            });
            if let Some(roles) = roles {
                let owners: Vec<HashKeyOwner> = roles.owners().cloned().collect();
                if !owners.is_empty() {
                    return owners;
                }
            }
        }
        vec![group.clone()]
    }

    /// The key group of the lexical at `place`.
    fn lexical_group(&self, place: &Place) -> Option<HashKeyOwner> {
        let Binding::Lexical(sid) = place.root else { return None };
        let var = self.symbol(sid);
        Some(HashKeyOwner::Variable { name: var.name.clone(), def_scope: var.scope })
    }

    /// Whose keys the variable at `place` holds at `read`: its value's class
    /// alone when its type names one (a row's are its result class's);
    /// otherwise the owners of each value written there that reaches the
    /// read, then the group's.
    fn variable_equation(
        &self,
        place: Option<Place>,
        read: crate::model::witnesses::ReadPoint,
        group: Option<&HashKeyOwner>,
        asking: &mut Asking,
    ) -> Equation {
        if let Some(place) = &place {
            if let Some(keys) = self.place_top(place, read, asking.index).and_then(|t| self.instance_keys(&t, asking)) {
                return keys;
            }
        }
        let group = group.map(|g| self.group_owners(g)).unwrap_or_default();
        let writes = match place {
            Some(place) => self.witnesses.reaching_writes(&crate::model::witnesses::WitnessAttachment::Place(Box::new(place)), read),
            None => Vec::new(),
        };
        let terms = writes.into_iter().map(|value| asking.here(Ask::Value { value, holder: group.clone() })).collect();
        Equation { terms, group }
    }

    /// The owners of the keys of the hash the expression at `value` yields,
    /// held by `holder`: a literal's keys are the holder's own, an
    /// instance's its class's alone, a call's what the callee returns, a
    /// variable's what reaches it, an element's what its key holds, a
    /// ternary's the union of its arms'.
    fn value_equation(&self, value: Span, holder: &[HashKeyOwner], asking: &mut Asking) -> Equation {
        use crate::model::witnesses::{Callee, Composite, ProjectionStep, ScalarReads, WitnessAttachment, WitnessPayload};
        let stated: Vec<&WitnessPayload> =
            self.witnesses.iter_attachment(&WitnessAttachment::Expr(value)).map(|w| &w.payload).collect();
        if stated.iter().any(|p| matches!(p, WitnessPayload::Composite(c) if matches!(**c, Composite::Hash { .. }))) {
            return Equation { terms: Vec::new(), group: holder.to_vec() };
        }
        if let Some(keys) = self.expr_top(value, asking.index).and_then(|t| self.instance_keys(&t, asking)) {
            return keys;
        }
        let read = || self.read_at(value).unwrap_or(crate::model::witnesses::ReadPoint::position(value.start));
        let held = |inner: Span| Ask::Value { value: inner, holder: holder.to_vec() };
        let variable = |place: &Place| {
            matches!(place.root, Binding::Lexical(_)).then(|| Ask::Variable { place: Box::new(place.clone()), read: read() })
        };
        let mut terms = Vec::new();
        for payload in stated {
            match payload {
                WitnessPayload::Edge(WitnessAttachment::Expr(inner)) | WitnessPayload::ScalarOf { reads: ScalarReads::Of(inner), .. } => {
                    terms.push(asking.here(held(*inner)));
                }
                WitnessPayload::Edge(arms @ WitnessAttachment::BranchArm(_)) => {
                    terms.extend(self.witnesses.iter_attachment(arms).filter_map(|w| match w.payload.written() {
                        WitnessPayload::Edge(WitnessAttachment::Expr(arm)) | WitnessPayload::ScalarOf { reads: ScalarReads::Of(arm), .. } => {
                            Some(asking.here(held(*arm)))
                        }
                        _ => None,
                    }));
                }
                WitnessPayload::Edge(WitnessAttachment::Expression(call)) => {
                    terms.extend(self.refs.get(call.0 as usize).and_then(|c| self.returned_term(c, asking)));
                }
                WitnessPayload::Invoke { callee: callee @ (Callee::Function { name, .. } | Callee::Bare { name, .. } | Callee::Package { name, .. }), .. } => {
                    // The call's ref spans its name's tail, inside the
                    // expression and ahead of its arguments.
                    let package = match callee {
                        Callee::Package { package, .. } => Some(package.as_str()),
                        _ => None,
                    };
                    let key = crate::model::conventions::name_match_key(name, self.names());
                    let call = self.refs.by_key(&key).iter().map(|&i| &self.refs[i]).find(|r| {
                        self.is_function_call(r, asking.index)
                            && value.contains(&r.span)
                            && match package {
                                Some(p) => r.unqualified_target_name(self.names()) == name && self.call_package(r, asking.index).as_deref() == Some(p),
                                None => r.target_name == *name,
                            }
                    });
                    terms.extend(call.and_then(|c| self.returned_term(c, asking)));
                }
                // `$obj->$m`: a ref over the call for each name `$m` is
                // known to hold.
                WitnessPayload::Invoke { callee: Callee::Held { .. }, .. } => {
                    for call in self.refs.starting_at(value.start).filter(|r| r.span == value && matches!(r.kind, RefKind::MethodCall { .. })) {
                        terms.extend(self.returned_term(call, asking));
                    }
                }
                WitnessPayload::Edge(WitnessAttachment::Place(place)) if place.is_variable() => {
                    terms.extend(variable(place).map(|v| asking.here(v)));
                }
                WitnessPayload::Projected { base, step: ProjectionStep::HashKey(key) } => {
                    // `$h{k}` projects off the hash variable's place,
                    // `$x->{k}` off the expression: their owners, one
                    // level down.
                    let of = match base {
                        WitnessAttachment::Expr(base) => Some(held(*base)),
                        WitnessAttachment::Place(place) if place.is_variable() => variable(place),
                        _ => None,
                    };
                    terms.extend(of.map(|of| Term::Under { of, key: key.to_string() }));
                }
                _ => {}
            }
        }
        Equation::terms(terms)
    }

    /// The owners of the keys of the hash `call` returns, wherever its
    /// callee is declared.
    fn returned_term(&self, call: &Ref, asking: &mut Asking) -> Option<Term> {
        match self.callee_of(call, asking.index)?.at? {
            // No source states what an installed keyword returns.
            CalleeAt::Installed { .. } => None,
            CalleeAt::Here(sid) => Some(asking.here(Ask::Returned(sid))),
            CalleeAt::There { module, span } => {
                let fa = asking.index?.refs_present(&module);
                let sub = fa.symbols().declared_at(span.start).find(|s| s.selection_span == span && matches!(s.detail, SymbolDetail::Sub { .. }))?;
                // What the symbol states answers without the bag.
                match fa.own_returned_keys(sub) {
                    Some(own) => own.map(Term::Owner),
                    None => Some(asking.of_file(&module, Ask::Returned(sub.id))),
                }
            }
        }
    }

    /// `[Sub S]` for a sub marked `returns_own_keys`; a constructor's value
    /// is an instance, keyed by its class, so it states that it has none.
    fn own_returned_keys(&self, sub: &Symbol) -> Option<Option<HashKeyOwner>> {
        if crate::model::conventions::is_constructor_name(&sub.name) {
            return Some(None);
        }
        matches!(sub.detail, SymbolDetail::Sub { returns_own_keys: true, .. })
            .then(|| Some(HashKeyOwner::Sub { package: sub.package.clone(), name: sub.name.clone() }))
    }

    /// The owners of the keys of each value the sub `sid` returns, then the
    /// sub's own: `return other()` hands back the callee's keys and a
    /// returned lexical what reaches it, all of them keys of the sub's
    /// result too.
    fn returned_equation(&self, sid: SymbolId, asking: &mut Asking) -> Equation {
        let Some(own) = self.own_returned_keys(self.symbol(sid)) else { return self.returned_arms_equation(sid, asking) };
        // The stated answer is the arms': the suite checks it.
        #[cfg(test)]
        if let Some(own) = &own {
            assert_eq!(
                KeyOwners::of(own.clone()),
                solve::read(self, asking.index, |asking| self.returned_arms_equation(sid, asking)),
                "`returns_own_keys` disagrees with the arms of {}",
                self.symbol(sid).name
            );
        }
        own.map(Equation::stated).unwrap_or_default()
    }

    fn returned_arms_equation(&self, sid: SymbolId, asking: &mut Asking) -> Equation {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let sub = self.symbol(sid);
        let group = vec![HashKeyOwner::Sub { package: sub.package.clone(), name: sub.name.clone() }];
        let terms = self
            .witnesses
            .return_arms(sid)
            .into_iter()
            .filter_map(|w| match w.payload.written() {
                WitnessPayload::Edge(WitnessAttachment::Expr(arm)) => Some(asking.here(Ask::Value { value: *arm, holder: group.clone() })),
                _ => None,
            })
            .collect();
        Equation { terms, group }
    }

    /// The owners of the keys of the values stored under `key` in `owner`'s
    /// hashes: written in this file, and in the files that declare the owner
    /// (a level's root). The level itself closes the set: every value stored
    /// there carries its keys, a literal's and later writes alike.
    fn held_equation(&self, owner: &HashKeyOwner, key: &str, asking: &mut Asking) -> Equation {
        let written = || Ask::Written { owner: owner.clone(), key: key.to_string() };
        let mut terms = vec![asking.here(written())];
        if let Some(idx) = asking.index {
            let homes = match owner.root() {
                HashKeyOwner::Sub { package: Some(package), name } => {
                    idx.defining_module_cached(package, name).or_else(|| idx.candidate_defining_sub(package, name)).into_iter().collect()
                }
                HashKeyOwner::Class(class) => idx.visible_def_candidates(class, Acquire::Land),
                _ => Vec::new(),
            };
            for m in homes.iter().filter(|m| !m.is_file_of(self.origin(), self.witnesses.id())) {
                terms.push(asking.of_file(m, written()));
            }
        }
        Equation { terms, group: vec![owner.held(key)] }
    }

    /// Every value this file writes under a key named `key`, and how it
    /// knows whose hash it is: the values the key's declarations hold, then
    /// those written to its refs.
    fn values_written_under(&self, key: &str) -> Vec<(WrittenAt, Span)> {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let value_at = |site: Span| {
            self.witnesses.iter_attachment(&WitnessAttachment::KeyValue(site)).find_map(|w| match &w.payload {
                WitnessPayload::Edge(WitnessAttachment::Expr(value)) => Some(*value),
                _ => None,
            })
        };
        let declared = self.symbols.keys_named(key).filter_map(|s| match &s.detail {
            SymbolDetail::HashKeyDef { owner, .. } => Some((WrittenAt::Declared(owner.clone()), value_at(s.selection_span)?)),
            _ => None,
        });
        let written = self.refs.by_key(key).iter().filter_map(|&i| {
            let r = &self.refs[i];
            (matches!(r.kind, RefKind::HashKeyAccess { .. }) && r.access.is_write())
                .then(|| Some((WrittenAt::Key(crate::model::witnesses::RefIdx(i as u32)), value_at(r.span)?)))?
        });
        declared.chain(written).collect()
    }

    /// What names this analysis' content for the answer memo: its bag's
    /// name, its refs' and symbols' generations, every one moved by any
    /// mutation of its lane.
    pub(crate) fn content(&self) -> Content {
        (self.witnesses.id(), self.refs.generation(), self.symbols.generation())
    }

    /// `content`, unless the bag is empty or a generation is 0, a lane no
    /// mutation has named: then it names no one analysis.
    pub(crate) fn content_generation(&self) -> Option<Content> {
        let g = self.content();
        (!self.witnesses.is_empty() && g.1 != 0 && g.2 != 0).then_some(g)
    }
}

/// The generations of an analysis' bag, refs and symbols.
pub(crate) type Content = (crate::model::witnesses::BagId, u64, u64);

#[cfg(test)]
impl FileAnalysis {
    /// The arms' answer `returns_own_keys` stands for, for the test that
    /// holds the two to one answer.
    pub(crate) fn walked_returned_keys_owner(&self, sid: SymbolId) -> KeyOwners {
        solve::read(self, None, |asking| self.returned_arms_equation(sid, asking))
    }
}
