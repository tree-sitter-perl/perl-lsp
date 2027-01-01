//! Whether a method call dies on a value: the one answer `argument-breaks-sub`,
//! `deref-shape-mismatch` and `override-breaks-parent` read.
//!
//! TODO(returned-containers): a container a sub hands back whose contents are
//! open (`return [@l]`, `return \@found`) says nothing at its caller. A call
//! answers the whole value, in this file and from a stored row alike, so
//! that the code made it has to travel on the value.

use super::*;
use crate::model::witnesses::Reads;

impl FileAnalysis {
    /// What a call of `method` makes of a value, `read` giving the value as
    /// far as it is asked. An undef arm is not judged: what an undef does is
    /// told apart by every reader. Whether `use autobox` is in force where the
    /// call is made is the caller's to ask.
    pub(super) fn method_verdict(
        &self,
        method: &str,
        module_index: Option<&dyn CrossFileLookup>,
        read: &dyn Fn(Reads) -> Option<Top>,
    ) -> UseVerdict {
        // An undef told by the value as a whole may have been made a container
        // by a write to a part of it, which the top says.
        let Some(value) = read(Reads::Unblessed).filter(|t| !t.may_be_undef()).or_else(|| read(Reads::Top)) else { return UseVerdict::Takes };
        value.where_it_dies(UsedAs::Method { every_class_has_it: &|| self.every_class_has(method, module_index) })
    }

    /// What a call of `method` makes of the value of the expression at
    /// `span`. It dies on one that is undef, whose arms name none.
    pub fn method_called_on(&self, span: Span, method: &str, module_index: Option<&dyn CrossFileLookup>) -> UseVerdict {
        match self.expr_top(span, module_index).is_some_and(|t| t.is_undef()) {
            true => UseVerdict::Dies(Vec::new()),
            false => self.method_verdict(method, module_index, &|reads| self.expr_type_reading(span, module_index, reads).map(Top::of)),
        }
    }
}
