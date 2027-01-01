//! The type a source site states: a declared spelling, a literal, a class
//! named by where it is written.

use crate::solver::graph::Beside;
use super::super::{join::join_all, CallableForm, Kinds, ListForm, ObjectOf, ParametricType, RefTagFn, Returns, Value};
use crate::solver::order::{Subsumption, TypeOrder};

/// A value as a source site states it, the one thing a pack or an extractor
/// mints. It holds the solver's value and is opaque: a producer picks a
/// constructor and asks the questions below, and cannot match a variant, so
/// what a spelling means has one home and a change to the lattice's shapes
/// reaches no pack.
#[derive(Debug, Clone, PartialEq)]
pub struct Stated<K: Kinds>(Value<K>);

/// How a reader spells a type that may mention a template's parameters
/// ([`Stated::over_template`]).
pub trait TemplateReader<K: Kinds> {
    type Out;
    /// What parameter `name` reads as, `None` when `name` is no parameter.
    fn param(&self, name: &str) -> Option<Self::Out>;
    /// `base` over arguments, one of which at least mentions a parameter.
    fn instance(&self, base: &str, args: Vec<Self::Out>) -> Self::Out;
    /// An argument that mentions none.
    fn plain(&self, arg: Stated<K>) -> Self::Out;
}

/// The longest string a value tells apart, in bytes: a class, a key and a
/// mode are short, and a query or a message says nothing by its text.
const LONGEST_TEXT: usize = 64;

impl<K: Kinds> Stated<K> {
    pub fn number() -> Self {
        Stated(Value::Numeric)
    }

    /// The string `text`: past [`LONGEST_TEXT`] only that it is one.
    pub fn text(text: impl Into<String>) -> Self {
        let text = text.into();
        Stated(match text.len() <= LONGEST_TEXT {
            true => Value::Text(text),
            false => Value::String,
        })
    }

    pub fn string() -> Self {
        Stated(Value::String)
    }

    pub fn boolean() -> Self {
        Stated(Value::Bool)
    }

    /// The null value's type (`undef`, `None`, `null`, `nullptr`).
    pub fn null() -> Self {
        Stated(Value::Undef)
    }

    /// A callable, its body where one is written (`returns`: where what it
    /// returns is read).
    pub fn callable(returns: Option<K::Attachment>) -> Self {
        Stated(Value::CodeRef { return_edge: returns.map(Returns::At) })
    }

    /// A callable of the type that takes these and returns this.
    pub fn callable_type(takes: Vec<Self>, form: CallableForm, returns: Self) -> Self {
        Stated(Value::callable_type(takes.into_iter().chain([returns]).map(|t| t.0).collect(), form))
    }

    pub fn regexp() -> Self {
        Stated(Value::Regexp)
    }

    /// The string a reftype builtin (`via`) gives of its operand: `of` is
    /// where the operand's value is read, `None` for a builtin that never
    /// names a class.
    pub fn ref_tag(subject: Option<String>, site: K::LocalSite, via: RefTagFn, of: Option<K::LocalSite>) -> Self {
        Stated(Value::RefTagOf { subject, site, via, of, names: None })
    }

    /// A type the site names nothing of: an element no annotation reads.
    pub fn unknown() -> Self {
        Stated(Value::Unknown)
    }

    /// An object of the class `name` and none below it: what the source
    /// makes or names.
    pub fn exactly(name: impl Into<String>) -> Self {
        Stated(Value::ClassName(ObjectOf::exactly(name)))
    }

    /// An object of the class `name`, or of one below it.
    pub fn class(name: impl Into<String>) -> Self {
        Stated(Value::ClassName(ObjectOf::or_below(name)))
    }

    /// The object a sub of `package` is called on.
    pub fn first_param(package: impl Into<String>) -> Self {
        Stated(Value::FirstParam { package: package.into() })
    }

    /// A reference to a list of anything.
    pub fn any_list() -> Self {
        Stated(Value::ArrayRef)
    }

    /// A reference to a map of anything.
    pub fn any_map() -> Self {
        Stated(Value::HashRef)
    }

    /// A list of any length, each value `elem`.
    pub fn list_of(elem: Self, form: ListForm) -> Self {
        Stated(Value::list_of(elem.0, form))
    }

    /// A map from `key` to `value`, no key named.
    pub fn map_of(key: Self, value: Self, form: ListForm) -> Self {
        Stated(Value::map_of(key.0, value.0, form))
    }

    /// A list of exactly these values, in order; none is the empty list.
    pub fn tuple_of(slots: Vec<Self>, form: ListForm) -> Self {
        Stated(Value::tuple_of(slots.into_iter().map(|s| s.0).collect(), None, form))
    }

    /// These values, in order, then any number of `rest`.
    pub fn tuple_then(slots: Vec<Self>, rest: Self, form: ListForm) -> Self {
        Stated(Value::tuple_of(slots.into_iter().map(|s| s.0).collect(), Some(rest.0), form))
    }

    /// The map with no keys.
    pub fn no_keys(form: ListForm) -> Self {
        Stated(Value::shape_of(Vec::new(), None, form))
    }

    /// The empty map: the empty list in a language where a list is a map,
    /// which a key write makes a map.
    pub fn empty_map(form: ListForm, order: &dyn TypeOrder) -> Self {
        match order.holds(Subsumption::ListIntoMap) {
            true => Self::tuple_of(Vec::new(), form),
            false => Self::no_keys(form),
        }
    }

    /// These keys, a [`Self::maybe_absent`] one perhaps missing, then (with
    /// `rest`) any other key of that value.
    pub fn shape_of(keys: Vec<(String, Self)>, rest: Option<(Self, Self)>, form: ListForm) -> Self {
        let keys = keys.into_iter().map(|(k, v)| (k, v.0)).collect();
        Stated(Value::shape_of(keys, rest.map(|(k, v)| (k.0, v.0)), form))
    }

    /// This, or what a class that overloads the operator makes it give.
    pub fn or_overloaded(self) -> Self {
        Stated(Value::with_beside(self.0, Beside::Overload, Value::Unknown, &crate::solver::order::Unordered))
    }

    /// This, or the null value.
    pub fn maybe_undef(self) -> Self {
        Stated(self.0.or_undef())
    }

    /// What a slot holds that may be missing, which null in it is not.
    pub fn maybe_absent(self) -> Self {
        Stated(Value::hoped(self.0))
    }

    /// A container as its values: where a list is read it gives its
    /// elements, not one reference. `None` for a type that is no container.
    pub fn as_values(self) -> Option<Self> {
        Some(Stated(match self.0 {
            Value::Sequence(mut s) => {
                s.form = ListForm::Values;
                Value::Sequence(s)
            }
            Value::HashWithKeys { keys, rest, made, .. } => Value::HashWithKeys { keys, rest, form: ListForm::Values, made },
            Value::ArrayRef => Value::list_of(Value::Unknown, ListForm::Values),
            Value::HashRef => Value::map_of(Value::String, Value::Unknown, ListForm::Values),
            _ => return None,
        }))
    }

    /// The key and the value of every pair a list of pairs gives, where it
    /// names none.
    pub fn values_of_pairs(&self) -> Option<(Self, Self)> {
        match &self.0 {
            Value::HashWithKeys { rest: Some(r), form: ListForm::Values, .. } => {
                Some((Stated(r.key.open().into_owned()), Stated(r.value.open().into_owned())))
            }
            _ => None,
        }
    }

    /// The object that checks a value against `inner`; `None` for one whose
    /// constraint names nothing a type says.
    pub fn constraint(inner: Option<Self>) -> Self {
        Stated(Value::TypeConstraintOf(inner.map(|t| Box::new(t.0))))
    }

    /// The generic class `base` over `args`.
    pub fn generic(base: impl Into<String>, args: Vec<Self>) -> Self {
        let args = args.into_iter().map(|a| a.0).collect();
        Stated(Value::Parametric(ParametricType::Instance { base: base.into(), args }))
    }

    /// The template instance a C++ spelling names (`Box<Widget>`), `None`
    /// for a spelling that is no template's.
    pub fn template_spelling(text: &str) -> Option<Self> {
        ParametricType::instance_from_spelling(text).map(|p| Stated(Value::Parametric(p)))
    }

    /// The type a declaration spells by its alternatives (`A | B`, `?T`, or
    /// one alone): their join. An alternative nothing reads leaves the whole
    /// unread, rather than claiming the others; null alone is an alternative
    /// of a union, no type of its own.
    pub fn any_of(alternatives: impl IntoIterator<Item = Option<Self>>, order: &dyn TypeOrder) -> Option<Self> {
        let all: Vec<Value<K>> = alternatives.into_iter().map(|a| a.map(|s| s.0)).collect::<Option<_>>()?;
        match all.as_slice() {
            [Value::Undef] => None,
            _ => join_all(&all, order).map(Stated),
        }
    }

    /// An object that is of every class `facts` name (`A&B`), a class another
    /// stands below left out. One nothing reads, or that is no class, leaves
    /// the whole unread.
    pub fn all_of(facts: impl IntoIterator<Item = Option<Self>>, order: &dyn TypeOrder) -> Option<Self> {
        let all: Vec<Value<K>> = facts.into_iter().map(|a| a.map(|s| s.0)).collect::<Option<_>>()?;
        all.iter().all(|f| f.class_name().is_some()).then(|| Value::all_of(all, order)).flatten().map(Stated)
    }

    /// What a constraint value admits, `None` for a type that is no
    /// constraint or one whose constraint names nothing expressible.
    pub fn constrained_inner(&self) -> Option<Self> {
        self.0.constrained_inner().cloned().map(Stated)
    }

    /// The type with every class it names, at any depth, read through `f`.
    pub fn map_class_names(self, f: &mut dyn FnMut(&str) -> String) -> Self {
        Stated(self.0.map_class_names(f))
    }

    /// The class the type is, where a bare class name is all it is.
    pub fn bare_class(&self) -> Option<&str> {
        match &self.0 {
            Value::ClassName(c) => Some(&c.class),
            _ => None,
        }
    }

    /// The type says something of the value it types.
    pub fn is_known(&self) -> bool {
        self.0.is_known()
    }

    /// One of the values it may be is a list or a map it says nothing in, or
    /// a class it gives no type arguments.
    pub fn may_leave_out(&self) -> bool {
        self.0.receiver_arms().iter().any(|a| matches!(a, Value::HashRef | Value::ArrayRef | Value::ClassName(_)))
    }

    /// The value may be the null value.
    pub fn may_be_undef(&self) -> bool {
        self.0.may_be_undef()
    }

    /// The type in `reader`'s spelling where it mentions one of the
    /// template's parameters, as itself or under a generic class; `None`
    /// where it mentions none.
    pub fn over_template<R: TemplateReader<K>>(&self, reader: &R) -> Option<R::Out> {
        over_template(&self.0, reader)
    }

    /// The value, for whoever keeps the bag ([`Kinds::Opener`]): its
    /// payloads, bounds and deferred returns are made from it.
    pub fn into_bag_value(self, _: K::Opener) -> Value<K> {
        self.0
    }

    /// The way back in, for a value something outside the source states.
    pub fn from_bag_value(value: Value<K>, _: K::Opener) -> Self {
        Stated(value)
    }
}

fn over_template<K: Kinds, R: TemplateReader<K>>(t: &Value<K>, reader: &R) -> Option<R::Out> {
    match t {
        Value::ClassName(n) => reader.param(&n.class),
        Value::Parametric(ParametricType::Instance { base, args }) => {
            let read: Vec<Option<R::Out>> = args.iter().map(|a| over_template(a, reader)).collect();
            read.iter().any(Option::is_some).then(|| {
                let args = args.iter().zip(read).map(|(a, r)| r.unwrap_or_else(|| reader.plain(Stated(a.clone())))).collect();
                reader.instance(base, args)
            })
        }
        _ => None,
    }
}
