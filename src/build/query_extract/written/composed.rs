//! The types a language spells out of others, or by where they stand.

use super::super::vocab::RelativeClass;
use super::{WrittenAt, WrittenType};
use crate::model::file_analysis::{ListForm, TypeOrder};
use crate::model::file_analysis::CallableForm;
use crate::model::witnesses::{ArgGuard, ArgTest, ParametricOp, ReturnExpr, StatedReturn, StatedType, ValueRead};

/// Where a type parameter is being picked.
pub trait PickedAt {
    /// The class `named` names there.
    fn class(&self, named: &WrittenType) -> Option<String>;
    /// What the callable declaring it passes a callback that takes `takes`;
    /// nothing where the parameter being picked is already being read off one.
    fn handed(&self, takes: &[WrittenType]) -> Option<Vec<ReturnExpr>>;
}

#[derive(Debug, Clone, PartialEq)]
pub enum Composed {
    /// The class the site gives the word.
    Relative(RelativeClass),
    /// One of these.
    AnyOf(Vec<WrittenType>),
    /// An object of every one of these.
    AllOf(Vec<WrittenType>),
    List(Box<WrittenType>),
    /// Of these keys and these values.
    Map(Box<(WrittenType, WrittenType)>),
    /// These values, in order.
    Tuple(Vec<WrittenType>),
    /// Each key, whether it may be missing, and its value; `rest` where there
    /// may be others, of that key and that value.
    Shape { keys: Vec<(String, bool, WrittenType)>, rest: Option<Box<(WrittenType, WrittenType)>> },
    /// A class, named or by where it stands (`static<T>`), with its type
    /// arguments.
    Generic(Box<WrittenType>, Vec<WrittenType>),
    /// A type parameter (`@template T of Bound`), and its bound.
    Parameter(String, Option<Box<WrittenType>>),
    /// The name of a class, of this one or below where it says
    /// (`class-string<T>`).
    ClassName(Option<Box<WrittenType>>),
    Choice(Box<Choice>),
    /// A callable that takes all but the last of these and returns that
    /// (`Closure(int): T`). A part nothing reads is any value.
    Callable { parts: Vec<WrittenType>, form: CallableForm },
}

/// The keys a comment lists of an array it says no more of.
#[derive(Debug, Clone, PartialEq)]
pub struct ArrayKeys {
    /// Each with whether it may be missing. There may be others.
    pub these: Vec<(String, bool, WrittenType)>,
    /// What every other holds, where the comment says.
    pub each: Option<WrittenType>,
}

/// `($x is T ? A : B)`: what an argument decides. A branch nothing reads is
/// any value.
#[derive(Debug, Clone, PartialEq)]
pub struct Choice {
    pub of: Subject,
    pub is: Option<WrittenType>,
    /// Whether `is` says all the test asks (`non-empty-string` does not).
    pub whole: bool,
    pub then: Option<WrittenType>,
    pub otherwise: Option<WrittenType>,
}

/// What a [`Choice`] asks about.
#[derive(Debug, Clone, PartialEq)]
pub enum Subject {
    /// What the call gives this parameter.
    Given(String),
    /// What the call picks for this type parameter.
    Picked(String),
    /// Whether the call passes this many values.
    Passes(u32),
}

impl WrittenType {
    pub fn relative(to: RelativeClass) -> WrittenType {
        WrittenType::Composed(Composed::Relative(to))
    }

    /// One of `arms`. One nothing reads leaves the whole unread, rather than
    /// claiming the ones that were.
    pub fn any_of(arms: Vec<Option<WrittenType>>) -> Option<WrittenType> {
        joined(arms, Composed::AnyOf)
    }

    /// Every one of `parts`, under the same rule.
    pub fn all_of(parts: Vec<Option<WrittenType>>) -> Option<WrittenType> {
        joined(parts, Composed::AllOf)
    }

    pub fn list(of: WrittenType) -> WrittenType {
        WrittenType::Composed(Composed::List(Box::new(of)))
    }

    pub fn map(key: WrittenType, value: WrittenType) -> WrittenType {
        WrittenType::Composed(Composed::Map(Box::new((key, value))))
    }

    pub fn tuple(of: Vec<WrittenType>) -> WrittenType {
        WrittenType::Composed(Composed::Tuple(of))
    }

    pub fn shape(keys: Vec<(String, bool, WrittenType)>, rest: Option<(WrittenType, WrittenType)>) -> WrittenType {
        WrittenType::Composed(Composed::Shape { keys, rest: rest.map(Box::new) })
    }

    pub fn generic(class: WrittenType, args: Vec<WrittenType>) -> WrittenType {
        WrittenType::Composed(Composed::Generic(Box::new(class), args))
    }

    pub fn parameter(name: &str, bound: Option<WrittenType>) -> WrittenType {
        WrittenType::Composed(Composed::Parameter(name.to_string(), bound.map(Box::new)))
    }

    pub fn class_name(of: Option<WrittenType>) -> WrittenType {
        WrittenType::Composed(Composed::ClassName(of.map(Box::new)))
    }

    pub fn callable(mut takes: Vec<WrittenType>, form: CallableForm, returns: WrittenType) -> WrittenType {
        takes.push(returns);
        WrittenType::Composed(Composed::Callable { parts: takes, form })
    }

    pub fn choice(choice: Choice) -> WrittenType {
        WrittenType::Composed(Composed::Choice(Box::new(choice)))
    }

    /// The type, where it says no more of an array than that it is one, with
    /// `keys`. Of a list of such arrays each has them, but where they are of
    /// every entry: the entries are the list's own.
    pub fn with_keys(self, keys: &ArrayKeys) -> WrittenType {
        let bare = |t: &WrittenType| matches!(t, WrittenType::Says(t) if *t == StatedType::any_map() || *t == StatedType::any_list());
        let any = || WrittenType::Says(StatedType::unknown());
        match (self, &keys.each) {
            (t, each) if bare(&t) => {
                let each = each.clone().unwrap_or_else(any);
                match keys.these.is_empty() {
                    true => WrittenType::map(any(), each),
                    false => WrittenType::shape(keys.these.clone(), Some((any(), each))),
                }
            }
            (WrittenType::Composed(Composed::Map(of)), Some(each)) if bare(&of.1) => WrittenType::map(of.0, each.clone()),
            (WrittenType::Composed(Composed::Map(of)), _) => WrittenType::map(of.0, of.1.with_keys(keys)),
            (WrittenType::Composed(Composed::List(of)), Some(each)) if bare(&of) => WrittenType::list(each.clone()),
            (WrittenType::Composed(Composed::List(of)), _) => WrittenType::list(of.with_keys(keys)),
            (WrittenType::Composed(Composed::AnyOf(arms)), _) => {
                WrittenType::Composed(Composed::AnyOf(arms.into_iter().map(|a| a.with_keys(keys)).collect()))
            }
            (t, _) => t,
        }
    }

    /// The class it names, with type arguments or without.
    pub fn class_word(&self) -> Option<&str> {
        match self {
            WrittenType::Says(t) => t.bare_class(),
            of => of.generic_class(),
        }
    }

    /// The class it is of, where it gives that type arguments.
    pub fn generic_class(&self) -> Option<&str> {
        match self {
            WrittenType::Composed(Composed::Generic(class, _)) => class.class_word(),
            _ => None,
        }
    }

    /// The type parameter it is, bare.
    pub fn parameter_name(&self) -> Option<&str> {
        match self {
            WrittenType::Composed(Composed::Parameter(name, _)) => Some(name),
            _ => None,
        }
    }

    /// Whether the type parameter `name` is written in it.
    fn names_parameter(&self, name: &str) -> bool {
        let WrittenType::Composed(of) = self else { return false };
        match of {
            Composed::Parameter(n, _) => n == name,
            Composed::AnyOf(of) | Composed::AllOf(of) | Composed::Tuple(of) | Composed::Generic(_, of) | Composed::Callable { parts: of, .. } => {
                of.iter().any(|t| t.names_parameter(name))
            }
            Composed::List(of) => of.names_parameter(name),
            Composed::Map(of) => of.0.names_parameter(name) || of.1.names_parameter(name),
            Composed::Shape { keys, rest } => {
                keys.iter().any(|(_, _, t)| t.names_parameter(name))
                    || rest.as_ref().is_some_and(|r| r.0.names_parameter(name) || r.1.names_parameter(name))
            }
            Composed::ClassName(of) => of.as_ref().is_some_and(|of| of.names_parameter(name)),
            Composed::Relative(_) | Composed::Choice(_) => false,
        }
    }

    /// What a value `from`, passed where this type is declared, says of the
    /// type parameter `name`, once for each place that names it.
    pub(in super::super) fn picks(&self, name: &str, from: ReturnExpr, site: &dyn PickedAt, out: &mut Vec<ReturnExpr>) {
        let WrittenType::Composed(of) = self else { return };
        let read = |what| ReturnExpr::Read(what, Box::new(from.clone()));
        match of {
            Composed::Parameter(n, _) if n == name => out.push(from),
            Composed::ClassName(Some(of)) => of.picks(name, read(ValueRead::Object), site, out),
            Composed::List(of) => of.picks(name, read(ValueRead::Element), site, out),
            Composed::Map(of) => {
                of.0.picks(name, read(ValueRead::Key), site, out);
                of.1.picks(name, read(ValueRead::Element), site, out);
            }
            Composed::AllOf(parts) => parts.iter().for_each(|p| p.picks(name, from.clone(), site, out)),
            Composed::AnyOf(arms) => {
                let null = WrittenType::Says(StatedType::null());
                let class_name = |a: &WrittenType| matches!(a, WrittenType::Composed(Composed::ClassName(Some(of))) if of.parameter_name() == Some(name));
                // `T|string` leaves open which arm the value is; `T|class-string<T>`
                // is an object either way, as its class name reads.
                let bare = arms.iter().all(|a| *a == null || a.parameter_name() == Some(name));
                for arm in arms.iter().filter(|a| bare || class_name(a) || a.parameter_name() != Some(name)) {
                    arm.picks(name, read(ValueRead::Set), site, out);
                }
            }
            Composed::Generic(class, args) => {
                let Some(class) = site.class(class) else { return };
                for (index, arg) in args.iter().enumerate() {
                    let of = Box::new(ReturnExpr::As { class: class.clone(), of: Box::new(from.clone()) });
                    arg.picks(name, ReturnExpr::Operator(ParametricOp::ParamOf { index: index as u32, of }), site, out);
                }
            }
            Composed::Callable { parts, .. } => {
                let Some((returns, takes)) = parts.split_last() else { return };
                if let Some(with) = returns.names_parameter(name).then(|| site.handed(takes)).flatten() {
                    returns.picks(name, ReturnExpr::Run { of: Box::new(from), with }, site, out);
                }
            }
            Composed::Parameter(..) | Composed::ClassName(None) => {}
            Composed::Relative(_) | Composed::Tuple(_) | Composed::Shape { .. } | Composed::Choice(_) => {}
        }
    }
}

fn joined(parts: Vec<Option<WrittenType>>, of: fn(Vec<WrittenType>) -> Composed) -> Option<WrittenType> {
    let mut parts = parts.into_iter().collect::<Option<Vec<_>>>()?;
    match parts.len() {
        1 => parts.pop(),
        _ => Some(WrittenType::Composed(of(parts))),
    }
}

impl RelativeClass {
    /// What a callable declaring this return returns, given the class the
    /// mark resolves to.
    fn returns(self, class: String) -> StatedReturn {
        let class = StatedType::class(class);
        match self {
            RelativeClass::Enclosing | RelativeClass::Super => StatedReturn::Type(class),
            RelativeClass::Called => StatedReturn::Called(class),
            #[cfg(feature = "php")]
            RelativeClass::Object => StatedReturn::Receiver(class),
        }
    }
}

impl Composed {
    /// [`WrittenType::is_relative`].
    pub(super) fn is_relative(&self) -> bool {
        match self {
            Composed::Relative(_) => true,
            Composed::AnyOf(parts) | Composed::AllOf(parts) | Composed::Tuple(parts) | Composed::Callable { parts, .. } => {
                parts.iter().any(WrittenType::is_relative)
            }
            Composed::Generic(class, args) => class.is_relative() || args.iter().any(WrittenType::is_relative),
            Composed::List(of) => of.is_relative(),
            Composed::Map(of) => of.0.is_relative() || of.1.is_relative(),
            Composed::Shape { keys, rest } => {
                keys.iter().any(|(_, _, t)| t.is_relative()) || rest.as_ref().is_some_and(|r| r.0.is_relative() || r.1.is_relative())
            }
            Composed::Parameter(_, of) | Composed::ClassName(of) => of.as_ref().is_some_and(|of| of.is_relative()),
            Composed::Choice(of) => [&of.is, &of.then, &of.otherwise].into_iter().flatten().any(WrittenType::is_relative),
        }
    }

    /// [`WrittenType::hands`].
    pub(super) fn hands(&self) -> Vec<WrittenType> {
        match self {
            Composed::Callable { parts, .. } => parts.split_last().map_or(Vec::new(), |(_, takes)| takes.to_vec()),
            // One of several callables is handed what any of them takes.
            Composed::AnyOf(arms) => {
                let mut handed: Vec<Vec<WrittenType>> = Vec::new();
                for takes in arms.iter().map(WrittenType::hands) {
                    handed.resize(handed.len().max(takes.len()), Vec::new());
                    takes.into_iter().zip(&mut handed).for_each(|(t, at)| at.push(t));
                }
                handed.into_iter().filter_map(|at| WrittenType::any_of(at.into_iter().map(Some).collect())).collect()
            }
            Composed::AllOf(parts) => parts.iter().map(WrittenType::hands).find(|h| !h.is_empty()).unwrap_or_default(),
            Composed::Parameter(_, bound) => bound.as_ref().map_or(Vec::new(), |b| b.hands()),
            Composed::Relative(_) | Composed::List(_) | Composed::Map(_) | Composed::Tuple(_) | Composed::Shape { .. } => Vec::new(),
            Composed::Generic(..) | Composed::ClassName(_) | Composed::Choice(_) => Vec::new(),
        }
    }

    /// [`WrittenType::at`].
    pub(super) fn at(self, home: Option<&str>, site: &dyn WrittenAt, order: &dyn TypeOrder) -> Option<StatedReturn> {
        let read = |t: WrittenType| t.at(home, site, order).unwrap_or_else(|| StatedReturn::Type(StatedType::unknown()));
        let value = |t: StatedReturn| t.at_the_site(order).unwrap_or_else(StatedType::unknown);
        let part = |t: WrittenType| value(read(t));
        let picked = |picks: Vec<ReturnExpr>, bound: Option<StatedReturn>| {
            let bound = bound.unwrap_or_else(|| StatedReturn::Type(StatedType::unknown()));
            ReturnExpr::Picked { picks, otherwise: Box::new(bound.of_the_call()) }
        };
        // What the call decides a part of, the call decides.
        let over = |parts: Vec<StatedReturn>, now: &dyn Fn(Vec<StatedType>) -> StatedType, late: &dyn Fn(Vec<ReturnExpr>) -> ReturnExpr| {
            let called = parts.iter().any(|p| !matches!(p, StatedReturn::Type(_)));
            let at_site = now(parts.iter().cloned().map(value).collect());
            match called {
                true => StatedReturn::OfCall { gives: Box::new(late(parts.into_iter().map(StatedReturn::of_the_call).collect())), at_site: Some(at_site) },
                false => StatedReturn::Type(at_site),
            }
        };
        Some(match self {
            Composed::Relative(rel) => return site.relative(rel, home?).map(|c| rel.returns(c)),
            Composed::AnyOf(arms) => {
                return StatedReturn::any_of(arms.into_iter().map(|a| a.at(home, site, order)).collect(), order);
            }
            Composed::AllOf(parts) => {
                let parts: Vec<_> = parts.into_iter().map(|p| p.at(home, site, order)).collect::<Option<_>>()?;
                let at_site = StatedType::all_of(parts.iter().map(|p| p.clone().at_the_site(order)), order);
                match parts.iter().all(|p| matches!(p, StatedReturn::Type(_))) {
                    true => StatedReturn::Type(at_site?),
                    false => {
                        let gives = ReturnExpr::AllOf(parts.into_iter().map(StatedReturn::of_the_call).collect());
                        StatedReturn::OfCall { gives: Box::new(gives), at_site }
                    }
                }
            }
            Composed::List(of) => over(
                vec![read(*of)],
                &|mut v| StatedType::list_of(v.remove(0), ListForm::Ref),
                &|mut v| ReturnExpr::Operator(ParametricOp::ListOf(Box::new(v.remove(0)))),
            ),
            Composed::Map(of) => over(
                vec![read(of.0), read(of.1)],
                &|mut v| StatedType::map_of(v.remove(0), v.remove(0), ListForm::Ref),
                &|mut v| ReturnExpr::Operator(ParametricOp::MapOf(Box::new((v.remove(0), v.remove(0))))),
            ),
            Composed::Callable { parts, form } => {
                let on = form.on.and_then(|c| site.resolve(StatedType::class(&c)).bare_class().map(str::to_string));
                let form = CallableForm { on, ..form };
                over(
                    parts.into_iter().map(read).collect(),
                    &|mut takes| {
                        let returns = takes.pop().unwrap_or_else(StatedType::unknown);
                        StatedType::callable_type(takes, form.clone(), returns)
                    },
                    &|parts| ReturnExpr::Operator(ParametricOp::CallableOf { parts, form: form.clone() }),
                )
            }
            Composed::Tuple(of) => StatedReturn::Type(StatedType::tuple_of(of.into_iter().map(part).collect(), ListForm::Ref)),
            Composed::Shape { keys, rest } => {
                let keys = keys
                    .into_iter()
                    .map(|(key, optional, t)| {
                        let t = part(t);
                        (key, if optional { t.maybe_absent() } else { t })
                    })
                    .collect();
                let rest = rest.map(|r| (part(r.0), part(r.1)));
                StatedReturn::Type(StatedType::shape_of(keys, rest, ListForm::Ref))
            }
            Composed::Generic(class, args) => {
                let class = class.at(home, site, order)?;
                class.clone().at_the_site(order)?.bare_class()?;
                over(
                    std::iter::once(class).chain(args.into_iter().map(read)).collect(),
                    &|mut parts| {
                        let class = parts.remove(0);
                        class.bare_class().map_or_else(StatedType::unknown, |c| StatedType::generic(c, parts))
                    },
                    &|mut parts| ReturnExpr::Operator(ParametricOp::InstanceOf { of: Box::new(parts.remove(0)), args: parts }),
                )
            }
            Composed::Parameter(name, bound) => {
                let bound = bound.and_then(|b| b.at(home, site, order));
                let picks = site.picks(&name);
                if picks.is_empty() {
                    return bound;
                }
                let at_site = bound.clone().and_then(|b| b.at_the_site(order));
                StatedReturn::OfCall { gives: Box::new(picked(picks, bound)), at_site }
            }
            // TODO(class-string-returns): the class it names is not in it.
            Composed::ClassName(_) => StatedReturn::Type(StatedType::string()),
            Composed::Choice(of) => {
                let Choice { of, is, whole, then, otherwise } = *of;
                let unread = |b: Option<StatedReturn>| b.map_or_else(|| ReturnExpr::stated(StatedType::unknown()), StatedReturn::of_the_call);
                let of = match &of {
                    Subject::Passes(n) => {
                        let branches = [then, otherwise].map(|b| b.and_then(|b| b.at(home, site, order)));
                        let at_site = StatedReturn::any_of(branches.to_vec(), order).and_then(|e| e.at_the_site(order));
                        let guards = [ArgGuard::Exact(n + u32::from(site.on_an_object())), ArgGuard::Any];
                        let branches = guards.into_iter().zip(branches.map(unread)).collect();
                        return Some(StatedReturn::OfCall { gives: Box::new(ReturnExpr::UnionOnArgs { branches }), at_site });
                    }
                    Subject::Given(name) => site.given(name),
                    Subject::Picked(name) => Some(site.picks(name)).filter(|p| !p.is_empty()).map(|p| picked(p, None)),
                };
                let is = match is {
                    Some(WrittenType::Composed(Composed::ClassName(_))) => ArgTest::NamesClass,
                    is => is
                        .and_then(|t| t.at(home, site, order)?.at_the_site(order))
                        .filter(StatedType::is_known)
                        .map_or(ArgTest::Unread, |t| ArgTest::of(t, whole)),
                };
                let branches = [then, otherwise].map(|b| b.and_then(|b| b.at(home, site, order)));
                let either = StatedReturn::any_of(branches.to_vec(), order);
                let Some(of) = of else { return either };
                let at_site = either.and_then(|e| e.at_the_site(order));
                let [then, otherwise] = branches.map(|b| Box::new(unread(b)));
                StatedReturn::OfCall { gives: Box::new(ReturnExpr::When { of: Box::new(of), is, then, otherwise }), at_site }
            }
        })
    }
}
