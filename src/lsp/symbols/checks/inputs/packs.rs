//! What PHP, Python, C and C++ code writes that their own checks look at.

use super::*;
use crate::model::file_analysis::{MemberOpMismatch, MemberOpPeel, MisplacedWrite, UndeclaredRef};

/// Each member access whose operator does not fit what the receiver is.
pub(in super::super) struct ArrowUses {
    /// `.` where the type asks for `->`, or the other way round.
    pub(in super::super) swapped: Vec<MemberOpMismatch>,
    /// A receiver neither operator reaches through.
    pub(in super::super) too_deep: Vec<MemberOpPeel>,
}

impl ArrowUses {
    pub(super) fn work_out(file: &File) -> Self {
        ArrowUses { swapped: file.analysis.member_op_mismatches(), too_deep: file.analysis.member_op_deep_accesses() }
    }
}

/// Each class, function or constant name nothing indexed declares.
pub(in super::super) struct UndeclaredNames(pub(in super::super) Vec<UndeclaredRef>);

impl UndeclaredNames {
    pub(super) fn work_out(file: &File) -> Self {
        UndeclaredNames(file.analysis.undeclared_references(&file.scoped))
    }
}

/// Each member written where it may not be set.
pub(in super::super) struct MemberWrites(pub(in super::super) Vec<MisplacedWrite>);

impl MemberWrites {
    pub(super) fn work_out(file: &File) -> Self {
        MemberWrites(file.analysis.misplaced_member_writes(Some(&file.scoped)))
    }
}

/// Each read of a local after `std::move` took it and before it is written
/// again.
pub(in super::super) struct MovedReads(pub(in super::super) Vec<(String, Span)>);

impl MovedReads {
    pub(super) fn work_out(file: &File) -> Self {
        MovedReads(file.analysis.use_after_move_reads())
    }
}
