//! The list reads that speak the engine's vocabulary: what a use leaves of
//! a value, and a list written out with entries the solver holds (the rest
//! of reading a list is `solver::value::list`).

use crate::solver::graph::Beside;
use super::{join, join_all, EntryGives, Held, InferredType, ListForm, Returns, Seq, SharedKeys, TypeOrder, Unordered, UseVerdict};
use crate::solver::graph::{KindTest, Kinds};
use crate::model::witnesses::{RefRep, RefTest, ScalarUse, UndefAtUse, Use, UseNeeds};

impl InferredType {
    /// The list a list written out gives (`[f(), 3]`, `(1, @rows)`, a
    /// call's arguments, what an end edit leaves), of `form`: the one rule
    /// every list is built by, whatever its spelling or language. Each entry
    /// is what its value reads and how many values its syntax gives, which
    /// decides only the part nothing types. Entries that are one value each
    /// are the slots as written; for any other the solver lays them out
    /// (`Core::entries`), as a term of its system where one is held by name.
    pub fn listed(entries: Vec<(InferredType, EntryGives)>, form: ListForm, order: &dyn TypeOrder) -> InferredType {
        // Every entry is evaluated, but for one that runs only where those
        // before it give none: one that never completes leaves the list
        // unbuilt.
        if let Some((never, _)) = entries.iter().find(|(t, g)| t.is_never() && *g != EntryGives::OneIfReached) {
            return never.clone();
        }
        // A default that never completes gives nothing where an argument was
        // passed, and ends the call where none was.
        if entries.iter().any(|(t, _)| t.is_never()) {
            let given = InferredType::listed(entries.into_iter().filter(|(t, _)| !t.is_never()).collect(), form, order);
            return match &given {
                InferredType::Sequence(seq) if seq.slots().is_empty() => InferredType::Never,
                _ => given,
            };
        }
        let list = |slots: Vec<InferredType>, form| InferredType::Sequence(Seq::tuple(slots.into_iter().map(Held::new).collect::<Vec<_>>().into(), form));
        // Copied where the list is built: a value that may be missing is an
        // undef in it, and one that is missing never ends it.
        let (values, gives): (Vec<_>, Vec<_>) = entries.into_iter().map(|(t, g)| { let t = t.stored(); let g = t.gives(g); (t, g) }).unzip();
        if gives.iter().all(|g| g.is_one()) {
            return list(values, form);
        }
        use crate::model::witnesses::solver::engine;
        let base = list(values, ListForm::Ref);
        let step = crate::model::witnesses::ProjectionStep::Entries { form, gives };
        if base.passes_named().into_iter().any(engine::solves) {
            return engine::mint_aux(base, engine::AuxOp::read(step));
        }
        engine::read_closed(&base, &step, order).unwrap_or_else(|| InferredType::list_of(InferredType::Unknown, form))
    }

    /// The value as an entry no syntax counts (a declared tuple's part, the
    /// values an edit adds): what it says it gives. Never one the solver
    /// holds by name, which says nothing yet.
    pub fn entry(self) -> (InferredType, EntryGives) {
        let gives = match self.spread(&Unordered) {
            Some(_) => EntryGives::List,
            None => EntryGives::One,
        };
        (self, gives)
    }

    /// How many values this gives as an entry whose syntax gives `gives`:
    /// one where the value is known whole and is one, whatever the syntax.
    pub fn gives(&self, gives: EntryGives) -> EntryGives {
        fn one(t: &InferredType) -> bool {
            use InferredType as T;
            match t {
                T::Optional(inner) | T::Hopefully(inner) => one(inner),
                T::Union(arms) => arms.iter().all(one),
                T::Sequence(seq) => seq.form == ListForm::Ref,
                T::HashWithKeys { form, .. } => *form == ListForm::Ref,
                T::Unknown | T::Open(_, _) | T::Never | T::Pending { .. } | T::Rec(_) | T::RecVar(_) | T::Lazy(_) | T::Branded { .. } => false,
                _ => true,
            }
        }
        if one(self) { EntryGives::One } else { gives }
    }

    /// A tuple as a declaration spells it, entry by entry: a list of
    /// values among them splices in (`Tuple[Int, Slurpy[ArrayRef[Str]]]`),
    /// and from the first entry that may be absent (`Optional[Str]`) on, the
    /// entries are one rest — a slot that may be missing is a rest's.
    pub fn declared_tuple(entries: Vec<InferredType>, form: ListForm) -> InferredType {
        let order = &Unordered;
        let mut entries = entries;
        if let Some(first_hoped) = entries.iter().position(|t| matches!(t, InferredType::Hopefully(_))) {
            let optional: Vec<InferredType> = entries
                .split_off(first_hoped)
                .into_iter()
                .map(|t| match t {
                    InferredType::Hopefully(inner) => *inner,
                    t => match t.spread(order) {
                        Some(s) => s.any_element(order).unwrap_or(InferredType::Unknown),
                        None => t,
                    },
                })
                .collect();
            let rest = join_all(&optional, order).unwrap_or(InferredType::Unknown);
            entries.push(InferredType::list_of(rest, ListForm::Values));
        }
        InferredType::listed(entries.into_iter().map(InferredType::entry).collect(), form, order)
    }
}

impl InferredType {
    /// Whether the value is open (`X|…`) is what a scalar use reads, so a
    /// value naming a pass still being solved, or a join holding one, is
    /// `held` whole: the solver settles whether it is open.
    fn used_in_scalar(&self, s: ScalarUse, order: &dyn TypeOrder, held: &mut dyn FnMut(&InferredType) -> InferredType) -> InferredType {
        use InferredType as T;
        let made = || T::Open(Box::new(s.made()), Beside::Anything);
        let names_a_pass = |t: &T| match t {
            T::Pending { .. } => true,
            T::Union(arms) => arms.iter().any(|a| matches!(a, T::Pending { .. })),
            _ => false,
        };
        match self {
            T::Hopefully(inner) | T::Optional(inner) if names_a_pass(inner) => held(self),
            t if names_a_pass(t) => held(self),
            T::Unknown => made(),
            T::Open(known, _) if **known == T::Unknown => made(),
            T::Open(known, by) => T::with_beside((**known).clone(), *by, by.told(made()), order),
            // Whether the value may be absent or undef is beside its arms:
            // the use names the untyped part under it.
            T::Hopefully(inner) => T::hoped(inner.used_in_scalar(s, order, held)),
            T::Optional(inner) => join(&T::Undef, &inner.used_in_scalar(s, order, held), order),
            // Nobody has typed it, so whether it is open is told later.
            T::Lazy(_) => held(self),
            T::Union(arms) if arms.iter().any(|a| matches!(a, T::Lazy(_))) => join_all(&arms.iter().map(|a| a.used_in_scalar(s, order, held)).collect::<Vec<_>>(), order).unwrap_or(T::Never),
            _ => self.clone(),
        }
    }
}

/// What a value is asked to be where code uses it.
#[derive(Clone, Copy)]
pub enum UsedAs<'a> {
    Reference(UseNeeds),
    /// A method is called on it. `every_class_has_it`: whether the language
    /// gives every class the method (perl's `can`).
    Method { every_class_has_it: &'a dyn Fn() -> bool },
}

/// Whether a value takes a use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Takes {
    Yes,
    Dies,
    CannotTell(Unsaid),
}

/// What keeps a value from saying whether it takes a use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unsaid {
    /// Nothing types it, or some path brings what nothing types.
    Untyped,
    /// The solver still holds it, or it wears a mark.
    Unsolved,
    /// It is one of several, and they differ.
    OneOfSeveral,
    /// A reference known only by its uses: it may be an object.
    MayBeBlessed,
    /// A string may name a class.
    MayNameAClass,
    /// An object may overload the deref.
    MayOverload,
    /// A list by value is no scalar a use could hold.
    AList,
}

impl InferredType {
    /// Whether the value takes the use: the one answer every check of a use
    /// and every narrowing past one reads.
    ///
    /// Each kind of value is named for each use, so a new one of either has to
    /// say (`layering_tests::a_use_is_answered_for_every_kind_of_value`).
    pub fn takes(&self, used: UsedAs) -> Takes {
        use InferredType as T;
        let held_as = |rep: RefRep, plain: bool| match used {
            UsedAs::Reference(needs) if needs.rep == rep => Takes::Yes,
            UsedAs::Reference(_) => Takes::Dies,
            // A reference dies on every method unless it is blessed.
            UsedAs::Method { .. } if plain => Takes::Dies,
            UsedAs::Method { .. } => Takes::CannotTell(Unsaid::MayBeBlessed),
        };
        let text = |a_method: Takes| match used {
            UsedAs::Reference(needs) if needs.strings => Takes::Yes,
            UsedAs::Reference(_) => Takes::Dies,
            UsedAs::Method { .. } => a_method,
        };
        match self {
            T::HashRef => held_as(RefRep::Hash, false),
            T::ArrayRef => held_as(RefRep::Array, false),
            T::HashWithKeys { form: ListForm::Ref, made, .. } => held_as(RefRep::Hash, *made),
            T::Sequence(seq) if seq.form == ListForm::Ref => held_as(RefRep::Array, seq.made),
            T::CodeRef { return_edge: Some(Returns::At(_)) } => held_as(RefRep::Code, true),
            T::CodeRef { return_edge: Some(_) | None } => held_as(RefRep::Code, false),
            T::HashWithKeys { form: ListForm::Values, .. } | T::Sequence(_) => Takes::CannotTell(Unsaid::AList),
            T::ClassName(_) | T::AllOf(_) | T::Object { .. } | T::FirstParam { .. } | T::Parametric(_) | T::TypeConstraintOf(_) => match used {
                UsedAs::Reference(needs) if needs.objects => Takes::CannotTell(Unsaid::MayOverload),
                UsedAs::Reference(_) => Takes::Dies,
                UsedAs::Method { .. } => Takes::Yes,
            },
            // A compiled pattern is a blessed scalar: no container is in it.
            T::Regexp => match used {
                UsedAs::Reference(_) => Takes::Dies,
                UsedAs::Method { .. } => Takes::Yes,
            },
            T::String | T::Text(_) | T::RefTagOf { .. } => text(Takes::CannotTell(Unsaid::MayNameAClass)),
            // Looked up as a class name, which nothing declares.
            T::Numeric | T::Bool => text(match used {
                UsedAs::Method { every_class_has_it } if every_class_has_it() => Takes::Yes,
                UsedAs::Method { .. } | UsedAs::Reference(_) => Takes::Dies,
            }),
            T::Undef => match used {
                UsedAs::Reference(UseNeeds { undef: UndefAtUse::Vivifies, rep: RefRep::Hash | RefRep::Array, .. } | UseNeeds { undef: UndefAtUse::Stays, .. }) => Takes::Yes,
                UsedAs::Reference(_) | UsedAs::Method { .. } => Takes::Dies,
            },
            T::Hopefully(inner) | T::Optional(inner) => inner.takes(used).beside(T::Undef.takes(used)),
            T::Union(arms) => arms.iter().map(|a| a.takes(used)).reduce(Takes::beside).unwrap_or(Takes::CannotTell(Unsaid::Untyped)),
            T::Unknown | T::Open(_, _) => Takes::CannotTell(Unsaid::Untyped),
            T::Never | T::Pending { .. } | T::Rec(_) | T::RecVar(_) | T::Lazy(_) | T::Branded { .. } => Takes::CannotTell(Unsaid::Unsolved),
        }
    }

    /// The arms a use dies on, and whether others go on. Undef is left out:
    /// every reader tells it apart. What an operator gives dies as its known
    /// arms do, but never for sure: an overload may give something else.
    pub fn where_it_dies(&self, used: UsedAs) -> UseVerdict {
        if self.is_never() {
            return UseVerdict::NeverRuns;
        }
        let overloadable = matches!(self.defined_part(), Some(InferredType::Open(_, Beside::Overload)));
        if self.receiver_is_open() && !overloadable || !self.is_known() {
            return UseVerdict::Takes;
        }
        let arms = self.receiver_arms();
        let said: Vec<Takes> = arms.iter().map(|a| a.takes(used)).collect();
        // A number beside a string is one plain scalar nobody typed (what a
        // failed `ref $x` leaves), and that may name a class.
        let plain = said.contains(&Takes::CannotTell(Unsaid::MayNameAClass));
        let mut dying: Vec<InferredType> = Vec::new();
        let mut all = !overloadable;
        for (arm, said) in arms.iter().zip(said) {
            let dies = said == Takes::Dies && !(plain && matches!(arm, InferredType::Numeric | InferredType::Bool));
            all &= dies;
            let told = match (used, arm) {
                // What a container holds has no part in it.
                (UsedAs::Method { .. }, InferredType::Sequence(_)) => InferredType::ArrayRef,
                (UsedAs::Method { .. }, InferredType::HashWithKeys { .. }) => InferredType::HashRef,
                (UsedAs::Method { .. } | UsedAs::Reference(_), arm) => arm.clone(),
            };
            if dies && !dying.contains(&told) {
                dying.push(told);
            }
        }
        match (dying.is_empty(), all) {
            (true, _) => UseVerdict::Takes,
            (false, true) => UseVerdict::Dies(dying),
            (false, false) => UseVerdict::MayDie(dying),
        }
    }
}

impl Takes {
    /// What a value that may be either says.
    fn beside(self, other: Takes) -> Takes {
        match (self, other) {
            (a, b) if a == b => a,
            (Takes::CannotTell(why), _) | (_, Takes::CannotTell(why)) => Takes::CannotTell(why),
            (Takes::Yes | Takes::Dies, _) => Takes::CannotTell(Unsaid::OneOfSeveral),
        }
    }
}

impl InferredType {
    /// [`Self::used`], with `held` answering for a value the solver still
    /// holds by name. A right side nobody has typed yet notes the use, met
    /// once it is typed.
    pub fn used_by(&self, by: Use, order: &dyn TypeOrder, held: &mut dyn FnMut(&InferredType) -> InferredType) -> InferredType {
        let held = &mut |t: &InferredType| match t {
            InferredType::Lazy(l) => InferredType::Lazy(l.past(by)),
            t => held(t),
        };
        match by {
            Use::Ref(needs) => self.admitted_by(needs, order, held),
            Use::Failed(test) => self.refused_by(test, order, held),
            Use::Reference => self.referring_by(order, held),
            Use::Kind(test) => self.kind_tested(test, order, held),
            Use::Number { plain } => self.numbers_by(plain, order, held),
            Use::Scalar(s) => self.used_in_scalar(s, order, held),
        }
    }
}

impl InferredType {
    /// What a use leaves of the value (`Use`): as a reference, the arms it
    /// admits ([`Self::admitted`]); in a scalar context, every arm, with the
    /// part nothing types named by the context.
    pub fn used(&self, by: Use, order: &dyn TypeOrder) -> InferredType {
        self.used_by(by, order, &mut |t| t.clone())
    }
}

impl InferredType {
    /// [`Self::admitted`], with `held` answering for the value of a pass
    /// still being solved, and for a right side nobody has typed yet (an arm
    /// met once it closes, or once it is typed).
    pub fn admitted_by(&self, needs: UseNeeds, order: &dyn TypeOrder, held: &mut dyn FnMut(&InferredType) -> InferredType) -> InferredType {
        use InferredType as T;
        let bare = || match needs.rep {
            RefRep::Hash => T::HashRef,
            RefRep::Array => T::ArrayRef,
            RefRep::Code => T::CodeRef { return_edge: None },
        };
        let unset = || match (needs.undef, needs.rep) {
            (UndefAtUse::Vivifies, RefRep::Hash) => T::HashWithKeys { keys: SharedKeys::in_order(vec![]), rest: None, form: ListForm::Ref, made: true },
            (UndefAtUse::Vivifies, RefRep::Array) => T::Sequence(Seq::new(vec![], vec![], ListForm::Ref, true)),
            (UndefAtUse::Vivifies, RefRep::Code) | (UndefAtUse::Fails, _) => T::Never,
            (UndefAtUse::Stays, _) => T::Undef,
        };
        let join2 = |a: T, b: T| join(&a, &b, order);
        match self {
            T::Unknown if needs.strings => T::Unknown,
            T::Unknown => bare(),
            T::Open(known, by) => T::with_beside(known.admitted_by(needs, order, held), *by, T::Unknown.admitted(needs, order), order),
            T::Hopefully(inner) if needs.undef == UndefAtUse::Stays => T::hoped(inner.admitted_by(needs, order, held)),
            T::Hopefully(inner) | T::Optional(inner) => join2(inner.admitted_by(needs, order, held), unset()),
            T::Undef => unset(),
            // One join of all: arm by arm, a value of n arms is n joins of up
            // to n.
            T::Union(arms) => join_all(&arms.iter().map(|a| a.admitted_by(needs, order, held)).collect::<Vec<_>>(), order).unwrap_or(T::Never),
            T::Never => T::Never,
            T::Pending { .. } | T::Lazy(_) => held(self),
            // One value: it stands unless the use dies on it.
            one => match one.takes(UsedAs::Reference(needs)) {
                Takes::Dies => T::Never,
                Takes::Yes | Takes::CannotTell(_) => one.clone(),
            },
        }
    }
}

impl InferredType {
    /// What a use as a reference leaves of this past the use
    /// (`ProjectionStep::Admits`): each arm the use admits, an undef or
    /// absent value as the use makes it, and nothing of the arms it dies on;
    /// [`InferredType::Never`] when it dies on every one. A meet, so it is
    /// monotone and idempotent; the solver's `PStep::Admits` reads the same.
    /// What nothing names becomes the reference the use takes, unless a
    /// string may name a package variable there.
    pub fn admitted(&self, needs: UseNeeds, order: &dyn TypeOrder) -> InferredType {
        self.admitted_by(needs, order, &mut |t| t.clone())
    }
}

impl InferredType {
    /// What a failed `test` leaves of the value
    /// (`Use::Failed`): every arm but the ones the test always passes. What
    /// nothing types may still be anything, so it stays open, unless the
    /// test passes every reference: what is left is a plain scalar. An undef
    /// or absent value is no reference, so it stays.
    fn refused_by(&self, test: RefTest, order: &dyn TypeOrder, held: &mut dyn FnMut(&InferredType) -> InferredType) -> InferredType {
        use InferredType as T;
        let drop_if = |passes: bool| if passes { T::Never } else { self.clone() };
        match self {
            T::Unknown if test.every => T::Optional(Box::new(join(&T::Numeric, &T::String, order))),
            T::Open(known, by) => {
                let rest = T::Unknown.refused_by(test, order, held);
                // An overload's undef is said beside it, among the known.
                let rest = match by {
                    Beside::Overload => rest.without_undef().unwrap_or(T::Never),
                    Beside::Anything => rest,
                };
                T::with_beside(known.refused_by(test, order, held), *by, rest, order)
            }
            T::Hopefully(inner) => T::hoped(inner.refused_by(test, order, held)),
            T::Optional(inner) => join(&T::Undef, &inner.refused_by(test, order, held), order),
            T::Union(arms) => arms.iter().fold(T::Never, |acc, a| join(&acc, &a.refused_by(test, order, held), order)),
            T::HashRef | T::HashWithKeys { form: ListForm::Ref, .. } => drop_if(test.hash),
            T::ArrayRef => drop_if(test.array),
            T::Sequence(seq) if seq.form == ListForm::Ref => drop_if(test.array),
            T::CodeRef { .. } => drop_if(test.code),
            // An object by what it holds, or a regexp, is surely a reference.
            // A class type is its objects and its name alike.
            T::Object { .. } | T::Regexp => drop_if(test.every),
            T::ClassName(_) | T::AllOf(_) | T::FirstParam { .. } | T::Parametric(_) | T::TypeConstraintOf(_) => self.clone(),
            T::Pending { .. } | T::Lazy(_) => held(self),
            T::Unknown | T::Undef | T::Never | T::String | T::Numeric | T::Bool | T::RefTagOf { .. } | T::Text(_) => self.clone(),
            // A container by value is no reference; the rest say nothing
            // yet of their arms.
            T::HashWithKeys { form: ListForm::Values, .. } | T::Sequence(_) => self.clone(),
            T::Rec(_) | T::RecVar(_) | T::Branded { .. } => self.clone(),
        }
    }

    /// What a test of its kind leaves of the value (`Use::Kind`), by how it
    /// came out: the arms that may have come out so, and what nothing types
    /// as the one kind a test that held tells of. Null fails each.
    fn kind_tested(&self, test: KindTest, order: &dyn TypeOrder, held: &mut dyn FnMut(&InferredType) -> InferredType) -> InferredType {
        use InferredType as T;
        let bare = || match test.passes {
            _ if !test.held => T::Unknown,
            Kinds::STRING => T::String,
            Kinds::NUMBER => T::Numeric,
            Kinds::BOOL => T::Bool,
            Kinds::ARRAY => T::HashRef,
            _ => T::Unknown,
        };
        match self {
            T::Unknown => bare(),
            T::Open(known, by) => T::with_beside(known.kind_tested(test, order, held), *by, bare(), order),
            T::Hopefully(inner) | T::Optional(inner) if test.held => inner.kind_tested(test, order, held),
            T::Hopefully(inner) => T::hoped(inner.kind_tested(test, order, held)),
            T::Optional(inner) => join(&T::Undef, &inner.kind_tested(test, order, held), order),
            T::Undef => if test.held { T::Never } else { T::Undef },
            T::Union(arms) => join_all(&arms.iter().map(|a| a.kind_tested(test, order, held)).collect::<Vec<_>>(), order).unwrap_or(T::Never),
            T::Pending { .. } | T::Lazy(_) => held(self),
            T::Never => T::Never,
            _ if test.may_stand(self.kinds()) => self.clone(),
            _ => T::Never,
        }
    }

    /// What a passed `looks_like_number $x` leaves of the value
    /// (`Use::Number`): each arm as a number where it may read as one. A
    /// class that is `plain` is only its name, which reads as none.
    fn numbers_by(&self, plain: bool, order: &dyn TypeOrder, held: &mut dyn FnMut(&InferredType) -> InferredType) -> InferredType {
        use InferredType as T;
        let object = || if plain { T::Never } else { self.clone() };
        match self {
            T::Unknown if plain => T::Numeric,
            T::Unknown => T::Open(Box::new(T::Numeric), Beside::Anything),
            T::Open(known, Beside::Overload) if plain => known.numbers_by(plain, order, held),
            T::Open(known, by) => T::with_beside(known.numbers_by(plain, order, held), *by, by.told(T::Unknown.numbers_by(plain, order, held)), order),
            T::Hopefully(inner) | T::Optional(inner) => inner.numbers_by(plain, order, held),
            T::Union(arms) => arms.iter().fold(T::Never, |acc, a| join(&acc, &a.numbers_by(plain, order, held), order)),
            T::Numeric | T::Bool => self.clone(),
            T::String | T::Text(_) => T::Numeric,
            T::RefTagOf { .. } => T::Numeric,
            T::Undef | T::Never => T::Never,
            T::HashRef | T::ArrayRef | T::CodeRef { .. } | T::HashWithKeys { form: ListForm::Ref, .. } => T::Never,
            T::Sequence(seq) if seq.form == ListForm::Ref => T::Never,
            T::ClassName(_) | T::AllOf(_) | T::Object { .. } | T::FirstParam { .. } | T::Parametric(_) | T::TypeConstraintOf(_) => object(),
            T::Pending { .. } | T::Lazy(_) => held(self),
            T::HashWithKeys { form: ListForm::Values, .. } | T::Sequence(_) => self.clone(),
            T::Regexp | T::Rec(_) | T::RecVar(_) | T::Branded { .. } => self.clone(),
        }
    }

    /// What a passed `ref $x` leaves of the value (`Use::Reference`): every
    /// arm but those that are no reference.
    fn referring_by(&self, order: &dyn TypeOrder, held: &mut dyn FnMut(&InferredType) -> InferredType) -> InferredType {
        use InferredType as T;
        match self {
            T::Undef | T::String | T::Numeric | T::Bool | T::RefTagOf { .. } | T::Text(_) => T::Never,
            T::Open(known, by) => T::with_beside(known.referring_by(order, held), *by, T::Unknown, order),
            T::Hopefully(inner) | T::Optional(inner) => inner.referring_by(order, held),
            T::Union(arms) => arms.iter().fold(T::Never, |acc, a| join(&acc, &a.referring_by(order, held), order)),
            T::Pending { .. } | T::Lazy(_) => held(self),
            T::Unknown | T::Never => self.clone(),
            T::HashRef | T::ArrayRef | T::CodeRef { .. } | T::HashWithKeys { .. } | T::Sequence(_) => self.clone(),
            T::ClassName(_) | T::AllOf(_) | T::Object { .. } | T::FirstParam { .. } | T::Parametric(_) | T::TypeConstraintOf(_) | T::Regexp => self.clone(),
            T::Rec(_) | T::RecVar(_) | T::Branded { .. } => self.clone(),
        }
    }
}

pub use crate::solver::graph::{ListOp, COMPUTED_SLOTS};

#[cfg(test)]
#[path = "takes_tests.rs"]
mod takes_tests;
