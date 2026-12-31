//! The use-map resolver: a file's `use` rows and its own namespace, folded
//! into ONE function from a class spelling as written to the class's
//! identity (its fully-qualified name). Every consumer of "what does this
//! spelling mean here" — the use-map visibility pins, the extraction pass
//! that mints class identities, hover's rendering — calls this rather than
//! re-deriving the head/alias/row/own-namespace ladder, so the rules cannot
//! drift between them.
//!
//! A row binds only where it was written: each carries its `reach`, and a
//! map is built FOR a site (`FileAnalysis::use_map_at`), seeing the rows
//! that reach it and the namespace in force there. Two namespace sections
//! of one file never read each other's rows.
//!
//! Pure `&str` over the pack lanes: no tree, no index. The separator is
//! the pack's declared one (`PackFacts::names`); a language whose
//! spellings are already identities (C's flat linkage) never builds one.
//! Rows and answers are (namespace, leaf) parts: the only strings split
//! here are written spellings, never an identity this code joined.

use super::{contains_point, lookup_chain, Nested, NameSpellings, NamespaceRange, Scope, ScopeId, Span, SymKind, Symbol};
use crate::model::conventions::join_qualified as join;
use serde::{Deserialize, Serialize};
use tree_sitter::Point;

/// A class name as the parts its producer holds — the namespace (the
/// global one is `""`) and the leaf. The joined identity is formed only
/// where a string key is needed (`identity`).
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct QualifiedName {
    pub namespace: String,
    pub leaf: String,
}

impl QualifiedName {
    pub fn new(namespace: &str, leaf: &str) -> Self {
        Self { namespace: namespace.to_string(), leaf: leaf.to_string() }
    }

    /// The fully-qualified name under `sep`.
    pub fn identity(&self, sep: &str) -> String {
        join(&self.namespace, &self.leaf, sep)
    }
}

/// One `use` row of a use-map language: the name it imports, the span of
/// its name token, the alias it is bound under (`use A\B as C`), the
/// region it binds in, and the table it binds in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UseRow {
    pub span: Span,
    pub name: QualifiedName,
    pub alias: Option<String>,
    /// Where the row binds, minted by the extractor from the scope and
    /// namespace section it was written in. A language whose imports bind
    /// only from the import onward narrows this span's start; consumers
    /// only ever ask `binds_at`.
    pub reach: Span,
    /// Which of the language's name tables the row binds in, as the
    /// document states it; `None` where the language has one table for
    /// every name, and the row binds whatever the name turns out to be
    /// (python's `from m import x`).
    pub table: Option<NameTable>,
    /// The member of the file's own module the row binds, where the
    /// language makes a top-level import one (`ImportBinding::ModuleMember`):
    /// another file names the imported entity by this name.
    #[serde(default)]
    pub member: Option<QualifiedName>,
    /// The innermost path of a branch or a `try` the row is written on
    /// (python's `try: from fast import loads` / `except ImportError: from
    /// slow import loads`): past it, the row may not have run. `None` where
    /// it has run wherever it reaches.
    #[serde(default)]
    pub arm: Option<Span>,
}

/// What a name of a module may be where the module does not declare it
/// (`FileAnalysis::member_named`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemberNames {
    pub names: Vec<String>,
    /// Any of `names` may be the one, and so may the module's own
    /// declaration; `false` where the first something declares is.
    pub any: bool,
}

/// Those of `rows`, which bind one name, that may be what it names at `site`
/// (past them all when `None`), in source order: from the last back to the
/// first that has run for certain.
fn may_bind<'r>(rows: impl DoubleEndedIterator<Item = &'r UseRow>, site: Option<Point>) -> Vec<&'r UseRow> {
    let mut found = Vec::new();
    for row in rows.rev() {
        found.push(row);
        if row.has_run_at(site) {
            break;
        }
    }
    found.reverse();
    found
}

/// What `rows` say `member` of the file's module may be.
pub fn member_rows(rows: &[UseRow], member: &str, sep: &str) -> MemberNames {
    let of = |r: &&UseRow| r.member.as_ref().is_some_and(|m| m.identity(sep) == member && m != &r.name);
    let found = may_bind(rows.iter().filter(of), None);
    MemberNames { any: found.iter().any(|r| r.arm.is_some()), names: found.iter().map(|r| r.name.identity(sep)).collect() }
}

impl UseRow {
    pub fn binds_at(&self, site: Point) -> bool {
        contains_point(&self.reach, site)
    }

    /// Whether the row has run for certain at `site`, one it reaches.
    fn has_run_at(&self, site: Option<Point>) -> bool {
        self.arm.is_none_or(|arm| site.is_some_and(|p| contains_point(&arm, p)))
    }

    /// Whether a spelling looked up in `table` meets the row.
    pub fn binds_in(&self, table: NameTable) -> bool {
        self.table.is_none_or(|t| t == table)
    }
}

/// The name table an import row binds in. A spelling is looked up in one
/// table, so a class alias and a function alias of the same spelling never
/// meet (php's `use A\f` beside `use function B\f`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
pub enum NameTable {
    /// Classes, and the namespaces a qualified spelling's head names.
    #[default]
    Class,
    /// Free functions (php's `use function`).
    Function,
    /// Free constants (php's `use const`).
    Constant,
}

/// A name a file is registered under, with the table of its language the
/// name binds in: `None` for one that binds in none (a Perl package that is
/// no class, a C++ variable).
pub type FiledName = (String, Option<NameTable>);

/// How a place in a file writes a name (`FileAnalysis::spelling_at`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpelledAt {
    /// As this, the file as it is.
    As(String),
    /// By its leaf, once an import binds it.
    Imported,
}

impl NameTable {
    /// Every table, classes first.
    pub const ALL: [NameTable; 3] = [NameTable::Class, NameTable::Function, NameTable::Constant];

    /// The table a declaration of `sym` binds its name in.
    pub fn of(sym: &Symbol) -> Option<NameTable> {
        match sym.kind {
            _ if sym.flags.contains(super::SymbolFlags::ANONYMOUS) => None,
            SymKind::Class => Some(NameTable::Class),
            _ if sym.is_free_constant() => Some(NameTable::Constant),
            SymKind::Sub => Some(NameTable::Function),
            _ => None,
        }
    }

    /// Does `sym`, of a language that spells names as `names` says, bind in
    /// this table? A class in the class table; in the function table, a
    /// function, and where values share its names
    /// (`NameSpellings::values_share_function_names`) one a call can name (a
    /// function pointer, an enumerator); in the constant table, a free
    /// constant.
    pub fn holds(self, sym: &Symbol, names: &super::NameSpellings) -> bool {
        match self {
            NameTable::Class => sym.kind == SymKind::Class,
            NameTable::Function if sym.is_free_constant() => false,
            NameTable::Function => {
                sym.kind == SymKind::Sub
                    || names.values_share_function_names() && matches!(sym.kind, SymKind::Variable | SymKind::Enumerator)
            }
            NameTable::Constant => sym.is_free_constant(),
        }
    }

    /// May `sym`, filed under another namespace, stand in for a reference
    /// of this table that nothing indexed declares? Only a declaration of
    /// the table's own kind: a function for a call, never a value a call
    /// can merely name.
    pub fn widens_to(self, sym: &Symbol) -> bool {
        match self {
            NameTable::Function => sym.kind == SymKind::Sub,
            NameTable::Class => sym.kind == SymKind::Class,
            NameTable::Constant => sym.is_free_constant(),
        }
    }
}

/// The row of `rows` whose name token covers `span`: a token written inside
/// an import row names that row's import, whatever the rows around it say.
pub fn row_covering<'r>(rows: &'r [UseRow], span: &Span) -> Option<&'r UseRow> {
    rows.iter().find(|row| super::pack_facts::span_within(span, &row.span))
}

/// The classes a file declares, asked by the scope each is declared
/// directly in — what the scope step of a resolution reads.
pub trait ScopeClasses {
    fn declares_in(&self, scope: ScopeId, identity: &str) -> bool;
}

impl ScopeClasses for super::SymbolTable {
    fn declares_in(&self, scope: ScopeId, identity: &str) -> bool {
        self.types_named(identity).any(|s| s.scope == scope)
    }
}

/// Where a bare head is looked up before the rows: the site's lookup
/// chain (`lookup_chain`), each scope on it offering the classes declared
/// directly in it under its own package — the classes nested in a class
/// whose body the site's code can see (`Inner` in `class Outer:`'s body
/// is `Outer.Inner`).
#[derive(Clone, Copy)]
pub struct ScopeStep<'a> {
    pub scopes: &'a [Scope],
    /// The scope the spelling is written in.
    pub from: ScopeId,
    pub classes: &'a dyn ScopeClasses,
}

impl ScopeStep<'_> {
    fn member_class(&self, head: &str, sep: &str) -> Option<QualifiedName> {
        lookup_chain(self.scopes, self.from).scopes().find_map(|id| {
            let owner = self.scopes[id.0 as usize].package.as_deref()?;
            let nested = QualifiedName::new(owner, head);
            self.classes.declares_in(id, &nested.identity(sep)).then_some(nested)
        })
    }
}

impl std::fmt::Debug for ScopeStep<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ScopeStep").field(&self.from).finish()
    }
}

/// One file's name-resolution context for class spellings, as seen from
/// one site.
#[derive(Debug, Clone, Copy)]
pub struct UseMap<'a> {
    /// The file's `use` rows (`PackFacts::use_rows`).
    pub rows: &'a [UseRow],
    /// The scopes the site's code sees, consulted first.
    pub scope_step: Option<ScopeStep<'a>>,
    /// The namespace in force at the site.
    pub own_namespace: Option<&'a str>,
    /// The namespace separator the spellings use (`PackFacts::names`).
    pub sep: &'a str,
    /// Where the spelling being resolved is written; only rows that reach
    /// it bind. `None` is the whole-file view the per-origin visibility
    /// pins fold, which has no single site.
    pub site: Option<Point>,
}

impl<'a> UseMap<'a> {
    /// The map a spelling written at `site` resolves through: the scopes
    /// the site's code sees, the rows that reach it, the section in force
    /// there. `None` for a language whose spellings are identities as
    /// written.
    pub fn at(
        rows: &'a [UseRow],
        sections: &'a Nested<NamespaceRange>,
        scopes: &'a Nested<Scope>,
        names: &'a NameSpellings,
        site: Point,
        classes: &'a dyn ScopeClasses,
    ) -> Option<Self> {
        Self::seen_from(rows, sections, scopes, names, site, scopes.at(site).map(|s| s.id), classes)
    }

    /// `at`, for a spelling whose scope is in hand — a reference's, which
    /// extraction minted with it.
    pub fn in_scope(
        rows: &'a [UseRow],
        sections: &'a Nested<NamespaceRange>,
        scopes: &'a Nested<Scope>,
        names: &'a NameSpellings,
        site: Point,
        from: ScopeId,
        classes: &'a dyn ScopeClasses,
    ) -> Option<Self> {
        Self::seen_from(rows, sections, scopes, names, site, Some(from), classes)
    }

    fn seen_from(
        rows: &'a [UseRow],
        sections: &'a Nested<NamespaceRange>,
        scopes: &'a Nested<Scope>,
        names: &'a NameSpellings,
        site: Point,
        from: Option<ScopeId>,
        classes: &'a dyn ScopeClasses,
    ) -> Option<Self> {
        Some(UseMap {
            rows,
            scope_step: from.map(|from| ScopeStep { scopes, from, classes }),
            own_namespace: sections.at(site)
                .map(|s| s.namespace.as_str())
                .filter(|ns| !ns.is_empty()),
            sep: names.use_map_sep()?,
            site: Some(site),
        })
    }

    /// The class `written` names in this file. An absolute spelling
    /// (leading separator) names itself; otherwise the HEAD segment
    /// resolves — an alias to what it aliases, an imported leaf to its row,
    /// anything else into the file's own namespace (a file with no
    /// namespace resolves it globally) — and the rest of the spelling hangs
    /// off that. `Foo` under `namespace App` is `App\Foo`; `P\Promise`
    /// under `use GuzzleHttp\Promise as P` is `GuzzleHttp\Promise\Promise`;
    /// `Psr7\Utils` under `use GuzzleHttp\Psr7` is `GuzzleHttp\Psr7\Utils`.
    ///
    /// The answer is the class the FILE claims; whether a class of that
    /// name exists is the index's question, never this one's.
    pub fn resolve(&self, written: &str) -> QualifiedName {
        match written.rsplit_once(self.sep) {
            Some((prefix, leaf)) => self.resolve_in(prefix, leaf),
            None => self.bind(written),
        }
    }

    /// `leaf` written under the qualifier `prefix`, both as written:
    /// absolute when `prefix` opens with the separator, the global
    /// namespace when it is empty (`\Exception`), otherwise its head
    /// segment resolves like a bare spelling.
    pub fn resolve_in(&self, prefix: &str, leaf: &str) -> QualifiedName {
        let sep = self.sep;
        let namespace = match prefix.strip_prefix(sep) {
            Some(abs) => abs.to_string(),
            None if prefix.is_empty() => String::new(),
            None => match prefix.split_once(sep) {
                Some((head, rest)) => join(&self.bind(head).identity(sep), rest, sep),
                None => self.bind(prefix).identity(sep),
            },
        };
        QualifiedName { namespace, leaf: leaf.to_string() }
    }

    /// The class a single bare segment names: a class nested in a class
    /// whose body the site sees first (`ScopeStep`), then a class row's
    /// binding, then the file's own namespace.
    fn bind(&self, head: &str) -> QualifiedName {
        if let Some(nested) = self.scope_step.and_then(|step| step.member_class(head, self.sep)) {
            return nested;
        }
        self.row_binding(NameTable::Class, head)
            .unwrap_or_else(|| QualifiedName::new(self.own_namespace.unwrap_or(""), head))
    }

    /// The name a row of `table` that reaches the site binds `head` to: an
    /// alias, then an unaliased row's leaf — a row bound under an alias
    /// binds the alias, never its leaf (`use A\Event as ScriptEvent` leaves
    /// `Event` to the file's own namespace).
    fn row_binding(&self, table: NameTable, head: &str) -> Option<QualifiedName> {
        self.rows_binding(table, head).first().map(|r| r.name.clone())
    }

    /// Every row `row_binding` picks from: more than one, or one that may not
    /// have run, where the name was imported on a path of a branch.
    fn rows_binding(&self, table: NameTable, head: &str) -> Vec<&'a UseRow> {
        let rows = || self.rows.iter().filter(|r| r.binds_in(table) && self.site.is_none_or(|p| r.binds_at(p)));
        let aliased = may_bind(rows().filter(|r| r.alias.as_deref() == Some(head)), self.site);
        match aliased.is_empty() {
            false => aliased,
            true => may_bind(rows().filter(|r| r.alias.is_none() && r.name.leaf == head), self.site),
        }
    }

    /// Whether a row of `table` that reaches the site binds a bare `leaf`.
    pub fn binds(&self, table: NameTable, leaf: &str) -> bool {
        self.row_binding(table, leaf).is_some()
    }

    /// The name a row of `table` that reaches the site gives `name`: its
    /// alias, or its leaf.
    pub fn bound_as(&self, table: NameTable, name: &QualifiedName) -> Option<&'a str> {
        let row = self.rows.iter().find(|r| r.binds_in(table) && r.name == *name && self.site.is_none_or(|p| r.binds_at(p)))?;
        Some(row.alias.as_deref().unwrap_or(&row.name.leaf))
    }

    /// The names a bare `leaf` looked up in `table` may denote, first one
    /// first.
    pub fn ladder(&self, table: NameTable, leaf: &str, lookup: crate::model::conventions::FreeNameLookup) -> Vec<QualifiedName> {
        match table {
            NameTable::Class => vec![self.resolve(leaf)],
            _ => self.free_name_ladder(table, leaf, lookup),
        }
    }

    /// The names a function or constant spelling may denote, in the order
    /// the language looks them up. A qualified spelling names one, resolved
    /// like a class spelling (its head through the class table: a namespace
    /// alias is a class row); a bare one a row of `table` binds names that
    /// row's; any other bare one is the language's `FreeNameLookup` — the
    /// global name, or the namespace in force first and then the global
    /// one, whichever is declared.
    pub fn free_name_ladder(
        &self,
        table: NameTable,
        written: &str,
        lookup: crate::model::conventions::FreeNameLookup,
    ) -> Vec<QualifiedName> {
        use crate::model::conventions::FreeNameLookup;
        if written.contains(self.sep) {
            return vec![self.resolve(written)];
        }
        let bound = self.rows_binding(table, written);
        match bound[..] {
            [] => {}
            [row] if row.has_run_at(self.site) => return vec![row.name.clone()],
            // Which one ran is not known here: the name is the module's own,
            // which `MemberNames` says what may be.
            [row, ..] => return vec![row.member.as_ref().unwrap_or(&row.name).clone()],
        }
        let global = QualifiedName::new("", written);
        match (lookup, self.own_namespace) {
            (FreeNameLookup::NamespaceThenGlobal | FreeNameLookup::Module, Some(own)) => vec![QualifiedName::new(own, written), global],
            _ => vec![global],
        }
    }
}
