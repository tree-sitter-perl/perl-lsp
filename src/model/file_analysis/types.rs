//! The engine's names for the solver's value (`InferredType` and its
//! containers over [`EngineKinds`]), `TypeConstraint`, `TypeProvenance`, and
//! the readings of a value that speak the engine's vocabulary. The value,
//! its join and its canonical forms are `solver::value`.

use super::*;
pub use crate::solver::shared::Shared;
pub use crate::solver::value::fit::{fit, written_under, Fit};
pub use crate::solver::value::join::*;
pub use crate::solver::value::{ListForm, Mark, MarkScope, RefTagFn, RowSource};

/// The engine's kinds of value beyond the lattice's own: a callable's
/// return is read at a witness attachment, a lazy right side is the
/// bag's, a site is a span, and a local site one with its file's mark.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct EngineKinds;

impl crate::solver::value::Kinds for EngineKinds {
    type Attachment = crate::model::witnesses::WitnessAttachment;
    type Lazy = crate::model::witnesses::RightSides;
    type Site = Span;
    type LocalSite = crate::model::witnesses::HeldSite;
    type Opener = crate::model::witnesses::Opener;

    fn either_lazy(a: &Self::Lazy, b: &Self::Lazy) -> Self::Lazy {
        a.or(b)
    }

    fn solver_holds(name: u32) -> bool {
        crate::model::witnesses::solver::engine::solves(name)
    }

    fn is_free(name: u32) -> bool {
        crate::model::witnesses::solver::engine::is_free(name)
    }

    fn engine() -> &'static dyn crate::solver::graph::EngineRules {
        &crate::model::file_analysis::SOLVER_RULES
    }

    fn with_value_stores<R>(f: impl FnOnce(&mut crate::solver::value::store::ValueStores<Self>) -> R) -> R {
        crate::model::witnesses::registry::with_scope_held(f)
    }
}

pub type InferredType = crate::solver::value::Value<EngineKinds>;
pub type Seq = crate::solver::value::Seq<EngineKinds>;
pub type Held = crate::solver::value::Held<EngineKinds>;
pub type KeyRest = crate::solver::value::KeyRest<EngineKinds>;
#[cfg(test)]
pub type UnionArms = crate::solver::value::UnionArms<EngineKinds>;
pub type ParametricType = crate::solver::value::ParametricType<EngineKinds>;
pub type SharedKeys = crate::solver::value::SharedKeys<EngineKinds>;
pub type SharedSeq = crate::solver::value::SharedSeq<EngineKinds>;
pub type Widening = crate::solver::value::join::Widening<EngineKinds>;

// ---- Type constraints ----

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TypeConstraint {
    pub variable: String,
    pub scope: ScopeId,
    pub constraint_span: Span,
    pub inferred_type: crate::model::witnesses::BagType,
}

impl ParametricType {
    /// The canonical full spelling of a template `Instance`
    /// (`Box<Widget>`, `formatter<int, char>`) — `None` for every other
    /// flavor. Two consumers: presentation (hover shows the args even
    /// though dispatch uses the base), and the per-spec dispatch key —
    /// when a specialization class by this exact spelling exists
    /// (`template<> struct formatter<int>` minted `formatter<int>`),
    /// member resolution keys there instead of the base primary
    /// (`Value::dispatch_ladder`). Canonical by construction:
    /// args were canonicalized at peel time and joined `", "`, matching
    /// `canonical_template_spelling`'s output for the source text.
    pub fn exact_spelling(&self) -> Option<String> {
        match self {
            ParametricType::ResultSet { .. } | ParametricType::Row { .. } => None,
            ParametricType::Instance { base, args } => {
                let parts: Vec<String> = args
                    .iter()
                    .map(|a| match a {
                        // A leaf arg IS its carried spelling.
                        InferredType::ClassName(n) => n.clone(),
                        // A nested instance reconstructs recursively;
                        // anything else (never minted by the peel, but
                        // reachable if a future pass substitutes) renders
                        // through the shared formatter.
                        InferredType::Parametric(p) => p
                            .exact_spelling()
                            .unwrap_or_else(|| format_parametric_type(p)),
                        other => format_inferred_type(other),
                    })
                    .collect();
                Some(format!("{}<{}>", base, parts.join(", ")))
            }
        }
    }
}

/// The callable a code value holds: a sub written as a value, which only
/// its own file can look up (`WitnessBag::here`), or a named callable by
/// its package and name (`\\&f`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HeldCallable<'t> {
    Written(crate::model::witnesses::HeldSub),
    Named { package: &'t str, name: &'t str },
}

impl InferredType {
    /// The callable a code value holds, where its value names one.
    pub fn held_callable(&self) -> Option<HeldCallable<'_>> {
        use crate::model::witnesses::{MemberAspect, WitnessAttachment};
        match self {
            InferredType::CodeRef { return_edge: Some(WitnessAttachment::HeldSub(held)) } => Some(HeldCallable::Written(*held)),
            InferredType::CodeRef {
                return_edge: Some(WitnessAttachment::Member { owner, name, aspect: MemberAspect::Returns, .. }),
            } => Some(HeldCallable::Named { package: owner, name }),
            _ => None,
        }
    }
}

/// Where a type judgement came from. Lets debugging surface "the
/// analyzer worked this out from your code" vs "a plugin override
/// said so" without changing the shape of `InferredType` at every
/// callsite. Stored in a sidecar map keyed by SymbolId — entries
/// only exist for non-default provenances, so the common case (an
/// inferred type) costs nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum TypeProvenance {
    /// Derived from the analyzed source — return statements,
    /// last-expression inference, framework synthesis, constructor
    /// patterns. The default; never stored explicitly.
    Inferred,
    /// Asserted by a plugin's `overrides()` manifest because
    /// inference can't (or shouldn't) reach the right answer here.
    /// Carries the asserting plugin's id and a free-form reason for
    /// the debugger.
    PluginOverride { plugin_id: String, reason: String },
    /// Produced by a witness-bag fold at type-resolution time.
    /// `reducer` names the rule that fired (currently only
    /// `"return_arms"` is answered — `FileAnalysis::return_type_provenance`);
    /// `evidence` is a short list of human-readable facts the fold
    /// leaned on. Read-only debugging aid surfaced by `--dump-package`.
    /// Empty `evidence` is fine — the reducer name alone often answers
    /// "why".
    ReducerFold { reducer: String, evidence: Vec<String> },
    /// Tail-delegation: the sub's body ends in `shift->M(...)` /
    /// `$self->M(...)` / `return Y()` and inherits the tail's
    /// return type. `via` is the delegate's name; `kind` is
    /// "self_method_tail" or "sub_return". Lets `--dump-package`
    /// answer "get returns ClassName(Route) — because it tails on
    /// _generate_route which the framework-aware reducer typed as
    /// ClassName(Route)".
    Delegation { kind: String, via: String },
    /// Core framework synthesis — Mojo::Base / Moo / Moose `has`,
    /// DBIx::Class `add_columns` / `has_many` / etc. The accessor
    /// has no source body to fold; the type comes directly from the
    /// declaration shape (Mojo writers always return the invocant;
    /// Moo getters honour `isa`; DBIC relationships return the
    /// related class). `framework` names the rule set
    /// ("Mojo::Base" / "Moo" / "Moose" / "DBIx::Class") and
    /// `reason` describes the specific accessor ("`has 'level'`
    /// fluent writer", "DBIx::Class row relationship `book`").
    /// Distinct from `PluginOverride` because plugins are user-installed
    /// and configurable; framework synthesis is built into the analyzer.
    FrameworkSynthesis { framework: String, reason: String },
}

/// The subsumption rules one language declares (`LangPack::lattice`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LatticeRules(std::borrow::Cow<'static, [Subsumption]>);

impl LatticeRules {
    pub const fn new(rules: &'static [Subsumption]) -> Self {
        LatticeRules(std::borrow::Cow::Borrowed(rules))
    }

    pub fn holds(&self, rule: Subsumption) -> bool {
        self.0.contains(&rule)
    }
}


/// A language's rules with no class graph in hand: a class is an instance
/// only of itself, and a family absorbs another as the language declares.
impl TypeOrder for LatticeRules {
    fn ancestry(&self, class: &str) -> Ancestry {
        Unordered.ancestry(class)
    }

    fn holds(&self, rule: Subsumption) -> bool {
        LatticeRules::holds(self, rule)
    }

    fn withholds(&self) -> bool {
        false
    }

    fn note_early_cut(&self) {}
}


