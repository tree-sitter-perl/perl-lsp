//! The one call → callee binding: which callable a call runs, the owner
//! of the keys it passes by name, and the owner of the keys of the hash it
//! returns. Every consumer of a call's named arguments or of its returned
//! keys — a key's owner, goto-def, references, rename, completion — reads
//! this answer instead of resolving the callee itself.

use super::*;
use crate::model::class_names::{Called, ClassTable, Inherits};
use std::sync::Arc;

/// The callable a call runs.
#[derive(Debug, Clone)]
pub struct Callee {
    /// The owner of the keys the call passes by name. A method call's
    /// keys are named on its receiver's class; consumers widen through
    /// the MRO from there, as a construction's keys widen to every class
    /// it inherits a constructor key from.
    pub input: HashKeyOwner,
    /// The declaration that answered, when one did; `None` when the
    /// callable is known only by name (a framework constructor nothing
    /// indexed declares).
    pub at: Option<CalleeAt>,
    /// The rule for the parameter the call's receiver fills, for a member
    /// call; `None` for a call with no receiver.
    pub receiver: Option<ReceiverParam>,
}

/// Where a callee is declared.
#[derive(Debug, Clone)]
pub enum CalleeAt {
    /// In the asking file.
    Here(SymbolId),
    /// In another file.
    There(Declared),
    /// A keyword the module the input names installs from its `import`,
    /// with no sub any source declares (Moo's `has`): where its names
    /// begin among a call's values, when a plugin states it.
    Installed { names_at: Option<u32> },
    /// Nowhere: the language gives it to every class.
    Root(&'static crate::model::roots::RootMember),
}

/// The sub `held` names, in the file that wrote it.
fn written_elsewhere(held: crate::model::witnesses::HeldSub, idx: &dyn CrossFileLookup) -> Option<Callee> {
    let Wrote::Held(cached) = idx.file_of_source(held.file())? else { return None };
    let there = idx.symbols_present(&cached);
    let sym = there.symbol(there.witnesses.here(held)?);
    let input = HashKeyOwner::input_of(sym, &there.namespace_ranges);
    Some(Callee { input, at: Some(CalleeAt::There(Declared::new(&cached, &there, sym))), receiver: None })
}

impl CalleeAt {
    /// Whether both are the one body.
    pub(super) fn is_where(&self, other: &CalleeAt) -> bool {
        match (self, other) {
            (CalleeAt::Here(a), CalleeAt::Here(b)) => a == b,
            (CalleeAt::There(a), CalleeAt::There(b)) => a.module.path == b.module.path && a.decl_span == b.decl_span,
            _ => false,
        }
    }
}

impl Callee {
    /// The callee's parameters as its own file reads them
    /// (`FileAnalysis::params_of`): a call binds a guessed invocant past
    /// its written arguments, as it does a stated one.
    /// `None` when no source declares the callee.
    pub fn params(&self, origin: &FileAnalysis, index: Option<&dyn CrossFileLookup>) -> Option<Vec<ParamInfo>> {
        let declared = |s: &Symbol| matches!(s.detail, SymbolDetail::Sub { .. } | SymbolDetail::Handler { .. });
        match self.at.as_ref()? {
            CalleeAt::Here(id) => Some(origin.symbol(*id)).filter(|s| declared(s)).map(|s| origin.params_of(s).into_owned()),
            CalleeAt::Installed { .. } | CalleeAt::Root(_) => None,
            CalleeAt::There(at) => {
                let theirs = index?.symbols_present(&at.module);
                let callee = at.symbol(&theirs).filter(|s| declared(s))?;
                Some(theirs.params_of(callee).into_owned())
            }
        }
    }

    /// What the callee takes, under the `name` the call writes: the
    /// parameters its written arguments fill, each with its type as the
    /// callee's own file reads it. `None` when no source declares it.
    pub fn signature(&self, name: &str, origin: &FileAnalysis, index: Option<&dyn CrossFileLookup>) -> Option<SignatureInfo> {
        if let Some(CalleeAt::Root(member)) = self.at {
            return Some(SignatureInfo::of_root(name, member));
        }
        let params = self.params(origin, index)?;
        let taken: Vec<&ParamInfo> = written_params(&params, self.receiver).map(|(_, p)| p).collect();
        let (types, body_end) = match self.at.as_ref()? {
            CalleeAt::Here(id) => {
                let sym = origin.symbol(*id);
                (taken.iter().map(|p| origin.param_type_by(p, sym.span.end, index)).collect(), sym.span.end)
            }
            CalleeAt::There(at) => {
                let theirs = index?.bag_present(&at.module);
                let sym = at.symbol(&theirs)?;
                (taken.iter().map(|p| theirs.param_type_by(p, sym.span.end, index)).collect(), sym.span.end)
            }
            CalleeAt::Installed { .. } | CalleeAt::Root(_) => return None,
        };
        let params = taken.into_iter().cloned().collect();
        Some(SignatureInfo { name: name.to_string(), params, body_end, param_types: Some(types) })
    }

    /// The owners the call's keys may be declared under: the declared
    /// callable's own input first — an inherited method's keys are its
    /// declaring class's — then the input the call names, under which a
    /// framework declares a class's constructor keys.
    pub fn owners(&self, origin: &FileAnalysis, index: Option<&dyn CrossFileLookup>, place: Option<u32>) -> Vec<HashKeyOwner> {
        let slot = self.slot_at(origin, index, place);
        let declared = match self.at.as_ref() {
            Some(CalleeAt::Here(id)) => Some(HashKeyOwner::input_of(origin.symbol(*id), &origin.namespace_ranges)),
            Some(CalleeAt::There(at)) => index.and_then(|idx| {
                let fa = idx.symbols_present(&at.module);
                Some(HashKeyOwner::input_of(at.symbol(&fa)?, &fa.namespace_ranges))
            }),
            Some(CalleeAt::Installed { .. } | CalleeAt::Root(_)) | None => None,
        };
        let mut out: Vec<HashKeyOwner> = declared.into_iter().map(|o| o.with_slot(slot)).collect();
        let input = self.input.clone().with_slot(slot);
        if !out.contains(&input) {
            out.push(input);
        }
        out
    }

    /// The owner of a key the call passes: its names, or for a key in the
    /// hash literal at `place`, the parameter that argument binds.
    pub fn input_at(&self, origin: &FileAnalysis, index: Option<&dyn CrossFileLookup>, place: Option<u32>) -> HashKeyOwner {
        self.input.clone().with_slot(self.slot_at(origin, index, place))
    }

    /// The keys a call may write in the hash literal it passes at
    /// `place`, or by name for `None`: the parameter's keys where that
    /// argument binds one, else the call's [`labels`](Self::labels).
    pub fn labels_at(&self, origin: &FileAnalysis, index: Option<&dyn CrossFileLookup>, place: Option<u32>) -> Vec<String> {
        if self.slot_at(origin, index, place) == InputSlot::Named {
            return self.labels(origin, index);
        }
        let mut out: Vec<String> = Vec::new();
        for (_, def) in self.key_defs(origin, index, place) {
            if !out.contains(&def.name) {
                out.push(def.name);
            }
        }
        out
    }

    /// Where the callee's names begin among a call's values
    /// (`names_start`): `Some(None)` when it takes none, `None` when its
    /// parameters are not stated.
    pub fn names_start(&self, origin: &FileAnalysis, index: Option<&dyn CrossFileLookup>) -> Option<Option<usize>> {
        if let Some(CalleeAt::Installed { names_at }) = self.at {
            return names_at.map(|n| Some(n as usize));
        }
        self.params(origin, index).and_then(|params| names_start(&params, self.receiver))
    }

    fn slot_at(&self, origin: &FileAnalysis, index: Option<&dyn CrossFileLookup>, place: Option<u32>) -> InputSlot {
        let Some(place) = place else { return InputSlot::Named };
        match self.params(origin, index) {
            Some(params) => slot_at_place(&params, self.receiver, place),
            None => InputSlot::Named,
        }
    }

    /// The files whose key declarations the call's keys may name, the
    /// callee's own first: `None` is the asking file. The class the call
    /// names reaches its files too.
    pub fn key_homes(&self, index: Option<&dyn CrossFileLookup>) -> Vec<Option<Arc<CachedModule>>> {
        let mut homes = match &self.at {
            Some(CalleeAt::There(at)) => vec![Some(at.module.clone()), None],
            _ => vec![None],
        };
        if let (Some(idx), HashKeyOwner::Input { package: Some(p), .. }) = (index, &self.input) {
            for c in idx.visible_def_candidates(p, Acquire::Land) {
                if !homes.iter().flatten().any(|h| h.path == c.path) {
                    homes.push(Some(c));
                }
            }
        }
        homes
    }

    /// Every key declaration the call's keys may name, with the file
    /// holding it (`None` the asking file), the callee's own first.
    pub fn key_defs(
        &self,
        origin: &FileAnalysis,
        index: Option<&dyn CrossFileLookup>,
        place: Option<u32>,
    ) -> Vec<(Option<Arc<CachedModule>>, Symbol)> {
        let owners = self.owners(origin, index, place);
        let mut out = Vec::new();
        for home in self.key_homes(index) {
            let fa = match (&home, index) {
                (Some(m), Some(idx)) => idx.symbols_present(m),
                (None, _) => {
                    out.extend(owners.iter().flat_map(|o| origin.hash_key_defs_for_owner(o)).map(|d| (None, d.clone())));
                    continue;
                }
                (Some(_), None) => continue,
            };
            out.extend(owners.iter().flat_map(|o| fa.hash_key_defs_for_owner(o)).map(|d| (home.clone(), d.clone())));
        }
        out
    }

    /// The keys a call may pass, in declaration order: each parameter
    /// the callee takes by name, then each key its owners declare that
    /// no parameter refuses — a key a collecting parameter reads, a
    /// constructor key a framework declares. A parameter taken only by
    /// place mints a key no call may pass.
    pub fn labels(&self, origin: &FileAnalysis, index: Option<&dyn CrossFileLookup>) -> Vec<String> {
        let params = self.params(origin, index).unwrap_or_default();
        let mut out: Vec<String> = params.iter().filter_map(ParamInfo::label).map(str::to_string).collect();
        // A parameter taken only by place is spelled as the key it mints.
        let refused = |k: &str| params.iter().any(|p| p.label().is_none() && !p.pass.is_rest() && p.name == k);
        for (_, def) in self.key_defs(origin, index, None) {
            if !refused(&def.name) && !out.contains(&def.name) {
                out.push(def.name);
            }
        }
        out
    }
}

/// Whether `module` has a callable `name` to bring, its own or one it hands
/// on. `None` where nothing read says: no file of the module is held, or it
/// lists names the source does not fix.
pub(crate) fn module_has_callable(index: &dyn CrossFileLookup, module: &str, name: &str) -> Option<bool> {
    if declared_in_package(index, module, name).is_some() || declaring_package(index, module, name).is_some() {
        return Some(true);
    }
    let exports = index.exports_of(module)?;
    match exports.exports(name) {
        true => Some(true),
        false => (!exports.has_unread()).then_some(false),
    }
}

/// Whether `import` lists the name of one of Perl's own functions as a word
/// for its `import` to read (`use overload 'int' => …`), so a call of it is
/// still Perl's.
pub(super) fn lists_no_sub(import: &ScopedImport<'_>, name: &str, index: &dyn CrossFileLookup) -> bool {
    crate::model::builtins::is_builtin(name)
        && import.explicit(name).is_some_and(|s| !s.keyword && module_has_callable(index, &import.module_name, s.remote()) == Some(false))
}

impl FileAnalysis {
    /// The callable `call` runs, and the owner of the keys it passes by
    /// name. A call of a name that constructs a class runs its
    /// constructor; a free function call runs the declaration its name
    /// resolves to — this file's, an imported one under its own name, or
    /// the one the index files under the name's identity; a member call
    /// runs what its receiver's MRO dispatches it to. `None` when the
    /// call has no single callee (a union receiver reaches one per arm);
    /// an open receiver's one class (`Foo|…`) is hoped to be the one.
    pub fn callee_of(&self, call: &Ref, index: Option<&dyn CrossFileLookup>) -> Option<Callee> {
        self.callee_by(call, index, |name, scope, pinned| self.elsewhere_callee(name, scope, pinned, index))
    }

    /// `callee_of`, with `elsewhere` for the one step that asks other files
    /// what a bare name runs (`elsewhere_callee`).
    pub(super) fn callee_by(
        &self,
        call: &Ref,
        index: Option<&dyn CrossFileLookup>,
        elsewhere: impl FnOnce(&str, ImportScope<'_>, Option<&str>) -> Option<Callee>,
    ) -> Option<Callee> {
        // A value call reaches the callable its operand holds; so does a
        // call by a name that holds one (python's `g = lambda …; g(…)`).
        if matches!(call.kind, RefKind::Variable) {
            return self.held_callee(call, index);
        }
        // A dispatch call runs the handler registered under its name.
        if let (RefKind::DispatchCall { .. }, Some(key)) = (&call.kind, call.handler_key()) {
            return Some(self.handler_callee(key, index));
        }
        let kind = self.resolved_kind(call, index);
        // A bare word that calls nothing has no callee.
        if matches!(kind, RefKind::Bareword) {
            return None;
        }
        if !matches!(kind, RefKind::FunctionCall) {
            let class = self.class_answering(call, index, ReceiverPolicy::Edge)?;
            let receiver = Some(self.names().receiver);
            return self.member_callee(call, &class, index).map(|c| Callee { receiver, ..c });
        }
        if let Some(held) = self.held_callee(call, index) {
            return Some(held);
        }
        if let Some(sub) = call.held_sub() {
            return Some(self.callee_here(self.symbol(sub)));
        }
        if let Some(class) = self.class_named_by_call(call, index) {
            return self.constructor_callee(&class, index);
        }
        if self.names().use_map_sep().is_some() {
            if let Some(sym) = self.free_name_symbol(call) {
                return Some(self.callee_here(sym));
            }
            if let (Some(idx), Some(table)) = (index, call.free_name_table()) {
                let (decls, _) = callee_declarations(idx, table, &self.free_name_identities(call), &self.pack.names, self.free_name_lookup());
                if let Some(d) = decls.into_iter().next() {
                    return Some(callee_there(idx, d.at));
                }
            }
        }
        let name = call.unqualified_target_name(self.names());
        // A qualified token names its package; a bare one is this file's
        // sub, else what an import binds the name to — under the name the
        // exporter declares it by, which `-as` may differ from.
        let qualified = split_qualified(&call.target_name, self.names()).0.is_some();
        if let (true, Some(package)) = (qualified, call.resolved_package()) {
            return Some(self.packaged_callee(package, name, index));
        }
        if let Some(sym) = self.run_here(self.bare_callables(name, call.span.start).filter(|_| !call.runs_builtin()), index) {
            return Some(self.callee_here(sym));
        }
        Some(
            elsewhere(name, self.import_scope_at(call.span.start), call.resolved_package())
                .unwrap_or_else(|| Callee { input: HashKeyOwner::named_input(None, name), at: None, receiver: None }),
        )
    }

    /// What a bare call of `name` in `scope` runs where this file declares no
    /// sub of the name: what an import brings, else the package `pinned` by
    /// the build, else the package's own in another file. Reads only what a
    /// stripped copy keeps.
    pub(crate) fn elsewhere_callee(&self, name: &str, scope: ImportScope<'_>, pinned: Option<&str>, index: Option<&dyn CrossFileLookup>) -> Option<Callee> {
        if let Some((module, remote)) = index.and_then(|idx| self.imported_callable(name, scope, idx)) {
            return Some(self.packaged_callee(&module, &remote, index));
        }
        // A keyword a `use` installed runs the module's: `has` is Moo's.
        if let Some((module, keyword)) = self.imports.keyword(scope, name) {
            let place = Some(CalleeAt::Installed { names_at: keyword.names_at });
            return Some(Callee { input: HashKeyOwner::named_input(Some(module.to_string()), name), at: place, receiver: None });
        }
        if let Some(package) = pinned {
            return Some(self.packaged_callee(package, name, index));
        }
        if let Some((package, declared)) = self.package_callable(name, scope, index) {
            return Some(self.packaged_callee(&package, &declared, index));
        }
        None
    }

    /// The handler registered on `owner` as `name`: this file's first
    /// registration, else the first another file holds.
    fn handler_callee(&self, key: HandlerKey<'_>, index: Option<&dyn CrossFileLookup>) -> Callee {
        let (owner, name) = (key.owner, key.name);
        let input = HashKeyOwner::Handler { owner: Box::new(owner.clone()), name: name.into(), slot: InputSlot::Named };
        // A handler that runs a named callable is called as that callable.
        let runs = |s: &Symbol| match &s.detail {
            SymbolDetail::Handler { runs: Some(runs), .. } => match &**runs {
                HashKeyOwner::Input { package: Some(p), name, .. } => Some((p.to_string(), name.to_string())),
                _ => None,
            },
            _ => None,
        };
        if let Some(sym) = self.handler_for(key, index) {
            if let Some((package, callable)) = runs(sym) {
                return self.packaged_callee(&package, &callable, index);
            }
            return Callee { input, at: Some(CalleeAt::Here(sym.id)), receiver: None };
        }
        let there = index.and_then(|idx| {
            idx.modules_with_symbol(name).into_iter().find_map(|module| {
                idx.visible_def_candidates(&module, Acquire::Land).into_iter().find_map(|cached| {
                    let there = idx.symbols_present(&cached);
                    let found = there.symbols().named(key.name).find(|s| handler_answers_in(idx, &cached, &there, s, key)).map(|s| (Declared::new(&cached, &there, s), runs(s)));
                    found
                })
            })
        });
        match there {
            Some((_, Some((package, callable)))) => self.packaged_callee(&package, &callable, index),
            Some((at, None)) => Callee { input, at: Some(CalleeAt::There(at)), receiver: None },
            None => Callee { input, at: None, receiver: None },
        }
    }

    /// The callable the value named by the call's token holds there.
    fn held_callee(&self, call: &Ref, index: Option<&dyn CrossFileLookup>) -> Option<Callee> {
        let held = self.variable_top(&call.target_name, crate::model::witnesses::ReadPoint::position(call.span.start), index)?;
        match held.held_callable()? {
            HeldCallable::Written(held) => match self.witnesses.here(held) {
                Some(sub) => Some(self.callee_here(self.symbol(sub))),
                None => written_elsewhere(held, index?),
            },
            HeldCallable::Named { package, name } => Some(self.packaged_callee(package, name, index)),
        }
    }

    /// Every dispatch call that says where it writes its handler's
    /// arguments, with that region.
    pub fn handler_regions(&self) -> impl Iterator<Item = (&Ref, HandlerRegion)> + '_ {
        self.refs.every().filter_map(|r| match &r.kind {
            RefKind::DispatchCall { args: Some(region), .. } => Some((r, *region)),
            _ => None,
        })
    }

    /// The callee of the call a key is passed to.
    pub fn arg_key_callee(&self, key: &Ref, index: Option<&dyn CrossFileLookup>) -> Option<Callee> {
        self.callee_of(self.passed_key_call(key, index)?, index)
    }

    /// The call a key argument passes its key to. A flat candidate the
    /// build recorded by its place is a key only from where the callee's
    /// names begin, every other value from there
    /// (`sub exception { my ($self, $msg, %o) = @_ }`: in
    /// `$self->exception("msg", got => 1)` `got` is a key, `"msg"` is not).
    /// A callee whose stated parameters are all reached by place takes no
    /// keys; one that states none, or that nothing names, takes its names
    /// from the first value.
    pub fn passed_key_call(&self, key: &Ref, index: Option<&dyn CrossFileLookup>) -> Option<&Ref> {
        let crate::model::witnesses::RefIdx(i) = key.arg_key_call()?;
        let call = self.refs.get(i as usize)?;
        if let Some(arg) = key.arg_key_arg() {
            let names_at = self.names_at(call, index)?;
            if !arg.as_read(|span| self.list_values_at(span, index)).is_key(names_at) {
                return None;
            }
        }
        Some(call)
    }

    /// The value at which `call`'s callee takes names; `None` for a callee
    /// that takes none.
    fn names_at(&self, call: &Ref, index: Option<&dyn CrossFileLookup>) -> Option<u32> {
        self.stated_names_at(call, index).unwrap_or(Some(0))
    }

    /// `names_at` where the callee is known and says; `None` where its
    /// names may begin anywhere.
    fn stated_names_at(&self, call: &Ref, index: Option<&dyn CrossFileLookup>) -> Option<Option<u32>> {
        let start = self.callee_of(call, index)?.names_start(self, index)?;
        Some(start.map(|k| k as u32))
    }

    /// How many values the expression at `span` gives in an argument list;
    /// one where its type is unknown.
    ///
    /// Read whole: a slot whose write never finishes may be missing, and
    /// that moves the count.
    fn list_values_at(&self, span: Span, index: Option<&dyn CrossFileLookup>) -> crate::model::file_analysis::ListValues {
        self.expr_type_whole(span, index)
            .map_or(crate::model::file_analysis::ListValues::Exactly(1), |t| t.list_values())
    }

    /// Calls among a call's arguments whose values move the key/value
    /// pairs the code was written with: a key that reads as one with each
    /// argument call giving one value is no key, or no longer decidable,
    /// with each giving what it returns (`get_two(), caller => 1`). One
    /// entry per call, at the first key it moves.
    ///
    /// Where nothing says at which value the callee's names begin, a call
    /// beside the pairs may as well be a pair or more of its own
    /// (`$es->search(where(), size => 5)`), so only one written as a key's
    /// value (`size => count()`) moves them.
    pub fn misread_pairs(&self, index: Option<&dyn CrossFileLookup>) -> Vec<MisreadPairs> {
        let mut out: Vec<MisreadPairs> = Vec::new();
        for key in self.refs.every() {
            let Some(arg) = key.arg_key_arg() else { continue };
            if arg.as_one.is_empty() {
                continue;
            }
            let Some(crate::model::witnesses::RefIdx(i)) = key.arg_key_call() else { continue };
            let Some(call) = self.refs.get(i as usize) else { continue };
            let stated = self.stated_names_at(call, index);
            let Some(names_at) = stated.unwrap_or(Some(0)) else { continue };
            if !arg.is_key(names_at) {
                continue;
            }
            let mut values = Vec::new();
            let read = arg.as_read(|span| {
                let v = self.list_values_at(span, index);
                values.push((span, v));
                v
            });
            if read.is_key(names_at) || arg.keeps_pairs(|span| self.list_values_at(span, index)) {
                continue;
            }
            let moves = |span: Span| stated.is_some() || arg.as_one.iter().any(|c| c.span == span && c.after_arrow);
            let Some(&(span, values)) =
                values.iter().find(|(span, v)| *v != crate::model::file_analysis::ListValues::Exactly(1) && moves(*span))
            else {
                continue;
            };
            if out.iter().any(|m| m.span == span) {
                continue;
            }
            out.push(MisreadPairs { span, values, key: key.target_name.to_string() });
        }
        out
    }

    /// The callee of the call whose callee token starts at `at` — a
    /// cursor-time site that names its call by position.
    pub fn callee_at(&self, at: Point, index: Option<&dyn CrossFileLookup>) -> Option<Callee> {
        self.callee_of(self.call_named_at(at)?, index)
    }

    /// What each callable the call at `at` may run takes, under the `name`
    /// the call writes: one, or one per class its receiver may be.
    pub fn signatures_at(&self, at: Point, name: &str, index: Option<&dyn CrossFileLookup>) -> Vec<SignatureInfo> {
        let Some(call) = self.call_named_at(at) else { return Vec::new() };
        let callees = match self.callee_of(call, index) {
            Some(callee) => {
                let others = self.other_free_declarations(call, index);
                let there = index.into_iter().flat_map(|idx| others.iter().map(move |at| callee_there(idx, at.clone())));
                std::iter::once(callee).chain(there).collect()
            }
            None if matches!(call.kind, RefKind::MethodCall { .. }) => {
                let classes = self.receiver_classes(call, index, ReceiverPolicy::Edge);
                let receiver = Some(self.names().receiver);
                let on = |class: &str| self.member_callee(call, class, index).map(|c| Callee { receiver, ..c });
                self.classes_answering(call, &classes, index).into_iter().filter_map(on).collect()
            }
            None => Vec::new(),
        };
        callees.iter().filter_map(|c| c.signature(name, self, index)).collect()
    }

    fn call_named_at(&self, at: Point) -> Option<&Ref> {
        self.refs().every().find(|r| match &r.kind {
            RefKind::FunctionCall | RefKind::Variable => r.span.start == at,
            RefKind::MethodCall { method_name_span, .. } => method_name_span.start == at || r.span.start == at,
            _ => false,
        })
    }

    fn callee_here(&self, sym: &Symbol) -> Callee {
        Callee { input: HashKeyOwner::input_of(sym, &self.namespace_ranges), at: Some(CalleeAt::Here(sym.id)), receiver: None }
    }

    /// `package`'s `name`: declared here, else where the index says it is.
    pub(super) fn packaged_callee(&self, package: &str, name: &str, index: Option<&dyn CrossFileLookup>) -> Callee {
        if let Some(sym) = self.run_here(self.symbols.callables_in(name, Some(package)), index) {
            return self.callee_here(sym);
        }
        let there = index.and_then(|idx| {
            let at = declaration_of(idx, package, name)?;
            states_params(idx, &at).then_some(at)
        });
        match there {
            // The callable's own package owns its keys: a re-exported
            // sub's is the module that declares it.
            Some(at) => Callee { input: HashKeyOwner::named_input(at.package.clone(), name), at: Some(CalleeAt::There(at)), receiver: None },
            None => Callee { input: HashKeyOwner::named_input(Some(package.to_string()), name), at: None, receiver: None },
        }
    }

    /// The member `call` runs on `class`.
    fn member_callee(&self, call: &Ref, class: &str, index: Option<&dyn CrossFileLookup>) -> Option<Callee> {
        Some(self.callee_on(class, self.called_member(call, class, index)?, index))
    }

    /// The constructor a construction of `class` runs.
    fn constructor_callee(&self, class: &str, index: Option<&dyn CrossFileLookup>) -> Option<Callee> {
        Some(self.callee_on(class, self.constructor_run(class, index)?, index))
    }

    fn callee_on(&self, class: &str, member: CalledMember<'_>, index: Option<&dyn CrossFileLookup>) -> Callee {
        let (name, at) = match member {
            CalledMember::Named(name) => {
                let at = self.member_at(class, &name, index);
                (name.into_owned(), at)
            }
            CalledMember::Root(member) => (member.name.to_string(), Some(CalleeAt::Root(member))),
        };
        Callee { input: HashKeyOwner::named_input(Some(class.to_string()), name), at, receiver: None }
    }

    pub(super) fn member_at(&self, class: &str, member: &str, index: Option<&dyn CrossFileLookup>) -> Option<CalleeAt> {
        match self.method_run_by(self.resolve_method_in_ancestors(class, member, index)?, index) {
            MethodResolution::Local { sym_id, .. } => Some(CalleeAt::Here(sym_id)),
            MethodResolution::Root { member, .. } => Some(CalleeAt::Root(member)),
            MethodResolution::CrossFile { at, .. } => at.filter(|at| index.is_some_and(|idx| states_params(idx, at))).map(CalleeAt::There),
        }
    }

    /// The module a bare call of `name` at `at` imports it from, and the
    /// name it is declared under there: the package's own `use`s, later
    /// wins, each binding what `ScopedImport::binds` says (a bare
    /// `use M` its exports, a `-as` rename its local name to the remote
    /// one). A split exporter's surface lives across its candidates. A
    /// keyword the `use` installed is declared nowhere, so it answers none.
    pub(crate) fn imported_callable(&self, name: &str, scope: ImportScope<'_>, index: &dyn CrossFileLookup) -> Option<(String, String)> {
        self.imports.in_scope(scope).rev().find_map(|import| {
            if import.explicit(name).is_some_and(|s| s.keyword) || lists_no_sub(&import, name, index) {
                return None;
            }
            import.binds_through(name, index).map(|remote| (import.module_name.clone(), remote))
        })
    }

    /// What the package a bare call at `at` is written in gives `name`,
    /// whichever files fill it: its own declaration, else what another file
    /// of it imports. The package that declares it, and the name there.
    pub(crate) fn package_callable(&self, name: &str, scope: ImportScope<'_>, index: Option<&dyn CrossFileLookup>) -> Option<(String, String)> {
        // The namespace a free name binds in, never an enclosing class: a
        // bare call in a method body names no method.
        let package = scope.package();
        if package.is_empty() {
            return None;
        }
        if self.declares_callable(package, name, index) {
            return Some((package.to_string(), name.to_string()));
        }
        // A keyword has no sub behind it for the call to reach.
        index?.imported_elsewhere(package, name).filter(|s| !s.keyword).map(|s| (s.module, s.remote))
    }

    /// The `use` at `at` that explains `name`: the last one that brings it,
    /// as Perl lets a later import replace an earlier, else one whose module
    /// exports it and that leaves it out. With it, the name the module
    /// declares it under.
    pub fn import_of(&self, name: &str, at: Point, index: &dyn CrossFileLookup) -> Option<(ScopedImport<'_>, String, ImportResolution)> {
        let mut listed = None;
        for import in self.imports.in_scope(self.import_scope_at(at)).rev() {
            if lists_no_sub(&import, name, index) {
                continue;
            }
            let exports = index.exports_of(&import.module_name);
            match import.resolve(name, exports.as_deref()) {
                Some((ImportResolution::Brought, remote)) => return Some((import, remote.to_string(), ImportResolution::Brought)),
                Some((verdict, remote)) => listed = Some((import, remote.to_string(), verdict)),
                None => {}
            }
        }
        listed
    }

    /// The kind `r` is read as where calls are asked for: a bare word that
    /// calls is the `FunctionCall` it would be written with parentheses,
    /// a string passed to a method that takes a class there is the
    /// `PackageRef` it would be in `use parent`, and every other ref is its
    /// own kind. A bare word that calls nothing stays a `Bareword`, which no
    /// call reader matches, and a string passed to another class's method a
    /// `ClassArg`, which no class reader does.
    pub fn resolved_kind<'r>(&self, r: &'r Ref, index: Option<&dyn CrossFileLookup>) -> &'r RefKind {
        static FUNCTION_CALL: RefKind = RefKind::FunctionCall;
        static PACKAGE_REF: RefKind = RefKind::PackageRef;
        match r.kind {
            RefKind::Bareword if self.bareword_calls(r, index) => &FUNCTION_CALL,
            RefKind::ClassArg if self.passes_a_class(r, index) => &PACKAGE_REF,
            _ => &r.kind,
        }
    }

    /// Whether the call `r` is an argument of runs a method that takes a class
    /// there: its receiver is of a class that has it.
    fn passes_a_class(&self, r: &Ref, index: Option<&dyn CrossFileLookup>) -> bool {
        let Some((crate::model::witnesses::RefIdx(call), of)) = r.class_arg() else { return false };
        let receiver = self.receiver_classes(&self.refs[call as usize], index, ReceiverPolicy::Edge);
        self.any_isa(&receiver, of.iter().map(String::as_str), index)
    }

    /// Whether one of the classes a receiver may be is one of `targets`, or
    /// under it. Each class is under Perl's `UNIVERSAL`, and a receiver
    /// nothing types is of no class.
    fn any_isa<'t>(
        &self,
        receiver: &super::ReceiverClasses,
        targets: impl Iterator<Item = &'t str> + Clone,
        index: Option<&dyn CrossFileLookup>,
    ) -> bool {
        receiver.anywhere().any(|class| targets.clone().any(|target| self.class_isa(class, target, index)))
    }

    /// What the class written at `place` of a call at `at` becomes to the
    /// package there, where the place takes one at all; `None` where it does
    /// not. What the cursor asks of a call no ref exists for yet, as
    /// `Builder::name_call_classes` answers it for a written one.
    pub fn takes_a_class(
        &self,
        table: &ClassTable,
        called: &Called,
        place: &super::ArgPlace,
        at: Point,
        index: Option<&dyn CrossFileLookup>,
    ) -> Option<Inherits> {
        match called {
            Called::Method { name, receiver } => {
                let name = split_qualified(name, self.names()).1;
                let of: Vec<&str> = table.of_method(name).filter(|(p, _)| p.admits(place)).map(|(_, class)| class).collect();
                let any = of.iter().any(|class| crate::model::conventions::is_universal_class(class))
                    || !of.is_empty() && self.any_isa(&self.written_receiver_classes(Some(receiver), index), of.iter().copied(), index);
                any.then_some(Inherits::No)
            }
            Called::Sub(name) => {
                let own = split_qualified(name, self.names()).0.is_none() && self.bare_callables(name, at).next().is_some();
                let callees = self.imports.callees(self.import_scope_at(at), name, self.names());
                let mut taken = callees.into_iter().filter(|_| !own).flat_map(|(package, name)| table.of_sub(package, name));
                taken.find(|(p, _)| p.admits(place)).map(|(_, inherits)| inherits)
            }
        }
    }

    /// Whether `r` is a free function call: one written as a call, or a
    /// bare word whose name resolves to a callable.
    pub fn is_function_call(&self, r: &Ref, index: Option<&dyn CrossFileLookup>) -> bool {
        matches!(self.resolved_kind(r, index), RefKind::FunctionCall)
    }

    /// Whether the bare word `r` calls something: a callable the package
    /// its name resolves into declares before it, one imported into the
    /// package it is written in, or a keyword a `use` installed there.
    /// Perl decides a bare word as it compiles it, so only what is
    /// declared or imported by then counts.
    fn bareword_calls(&self, r: &Ref, index: Option<&dyn CrossFileLookup>) -> bool {
        let name = r.unqualified_target_name(self.names());
        let at = r.span.start;
        if let Some(package) = r.resolved_package() {
            if self.declares_callable_before(package, name, at, index) {
                return true;
            }
            if split_qualified(&r.target_name, self.names()).0.is_some() {
                return false;
            }
        }
        let scope = self.import_scope_at(at);
        if self.imports.binding(scope, name).is_some() || self.imports.keyword(scope, name).is_some() {
            return true;
        }
        if index.is_some_and(|idx| self.imported_callable(name, scope, idx).is_some()) {
            return true;
        }
        let package = scope.package();
        !package.is_empty()
            && (self.declares_callable_before(package, name, at, index)
                || index.is_some_and(|idx| idx.imported_elsewhere(package, name).is_some()))
    }

    /// Whether `package` declares a callable `name` that a bare word at `at`
    /// sees. This file's declaration, where it holds one, counts only once
    /// it is complete (`sub f { f }` does not see `f`); one only another
    /// file holds counts wherever it stands.
    fn declares_callable_before(&self, package: &str, name: &str, at: Point, index: Option<&dyn CrossFileLookup>) -> bool {
        let mut here = self.symbols.callables_in(name, Some(package)).peekable();
        if here.peek().is_some() {
            return here.any(|s| s.span.end <= at);
        }
        self.declares_callable(package, name, index)
    }

    /// Whether `package` declares a callable `name`, here or in a file the
    /// index holds.
    pub(super) fn declares_callable(&self, package: &str, name: &str, index: Option<&dyn CrossFileLookup>) -> bool {
        self.symbols.callables_in(name, Some(package)).next().is_some() || index.is_some_and(|idx| !idx.declaring_files(package, name).is_empty())
    }
}

fn callee_there(index: &dyn CrossFileLookup, at: Declared) -> Callee {
    let fa = index.symbols_present(&at.module);
    let input = at.symbol(&fa).map_or_else(|| HashKeyOwner::named_input(None, ""), |s| HashKeyOwner::input_of(s, &fa.namespace_ranges));
    Callee { input, at: Some(CalleeAt::There(at)), receiver: None }
}

/// Whether the declaration says how it is called.
fn states_params(index: &dyn CrossFileLookup, at: &Declared) -> bool {
    at.symbol(&index.symbols_present(&at.module)).is_some_and(|s| matches!(s.detail, SymbolDetail::Sub { .. }))
}

/// An argument call whose values move the pairs after it
/// (`FileAnalysis::misread_pairs`).
#[derive(Debug, Clone, PartialEq)]
pub struct MisreadPairs {
    /// The call.
    pub span: Span,
    /// What it gives.
    pub values: crate::model::file_analysis::ListValues,
    /// The first key it moves.
    pub key: String,
}
