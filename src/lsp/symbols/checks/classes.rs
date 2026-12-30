//! The checks on what a package takes from another, and on a sub defined
//! twice.

use super::inputs::{HidingImports, ParentUses, Redefined, RoleNeeds};
use super::*;
use crate::model::file_analysis::{ContractGives, ContractNeed};
use crate::model::witnesses::RefRep;

pub(super) fn sub_defined_again(redefined: &Redefined, out: &mut Findings) {
    for (sub, next) in &redefined.0 {
        let line = next.selection_span.start.row + 1;
        out.with(sub.selection_span, format!("this '{}' never runs: line {line} defines it again", sub.name), |f| f.unnecessary());
    }
}

/// One finding per place that gives the value, worded from the parent's side:
/// what its code does with the result, then what this hands it.
pub(super) fn override_breaks_parent(uses: &ParentUses, out: &mut Findings) {
    for b in &uses.breaches {
        let caller = format!("{}::{}", b.caller.class, b.caller.method);
        let does = match b.needs {
            ContractNeed::Object => format!("{caller} calls a method on what {} returns", b.method),
            ContractNeed::Reference(rep) => {
                let rep = match rep {
                    RefRep::Hash => "a hash",
                    RefRep::Array => "an array",
                    RefRep::Code => "a code reference",
                };
                format!("{caller} uses what {} returns as {rep}", b.method)
            }
        };
        let gives = uses.gives(b);
        let message = match &b.provider {
            None => format!("{does} (`{}`), but this {gives}", b.value),
            Some(p) => format!("{does} (`{}`), but in {} it comes from {p}, where it {gives}", b.value, b.class),
        };
        let related = b.caller.path.as_ref().and_then(|p| Url::from_file_path(p).ok()).map(|uri| {
            vec![DiagnosticRelatedInformation {
                location: Location { uri, range: span_to_range(b.caller.site) },
                message: format!("{caller} uses it here"),
            }]
        });
        let undef = matches!(b.gives, ContractGives::Undef { .. });
        for at in &b.at {
            out.with(*at, message.clone(), |f| {
                let f = f.with_related(related.clone());
                if undef { f.at_severity(DiagnosticSeverity::HINT) } else { f }
            });
        }
    }
}

pub(super) fn import_hides_method(hiding: &HidingImports, out: &mut Findings) {
    for (h, span) in &hiding.0 {
        out.at(*span, format!(
            "'{name}' imported from {} hides the method {}::{name}: calling it on {} runs the import",
            h.module, h.hidden_on, h.package, name = h.name,
        ));
    }
}

/// Perl dies when it composes the class (`docs/adr/role-contracts.md`).
pub(super) fn role_requires_unfulfilled(needs: &RoleNeeds, out: &mut Findings) {
    for (need, span) in &needs.0 {
        out.at(*span, format!("role {} requires '{}'; {} does not provide it", need.role, need.name, need.package));
    }
}
