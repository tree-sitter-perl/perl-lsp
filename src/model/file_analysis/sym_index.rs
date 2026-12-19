//! Raw symbol/ref index accessors over the tables' rebuilt lookups (the
//! symbol name/scope indices, the ref name index, and the
//! linkage-visibility gate they share with cross-file registration).

use super::*;

impl FileAnalysis {
    /// Find all symbols with a given name.
    pub fn symbols_named(&self, name: &str) -> &[SymbolId] {
        self.symbols.named(name)
    }

    /// The bodied callable this file defines for `sym`, a bodiless
    /// declaration (`sub NAME;`), in the same package. `None` when `sym`
    /// is no declaration or nothing here defines it. The in-file half of
    /// the declaration rule; `prefer_definitions` is the half across hits.
    pub fn definition_of_declaration(&self, sym: &Symbol) -> Option<&Symbol> {
        if !sym.flags.contains(SymbolFlags::BODILESS) {
            return None;
        }
        self.bodied_callable(&sym.name, sym.package.as_deref())
    }

    /// The callable `name` this file defines with a body in `package`.
    pub fn bodied_callable(&self, name: &str, package: Option<&str>) -> Option<&Symbol> {
        self.symbols_named(name).iter().map(|&sid| self.symbol(sid)).find(|d| {
            !d.flags.contains(SymbolFlags::BODILESS)
                && matches!(d.kind, SymKind::Sub | SymKind::Method)
                && d.package.as_deref() == package
        })
    }

    /// The symbols a listing (outline, completion, workspace/symbol) shows:
    /// every symbol, in source order, except a declaration this file also
    /// defines.
    pub fn listed_symbols(&self) -> impl Iterator<Item = &Symbol> {
        self.symbols.iter().filter(|s| self.definition_of_declaration(s).is_none())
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
        let mut method_fallback = None;
        for &sid in self.symbols_named(name) {
            let sym = self.symbol(sid);
            if sym.package.as_deref() != resolved_package {
                continue;
            }
            match sym.kind {
                SymKind::Sub => return Some(sid),
                SymKind::Method if method_fallback.is_none() => method_fallback = Some(sid),
                _ => {}
            }
        }
        method_fallback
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

    /// Indexes (into `refs()`) of every ref whose `match_key` is `key`, in
    /// ref order — the in-file half of the relational narrowing. A key
    /// spelled through `name_match_key` retrieves everything any matcher
    /// arm could match for that name (see `RefTable::by_key`).
    pub fn ref_indices_keyed(&self, key: &str) -> &[usize] {
        self.refs.by_key(key)
    }

    /// Find all refs that resolve to a specific symbol.
    #[allow(dead_code)]
    pub fn refs_to(&self, target: SymbolId) -> Vec<&Ref> {
        self.refs.iter()
            .filter(|r| r.resolved_symbol() == Some(target))
            .collect()
    }

    /// Find all hash key accesses/definitions for a given owner.
    #[allow(dead_code)]
    pub fn hash_keys_for_owner(&self, owner: &HashKeyOwner) -> Vec<&Ref> {
        self.refs.iter()
            .filter(|r| r.hash_key_owner() == Some(owner))
            .collect()
    }

    /// Find all hash key definition symbols for a given owner.
    pub fn hash_key_defs_for_owner(&self, owner: &HashKeyOwner) -> Vec<&Symbol> {
        self.symbols.iter()
            .filter(|s| {
                if let SymbolDetail::HashKeyDef { owner: ref o, .. } = s.detail {
                    o.found_by(owner)
                } else {
                    false
                }
            })
            .collect()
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
