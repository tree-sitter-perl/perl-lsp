//! Raw symbol/ref index accessors over the tables' rebuilt lookups (the
//! symbol name/scope indices, the ref name index, and the
//! linkage-visibility gate they share with cross-file registration).

use super::*;

impl FileAnalysis {
    /// Find all symbols with a given name.
    pub fn symbols_named(&self, name: &str) -> FoundSymbols<'_> {
        self.symbols.named(name)
    }

    /// Everything class `cls` holds under `name` in this file.
    pub fn named_in_class(&self, name: &str, cls: &str) -> Vec<&Symbol> {
        self.with_unpackaged(self.symbols.named_in(name, Some(cls)), self.symbols.named_in(name, None), cls)
    }

    /// The subs and methods class `cls` holds as `name` in this file.
    pub fn callables_in_class(&self, name: &str, cls: &str) -> Vec<&Symbol> {
        self.with_unpackaged(self.symbols.callables_in(name, Some(cls)), self.symbols.callables_in(name, None), cls)
    }

    /// The constructors class `cls` declares in this file.
    pub fn constructors_in_class(&self, cls: &str) -> Vec<&Symbol> {
        self.with_unpackaged(self.symbols.constructors_in(Some(cls)), self.symbols.constructors_in(None), cls)
    }

    /// `own`, and those of `unpackaged` whose scope says they are `cls`'s
    /// (`symbol_in_class`).
    fn with_unpackaged<'a>(
        &self,
        own: impl Iterator<Item = &'a Symbol>,
        unpackaged: impl Iterator<Item = &'a Symbol>,
        cls: &str,
    ) -> Vec<&'a Symbol> {
        let mut found: Vec<&Symbol> = own.chain(unpackaged.filter(|s| self.symbol_in_class(s.id, cls))).collect();
        found.sort_unstable_by_key(|s| (s.flags.stands_behind(), s.id));
        found
    }

    /// The instance slot `cls` holds as `name` (`slot_class_of`).
    pub fn slot_named(&self, name: &str, cls: &str) -> Option<&Symbol> {
        self.symbols.slots_of(name, cls).find(|s| self.slot_class_of(s).is_some())
    }

    /// The sub of this file the free call `r` runs.
    pub(super) fn called_here(&self, r: &Ref, index: Option<&dyn CrossFileLookup>) -> Option<SymbolId> {
        r.held_sub().or_else(|| self.callable_run_here(r.unqualified_target_name(self.names()), self.call_package(r, index).as_deref(), index))
    }

    /// The callable this file defines with a body for `sym`, a bodiless
    /// declaration (`sub NAME;`), in the same package. `None` when `sym`
    /// is no declaration or nothing here defines it. The in-file half of
    /// the declaration rule; `prefer_definitions` is the half across hits.
    pub fn definition_of_declaration(&self, sym: &Symbol) -> Option<&Symbol> {
        if !sym.flags.contains(SymbolFlags::BODILESS) {
            return None;
        }
        // A name's callables come with the one that answers for it first, and a
        // declaration never does where a definition exists.
        self.symbols.callables_in(&sym.name, sym.package.as_deref()).next().filter(|s| !s.flags.contains(SymbolFlags::BODILESS))
    }

    /// The definition another file holds of `sym`, a callable this file only
    /// declares: what a `use` here brings its package under that name, else
    /// what the package has by any other file. `None` when `sym` has a body
    /// or nothing found defines it.
    pub fn defined_elsewhere(&self, sym: &Symbol, index: Option<&dyn CrossFileLookup>) -> Option<Declared> {
        let index = index.filter(|_| sym.flags.contains(SymbolFlags::BODILESS))?;
        let package = sym.package.as_deref().or(self.names().root_package.as_deref()).unwrap_or_default();
        let imported = self.imported_callable(&sym.name, ImportScope::in_package(package), index);
        let defined = |package: &str, name: &str| declaration_of(index, package, name).filter(|at| !at.is_bodiless());
        imported.and_then(|(module, remote)| defined(&module, &remote)).or_else(|| defined(package, &sym.name))
    }

    /// The first of `found`, callables of this file by one name, unless this
    /// file only declares it and another defines it: a call runs that one.
    pub(super) fn run_here<'s>(&'s self, mut found: impl Iterator<Item = &'s Symbol>, index: Option<&dyn CrossFileLookup>) -> Option<&'s Symbol> {
        found.next().filter(|s| self.defined_elsewhere(s, index).is_none())
    }

    /// The local callable a call of `package`'s `name` runs
    /// (`package_scoped_callable`, `run_here`).
    pub(super) fn callable_run_here(&self, name: &str, package: Option<&str>, index: Option<&dyn CrossFileLookup>) -> Option<SymbolId> {
        let held = self.package_scoped_callable(name, package).map(|id| self.symbol(id));
        self.run_here(held.into_iter(), index).map(|s| s.id)
    }

    /// The symbols a listing (outline, completion, workspace/symbol) shows:
    /// every symbol except a declaration this file also defines.
    pub fn listed_symbols(&self) -> impl Iterator<Item = &Symbol> {
        self.symbols.every().filter(|s| self.definition_of_declaration(s).is_none())
    }

    /// The local callable a package-scoped `FunctionCall` targets: the
    /// Sub/Method whose `package` equals `resolved_package`, keyed by the
    /// call's unqualified tail (symbols are stored under the bare name).
    /// A free function (`Sub`) is preferred; a class `Method` is the
    /// fallback so an implicit-`this` sibling call — a bare `foo()` inside a
    /// method body whose `resolved_package` the model pinned to the enclosing
    /// class — lands on the member. This is C++ name lookup: the member wins
    /// over a same-named free function INSIDE the class body (the pin only
    /// happens there), but a name with no member in that package leaves the
    /// `Sub` path untouched, so a free-function-only call still resolves free.
    pub(super) fn package_scoped_callable(&self, name: &str, resolved_package: Option<&str>) -> Option<SymbolId> {
        let here = || self.symbols.callables_in(name, resolved_package);
        here().find(|s| s.kind == SymKind::Sub).or_else(|| here().next()).map(|s| s.id)
    }

    /// A variable whose value outlives one run of the code that reads it,
    /// so code this run does not follow may set it: one another file names
    /// (`is_linkage_visible`: a module's global, a file-scope variable) or
    /// a static one (a class's static property, a function's static
    /// local). A constant is set once, where it is declared.
    pub fn is_stored(&self, sym: &Symbol) -> bool {
        if sym.flags.intersects(SymbolFlags::CONSTANT | SymbolFlags::MACRO) {
            return false;
        }
        match sym.kind {
            SymKind::Variable => sym.flags.contains(SymbolFlags::STATIC) || self.is_linkage_visible(sym),
            SymKind::Field => sym.flags.contains(SymbolFlags::STATIC),
            _ => false,
        }
    }

    /// The C-linkage "everything exported" test: is `sym` part of this
    /// file's cross-file surface? Types (class/struct/typedef), functions,
    /// and FILE-SCOPE values (globals, object-like macros, enum constants).
    /// A file-scope value is a Variable whose scope is the file — locals
    /// (function-scoped) and struct/namespace members (their own body
    /// scope) are excluded by scope alone. A C enum constant leaks to file
    /// scope yet carries its parent enum as a *type* `package` (for hover);
    /// that annotation must NOT hide it, so key off scope, not package.
    /// Shared by cross-file registration (`ModuleIndex::register_symbols`)
    /// and include-closure completion gathering, so "resolvable" and
    /// "offered" never drift apart. A def the pack named for it
    /// (`ANONYMOUS`: an anonymous class, union or sub) has no spelling
    /// another file could write, so it is never part of the surface.
    pub fn is_linkage_visible(&self, sym: &Symbol) -> bool {
        if sym.flags.contains(SymbolFlags::ANONYMOUS) {
            return false;
        }
        // A free constant binds in its namespace's table wherever its
        // declaration is written: a braced namespace's body, the function
        // that calls `define`.
        if super::NameTable::Constant.holds(sym) {
            return true;
        }
        match sym.kind {
            SymKind::Class | SymKind::Sub => true,
            // An anonymous-enum constant leaks to file scope the same way an
            // unqualified global does; a NAMED enum's constants leak to the
            // enum's own enclosing scope (also File for a top-level enum) —
            // either way the File-scope gate is the same test as Variable.
            SymKind::Variable | SymKind::Enumerator => self
                .scopes
                .iter()
                .find(|s| s.id == sym.scope)
                .is_some_and(|s| matches!(s.kind, ScopeKind::File)),
            _ => false,
        }
    }

    /// The key another file names linkage-visible `sym` by: a free function
    /// or constant of a language that files its free names under their
    /// namespace (`FreeNameLookup::NamespaceThenGlobal`) is its namespace
    /// and name joined (`Lib\helper`, `Lib\LIMIT`), as a class's name
    /// already is its identity; every other symbol is its name.
    pub fn linkage_identity<'s>(&self, sym: &'s Symbol) -> std::borrow::Cow<'s, str> {
        use crate::model::conventions::FreeNameLookup;
        let free = sym.kind == SymKind::Sub || super::NameTable::Constant.holds(sym);
        match (&sym.package, self.pack.names.use_map_sep()) {
            (Some(ns), Some(sep))
                if free
                    && crate::model::conventions::conventions_of(&self.language).free_names
                        == FreeNameLookup::NamespaceThenGlobal =>
            {
                std::borrow::Cow::Owned(crate::model::conventions::join_qualified(ns, &sym.name, sep))
            }
            _ => std::borrow::Cow::Borrowed(&sym.name),
        }
    }

    /// The symbols `linkage_identity` files under `identity`.
    pub fn filed_as<'s, 'i>(&'s self, identity: &'i str) -> impl Iterator<Item = &'s Symbol> + use<'s, 'i> {
        let leaf = name_match_key(identity, self.names());
        let whole = (leaf != identity).then(|| self.symbols.named(identity));
        self.symbols
            .named(&leaf)
            .chain(whole.into_iter().flatten())
            .filter(move |s| self.linkage_identity(s) == identity)
    }

    /// Indexes (into `refs()`) of every ref whose `match_key` is `key`, in
    /// ref order — the in-file half of the relational narrowing. A key
    /// spelled through `name_match_key` retrieves everything any matcher
    /// arm could match for that name (see `RefTable::by_key`).
    pub fn ref_indices_keyed(&self, key: &str) -> &[usize] {
        self.refs.by_key(key)
    }

    /// The defs of the key `name` a lookup of `owner`'s keys finds.
    pub fn key_defs_named<'s, 'q>(&'s self, name: &str, owner: &'q HashKeyOwner) -> impl Iterator<Item = &'s Symbol> + use<'s, 'q> {
        self.symbols.keys_named(name).filter(move |s| matches!(&s.detail, SymbolDetail::HashKeyDef { owner: o, .. } if o.found_by(owner)))
    }

    /// The refs a matcher comparing whole names or their last segments could
    /// match to `name`, in ref order.
    pub fn refs_named(&self, name: &str) -> Found<'_, Ref, usize> {
        self.refs.found(self.refs.by_key(&name_match_key(name, self.names())))
    }

    /// The places this file reads or writes a key called `name`.
    pub fn key_refs_named<'s, 'q>(&'s self, name: &'q str) -> impl Iterator<Item = &'s Ref> + use<'s, 'q> {
        self.refs_named(name).filter(move |r| r.target_name == name && matches!(r.kind, RefKind::HashKeyAccess { .. }))
    }

    /// Find all hash key definition symbols for a given owner.
    pub fn hash_key_defs_for_owner(&self, owner: &HashKeyOwner) -> Vec<&Symbol> {
        self.symbols.keys_of(owner).collect()
    }

    /// The first handler of `key` this file registers.
    pub fn handler_for(&self, key: HandlerKey<'_>, module_index: Option<&dyn CrossFileLookup>) -> Option<&Symbol> {
        self.handlers_for(key, module_index).next()
    }

    /// Every handler of `key` this file registers, as declared.
    pub fn handlers_for<'s, 'q>(&'s self, key: HandlerKey<'q>, module_index: Option<&'q dyn CrossFileLookup>) -> impl Iterator<Item = &'s Symbol> + use<'s, 'q> {
        self.symbols.named(key.name).filter(move |s| self.handler_answers(s, key, module_index))
    }

}

/// The declaration rule across a set of hits (`definition_of_declaration`
/// is the in-file half). A bodiless declaration (`sub NAME;`) is dropped
/// when another hit defines the same callable with a body, and kept when
/// nothing does. `hits` pairs each hit with whether it is bodiless;
/// `callable` names a callable hit by `(package, name)`, `None` for any
/// other kind.
pub fn prefer_definitions<T>(hits: &mut Vec<(T, bool)>, callable: impl Fn(&T) -> Option<(Option<&str>, &str)>) {
    let defined: std::collections::HashSet<(Option<String>, String)> = hits
        .iter()
        .filter(|(_, bodiless)| !bodiless)
        .filter_map(|(h, _)| callable(h).map(|(p, n)| (p.map(str::to_string), n.to_string())))
        .collect();
    if defined.is_empty() {
        return;
    }
    hits.retain(|(h, bodiless)| {
        !bodiless || callable(h).is_none_or(|(p, n)| !defined.contains(&(p.map(str::to_string), n.to_string())))
    });
}
