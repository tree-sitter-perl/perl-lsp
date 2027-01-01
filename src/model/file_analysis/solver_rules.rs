//! The engine's rules for the values the solver holds whole (an opaque
//! atom carries the `InferredType` it stands for beside its spelling, which
//! is its identity): what `new` builds on one, the string `ref` makes of
//! one, which uses may hold one. The solver asks these of the value it
//! carries; only a lab document's atom, which has nothing but its
//! spelling, is read from it (`read_spelled`, and a lab `ref` step).

use std::sync::Arc;

use crate::solver::graph::{EngineRules, LazyUse, Made, TagArm, TagFacts, WholeKind};
use crate::solver::object::ObjectOf;
use crate::solver::ty::{Opaque, OpaqueValue};
use crate::model::witnesses::ProjectionStep;

use super::{join, join_all, opaque_text, InferredType, Unordered};

pub struct SolverRules;

pub static SOLVER_RULES: SolverRules = SolverRules;

fn value_of(v: &OpaqueValue) -> Option<&InferredType> {
    v.downcast_ref::<InferredType>()
}

/// The value as an atom the solver holds whole, or `None` where the solver
/// has a shape or a unit of its own for it (`solver::value::lower::Lower`).
fn whole(t: InferredType) -> Option<Opaque> {
    use InferredType as I;
    match &t {
        I::ClassName(_)
        | I::HashWithKeys { .. }
        | I::Sequence(_)
        | I::Optional(_)
        | I::Hopefully(_)
        | I::Open(_, _)
        | I::Union(_)
        | I::Rec(_)
        | I::RecVar(_)
        | I::HashRef
        | I::ArrayRef
        | I::Regexp
        | I::Numeric
        | I::String
        | I::Undef
        | I::Bool
        | I::Unknown
        | I::Never => None,
        _ => Some(Opaque::of(opaque_text(&t)?, Arc::new(t))),
    }
}

/// One built object as the solver's arms: a value naming several classes
/// builds one of each, and one naming them open builds them open.
fn made(t: InferredType, out: &mut Vec<Made>, open: &mut bool) -> Option<()> {
    use InferredType as I;
    match t {
        I::ClassName(c) => out.push(Made::Class(c)),
        I::Union(arms) => {
            for a in arms.iter() {
                made(a.clone(), out, open)?;
            }
        }
        I::Open(inner, _) => {
            *open = true;
            made(*inner, out, open)?;
        }
        t => out.push(Made::Whole(whole(t)?)),
    }
    Some(())
}

impl EngineRules for SolverRules {
    fn new_object(&self, v: &OpaqueValue) -> Option<(Vec<Made>, bool)> {
        let built = value_of(v)?.clone().new_object()?;
        let (mut out, mut open) = (vec![], false);
        made(built, &mut out, &mut open)?;
        Some((out, open))
    }

    fn invocants(&self, v: &OpaqueValue) -> Option<(Vec<Made>, bool)> {
        let on = value_of(v).filter(|t| t.is_string())?.clone().into_invocant();
        if on.is_string() {
            return None;
        }
        let (mut out, mut open) = (vec![], false);
        made(on, &mut out, &mut open)?;
        Some((out, open))
    }

    fn ref_tag(&self, arms: &[TagArm<'_>], top: bool, open: bool, undef: bool, step: &Opaque) -> Option<Opaque> {
        let read;
        let step = match step.value.as_ref().and_then(|v| v.downcast_ref::<ProjectionStep>()) {
            Some(s) => s,
            // a lab document's step has only its spelling
            None => {
                read = serde_json::from_str::<ProjectionStep>(&step.text).ok()?;
                &read
            }
        };
        let ProjectionStep::RefTag { via, site, subject } = step else { return None };
        let unblessed = arms.iter().map(|a| match a {
            TagArm::Unblessed(kind) => Some(*kind),
            TagArm::Whole(v) => value_of(v)?.unblessed_kind(),
            TagArm::Class(_) | TagArm::NoObject => None,
        });
        if let Some(tag) = (!top && !open).then(|| InferredType::unblessed_tag(*via, *site, subject.clone(), unblessed, undef)).flatten() {
            return whole(tag);
        }
        // An arm the engine holds no object for says no class: the tag names
        // the others, open.
        let known: Vec<InferredType> = arms
            .iter()
            .filter_map(|a| match a {
                TagArm::Class(c) => Some(InferredType::ClassName(c.named(|c| c.to_string()))),
                TagArm::Whole(v) => value_of(v).cloned(),
                TagArm::Unblessed(_) | TagArm::NoObject => None,
            })
            .collect();
        let open = open || known.len() < arms.len();
        let one = match (top, join_all(&known, &Unordered)) {
            (false, Some(t)) if open => join(&t, &InferredType::Unknown, &Unordered),
            (false, Some(t)) => t,
            _ => InferredType::Unknown,
        };
        whole(one.ref_tag(*via, *site, subject.clone(), &Unordered))
    }

    fn tag(&self, v: &OpaqueValue) -> Option<TagFacts> {
        let v = value_of(v)?;
        let (via, site) = v.tag_made()?;
        Some(TagFacts { site: format!("{via:?} {site:?}"), rank: v.tag_rank() })
    }

    fn tags_joined(&self, a: &OpaqueValue, b: &OpaqueValue) -> Option<Opaque> {
        whole(value_of(a)?.tags_joined(value_of(b)?)?)
    }

    fn code_ref(&self) -> Opaque {
        static CODE: std::sync::OnceLock<Opaque> = std::sync::OnceLock::new();
        CODE.get_or_init(|| {
            let code = InferredType::CodeRef { return_edge: None };
            let text = opaque_text(&code).expect("a code reference has a spelling");
            Opaque::of(text, Arc::new(code))
        })
        .clone()
    }

    fn kind(&self, v: &OpaqueValue) -> WholeKind {
        match value_of(v) {
            Some(InferredType::CodeRef { .. }) => WholeKind::Code,
            Some(InferredType::RefTagOf { .. } | InferredType::Text(_)) => WholeKind::String,
            Some(InferredType::FirstParam { .. } | InferredType::Parametric(_) | InferredType::TypeConstraintOf(_) | InferredType::AllOf(_)) => WholeKind::Object,
            _ => WholeKind::Other,
        }
    }

    fn invocant_class(&self, v: &OpaqueValue) -> Option<String> {
        match value_of(v) {
            Some(InferredType::FirstParam { package }) => Some(package.clone()),
            _ => None,
        }
    }

    fn names_invocant_of(&self, v: &OpaqueValue, class: &str) -> bool {
        value_of(v).is_some_and(|t| t.names_invocant_of(class))
    }

    fn is_lazy(&self, v: &OpaqueValue) -> bool {
        matches!(value_of(v), Some(InferredType::Lazy(_)))
    }

    fn lazy_past(&self, v: &OpaqueValue, by: LazyUse) -> Option<Opaque> {
        let Some(InferredType::Lazy(l)) = value_of(v) else { return None };
        whole(InferredType::Lazy(match by {
            LazyUse::Escape => l.opened(),
            LazyUse::Admits(needs) => l.past(crate::model::witnesses::Use::Ref(super::use_needs(needs))),
        }))
    }

    fn objects_of(&self, v: &OpaqueValue) -> Vec<ObjectOf> {
        value_of(v).into_iter().flat_map(|t| t.facts()).filter_map(|f| f.object_of()).collect()
    }

    fn says_its_class(&self, v: &OpaqueValue) -> bool {
        value_of(v).is_some_and(InferredType::says_its_class)
    }

    fn is_an_object(&self, v: &OpaqueValue) -> bool {
        value_of(v).is_some_and(InferredType::is_an_object)
    }

    fn is_placeholder(&self, v: &OpaqueValue) -> bool {
        value_of(v).is_some_and(InferredType::is_to_come)
    }

    fn text_of(&self, v: &OpaqueValue) -> Option<String> {
        value_of(v).and_then(InferredType::written_text).map(str::to_string)
    }

    fn text(&self, said: &str) -> Option<Opaque> {
        whole(crate::model::witnesses::BagType::from(crate::model::witnesses::StatedType::text(said)).into_handed_on())
    }

    fn may_be_text(&self, v: &OpaqueValue, texts: &crate::solver::value::join::Texts) -> bool {
        value_of(v).is_none_or(|v| v.may_be_text(texts))
    }

    fn read_spelled(&self, text: &str) -> Option<OpaqueValue> {
        let t: InferredType = serde_json::from_str(text).ok()?;
        Some(Arc::new(t))
    }
}
