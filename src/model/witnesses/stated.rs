//! What a type a source site states ([`StatedType`]) puts in the bag. The
//! one place a stated type is opened: a producer hands it here whole.

use serde::{Deserialize, Serialize};

use tree_sitter::Point;

use super::{BoundType, Enforcement, Evidence, Extent, OneValueKind, ParametricOp, ReturnExpr, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
use crate::model::builtins::{HeldKind, Holds};
use crate::model::file_analysis::{ClassTest, EngineKinds, GuardPredicate, InferredType, ListForm, ScopeId, Span, TypeConstraint, TypeOrder};
use crate::solver::value::questions::stated::{Stated, TemplateReader};

/// The type a source site states, over the engine's kinds: what a pack's
/// `annot_type` reads a spelling as and what the extractor mints.
pub type StatedType = Stated<EngineKinds>;

/// The bag keeper's right to open a [`StatedType`]: only the model can make
/// one.
pub struct Opener(pub(in crate::model) ());

/// A type as the bag holds it, in a payload, a bound, a guard or a deferred
/// return. The model reads and makes one; to anything else it is opaque, so
/// a pack or a builder that turns what it states into a payload cannot match
/// on the value there. A chase puts what it answered in a payload too, so the
/// value may be one the solver still holds: a rule that looks at its shape
/// asks [`Self::read`] and says what it does with each.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct BagType(InferredType);

/// A value the bag holds, as a rule may look at it.
pub(in crate::model) enum Said<'a> {
    /// What the value itself is, is settled.
    Known(&'a InferredType),
    /// It is, or may be, one the solver still holds by name.
    Waits(&'a InferredType),
}

impl BagType {
    pub(in crate::model) fn of(t: InferredType) -> BagType {
        BagType(t)
    }

    /// The value stated may be the null value.
    pub fn may_be_undef(&self) -> bool {
        self.0.may_be_undef()
    }

    /// The value, to look at.
    pub(in crate::model) fn read(&self) -> Said<'_> {
        match super::solver::engine::may_be_unsolved(&self.0) {
            true => Said::Waits(&self.0),
            false => Said::Known(&self.0),
        }
    }

    /// The value to pass on, join, or read the names of: nothing is read off
    /// its shape.
    pub(in crate::model) fn handed_on(&self) -> &InferredType {
        &self.0
    }

    pub(in crate::model) fn into_handed_on(self) -> InferredType {
        self.0
    }

    #[cfg(feature = "pack-langs")]
    pub(in crate::model) fn handed_on_mut(&mut self) -> &mut InferredType {
        &mut self.0
    }
}

impl std::fmt::Debug for BagType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl From<StatedType> for BagType {
    fn from(t: StatedType) -> BagType {
        BagType(t.into_bag_value(Opener(())))
    }
}

/// Tests compare what a site stated.
#[cfg(test)]
impl BagType {
    pub fn raw(&self) -> &InferredType {
        &self.0
    }
}

/// A value the site itself is: a literal, an object of the class it names.
impl From<StatedType> for WitnessPayload {
    fn from(t: StatedType) -> WitnessPayload {
        WitnessPayload::InferredType(t.into())
    }
}

impl super::Composite {
    /// The value of the operator `op`, `plain` where no operand's class
    /// overloads it.
    pub fn operator(op: &str, left: Option<super::WitnessAttachment>, right: Option<super::WitnessAttachment>, plain: StatedType) -> super::Composite {
        super::Composite::Operator { op: op.into(), left, right, plain: plain.into() }
    }
}

/// A callable's return as its site states it.
impl From<StatedType> for ReturnExpr {
    fn from(t: StatedType) -> ReturnExpr {
        ReturnExpr::Concrete(t.into())
    }
}

/// The bound a site states of its own knowledge, no spelling read.
impl From<StatedType> for BoundType {
    fn from(t: StatedType) -> BoundType {
        BoundType::Type(t.into())
    }
}

impl From<OneValueKind> for StatedType {
    fn from(kind: OneValueKind) -> StatedType {
        StatedType::from_bag_value(kind.ty(), Opener(()))
    }
}

impl From<HeldKind> for StatedType {
    fn from(kind: HeldKind) -> StatedType {
        match kind {
            HeldKind::One(one) => one.into(),
            HeldKind::ListOf(one) => StatedType::list_of(one.into(), ListForm::Values),
            HeldKind::MapOf(one) => StatedType::map_of(StatedType::string(), one.into(), ListForm::Values),
        }
    }
}

/// The bound the language itself puts on a variable of its own (`%ENV`,
/// `$1`), whole: no file states it, so no file carries it. It stands from
/// before the first line on.
pub(super) fn runtime_bound(q: &super::ReducerQuery) -> Option<(Point, &'static BoundType, Evidence, Extent)> {
    static BOUNDS: std::sync::LazyLock<std::collections::HashMap<HeldKind, BoundType>> =
        std::sync::LazyLock::new(|| HeldKind::every().map(|kind| (kind, StatedType::from(kind).into())).collect());
    let name = match q.attachment {
        WitnessAttachment::Variable { name, .. } => name,
        WitnessAttachment::Place(place) if place.is_variable() => place.root.runtime_name()?,
        _ => return None,
    };
    let Holds { kind, converts } = (q.context?.variable_holds)(name)?;
    let ty = BOUNDS.get(&kind)?;
    let enforced = if converts { Enforcement::Converted } else { Enforcement::Advisory };
    Some((Point::new(0, 0), ty, Evidence::Declared(enforced), Extent::Lifetime))
}

impl GuardPredicate {
    pub fn is_type(t: StatedType, test: ClassTest) -> GuardPredicate {
        GuardPredicate::IsType(t.into(), test)
    }
}

impl StatedType {
    /// A tuple entry by entry ([`InferredType::declared_tuple`]).
    pub fn declared_tuple(entries: Vec<StatedType>, form: ListForm) -> StatedType {
        let entries = entries.into_iter().map(|t| t.into_bag_value(Opener(()))).collect();
        StatedType::from_bag_value(InferredType::declared_tuple(entries, form), Opener(()))
    }
}

/// A type crosses to a plugin as bytes, which a script can hold, hand back
/// and ask the host's questions of. There is nothing in it to read: a script
/// that matched on its shape would break, in silence, when the shape moved.
impl Serialize for StatedType {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        let bytes = bincode::serialize(&BagType::from(self.clone())).map_err(serde::ser::Error::custom)?;
        to.serialize_bytes(&bytes)
    }
}

impl<'de> Deserialize<'de> for StatedType {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<StatedType, D::Error> {
        struct Handed;
        impl serde::de::Visitor<'_> for Handed {
            type Value = StatedType;

            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a type the host gave (`type_string()`, `type_list(…)`)")
            }

            fn visit_bytes<E: serde::de::Error>(self, bytes: &[u8]) -> Result<StatedType, E> {
                let held: BagType = bincode::deserialize(bytes).map_err(E::custom)?;
                Ok(StatedType::from_bag_value(held.0, Opener(())))
            }
        }
        from.deserialize_bytes(Handed)
    }
}

impl TypeConstraint {
    pub fn stated(variable: String, scope: ScopeId, constraint_span: Span, t: StatedType) -> TypeConstraint {
        TypeConstraint { variable, scope, constraint_span, inferred_type: t.into() }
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
    /// `t`, the invocant it names the object the sub is called on.
    pub fn over_invocant(t: StatedType) -> WitnessPayload {
        WitnessPayload::OverInvocant(t.into())
    }

    /// The payload is a type a site stated, not a way to one.
    pub fn is_stated(&self) -> bool {
        matches!(self, WitnessPayload::InferredType(_) | WitnessPayload::OverInvocant(_))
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
        Some(alias_edge(t).map_or_else(|t| BoundType::Type(t.into()), BoundType::Edge))
    }

    /// What a binding declared twice states: `says`, a comment's type, and
    /// `under`, the one the language holds it to.
    pub fn refined(says: Option<BoundType>, under: Option<BoundType>) -> Option<BoundType> {
        match (says, under) {
            (Some(says), Some(under)) => Some(BoundType::Refined(Box::new(super::RefinedBound { says, under }))),
            (says, under) => says.or(under),
        }
    }
}

impl WitnessPayload {
    /// This, holding only where every one of `tests` does.
    pub fn under(self, tests: Vec<super::ValueTest>) -> WitnessPayload {
        match tests.is_empty() {
            true => self,
            false => WitnessPayload::Tested(Box::new(super::TestedArm { tests, arm: self })),
        }
    }
}

impl super::ArgTest {
    /// Whether a value is one of `t`'s, or, where the test asks more than
    /// `t` says, whether it can be (`whole` false).
    pub fn of(t: StatedType, whole: bool) -> super::ArgTest {
        match whole {
            true => super::ArgTest::Is(t.into()),
            false => super::ArgTest::Among(t.into()),
        }
    }
}

impl ReturnExpr {
    /// The receiver's class, or `fallback` where no call supplies one
    /// ([`ReturnExpr::ReceiverOr`]).
    pub fn receiver_or(fallback: StatedType) -> ReturnExpr {
        ReturnExpr::ReceiverOr(fallback.into())
    }

    /// `t`, whatever the call.
    pub fn stated(t: StatedType) -> ReturnExpr {
        ReturnExpr::Concrete(t.into())
    }

    /// What a call passes, under what the callable
    /// states of those slots itself ([`ReturnExpr::Passed`]).
    pub fn passed(known: Vec<StatedType>) -> ReturnExpr {
        ReturnExpr::Passed { known: known.into_iter().map(BagType::from).collect() }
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
        ReturnExpr::Operator(ParametricOp::InstanceOf { of: Box::new(ReturnExpr::stated(StatedType::class(base))), args })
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
    /// The object the call running the code is made on (php's `$this`,
    /// Perl's `$self`), this type where no call supplies one.
    Receiver(StatedType),
    /// An object of the class the call is made on, or of one below it: what a
    /// declaration promises of its class (php's `static`), whichever object
    /// the body hands back. This type where no call supplies one.
    Called(StatedType),
    /// Any of these, one of them the receiver (php's `static|false`,
    /// `?static`).
    AnyOf(Vec<StatedReturn>),
    /// Declared twice ([`ReturnExpr::Refined`]).
    Refined { says: Box<StatedReturn>, under: Box<StatedReturn> },
    /// What the call's arguments decide, and the type where it is written,
    /// if one is said there.
    OfCall { gives: Box<ReturnExpr>, at_site: Option<StatedType> },
}

impl StatedReturn {
    /// What a callable declaring its return twice gives: `says`, a comment's
    /// type, and `under`, the one the language holds it to.
    pub fn refined(says: Option<StatedReturn>, under: Option<StatedReturn>) -> Option<StatedReturn> {
        match (says, under) {
            (Some(says), Some(under)) => Some(StatedReturn::Refined { says: Box::new(says), under: Box::new(under) }),
            (says, under) => says.or(under),
        }
    }

    /// This, or null.
    pub fn or_null(self) -> StatedReturn {
        match self {
            StatedReturn::Type(t) => StatedReturn::Type(t.maybe_undef()),
            StatedReturn::AnyOf(mut arms) => {
                let null = StatedReturn::Type(StatedType::null());
                if !arms.contains(&null) {
                    arms.push(null);
                }
                StatedReturn::AnyOf(arms)
            }
            late => StatedReturn::AnyOf(vec![late, StatedReturn::Type(StatedType::null())]),
        }
    }

    /// What a declaration spelling `arms` returns: one type where each arm is
    /// one. An arm nothing reads leaves the whole unread, as it does a
    /// written type (`StatedType::any_of`).
    pub fn any_of(arms: Vec<Option<StatedReturn>>, order: &dyn TypeOrder) -> Option<StatedReturn> {
        let arms = arms.into_iter().collect::<Option<Vec<_>>>()?;
        match arms.iter().all(|a| matches!(a, StatedReturn::Type(_))) {
            true => StatedReturn::AnyOf(arms).at_the_site(order).map(StatedReturn::Type),
            false => Some(StatedReturn::AnyOf(arms)),
        }
    }

    /// The type where it is written, no call supplying a receiver.
    pub fn at_the_site(self, order: &dyn TypeOrder) -> Option<StatedType> {
        match self {
            StatedReturn::Type(t) | StatedReturn::Receiver(t) | StatedReturn::Called(t) => Some(t),
            StatedReturn::AnyOf(arms) => StatedType::any_of(arms.into_iter().map(|a| a.at_the_site(order)), order),
            StatedReturn::Refined { under, .. } => under.at_the_site(order),
            StatedReturn::OfCall { at_site, .. } => at_site,
        }
    }

    /// The value where it is read from what the call hands over.
    pub fn of_the_call(self) -> ReturnExpr {
        match self {
            StatedReturn::OfCall { gives, .. } => *gives,
            StatedReturn::Type(t) => ReturnExpr::Concrete(t.into()),
            StatedReturn::Receiver(otherwise) => ReturnExpr::receiver_or(otherwise),
            StatedReturn::Called(otherwise) => ReturnExpr::Read(super::ValueRead::Object, Box::new(ReturnExpr::receiver_or(otherwise))),
            StatedReturn::AnyOf(arms) => ReturnExpr::AnyOf(arms.into_iter().map(StatedReturn::of_the_call).collect()),
            StatedReturn::Refined { says, under } => {
                ReturnExpr::Refined { says: Box::new(says.of_the_call()), under: Box::new(under.of_the_call()) }
            }
        }
    }

    /// The value at the site itself.
    pub fn value(self) -> WitnessPayload {
        match self {
            StatedReturn::Type(t) => t.into(),
            late => WitnessPayload::ReturnExpr(late.of_the_call()),
        }
    }

    /// What a callable declaring this returns, its class's template having
    /// `params`: a mention of one is the receiver's argument.
    /// What it leaves out is read off `body`, where it has one.
    pub fn declared(self, params: &[String], body: Option<WitnessAttachment>) -> WitnessPayload {
        let body = body.filter(|_| self.may_leave_out());
        let of_receiver = match &self {
            StatedReturn::Type(t) => ReturnExpr::over_params(t, params),
            _ => None,
        };
        match (of_receiver, body, self) {
            (Some(of_receiver), ..) => WitnessPayload::ReturnExpr(of_receiver),
            (None, Some(body), says) => {
                let says = match says {
                    StatedReturn::Type(t) => alias_edge(t).map_or_else(ReturnExpr::stated, ReturnExpr::Of),
                    late => late.of_the_call(),
                };
                WitnessPayload::ReturnExpr(ReturnExpr::Filled { says: Box::new(says), body: Box::new(ReturnExpr::Of(body)) })
            }
            (None, None, StatedReturn::Type(t)) => WitnessPayload::declared(t),
            (None, None, late) => late.value(),
        }
    }

    /// Whether a body may say more of what is returned than this does: it
    /// names a list or a map and nothing of what is in it, or a class and no
    /// type arguments. Whether the class takes any is its own file's to say.
    fn may_leave_out(&self) -> bool {
        match self {
            StatedReturn::Type(t) => t.may_leave_out(),
            StatedReturn::AnyOf(arms) => arms.iter().any(StatedReturn::may_leave_out),
            StatedReturn::Refined { says, under } => says.may_leave_out() || under.may_leave_out() && says.says_nothing(),
            StatedReturn::Receiver(_) | StatedReturn::Called(_) | StatedReturn::OfCall { .. } => false,
        }
    }

    fn says_nothing(&self) -> bool {
        matches!(self, StatedReturn::Type(t) if !t.is_known())
    }

    /// The type as its site's class names resolve through `f`.
    pub fn map_stated(self, f: impl FnOnce(StatedType) -> StatedType) -> StatedReturn {
        match self {
            StatedReturn::Type(t) => StatedReturn::Type(f(t)),
            late => late,
        }
    }
}
