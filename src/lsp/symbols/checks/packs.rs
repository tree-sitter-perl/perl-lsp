//! The checks on PHP, Python, C and C++.

use super::inputs::{ArrowUses, MemberWrites, MovedReads, WidenedNames};
use super::Findings;
use tower_lsp::lsp_types::DiagnosticSeverity;

/// One operator for another. The quick fix reads the right one back.
pub(super) fn member_access_operator(uses: &ArrowUses, out: &mut Findings) {
    for m in &uses.swapped {
        let (right, written) = (m.expected.as_str(), m.typed.as_str());
        out.with(m.op_span, format!("use `{right}` here — the receiver's type requires it (you wrote `{written}`)"), |f| {
            f.with_data(Some(serde_json::json!({ "operator": right })))
        });
    }
}

/// What no swap mends: `OP** p; p->m` has to be `(*p)->m`.
pub(super) fn member_access_peel(uses: &ArrowUses, out: &mut Findings) {
    for p in &uses.too_deep {
        out.at(p.op_span, format!(
            "receiver is {}-level indirect — a single `.`/`->` can't reach its members; dereference first: `{}->`",
            p.depth, p.wrap,
        ));
    }
}

/// On by default, because every verb acts on the guess it tells of.
pub(super) fn resolved_by_widening(names: &WidenedNames, out: &mut Findings) {
    for w in &names.0 {
        out.at(w.span, format!("nothing indexed declares `{}`; resolved by its leaf to `{}`", w.named, w.resolved));
    }
}

/// A write that fails at run time every time warns. A write-once member its
/// own class sets outside a constructor is bad form, a hint.
pub(super) fn readonly_write(writes: &MemberWrites, out: &mut Findings) {
    use crate::model::file_analysis::MisplacedWriteKind;
    for w in &writes.0 {
        let (member, classes) = (&w.member, w.classes.join(" or "));
        match w.kind {
            MisplacedWriteKind::AlreadySet => out.at(w.span, format!("readonly property `{member}` of {classes} is already set here")),
            MisplacedWriteKind::OutsideClass => out.at(w.span, format!("`{member}` of {classes} cannot be set from outside {classes}")),
            MisplacedWriteKind::OutsideFamily => {
                out.at(w.span, format!("`{member}` of {classes} cannot be set from outside {classes} or a subclass"))
            }
            MisplacedWriteKind::OutsideConstructor => {
                out.with(w.span, format!("readonly property `{member}` of {classes} is set outside the constructor"), |f| {
                    f.at_severity(DiagnosticSeverity::HINT)
                })
            }
        }
    }
}

/// Off by default: it sees straight-line moves of a local and nothing past
/// them (`docs/adr/use-after-move.md`).
pub(super) fn use_after_move(reads: &MovedReads, out: &mut Findings) {
    for (name, span) in &reads.0 {
        out.at(*span, format!("use of `{name}` after `std::move` (moved-from state)"));
    }
}
