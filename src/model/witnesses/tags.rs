//! Fact families and builder source tags, named once.
//!
//! A tag is a string two sides agree on — an emitter in `build/builder/` and
//! a reducer here — and a typo in either half fails silently: the witness
//! lands, nothing claims it, the fold answers as if the fact were never
//! observed. Naming them here makes the agreement checkable by the compiler
//! at the only cost of a `use`.
//!
//! CLAUDE.md's worklist invariants require new Fact families and re-emittable
//! source tags to land here rather than inline at the push site.

/// A return/branch arm that is provably `undef` — a bare `return;`,
/// `return undef`, `return ()`, or an `undef` ternary arm. Carries no
/// rvalue type, so it is a Fact rather than an edge.
pub const FACT_UNDEF_ARM: &str = "undef_arm";

/// A `||` / `//` short-circuit, minted whether or not its arms type, so the
/// fold knows the shape when the fallback's edge resolves to nothing.
/// `Bool(true)` when the fallback is a control-flow exit (`X || return`,
/// `X // die`): the expression is then worth only `X`, made true or defined.
pub const FACT_SHORT_CIRCUIT: &str = "short_circuit";

/// A return arm that yields a VALUE, counted whether or not it typed.
///
/// The all-undef verdict needs "did I see every way out", and an empty
/// materialized-arm list cannot answer it: an arm whose edge never resolves
/// is indistinguishable from an arm that does not exist. This Fact is the
/// difference between "every arm is undef" and "every arm I could type is
/// undef", and only the first may claim [`InferredType::Undef`].
///
/// [`InferredType::Undef`]: crate::model::file_analysis::InferredType::Undef
pub const FACT_VALUE_ARM: &str = "value_arm";

/// An arm whose edge came back untyped, recorded by the chase on an
/// attachment that `counts_untyped_arms`: the arms a fold sees are then
/// not every arm there is, so an `Undef` among them is no answer alone.
pub const FACT_UNTYPED_ARM: &str = "untyped_arm";

/// Which spelling produced an undef arm.
///
/// All three coerce to undef in SCALAR context and diverge in LIST context,
/// and the spelling is only known where the arm is minted. A return's arm is
/// read by its caller's demand (`SymbolReturnArmFold`), so the spelling rides
/// the Fact's `value`; an arm of a choice stands where the syntax states the
/// demand, so it is minted as what it gives there (`push_valueless_arm`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UndefArm {
    /// `undef` — a ONE-element list in list context.
    Scalar,
    /// `return;` or `()` — the EMPTY list in list context.
    ///
    /// This is why `return;` is the recommended spelling: it does the right
    /// thing in both contexts, where `return undef` hands a caller expecting
    /// a list a one-element list containing undef.
    EmptyList,
}

impl UndefArm {
    /// Encode onto the Fact's `value`.
    ///
    /// The `value` slot, not the `key`: both are on the witness either way,
    /// but `key` is a `String` — so riding it costs a heap allocation per
    /// undef arm and a serialized string in every cache blob, while `value`
    /// was already carrying a meaningless `Bool(true)`. Two variants fit a
    /// bool exactly. Nothing reads the bool directly; these two functions
    /// are the interface.
    pub fn as_fact_value(self) -> super::FactValue {
        super::FactValue::Bool(matches!(self, UndefArm::EmptyList))
    }

    /// Decode from a Fact's `value`. `None` when the fact predates the
    /// distinction or carries some other shape.
    pub fn from_fact_value(v: &super::FactValue) -> Option<Self> {
        match v {
            super::FactValue::Bool(true) => Some(UndefArm::EmptyList),
            super::FactValue::Bool(false) => Some(UndefArm::Scalar),
            _ => None,
        }
    }
}
