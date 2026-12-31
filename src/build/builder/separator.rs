//! Where a handle is read whole: `local $/; <$fh>` gives one string where a
//! list is asked, and `<$fh>` alone a string per line.

use super::*;
use crate::model::conventions::{Sigil, RECORD_SEPARATOR};

/// A write of the record separator: the body it stands in, where, and
/// whether it leaves undef there.
pub(super) struct SeparatorWrite {
    body: crate::cst::NodeId,
    at: Point,
    clears: bool,
}

/// The kinds a statement stands in.
const BODIES: &[Kind] = &[Kind::Block, Kind::BlockStatement, Kind::SourceFile];

impl<'a> Builder<'a> {
    /// Whether a read at `node` takes all that is left: the last write of the
    /// separator before it, in a body it stands in, left undef. What the code
    /// that called this sub did to it is not said here.
    pub(super) fn reads_whole(&self, node: Node<'a>) -> bool {
        let writes = self.separator_writes.get_or_init(|| self.find_separator_writes());
        if writes.is_empty() {
            return false;
        }
        let around = std::iter::successors(self.syntax.lift(node), |n| n.up())
            .take_while(|n| !crate::cst::is_callable_boundary(n.kind_of()))
            .filter(|n| BODIES.contains(&n.kind_of()));
        let bodies: Vec<crate::cst::NodeId> = around.map(|n| n.id()).collect();
        let before = writes.iter().filter(|w| w.at < node.start_position() && bodies.contains(&w.body));
        before.max_by_key(|w| w.at).is_some_and(|w| w.clears)
    }

    fn find_separator_writes(&self) -> Vec<SeparatorWrite> {
        let named = self.syntax.file_nodes_of_kind(&[Kind::Scalar]);
        named
            .into_iter()
            .filter(|n| n.ts().utf8_text(self.source) == Ok(RECORD_SEPARATOR))
            .filter_map(|n| {
                let clears = self.leaves_undef(n.ts())?;
                let body = std::iter::successors(n.up(), |n| n.up()).find(|n| BODIES.contains(&n.kind_of()))?;
                Some(SeparatorWrite { body: body.id(), at: n.ts().start_position(), clears })
            })
            .collect()
    }

    /// Whether what is done to `var` where it is written leaves it undef;
    /// `None` where it is only read.
    fn leaves_undef(&self, var: Node<'a>) -> Option<bool> {
        const GROUPS: &[Kind] = &[Kind::ParenthesizedExpression, Kind::ListExpression, Kind::LocalizationExpression];
        let mut target = var;
        let mut localized = false;
        let mut around = self.syntax.parent_raw(target)?;
        while GROUPS.contains(&around.kind_of()) {
            localized |= around.is(Kind::LocalizationExpression);
            target = around;
            around = self.syntax.parent_raw(target)?;
        }
        if around.is(Kind::UndefExpression) {
            return Some(true);
        }
        if !around.is(Kind::AssignmentExpression) || around.field_raw(Field::Left) != Some(target) {
            return localized.then_some(true);
        }
        let flattens = |n: &Node<'a>| matches!(crate::cst::deref_sigil(self.syntax, *n), Some(Sigil::Array | Sigil::Hash));
        let names = match target.is(Kind::LocalizationExpression) {
            true => target.elements().flat_map(crate::cst::list_elements_or_self).collect(),
            false => crate::cst::list_elements_or_self(target),
        };
        let before: Vec<Node<'a>> = names.into_iter().take_while(|n| *n != var).collect();
        // An array before it takes every value there is.
        if before.iter().any(flattens) {
            return Some(true);
        }
        let values = crate::cst::list_elements_or_self(around.field_raw(Field::Right)?);
        Some(match values.get(before.len()) {
            Some(value) => value.is(Kind::UndefExpression) && value.elements().next().is_none(),
            None => !values.iter().any(flattens),
        })
    }
}
