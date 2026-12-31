//! The checks on PHP, Python, C and C++.

use super::inputs::{ArrowUses, MemberWrites, MovedReads, UndeclaredNames};
use super::Findings;
use crate::model::file_analysis::{NameTable, Namesakes};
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
pub(super) fn resolved_by_widening(names: &UndeclaredNames, out: &mut Findings) {
    for w in &names.0 {
        if let Some(stand_in) = &w.stands_in {
            out.at(w.span, format!("nothing indexed declares `{}`; resolved by its leaf to `{stand_in}`", w.named));
        }
    }
}

/// `new Odrer` and `instanceof Odrer` alike: a class test on a name nothing
/// declares never holds.
pub(super) fn unresolved_class(names: &UndeclaredNames, out: &mut Findings) {
    unresolved(names, NameTable::Class, "class", out);
}

pub(super) fn unresolved_function(names: &UndeclaredNames, out: &mut Findings) {
    unresolved(names, NameTable::Function, "function", out);
}

/// Less than a warning where only a comment names it, and where it may be
/// another name made at run time for the one it shares its own with (php's
/// `class_alias`, Laravel's `\DB`).
fn unresolved(names: &UndeclaredNames, table: NameTable, kind: &str, out: &mut Findings) {
    for w in names.0.iter().filter(|w| w.table == table && w.stands_in.is_none()) {
        let made = w.global && w.namesakes != Namesakes::None;
        let message = match &w.namesakes {
            Namesakes::One(other) => format!("nothing declares the {kind} `{}`; there is a `{other}`", w.named),
            Namesakes::None | Namesakes::Several => format!("nothing declares the {kind} `{}`", w.named),
        };
        out.with(w.span, message, |f| match w.in_comment || made {
            true => f.at_severity(DiagnosticSeverity::INFORMATION),
            false => f,
        });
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
