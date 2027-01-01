//! Whether a method call dies on a value: the one answer `argument-breaks-sub`,
//! `deref-shape-mismatch` and `override-breaks-parent` read.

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
        let Some(value) = read(Reads::Top) else { return UseVerdict::Takes };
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
