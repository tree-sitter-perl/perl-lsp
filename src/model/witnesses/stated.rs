//! What a type a source site states ([`StatedType`]) puts in the bag. The
//! one place a stated type is opened: a producer hands it here whole.

use super::{BoundType, OneValueKind, ParametricOp, ReturnExpr, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
use crate::model::file_analysis::{ClassTest, EngineKinds, GuardPredicate, LoaderConfigParam, ScopeId, Span, TypeConstraint};
use crate::solver::value::questions::stated::{Stated, TemplateReader};

/// The type a source site states, over the engine's kinds: what a pack's
/// `annot_type` reads a spelling as and what the extractor mints.
pub type StatedType = Stated<EngineKinds>;

/// A value the site itself is: a literal, an object of the class it names.
impl From<StatedType> for WitnessPayload {
    fn from(t: StatedType) -> WitnessPayload {
        WitnessPayload::InferredType(t.into_bag_value())
    }
}

/// A callable's return as its site states it.
impl From<StatedType> for ReturnExpr {
    fn from(t: StatedType) -> ReturnExpr {
        ReturnExpr::Concrete(t.into_bag_value())
    }
}

/// The bound a site states of its own knowledge, no spelling read.
impl From<StatedType> for BoundType {
    fn from(t: StatedType) -> BoundType {
        BoundType::Type(t.into_bag_value())
    }
}

impl From<OneValueKind> for StatedType {
    fn from(kind: OneValueKind) -> StatedType {
        StatedType::from_bag_value(kind.ty())
    }
}

impl GuardPredicate {
    pub fn is_type(t: StatedType, test: ClassTest) -> GuardPredicate {
        GuardPredicate::IsType(t.into_bag_value(), test)
    }
}

impl StatedType {
    /// A type a plugin declares.
    // TODO(plugin-stated-types): the plugin API's payloads (`ConstraintParam`,
    // `CallContext::isa`, a declared return) hold a `StatedType` and this pair
    // goes; until then its callers are counted
    // (`layering_tests::only_the_model_opens_a_stated_type`). Owner: plugin
    // API v2.
    pub fn from_plugin(declared: crate::solver::value::Value<EngineKinds>) -> StatedType {
        StatedType::from_bag_value(declared)
    }

    /// The type as a plugin's callback is handed it.
    pub fn for_plugin(self) -> crate::solver::value::Value<EngineKinds> {
        self.into_bag_value()
    }
}

impl TypeConstraint {
    pub fn stated(variable: String, scope: ScopeId, constraint_span: Span, t: StatedType) -> TypeConstraint {
        TypeConstraint { variable, scope, constraint_span, inferred_type: t.into_bag_value() }
    }

    /// The witness that puts it in the bag: zero-width at the start of its
    /// site, so it holds from there on.
    pub fn witness(self, source: WitnessSource) -> Witness {
        let at = self.constraint_span.start;
        Witness {
            attachment: WitnessAttachment::Variable { name: self.variable, scope: self.scope },
            source,
            payload: WitnessPayload::InferredType(self.inferred_type),
            span: Span { start: at, end: at },
        }
    }
}

impl LoaderConfigParam {
    pub fn stated(variable: String, scope: ScopeId, in_role: String, fallback: StatedType) -> LoaderConfigParam {
        LoaderConfigParam { variable, scope, in_role, fallback: fallback.into_bag_value() }
    }
}

/// What a type written as a declaration puts in the bag: a bare class is an
/// edge into the alias graph (the spelling may be a typedef's), which reads
/// as that class where no alias is declared; any other type is a leaf.
fn alias_edge(t: StatedType) -> Result<WitnessAttachment, StatedType> {
    match t.bare_class() {
        Some(c) => Ok(WitnessAttachment::TypeName(c.to_string())),
        None => Err(t),
    }
}

impl WitnessPayload {
    /// The payload is a type a site stated, not a way to one.
    pub fn is_stated(&self) -> bool {
        matches!(self, WitnessPayload::InferredType(_))
    }

    /// A declared type, read through the alias graph.
    pub fn declared(t: StatedType) -> WitnessPayload {
        alias_edge(t).map_or_else(WitnessPayload::from, WitnessPayload::Edge)
    }
}

impl BoundType {
    /// The bound a declared type states, read through the alias graph; a
    /// type nothing can name (`auto`, `void`) states none.
    pub fn declared(t: Option<StatedType>) -> Option<BoundType> {
        let t = t.filter(StatedType::is_known)?;
        Some(alias_edge(t).map_or_else(|t| BoundType::Type(t.into_bag_value()), BoundType::Edge))
    }
}

impl ReturnExpr {
    /// The receiver's class, or `fallback` where no call supplies one
    /// ([`ReturnExpr::ReceiverOr`]).
    pub fn receiver_or(fallback: StatedType) -> ReturnExpr {
        ReturnExpr::ReceiverOr(fallback.into_bag_value())
    }

    /// What a call passes from slot `from` on, under what the callable
    /// states of those slots itself ([`ReturnExpr::Passed`]).
    pub fn passed(from: Option<u32>, known: Vec<StatedType>) -> ReturnExpr {
        ReturnExpr::Passed { from, known: known.into_iter().map(StatedType::into_bag_value).collect() }
    }

    /// `t` as the members of a class template read it: a mention of one of
    /// `params` is the receiver's argument there. A bare parameter (`T
    /// get()`) is `ParamOf`, one under a template spelling (`vector<T>
    /// all()`) an `InstanceOf` with the other arguments as written. `None`
    /// when `t` mentions none.
    pub fn over_params(t: &StatedType, params: &[String]) -> Option<ReturnExpr> {
        t.over_template(&OfReceiver(params))
    }
}

/// A template's parameters, each read as the receiver's argument.
struct OfReceiver<'p>(&'p [String]);

impl TemplateReader<EngineKinds> for OfReceiver<'_> {
    type Out = ReturnExpr;

    fn param(&self, name: &str) -> Option<ReturnExpr> {
        let index = self.0.iter().position(|p| p == name)? as u32;
        Some(ReturnExpr::Operator(ParametricOp::ParamOf { index, of: Box::new(ReturnExpr::Receiver) }))
    }

    fn instance(&self, base: &str, args: Vec<ReturnExpr>) -> ReturnExpr {
        ReturnExpr::Operator(ParametricOp::InstanceOf { base: base.to_string(), args })
    }

    fn plain(&self, arg: StatedType) -> ReturnExpr {
        arg.into()
    }
}

/// What a site says of a class it names by where it is written, or of what
/// its callable returns.
#[derive(Debug, Clone, PartialEq)]
pub enum StatedReturn {
    /// This type.
    Type(StatedType),
    /// The object the call running the code is made on (php's `static`,
    /// Perl's `$self`), this type where no call supplies one.
    Receiver(StatedType),
}

impl StatedReturn {
    /// The value at the site itself.
    pub fn value(self) -> WitnessPayload {
        match self {
            StatedReturn::Type(t) => t.into(),
            StatedReturn::Receiver(otherwise) => WitnessPayload::ReturnExpr(ReturnExpr::receiver_or(otherwise)),
        }
    }

    /// What a callable declaring this returns, its class's template having
    /// `params`: a mention of one is the receiver's argument.
    pub fn declared(self, params: &[String]) -> WitnessPayload {
        match self {
            StatedReturn::Type(t) => match ReturnExpr::over_params(&t, params) {
                Some(of_receiver) => WitnessPayload::ReturnExpr(of_receiver),
                None => WitnessPayload::declared(t),
            },
            late => late.value(),
        }
    }

    /// The type as its site's class names resolve through `f`.
    pub fn map_stated(self, f: impl FnOnce(StatedType) -> StatedType) -> StatedReturn {
        match self {
            StatedReturn::Type(t) => StatedReturn::Type(f(t)),
            late => late,
        }
    }
}
