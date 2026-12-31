//! `@import.*`: import statements, and the module argument of an import
//! CALL (R's `library()`/`source()`, CMake's `include()`), which callees
//! the document's own predicate picks.

use super::*;
use crate::model::file_analysis::{FileLoad, ImportBinding, ImportPrefix, ImportReach};

pub(super) fn handle(st: &mut ExtractState, e: &Event) {
    match e.cap {
        // One import row either way; the spellings differ in what the
        // document claims about the token, which the registry reads.
        Capture::Import(ImportCap::Path) => {
            st.out.import_sites.push((e.text.to_string(), e.span()));
            st.out.imports.push(e.text.to_string());
        }
        Capture::Import(ImportCap::File) => {
            if let Some(Payload::Spelled(path)) = e.payload.as_deref().filter(|p| matches!(p, Payload::Spelled(path) if path.names_a_file())) {
                st.out.file_loads.push(FileLoad { path: path.clone(), package: None, span: e.span(), runs: Default::default() });
            }
        }
        Capture::Import(ImportCap::Name) => name_row(st, e),
        Capture::Import(ImportCap::All) => {
            let sep = st.pack.names.use_map_sep();
            if let Some(module) = sep.and_then(|sep| module_prefix(st, e.match_id, sep)).filter(|m| !m.is_empty()) {
                push_import(st, &module);
                st.out.reexport_modules.push(module);
            }
        }
        Capture::Import(ImportCap::Module) => push_import(st, &e.text),
        // The statement anchors its pattern; its name carries the meaning.
        // A prefix, a level and an alias are read through their import
        // name, and a call's argument once every row is in.
        Capture::Import(
            ImportCap::Statement
            | ImportCap::Prefix
            | ImportCap::Relative
            | ImportCap::Alias
            | ImportCap::Arg
            | ImportCap::Function
            | ImportCap::Constant,
        ) => {}
        _ => {}
    }
}

/// An imported name's row, spanning the name token. Under a use-map it is
/// a `UseRow` of the parts as written — the group clause's prefix and the
/// name's own qualifier are its namespace, the name's last segment its
/// leaf, the alias what it is bound under, the table the match names —
/// so nothing downstream splits a joined name back apart. Elsewhere the
/// name as written is the row. Only a class row names a module the file
/// uses: a function or a constant is no class to load.
fn name_row(st: &mut ExtractState, e: &Event) {
    let names = &st.pack.names;
    let Some(sep) = names.use_map_sep() else {
        st.out.import_sites.push((e.text.to_string(), e.span()));
        st.out.imports.push(e.text.to_string());
        return;
    };
    let (qualifier, leaf) =
        crate::model::conventions::split_qualified(e.text.trim_start_matches(sep), names);
    let prefix = module_prefix(st, e.match_id, sep);
    let namespace = match (prefix.as_deref(), qualifier) {
        (Some(p), Some(q)) => crate::model::conventions::join_qualified(p, q, sep),
        (p, q) => p.or(q).unwrap_or("").to_string(),
    };
    // the enclosing scope; `bind_reach` narrows it to the namespace
    // section once every section's end is known
    let mut reach = st.out.scopes[st.cur_scope.0 as usize].span;
    if names.imports.reach == ImportReach::FromImport {
        reach.start = e.span().start;
    }
    use crate::model::file_analysis::NameTable;
    let in_match = |cap: ImportCap| st.adorned.in_match(e.match_id, Capture::Import(cap));
    let table = match (in_match(ImportCap::Function), in_match(ImportCap::Constant)) {
        (Some(_), _) => Some(NameTable::Function),
        (None, Some(_)) => Some(NameTable::Constant),
        (None, None) => (names.imports.binds != ImportBinding::ModuleMember).then_some(NameTable::Class),
    };
    let alias = in_match(ImportCap::Alias).map(|a| a.text.to_string());
    // Only a top-level row is a member of the module: an import inside a
    // function binds a local of that call.
    let member = match (names.imports.binds, st.file_module, st.cur_scope) {
        (ImportBinding::ModuleMember, Some(m), ScopeId(0)) => Some(crate::model::file_analysis::QualifiedName {
            namespace: m.segments.iter().fold(String::new(), |ns, seg| crate::model::conventions::join_qualified(&ns, seg, sep)),
            leaf: alias.clone().unwrap_or_else(|| leaf.to_string()),
        }),
        _ => None,
    };
    let row = crate::model::file_analysis::UseRow {
        span: e.span(),
        name: crate::model::file_analysis::QualifiedName { namespace, leaf: leaf.to_string() },
        alias,
        reach,
        table,
        member,
        arm: st.adorned.around(e).map(|a| &st.adorned.events()[a]).find(|a| matches!(a.cap, Capture::Ctl(c) if c.is_arm())).map(Event::span),
    };
    if row.binds_in(NameTable::Class) {
        push_import(st, &row.name.identity(sep));
    }
    st.out.use_rows.push(row);
}

fn push_import(st: &mut ExtractState, module: &str) {
    if !st.out.imports.iter().any(|m| m == module) {
        st.out.imports.push(module.to_string());
    }
}

/// The namespace a match's module prefix names, if it has one. A relative
/// import's level (`@import.relative`) is the language's to define: under
/// `PackageRelative` it climbs from the file's own package, one level up
/// per separator past the first (`from ..x import C` in `pkg.sub.mod` is
/// `pkg.x`). A prefix's own leading separator is absolute (`use
/// \A\B\{C}`).
fn module_prefix(st: &ExtractState, match_id: usize, sep: &str) -> Option<String> {
    let ad = st.adorned;
    let written = ad.in_match(match_id, Capture::Import(ImportCap::Prefix)).map(|p| p.text.trim_start_matches(sep));
    let levels = ad.in_match(match_id, Capture::Import(ImportCap::Relative)).map(|r| r.text.matches(sep).count());
    match (st.pack.names.imports.prefix, levels) {
        (ImportPrefix::PackageRelative, Some(levels)) => {
            let package = st.file_module.as_ref().map(|m| m.package()).unwrap_or_default();
            let base = &package[..package.len().saturating_sub(levels.saturating_sub(1))];
            Some(
                base.iter()
                    .map(String::as_str)
                    .chain(written.filter(|w| !w.is_empty()))
                    .fold(String::new(), |ns, seg| crate::model::conventions::join_qualified(&ns, seg, sep)),
            )
        }
        _ => written.map(str::to_string),
    }
}

/// Each row binds in its scope AND its namespace section, whichever is
/// narrower: `namespace A; use X\M;` reaches to the next `namespace`, a
/// row in a braced namespace to its closing brace.
pub(super) fn bind_reach(st: &mut ExtractState) {
    let sections = &st.out.namespace_ranges;
    for row in st.out.use_rows.iter_mut() {
        if let Some(sec) = sections.at(row.span.start) {
            row.reach.start = row.reach.start.max(sec.span.start);
            row.reach.end = row.reach.end.min(sec.span.end);
        }
    }
}

/// Import-call arguments → imports, the module as written, in match order.
pub(super) fn finish(st: &mut ExtractState) {
    for arg in st.adorned.by_match().filter(|e| e.cap == Capture::Import(ImportCap::Arg)) {
        if !st.out.imports.iter().any(|i| *i == arg.text) {
            st.out.imports.push(arg.text.to_string());
        }
    }
}
