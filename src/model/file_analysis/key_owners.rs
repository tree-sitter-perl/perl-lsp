//! Whose keys a hash value carries (`docs/adr/structural-shapes.md`,
//! §Whose keys a held value carries).
//!
//! A key's identity is `(owner, name)`, and a value that passes through a
//! second holder has two owners: the one it was written under and the
//! lexical or sub now holding it. The query answers the set, held first and
//! holder last, and every reader states which reading it wants.

use super::*;

/// How many owners a union takes before it stops adding: a value wider
/// than that is more than a rename can be read against. The holder that
/// closes a set is always added.
const OWNER_CAP: usize = 4;

/// How many sub returns deep `return other()` is followed.
const RETURN_CHAIN_DEPTH: usize = 10;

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

    /// The owners this file can read: a lexical's group minted in another
    /// file names a scope of that file.
    fn readable_here(&self) -> impl Iterator<Item = &HashKeyOwner> {
        self.owners.iter().filter(|h| h.home.is_none()).map(|h| &h.owner)
    }

    /// These owners as another file reads them: a file-local owner this
    /// answer minted is `home`'s.
    fn homed(mut self, home: &CanonicalPath) -> Self {
        for h in &mut self.owners {
            if h.home.is_none() && file_local(&h.owner) {
                h.home = Some(home.clone());
            }
        }
        self
    }

    /// The owners, in order, that `declares` says declare the key.
    pub fn declaring<'s>(&'s self, mut declares: impl FnMut(&HashKeyOwner) -> bool + 's) -> impl Iterator<Item = &'s HashKeyOwner> + 's {
        self.iter().filter(move |o| declares(o))
    }

    /// Add `other`'s owners after these, an owner both hold keeping the
    /// first place and a source's role.
    fn union(&mut self, other: KeyOwners) {
        for held in other.owners {
            let full = self.owners.len() >= OWNER_CAP;
            match self.owners.iter_mut().find(|have| have.owner == held.owner && have.home == held.home) {
                Some(have) => {
                    if held.role == OwnerRole::Source {
                        have.role = OwnerRole::Source;
                    }
                }
                None if !full => self.owners.push(held),
                None => {}
            }
        }
    }

    /// Close the set with the group that holds the value. With no source
    /// in it the value's keys come into being in the group, under its
    /// first role (a returned parameter's input).
    fn hold(&mut self, group: &[HashKeyOwner]) {
        let mut sourced = self.sources().next().is_some();
        for o in group {
            let role = if sourced { OwnerRole::Holder } else { OwnerRole::Source };
            sourced = true;
            if !self.owners.iter().any(|have| have.owner == *o && have.home.is_none()) {
                self.owners.push(Held { owner: o.clone(), role, home: None });
            }
        }
    }

    /// A literal held by `group`: its keys are the group's own.
    fn literal(group: &[HashKeyOwner]) -> Self {
        let mut out = KeyOwners::none();
        out.hold(group);
        out
    }
}

/// One key-owner question's walk: the held values, expressions and sub
/// returns it is inside, so a value that leads back to one of them names
/// no owner there. Constructed only by the public entries below.
#[derive(Clone)]
pub(crate) struct KeyChase {
    held: Vec<(HashKeyOwner, String)>,
    /// Expressions by file (the analysis' address) and span.
    through: Vec<(usize, Span)>,
    returns: Vec<HashKeyOwner>,
    /// Every guard the walk has checked, in order: what a remembered
    /// answer's walk would check again (`KeyOwnersEntry`).
    visits: Vec<Visit>,
}

impl KeyChase {
    fn new() -> Self {
        KeyChase { held: Vec::new(), through: Vec::new(), returns: Vec::new(), visits: Vec::new() }
    }

    /// Whether a walk that checked `visits` met none of the guards this
    /// chase is inside, `base` sub returns deep: then it is the walk a fresh
    /// question asks, and its answer the same wherever it is asked.
    /// An expression is matched by span alone, in any file: a walk that
    /// could have met one is walked again.
    fn clear_of(&self, visits: &[Visit], base: usize) -> bool {
        visits.iter().all(|v| match v {
            Visit::Through(span) => !self.through.iter().any(|(_, s)| s == span),
            Visit::Held(owner, key) => !self.held.iter().any(|(o, k)| o == owner && k == key),
            Visit::Return { owner, depth } => base + depth < RETURN_CHAIN_DEPTH && !self.returns.contains(owner),
        })
    }
}

/// A guard a key-owner walk checked: an expression, a held key, a sub
/// return `depth` returns below the frame that remembers it.
#[derive(Clone, PartialEq)]
enum Visit {
    Through(Span),
    Held(HashKeyOwner, String),
    Return { owner: HashKeyOwner, depth: usize },
}

/// A key-owner question asked of another file: the answer memo holds its
/// answer for every reader of one request (`docs/adr/answer-memo.md`).
#[derive(Clone, PartialEq, Eq, Hash)]
pub(crate) enum KeyOwnersQuestion {
    /// The owners of the keys of what `sub` in `file` returns.
    Returned { file: CanonicalPath, sub: SymbolId },
    /// The owners of the keys of the values `file` writes under `owner`'s `key`.
    Written { file: CanonicalPath, owner: HashKeyOwner, key: String },
    /// The same three questions of the asking analysis itself, named by its
    /// content (`FileAnalysis::content_generation`) rather than a path: two
    /// copies of one file (a clone being enriched, an overlay) share a path
    /// and differ in what they answer.
    ReturnedHere { content: Content, sub: SymbolId },
    WrittenHere { content: Content, owner: HashKeyOwner, key: String },
    /// The owners of the keys of the value at `value`, held by `holder`.
    ValueHere { content: Content, value: Span, holder: Vec<HashKeyOwner> },
}

/// The generations of an analysis' bag, refs and symbols.
pub(crate) type Content = (u64, u64, u64);

/// A remembered answer and the guards its walk checked, sub-return depths
/// counted from the question. A walk that met a guard of the chase it was
/// asked in was cut by its path and is not remembered; a remembered one is
/// served only where it would meet none again (`KeyChase::clear_of`).
pub(crate) struct KeyOwnersEntry {
    owners: KeyOwners,
    visits: Vec<Visit>,
}

/// A walk that checked more guards than this is not remembered: replaying
/// it is checking each against the chase.
const REMEMBERED_VISITS: usize = 512;

impl KeyOwnersEntry {
    /// How many owners and guards it holds, for the memo's byte cap.
    pub(crate) fn weight(&self) -> usize {
        self.owners.len() + self.visits.len()
    }
}

impl FileAnalysis {
    /// A key ref's owners: the one the walk stamped (a plugin's, a pack's),
    /// else the ones read with the index (a call's key, the class a
    /// variable's value is an instance of, the owners of the values that
    /// reach the variable, then its group).
    pub fn key_owner(&self, r: &Ref, module_index: Option<&dyn CrossFileLookup>) -> KeyOwners {
        self.key_owner_in(r, module_index, &mut KeyChase::new())
    }

    /// The owners of the keys of the hash `call` returns.
    pub fn returned_keys_owner(&self, call: &Ref, module_index: Option<&dyn CrossFileLookup>) -> KeyOwners {
        self.returned_key_owners(call, module_index, &mut KeyChase::new())
    }

    /// The owners of the keys of what the sub `sid` returns.
    pub fn sub_returned_keys_owner(&self, sid: SymbolId, module_index: Option<&dyn CrossFileLookup>) -> KeyOwners {
        self.sub_returned_key_owners(sid, module_index, &mut KeyChase::new())
    }

    /// The owners of the keys of the value `owner` holds under `key`
    /// (`$n->{next}` holds a node, so its keys are a node's): the union over
    /// the values written there. A value written through the key being
    /// asked (`next => $n->{next}`) names none.
    pub fn held_keys_owner(&self, owner: &HashKeyOwner, key: &str, module_index: Option<&dyn CrossFileLookup>) -> KeyOwners {
        self.held_key_owners(owner, key, module_index, &mut KeyChase::new())
    }

    /// `held_keys_owner` of the key spelled at `point`, over each of its
    /// owners: whose keys a subscript on that element reads.
    pub fn held_keys_owner_at(&self, point: Point, module_index: Option<&dyn CrossFileLookup>) -> KeyOwners {
        let Some(r) = self.ref_at(point).filter(|r| matches!(r.kind, RefKind::HashKeyAccess { .. })) else {
            return KeyOwners::none();
        };
        let mut chase = KeyChase::new();
        let of = self.key_owner_in(r, module_index, &mut chase);
        let mut out = KeyOwners::none();
        for o in of.readable_here() {
            out.union(self.held_key_owners(o, &r.target_name, module_index, &mut chase));
        }
        out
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
        self.variable_key_owners(
            place,
            crate::model::witnesses::ReadPoint::position(point),
            group.as_ref(),
            module_index,
            &mut KeyChase::new(),
        )
    }

    /// Query-time owners for a hash-key access the build couldn't own: a key
    /// bound to its call (`RefBinding::CallArgKey`) takes the callee's input
    /// (or the column owner) read with the index in hand; a key read off a
    /// call's value (`RefBinding::CallValueKey`) the owners of what that call
    /// returns; a key read off another key's value what that value carries;
    /// a variable's key the owners of the values reaching the variable, then
    /// its group.
    pub fn deferred_hash_key_owner(&self, key_ref: &Ref, module_index: Option<&dyn CrossFileLookup>) -> KeyOwners {
        self.deferred_owner_in(key_ref, module_index, &mut KeyChase::new())
    }

    fn key_owner_in(&self, r: &Ref, module_index: Option<&dyn CrossFileLookup>, chase: &mut KeyChase) -> KeyOwners {
        match r.hash_key_owner() {
            Some(o) if !matches!(o, HashKeyOwner::Variable { .. }) => KeyOwners::of(o.clone()),
            lexical => {
                let owners = self.deferred_owner_in(r, module_index, chase);
                match lexical {
                    Some(group) if owners.is_empty() => KeyOwners::of(group.clone()),
                    _ => owners,
                }
            }
        }
    }

    fn deferred_owner_in(&self, key_ref: &Ref, module_index: Option<&dyn CrossFileLookup>, chase: &mut KeyChase) -> KeyOwners {
        let enclosing_call = match key_ref.arg_key_call() {
            Some(_) => match self.passed_key_call(key_ref, module_index) {
                Some(c) => Some(c),
                None => return KeyOwners::none(),
            },
            None => None,
        };

        // A receiver whose type keys its verbs' arguments by a row's
        // columns (`ParametricType::column_row`: a ResultSet's `search`
        // takes its row's columns): the type is the gate, the plugin names
        // the verbs, and the row class is the one the index resolves.
        // Both read only the column hash, which is POSITIONALLY the first
        // argument (`search(\%cond, \%attrs)`): the trailing `\%attrs` keys
        // (`order_by`, `rows`) are the verb's own.
        let column_place = matches!(key_ref.arg_key_place(), None | Some(0));
        if let Some(enclosing) = enclosing_call.filter(|c| column_place && matches!(c.kind, RefKind::MethodCall { .. })) {
            let verb = enclosing.unqualified_target_name(self.names());
            if let Some(owner) = self
                .method_call_invocant_type(enclosing, module_index)
                .filter(|t| self.is_column_keyed_verb(verb) && t.as_parametric().and_then(ParametricType::column_row).is_some())
                .and_then(|t| self.key_class_of(&t, module_index))
                .map(|class| HashKeyOwner::Bridged { class })
            {
                return KeyOwners::of(owner);
            }
        }

        // Column-keyed call arg (`$rs->search({ name => … })`, columns
        // cross-file): the key is a COLUMN of the invocant class, not a key of
        // the call's return — mint the column owner so it joins the column group.
        // Checked before the return-deref case below, which would otherwise
        // claim the same span as `Sub{class, verb}`. Gated on the key actually
        // being a column of the class (so `order_by` etc. fall through).
        if let Some(enclosing) = enclosing_call.filter(|_| column_place) {
            let verb = enclosing.unqualified_target_name(self.names());
            if self.is_column_keyed_verb(verb) {
                for class in self.receiver_classes(enclosing, module_index, ReceiverPolicy::Edge) {
                    // The class's files as a SET, this one first: a shadow in
                    // ANY overrides DBIC's verb; the column may be minted by any.
                    let mut files: Vec<std::sync::Arc<FileAnalysis>> = Vec::new();
                    if let Some(idx) = module_index {
                        files.extend(idx.visible_def_candidates(&class, Acquire::Land).iter().map(|c| idx.whole_present(c)));
                    }
                    let here = std::iter::once(self).chain(files.iter().map(|f| &**f));
                    let shadows = here.clone().any(|fa| {
                        fa.symbols.iter().any(|s| {
                            matches!(s.kind, SymKind::Sub | SymKind::Method)
                                && s.name == verb
                                && s.package.as_deref() == Some(class.as_str())
                        })
                    });
                    let is_column = !shadows
                        && here.clone().any(|fa| {
                            fa.field_projections_named(&key_ref.target_name, &class)
                                // ONLY a real `Class`-owned column (DBIC /
                                // Class::Accessor). A Moo/Corinna attr is also a
                                // field projection but its ctor key is
                                // `Sub{class,new}`-owned — leave it to the
                                // return-deref case below, which mints that.
                                .is_some_and(|p| p.has_class_key)
                        });
                    if is_column {
                        return KeyOwners::of(HashKeyOwner::Bridged { class });
                    }
                }
            }
        }

        // A key read off a call's value: a class instance's keys are its
        // class's (a row's are its result class's), else the keys the
        // callee returns.
        if let Some(call) = key_ref.value_key_call() {
            let class = self
                .method_call_return_type_via_bag(call.0 as usize, module_index)
                .and_then(|t| self.key_class_of(&t, module_index));
            return match class {
                Some(class) => KeyOwners::of(HashKeyOwner::Class(class)),
                None => match self.refs.get(call.0 as usize) {
                    Some(c) => self.returned_key_owners(c, module_index, chase),
                    None => KeyOwners::none(),
                },
            };
        }

        // A key of the call's arguments: the callee's named input.
        if let Some(enclosing) = enclosing_call {
            return match self.callee_of(enclosing, module_index) {
                Some(c) => KeyOwners::of(c.input_at(self, module_index, key_ref.arg_key_place())),
                None => KeyOwners::none(),
            };
        }
        // A key read off another key's value: the keys that value carries,
        // under each owner the element's key has.
        if let Some(element) = key_ref.value_key_element() {
            let Some(element) = self.refs.get(element.0 as usize) else { return KeyOwners::none() };
            let of = self.key_owner_in(element, module_index, chase);
            let mut out = KeyOwners::none();
            for o in of.readable_here() {
                out.union(self.held_key_owners(o, &element.target_name, module_index, chase));
            }
            return out;
        }
        let RefKind::HashKeyAccess { var_text, .. } = &key_ref.kind else { return KeyOwners::none() };
        let place = (!var_text.is_empty())
            .then(|| Place::variable(self.variable_binding_of(var_text, key_ref.span.start, key_ref.scope).0));
        self.variable_key_owners(place, key_ref.read_point(), key_ref.hash_key_owner(), module_index, chase)
    }

    /// The owners the syntax names for the key group `group`: a lexical's
    /// roles (input, returned), else the group itself.
    fn group_owners(&self, group: &HashKeyOwner) -> Vec<HashKeyOwner> {
        if let HashKeyOwner::Variable { name, def_scope } = group {
            let roles = self.symbols.named(name).iter().map(|&id| self.symbol(id)).find_map(|s| match &s.detail {
                SymbolDetail::Variable { keys_of: Some(k), .. } if s.scope == *def_scope => Some(k),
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

    /// Whose keys the variable at `place` holds at `read`: its value's class
    /// alone when its type names one (a row's are its result class's);
    /// otherwise the owners of each value written there that reaches the
    /// read, then the group's.
    fn variable_key_owners(
        &self,
        place: Option<Place>,
        read: crate::model::witnesses::ReadPoint,
        group: Option<&HashKeyOwner>,
        module_index: Option<&dyn CrossFileLookup>,
        chase: &mut KeyChase,
    ) -> KeyOwners {
        if let Some(place) = &place {
            if let Some(class) = self.subject_type_at(place, read, module_index).and_then(|t| self.key_class_of(&t, module_index)) {
                return KeyOwners::of(HashKeyOwner::Class(class));
            }
        }
        let group = group.map(|g| self.group_owners(g)).unwrap_or_default();
        let mut out = KeyOwners::none();
        if let Some(place) = place {
            let att = crate::model::witnesses::WitnessAttachment::Place(Box::new(place));
            for value in self.witnesses.reaching_writes(&att, read) {
                out.union(self.value_key_owners(value, &group, module_index, chase));
            }
        }
        out.hold(&group);
        out
    }

    /// The owners of the keys of the hash the expression at `value` yields,
    /// held by `holder`: a literal's keys are the holder's own, an
    /// instance's its class's alone, a call's what the callee returns, a
    /// variable's what reaches it, an element's what its key holds, a
    /// ternary's the union of its arms'. An expression whose value is its
    /// own names no owner.
    fn value_key_owners(
        &self,
        value: Span,
        holder: &[HashKeyOwner],
        module_index: Option<&dyn CrossFileLookup>,
        chase: &mut KeyChase,
    ) -> KeyOwners {
        match (module_index, self.content_generation()) {
            (Some(idx), Some(content)) => {
                let question = KeyOwnersQuestion::ValueHere { content, value, holder: holder.to_vec() };
                shared(question, idx, chase, |chase| self.walk_value_key_owners(value, holder, module_index, chase))
            }
            _ => self.walk_value_key_owners(value, holder, module_index, chase),
        }
    }

    fn walk_value_key_owners(
        &self,
        value: Span,
        holder: &[HashKeyOwner],
        module_index: Option<&dyn CrossFileLookup>,
        chase: &mut KeyChase,
    ) -> KeyOwners {
        use crate::model::witnesses::{Callee, Composite, ProjectionStep, WitnessAttachment, WitnessPayload};
        let at = (self as *const FileAnalysis as usize, value);
        chase.visits.push(Visit::Through(value));
        if chase.through.contains(&at) {
            return KeyOwners::none();
        }
        let stated: Vec<&WitnessPayload> =
            self.witnesses.iter_attachment(&WitnessAttachment::Expr(value)).map(|w| &w.payload).collect();
        if stated.iter().any(|p| matches!(p, WitnessPayload::Composite(c) if matches!(**c, Composite::Hash { .. }))) {
            return KeyOwners::literal(holder);
        }
        if let Some(class) = self.expr_type_at_span(value, module_index).and_then(|t| self.key_class_of(&t, module_index)) {
            return KeyOwners::of(HashKeyOwner::Class(class));
        }
        chase.through.push(at);
        let owners = crate::model::stack::with_stack_headroom(|| {
            let mut out = KeyOwners::none();
            for payload in stated {
                let found = match payload {
                    WitnessPayload::Edge(WitnessAttachment::Expr(inner))
                    | WitnessPayload::ScalarOf { reads: crate::model::witnesses::ScalarReads::Of(inner), .. } => {
                        self.value_key_owners(*inner, holder, module_index, chase)
                    }
                    WitnessPayload::Edge(arms @ WitnessAttachment::BranchArm(_)) => {
                        let arms: Vec<Span> = self
                            .witnesses
                            .iter_attachment(arms)
                            .filter_map(|w| match &w.payload {
                                WitnessPayload::Edge(WitnessAttachment::Expr(arm))
                                | WitnessPayload::ScalarOf { reads: crate::model::witnesses::ScalarReads::Of(arm), .. } => Some(*arm),
                                _ => None,
                            })
                            .collect();
                        let mut each = KeyOwners::none();
                        for arm in arms {
                            each.union(self.value_key_owners(arm, holder, module_index, chase));
                        }
                        each
                    }
                    WitnessPayload::Edge(WitnessAttachment::Expression(call)) => match self.refs.get(call.0 as usize) {
                        Some(c) => self.returned_key_owners(c, module_index, chase),
                        None => KeyOwners::none(),
                    },
                    WitnessPayload::Invoke { callee: callee @ (Callee::Function { name, .. } | Callee::Bare { name, .. } | Callee::Package { name, .. }), .. } => {
                        // The call's ref spans its name's tail, inside the
                        // expression and ahead of its arguments.
                        let package = match callee {
                            Callee::Package { package, .. } => Some(package.as_str()),
                            _ => None,
                        };
                        let key = crate::model::conventions::name_match_key(name, self.names());
                        let call = self.refs.by_key(&key).iter().map(|&i| &self.refs[i]).find(|r| {
                            self.is_function_call(r, module_index)
                                && value.contains(&r.span)
                                && match package {
                                    Some(p) => r.unqualified_target_name(self.names()) == name && self.call_package(r, module_index).as_deref() == Some(p),
                                    None => r.target_name == *name,
                                }
                        });
                        match call {
                            Some(call) => self.returned_key_owners(call, module_index, chase),
                            None => KeyOwners::none(),
                        }
                    }
                    WitnessPayload::Edge(WitnessAttachment::Place(place)) if place.is_variable() => {
                        let Binding::Lexical(sid) = place.root else { continue };
                        let var = self.symbol(sid);
                        let group = HashKeyOwner::Variable { name: var.name.clone(), def_scope: var.scope };
                        let read = self.read_at(value).unwrap_or(crate::model::witnesses::ReadPoint::position(value.start));
                        self.variable_key_owners(Some((**place).clone()), read, Some(&group), module_index, chase)
                    }
                    WitnessPayload::Projected { base, step: ProjectionStep::HashKey(key) } => {
                        // `$h{k}` projects off the hash variable's place,
                        // `$x->{k}` off the expression: their owners, one
                        // level down.
                        let of = match base {
                            WitnessAttachment::Expr(base) => self.value_key_owners(*base, holder, module_index, chase),
                            WitnessAttachment::Place(place) if place.is_variable() => {
                                let Binding::Lexical(sid) = place.root else { continue };
                                let var = self.symbol(sid);
                                let group = HashKeyOwner::Variable { name: var.name.clone(), def_scope: var.scope };
                                let read = self.read_at(value).unwrap_or(crate::model::witnesses::ReadPoint::position(value.start));
                                self.variable_key_owners(Some((**place).clone()), read, Some(&group), module_index, chase)
                            }
                            _ => continue,
                        };
                        let mut each = KeyOwners::none();
                        for o in of.readable_here() {
                            each.union(self.held_key_owners(o, key, module_index, chase));
                        }
                        each
                    }
                    _ => continue,
                };
                out.union(found);
            }
            out
        });
        chase.through.pop();
        owners
    }

    /// The owners of the keys of the hash `call` returns, wherever its
    /// callee is declared.
    fn returned_key_owners(&self, call: &Ref, index: Option<&dyn CrossFileLookup>, chase: &mut KeyChase) -> KeyOwners {
        let Some(at) = self.callee_of(call, index).and_then(|c| c.at) else { return KeyOwners::none() };
        match at {
            // No source states what an installed keyword returns.
            CalleeAt::Installed { .. } => KeyOwners::none(),
            CalleeAt::Here(sid) => match (index, self.content_generation()) {
                (Some(idx), Some(content)) => {
                    shared(KeyOwnersQuestion::ReturnedHere { content, sub: sid }, idx, chase, |chase| {
                        self.sub_returned_key_owners(sid, index, chase)
                    })
                }
                _ => self.sub_returned_key_owners(sid, index, chase),
            },
            CalleeAt::There { module, span } => {
                let Some(idx) = index else { return KeyOwners::none() };
                let fa = idx.refs_present(&module);
                let Some(sub) = fa.symbols().iter().find(|s| s.selection_span == span && matches!(s.detail, SymbolDetail::Sub { .. }))
                else {
                    return KeyOwners::none();
                };
                // What the symbol states answers without the bag.
                if let Some(own) = fa.own_returned_keys(sub) {
                    return own;
                }
                let sid = sub.id;
                let question = KeyOwnersQuestion::Returned { file: module.path.clone(), sub: sid };
                shared(question, idx, chase, |chase| idx.whole_present(&module).sub_returned_key_owners(sid, index, chase))
                    .homed(&module.path)
            }
        }
    }

    /// `[Sub S]` for a sub marked `returns_own_keys`; a constructor's value
    /// is an instance, keyed by its class, so it has none here.
    fn own_returned_keys(&self, sub: &Symbol) -> Option<KeyOwners> {
        if crate::model::conventions::is_constructor_name(&sub.name) {
            return Some(KeyOwners::none());
        }
        matches!(sub.detail, SymbolDetail::Sub { returns_own_keys: true, .. })
            .then(|| KeyOwners::of(HashKeyOwner::Sub { package: sub.package.clone(), name: sub.name.clone() }))
    }

    /// The owners of the keys of each value the sub `sid` returns, then the
    /// sub's own: `return other()` hands back the callee's keys and a
    /// returned lexical what reaches it, all of them keys of the sub's
    /// result too.
    fn sub_returned_key_owners(&self, sid: SymbolId, index: Option<&dyn CrossFileLookup>, chase: &mut KeyChase) -> KeyOwners {
        let sub = self.symbol(sid);
        if let Some(own) = self.own_returned_keys(sub) {
            // The stated answer is the walk's: the suite checks it.
            #[cfg(test)]
            if !own.is_empty() {
                assert_eq!(own, self.walk_returned_key_owners(sid, index, &mut KeyChase::new()), "`returns_own_keys` disagrees with the walk on {}", sub.name);
            }
            return own;
        }
        self.walk_returned_key_owners(sid, index, chase)
    }

    fn walk_returned_key_owners(&self, sid: SymbolId, index: Option<&dyn CrossFileLookup>, chase: &mut KeyChase) -> KeyOwners {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let sub = self.symbol(sid);
        let owner = HashKeyOwner::Sub { package: sub.package.clone(), name: sub.name.clone() };
        chase.visits.push(Visit::Return { owner: owner.clone(), depth: chase.returns.len() });
        if chase.returns.contains(&owner) || chase.returns.len() >= RETURN_CHAIN_DEPTH {
            return KeyOwners::none();
        }
        let arms: Vec<Span> = self
            .witnesses
            .iter_attachment(&WitnessAttachment::SymbolReturnArm(sid))
            .filter_map(|w| match w.payload.written() {
                WitnessPayload::Edge(WitnessAttachment::Expr(arm)) => Some(*arm),
                _ => None,
            })
            .collect();
        chase.returns.push(owner.clone());
        let holder = [owner];
        let mut out = KeyOwners::none();
        for arm in arms {
            out.union(self.value_key_owners(arm, &holder, index, chase));
        }
        chase.returns.pop();
        out.hold(&holder);
        out
    }

    fn held_key_owners(
        &self,
        owner: &HashKeyOwner,
        key: &str,
        module_index: Option<&dyn CrossFileLookup>,
        chase: &mut KeyChase,
    ) -> KeyOwners {
        chase.visits.push(Visit::Held(owner.clone(), key.to_string()));
        if chase.held.iter().any(|(o, k)| o == owner && k == key) {
            return KeyOwners::none();
        }
        chase.held.push((owner.clone(), key.to_string()));
        let held = crate::model::stack::with_stack_headroom(|| {
            let here = match (module_index, self.content_generation()) {
                (Some(idx), Some(content)) => {
                    let question = KeyOwnersQuestion::WrittenHere { content, owner: owner.clone(), key: key.to_string() };
                    shared(question, idx, chase, |chase| self.written_key_owners(owner, key, module_index, chase))
                }
                _ => self.written_key_owners(owner, key, module_index, chase),
            };
            if !here.is_empty() {
                return here;
            }
            // Written in the file that declares the owner (a level's root).
            let Some(idx) = module_index else { return here };
            let homes = match owner.root() {
                HashKeyOwner::Sub { package: Some(package), name } => {
                    idx.defining_module_cached(package, name).or_else(|| idx.candidate_defining_sub(package, name)).into_iter().collect()
                }
                HashKeyOwner::Class(class) => idx.visible_def_candidates(class, Acquire::Land),
                _ => Vec::new(),
            };
            let mut out = KeyOwners::none();
            for m in &homes {
                let fa = idx.whole_present(m);
                if !std::ptr::eq(&*fa, self) {
                    let question = KeyOwnersQuestion::Written { file: m.path.clone(), owner: owner.clone(), key: key.to_string() };
                    let here = shared(question, idx, chase, |chase| fa.written_key_owners(owner, key, module_index, chase));
                    out.union(here.homed(&m.path));
                }
            }
            out
        });
        chase.held.pop();
        // The level under `key` is a group of its own: every value stored
        // there carries its keys, a literal's and later writes alike.
        let mut held = held;
        held.hold(&[owner.held(key)]);
        held
    }

    /// `held_key_owners` over the writes this file makes.
    fn written_key_owners(
        &self,
        owner: &HashKeyOwner,
        key: &str,
        module_index: Option<&dyn CrossFileLookup>,
        chase: &mut KeyChase,
    ) -> KeyOwners {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let value_at = |site: Span| {
            self.witnesses.iter_attachment(&WitnessAttachment::KeyValue(site)).find_map(|w| match &w.payload {
                WitnessPayload::Edge(WitnessAttachment::Expr(value)) => Some(*value),
                _ => None,
            })
        };
        let holder = [owner.held(key)];
        let mut out = KeyOwners::none();
        let declared: Vec<Span> = self
            .symbols
            .named(key)
            .iter()
            .map(|&id| self.symbol(id))
            .filter_map(|s| match &s.detail {
                SymbolDetail::HashKeyDef { owner: o, .. } if o.found_by(owner) => value_at(s.selection_span),
                _ => None,
            })
            .collect();
        for value in declared {
            out.union(self.value_key_owners(value, &holder, module_index, chase));
        }
        for &i in self.refs.by_key(key) {
            let r = &self.refs[i];
            if !matches!(r.kind, RefKind::HashKeyAccess { .. }) || !r.access.is_write() {
                continue;
            }
            let Some(value) = value_at(r.span) else { continue };
            if !self.key_owner_in(r, module_index, chase).any(|o| o.found_by(owner)) {
                continue;
            }
            out.union(self.value_key_owners(value, &holder, module_index, chase));
        }
        out
    }
}

/// `question`'s answer from the open answer memo, else `walk`'s, remembered
/// when the walk met no guard of the chase it was asked in. Every reader of
/// one request asks the same producers again (each site of a key re-walks
/// the sub that returns the hash), so a request answers each once.
fn shared(
    question: KeyOwnersQuestion,
    idx: &dyn CrossFileLookup,
    chase: &mut KeyChase,
    walk: impl FnOnce(&mut KeyChase) -> KeyOwners,
) -> KeyOwners {
    use crate::model::witnesses::{key_owners_lookup, key_owners_remember, KeyOwnersLookup};
    let base = chase.returns.len();
    let slot = match key_owners_lookup(idx, &question) {
        KeyOwnersLookup::Hit(entry) if chase.clear_of(&entry.visits, base) => {
            crate::util::ghost_stats::count("key_owners.memo.hit");
            if crate::model::witnesses::fold_memo_equiv_enabled() {
                let fresh = crate::model::witnesses::without_fold_memo(|| walk(&mut chase.clone()));
                let agree = fresh == entry.owners;
                crate::util::ghost_stats::count(if agree { "key_owners.memo.equiv.agree" } else { "key_owners.memo.equiv.differ" });
                if !agree {
                    log::error!("key-owner memo: {} answered {:?}, a fresh walk {:?}", question_name(&question), entry.owners, fresh);
                    #[cfg(test)]
                    panic!("key-owner memo: a remembered answer differs from a fresh walk");
                }
            }
            chase.visits.extend(entry.visits.iter().map(|v| match v {
                Visit::Return { owner, depth } => Visit::Return { owner: owner.clone(), depth: base + depth },
                other => other.clone(),
            }));
            return entry.owners.clone();
        }
        KeyOwnersLookup::Hit(_) => {
            crate::util::ghost_stats::count("key_owners.memo.path_bound");
            None
        }
        KeyOwnersLookup::Miss(slot) => Some(slot),
        KeyOwnersLookup::Unshared => None,
    };
    let start = chase.visits.len();
    let owners = walk(chase);
    if let Some(slot) = slot {
        let walked = &chase.visits[start..];
        if walked.len() > REMEMBERED_VISITS {
            crate::util::ghost_stats::count("key_owners.memo.long_walk");
        } else if chase.clear_of(walked, base) {
            let mut visits: Vec<Visit> = Vec::with_capacity(walked.len());
            for v in walked {
                let v = match v {
                    Visit::Return { owner, depth } => Visit::Return { owner: owner.clone(), depth: depth - base },
                    other => other.clone(),
                };
                if !visits.contains(&v) {
                    visits.push(v);
                }
            }
            crate::util::ghost_stats::count("key_owners.memo.store");
            key_owners_remember(idx, slot, KeyOwnersEntry { owners: owners.clone(), visits });
        } else {
            crate::util::ghost_stats::count("key_owners.memo.cut");
        }
    }
    owners
}

impl FileAnalysis {
    /// What names this analysis' content for the answer memo: its bag's,
    /// refs' and symbols' generations, every one moved by any mutation of
    /// its lane. `None` while any is 0, a lane no mutation has named.
    pub(crate) fn content_generation(&self) -> Option<Content> {
        let g = (self.witnesses.generation(), self.refs.generation(), self.symbols.generation());
        (g.0 != 0 && g.1 != 0 && g.2 != 0).then_some(g)
    }
}

fn question_name(q: &KeyOwnersQuestion) -> String {
    match q {
        KeyOwnersQuestion::Returned { file, sub } => format!("returned keys of sub {} in {}", sub.0, file.display()),
        KeyOwnersQuestion::Written { file, owner, key } => format!("{owner:?}'s `{key}` written in {}", file.display()),
        KeyOwnersQuestion::ReturnedHere { content, sub } => format!("returned keys of sub {} in content {content:?}", sub.0),
        KeyOwnersQuestion::WrittenHere { content, owner, key } => format!("{owner:?}'s `{key}` written in content {content:?}"),
        KeyOwnersQuestion::ValueHere { content, value, .. } => format!("the value at {value:?} in content {content:?}"),
    }
}

#[cfg(test)]
impl FileAnalysis {
    /// The walk `returns_own_keys` stands for, for the test that holds the
    /// two to one answer.
    pub(crate) fn walked_returned_keys_owner(&self, sid: SymbolId) -> KeyOwners {
        self.walk_returned_key_owners(sid, None, &mut KeyChase::new())
    }
}
