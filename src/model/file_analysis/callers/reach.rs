//! Where a sub taken as a value may get to in the file that takes it
//! (`docs/adr/callers-types.md`). A large file passes hundreds of variables
//! to calls, and typing each to see whether it is the sub took seconds.

use std::collections::HashSet;

use super::*;
use crate::model::file_analysis::WriteKey;
use crate::model::witnesses::{Composite, HashPart, MemberAspect, ProjectionStep, ReturnExpr, SlotValue, Witness, WitnessAttachment, WitnessPayload};

/// How a value has the sub: it is it, or it holds it in a part.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Has {
    Itself,
    Inside,
}

/// Where a fact reads a value from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum From<'f> {
    /// What is known at a place of the bag.
    Value(WitnessAttachment),
    /// `$_` in the body of a sub: each loop has its own.
    Topic(Option<SymbolId>),
    /// A slot, of whatever object: one is written through one variable and
    /// read through another.
    Slot(&'f str),
    /// What a sub of this name returns.
    Returned(&'f str),
}

/// What a fact makes of a value it reads.
#[derive(Debug, Clone)]
enum Makes<'f> {
    /// The value it reads.
    That,
    /// A value holding it under these keys, outermost first; none where no
    /// key is known.
    Around(Vec<&'f str>),
    /// Whatever a call it is passed to makes of it: it may come back, or be
    /// kept in what comes back under the name it is passed by.
    Passed(Option<&'f str>),
    /// Something of it: any part, or all of it.
    Any,
}

/// One value a fact reads: where from, whether a part of what is there, and
/// what the fact makes of it.
struct Reading<'f> {
    fact: usize,
    part: bool,
    makes: Makes<'f>,
}

/// Where in a file a sub it takes as a value may get to, by the file's syntax:
/// what is read off a place it was put in, off a call it was passed to, off a
/// sub that returns it. No type is asked, and more is reached than holds the
/// sub: what is not reached need not be typed to know it does not. A slot is
/// told by its name alone: `TODO(kept-sub-callers)`.
pub(super) struct Reach<'f> {
    file: &'f FileAnalysis,
    met: HashSet<(From<'f>, Has)>,
}

/// Where the value at `att`, named at `at`, is read from, and whether it is a
/// part of that.
fn read_from<'f>(file: &'f FileAnalysis, att: &'f WitnessAttachment, at: Point) -> (From<'f>, bool) {
    match att {
        WitnessAttachment::Place(p) => {
            let whole = || match &p.root {
                Binding::Package(_, name) if name == crate::model::conventions::TOPIC_VARIABLE => From::Topic(file.subs_around(at).next().map(|sub| sub.id)),
                root => From::Value(WitnessAttachment::Place(Box::new(Place { root: root.clone(), path: Vec::new() }))),
            };
            let mut part = false;
            for step in p.path.iter().rev() {
                match step {
                    PathStep::Hash(Slots::One(Slot::Const(name))) | PathStep::Member(name) => return (From::Slot(name), part),
                    PathStep::Hash(_) | PathStep::Array(_) => part = true,
                    PathStep::Deref => {}
                }
            }
            (whole(), part)
        }
        WitnessAttachment::Member { name, aspect: MemberAspect::Holds, .. } | WitnessAttachment::SlotWrites { name, .. } => (From::Slot(name), false),
        WitnessAttachment::Member { name, aspect: MemberAspect::Returns, .. } => (From::Returned(name), false),
        WitnessAttachment::Symbol(sub) | WitnessAttachment::SymbolReturnArm(sub) => (From::Returned(&file.symbol(*sub).name), false),
        _ => (From::Value(att.clone()), false),
    }
}

/// Tells `f` each value `payload` reads that it may hand on, and what it
/// makes of it: a test it runs under is no part of it.
fn readings<'f>(file: &'f FileAnalysis, w: &'f Witness, payload: &'f WitnessPayload, f: &mut dyn FnMut(From<'f>, bool, Makes<'f>)) {
    let mut tell = |of: Result<&'f WitnessAttachment, From<'f>>, makes: Makes<'f>| {
        let (from, part) = of.map_or_else(|named| (named, false), |att| read_from(file, att, w.span.start));
        f(from, part, makes);
    };
    if let Some((counted, args)) = file.counted(w) {
        let named = std::iter::once(None).chain(args.iter().map(|arg| file.text_at(arg.value())));
        args.iter().zip(named).for_each(|(arg, named)| tell(Ok(arg.value()), Makes::Passed(named)));
        if let Counted::ByName(name, _) = counted {
            tell(Err(From::Returned(name)), Makes::That);
        }
        return;
    }
    let under = |hops: &'f [WriteKey]| hops.iter().filter_map(|k| if let WriteKey::Hash(name) = k { Some(name.as_str()) } else { None }).collect();
    let mut arms = vec![payload];
    while let Some(arm) = arms.pop() {
        match arm {
            WitnessPayload::Edge(of) | WitnessPayload::SlotWrite { value: SlotValue::Holds(of), .. } => tell(Ok(of), Makes::That),
            WitnessPayload::SlotWrite { value: SlotValue::Extends(x), .. } | WitnessPayload::Extend(x) => {
                x.value.iter().flat_map(|v| v.sources()).for_each(|of| tell(Ok(of), Makes::Around(under(&x.hops))));
            }
            WitnessPayload::Projected { step: ProjectionStep::HashKey(name) | ProjectionStep::ValueHop { member: name, .. }, .. } => tell(Err(From::Slot(name)), Makes::That),
            // What a test leaves of the place it tests.
            WitnessPayload::Projected { step: ProjectionStep::Compared(_) | ProjectionStep::Admits(_), .. } if matches!(w.attachment, WitnessAttachment::Place(_)) => {}
            WitnessPayload::Projected { step: ProjectionStep::Key | ProjectionStep::RefTag { .. } | ProjectionStep::Compared(_), .. } => {}
            WitnessPayload::Projected { base, step: ProjectionStep::Defined(_) | ProjectionStep::Admits(_) | ProjectionStep::Every(_) | ProjectionStep::Deref { .. } | ProjectionStep::Splice | ProjectionStep::Tail(_) } => tell(Ok(base), Makes::That),
            WitnessPayload::Projected { base, .. } => tell(Ok(base), Makes::Any),
            WitnessPayload::Composite(c) => match &**c {
                Composite::Hash { parts, .. } => parts.iter().for_each(|part| match part {
                    HashPart::Key(name, of) => tell(Ok(of), Makes::Around(vec![name])),
                    HashPart::Spread { of, .. } => tell(Ok(of), Makes::Any),
                    HashPart::Open => {}
                }),
                Composite::Array(entries) => entries.iter().for_each(|e| tell(Ok(&e.value), Makes::Around(Vec::new()))),
                Composite::Concat(_) | Composite::Bitwise { .. } => {}
                // Its class's overload may hand any operand on.
                Composite::Operator { .. } => c.sources().into_iter().for_each(|of| tell(Ok(of), Makes::Any)),
                Composite::Lookup { of, .. } => tell(Ok(of), Makes::Any),
                // A key is a string.
                Composite::Transform { op: ListOp::Keys, .. } => {}
                Composite::Reference { .. } | Composite::Each { .. } | Composite::Transform { .. } | Composite::Claimed { .. } => c.sources().into_iter().for_each(|of| tell(Ok(of), Makes::Any)),
            },
            WitnessPayload::Gated { arm: Some(arm), .. } | WitnessPayload::ArgWritten { arm, .. } | WitnessPayload::KeyedArm { arm, .. } => arms.push(arm),
            WitnessPayload::Demanded(d) => arms.push(&d.arm),
            WitnessPayload::Tested(t) => arms.push(&t.arm),
            WitnessPayload::Where { then, otherwise, .. } => {
                arms.push(then);
                arms.extend(otherwise.as_deref());
            }
            WitnessPayload::ScalarOf { of, .. } | WitnessPayload::Starts { from: of, .. } | WitnessPayload::Kept(of) | WitnessPayload::MayBe(of) | WitnessPayload::Blessed { held: of, .. } | WitnessPayload::ReturnExpr(ReturnExpr::Of(of)) => tell(Ok(of), Makes::Any),
            WitnessPayload::Tuple(entries) => entries.iter().for_each(|e| tell(Ok(&e.value), Makes::Any)),
            WitnessPayload::Parameter(p) => p.default.iter().for_each(|of| tell(Ok(of), Makes::Any)),
            _ => {}
        }
    }
}

impl<'f> Reach<'f> {
    /// `holds`: whether a type a fact states is the sub.
    pub fn from(file: &'f FileAnalysis, holds: &dyn Fn(&InferredType) -> bool) -> Reach<'f> {
        let all = file.witnesses.all();
        let mut read_at: HashMap<From<'f>, Vec<Reading<'f>>> = HashMap::new();
        let mut todo: Vec<(From<'f>, Has)> = Vec::new();
        for (fact, w) in all.iter().enumerate() {
            match w.payload.written() {
                WitnessPayload::InferredType(t) if holds(t.handed_on()) => {
                    let (from, part) = read_from(file, &w.attachment, w.span.start);
                    todo.push((from, if part { Has::Inside } else { Has::Itself }));
                }
                WitnessPayload::InferredType(_) => {}
                payload => readings(file, w, payload, &mut |from, part, makes| read_at.entry(from).or_default().push(Reading { fact, part, makes })),
            }
        }
        let mut met = HashSet::new();
        while let Some((from, has)) = todo.pop() {
            if !met.insert((from.clone(), has)) {
                continue;
            }
            for reading in read_at.get(&from).into_iter().flatten() {
                let read: &[Has] = match (reading.part, has) {
                    (false, Has::Itself) => &[Has::Itself],
                    (false, Has::Inside) => &[Has::Inside],
                    (true, Has::Inside) => &[Has::Itself, Has::Inside],
                    (true, Has::Itself) => &[],
                };
                for &has in read {
                    let mut kept = |name: &'f str, has| todo.push((From::Slot(name), has));
                    let made: &[Has] = match &reading.makes {
                        Makes::That => &[has],
                        Makes::Around(keys) => {
                            keys.iter().rev().enumerate().for_each(|(out, name)| kept(name, if out == 0 { has } else { Has::Inside }));
                            &[Has::Inside]
                        }
                        Makes::Passed(name) => {
                            name.iter().for_each(|name| kept(name, has));
                            &[Has::Itself, Has::Inside]
                        }
                        Makes::Any => &[Has::Itself, Has::Inside],
                    };
                    let fact = &all[reading.fact];
                    let (into, part) = read_from(file, &fact.attachment, fact.span.start);
                    todo.extend(made.iter().map(|has| (into.clone(), if part { Has::Inside } else { *has })));
                }
            }
        }
        Reach { file, met }
    }

    /// Whether the value at `att`, which a fact at `at` reads, may be the sub.
    pub fn holds(&self, att: &'f WitnessAttachment, at: Point) -> bool {
        let (from, part) = read_from(self.file, att, at);
        self.met.contains(&(from, if part { Has::Inside } else { Has::Itself }))
    }
}

impl FileAnalysis {
    /// The text written at `att`, where it is a literal.
    fn text_at(&self, att: &WitnessAttachment) -> Option<&str> {
        self.witnesses.for_attachment(att).into_iter().find_map(|w| match &w.payload {
            WitnessPayload::InferredType(t) => t.handed_on().written_text(),
            _ => None,
        })
    }
}
