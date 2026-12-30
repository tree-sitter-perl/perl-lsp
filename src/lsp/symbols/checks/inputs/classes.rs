//! What a file's packages take from each other, and what they redefine.

use super::*;
use crate::model::file_analysis::{ContractBreach, HidingImport, Symbol, UnfulfilledRequire};
use std::collections::HashMap;

/// Each sub the same file defines again further down, with the definition
/// that wins: Perl compiles every one, an `if` around them or not, and keeps
/// the last.
pub(in super::super) struct Redefined<'a>(pub(in super::super) Vec<(&'a Symbol, &'a Symbol)>);

impl<'a> Redefined<'a> {
    pub(super) fn work_out(file: &'a File<'a>) -> Self {
        Redefined(file.analysis.subs_defined_again())
    }
}

/// Each method that returns what its parent's code cannot use.
pub(in super::super) struct ParentUses<'a> {
    pub(in super::super) breaches: Vec<ContractBreach>,
    analysis: &'a FileAnalysis,
}

impl<'a> ParentUses<'a> {
    pub(super) fn work_out(file: &'a File<'a>) -> Self {
        ParentUses { breaches: file.analysis.child_contract_breaches(Some(file.module_index)), analysis: file.analysis }
    }

    /// What the method gives, as a message says it.
    pub(in super::super) fn gives(&self, b: &ContractBreach) -> String {
        use crate::model::file_analysis::ContractGives;
        let _part = timings::check_part(Self::NAME);
        match (&b.gives, b.provider.is_some()) {
            (ContractGives::Undef { always: true }, _) => "is undef".to_string(),
            (ContractGives::Undef { always: false }, _) => "may be undef".to_string(),
            (ContractGives::Arms { arms, all: true }, _) | (ContractGives::Arms { arms, .. }, false) => format!("is {}", render_arms(self.analysis, arms)),
            (ContractGives::Arms { arms, all: false }, true) => format!("may be {}", render_arms(self.analysis, arms)),
        }
    }
}

/// Each import a method call finds ahead of the inherited method of its name,
/// at the word that brings it, or the `use` when none does.
pub(in super::super) struct HidingImports(pub(in super::super) Vec<(HidingImport, Span)>);

impl HidingImports {
    pub(super) fn work_out(file: &File) -> Self {
        let analysis = file.analysis;
        let place = |h: HidingImport| {
            let word = analysis.refs().inside(h.span).find(|r| r.target_name == h.name).map(|r| r.span);
            let span = word.unwrap_or(h.span);
            (h, span)
        };
        HidingImports(analysis.imports_hiding_methods(file.module_index).into_iter().map(place).collect())
    }
}

/// Each method a role requires that the package taking the role lacks, at the
/// `with`, or at the package's own name when no `with` is written (a raw
/// `@ISA` push).
pub(in super::super) struct RoleNeeds(pub(in super::super) Vec<(UnfulfilledRequire, Span)>);

impl RoleNeeds {
    pub(super) fn work_out(file: &File) -> Self {
        let analysis = file.analysis;
        let needs = analysis.unfulfilled_role_requires(Some(file.module_index));
        if needs.is_empty() {
            return RoleNeeds(Vec::new());
        }
        // The parent edge holds the identity, so a spelling resolves first.
        let mut taken: HashMap<(&str, String), Span> = HashMap::new();
        for r in analysis.refs().every().filter(|r| matches!(r.kind, RefKind::PackageRef)) {
            if let Some(package) = analysis.package_at(r.span.start) {
                taken.entry((package, analysis.spelled_identity(r))).or_insert(r.span);
            }
        }
        let place = |need: UnfulfilledRequire| {
            let with = taken.get(&(need.package.as_str(), need.via_parent.clone())).copied();
            let package = || analysis.symbols().named(&need.package).find(|s| matches!(s.kind, FaSymKind::Package | FaSymKind::Class));
            let span = with.or_else(|| package().map(|s| s.selection_span))?;
            Some((need, span))
        };
        RoleNeeds(needs.into_iter().filter_map(place).collect())
    }
}
