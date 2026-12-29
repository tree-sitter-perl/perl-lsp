//! What a class's declarations say of the constructor nobody writes: each
//! `field $x :param` and each `has` attribute is a slot `new` fills from the
//! argument passed under its name, else from its default
//! (`docs/adr/object-insides.md` §A constructor nobody wrote).

use super::*;
use crate::model::witnesses::{Constructs, Fill, FillFrom, FillsOver, Otherwise, Witness, WitnessAttachment, WitnessPayload, WitnessSource};

/// A slot some declaration of `class` has its constructor fill.
pub(super) struct DeclaredFill {
    pub class: String,
    pub fill: Fill,
    /// The variable the slot is, where it is one.
    pub field: Option<DeclaredField>,
}

pub(super) struct DeclaredField {
    pub symbol: SymbolId,
    pub variable: String,
    pub scope: ScopeId,
    pub at: Point,
    /// The method that sets it in an object already made (`:writer`).
    pub set_by: Option<String>,
}

impl<'a> Builder<'a> {
    /// The declaration `left` of a `:param` field, given `right` where the
    /// constructor is passed nothing it takes. True where `left` is one: its
    /// initializer is then no write of the field but what the field starts as.
    pub(super) fn default_of_param_field(&mut self, node: Node<'a>, left: Node<'a>, right: Node<'a>) -> bool {
        use crate::cst::AssignOp;
        let Some(&at) = self.param_fields.get(&left.id()) else { return false };
        self.emit_expr_witness(right);
        let over = match crate::cst::assign_op(node) {
            Some(AssignOp::DefinedOr) => FillsOver::Undef,
            Some(AssignOp::OrElse) => FillsOver::False,
            _ => FillsOver::Absent,
        };
        let from = FillFrom::Value(WitnessAttachment::Expr(node_to_span(right)));
        self.declared_fills[at].fill.otherwise = Some(Otherwise { from, over });
        true
    }

    /// State what the declarations of the file have its classes' constructors
    /// do. A field is written in its own class block alone, so one not among
    /// `reassigned` holds for good what the constructor gave it.
    pub(super) fn state_constructors(&mut self, reassigned: &std::collections::HashSet<SymbolId>) {
        let mut by_class: std::collections::BTreeMap<String, Vec<Fill>> = std::collections::BTreeMap::new();
        for DeclaredFill { class, fill, field } in std::mem::take(&mut self.declared_fills) {
            let mut kept = true;
            if let Some(DeclaredField { symbol, variable: name, scope, at, set_by }) = field {
                kept = !reassigned.contains(&symbol);
                let slot = WitnessAttachment::holds_of(class.clone(), crate::model::conventions::PERL_CONVENTIONS.member_spaces.values, fill.slot.clone());
                let source = || WitnessSource::Builder("field".into());
                let span = Span { start: at, end: at };
                if let Some(setter) = set_by {
                    let calls = WitnessAttachment::holds_of(class.clone(), crate::model::file_analysis::NamespaceId::CALLABLES, setter);
                    self.push_witness(Witness { attachment: slot.clone(), source: WitnessSource::Builder("slot_setter".into()), payload: WitnessPayload::Edge(calls), span });
                }
                if let Some(Otherwise { from: FillFrom::Value(value), .. }) = &fill.otherwise {
                    self.push_witness(Witness { attachment: slot.clone(), source: source(), payload: WitnessPayload::Starts { from: value.clone(), called: false }, span });
                }
                self.push_witness(Witness { attachment: WitnessAttachment::Variable { name, scope }, source: source(), payload: WitnessPayload::Kept(slot), span });
            }
            let fills = by_class.entry(class).or_default();
            if kept {
                fills.push(fill);
            }
        }
        for (_, to) in &self.input_aliases {
            if let HashKeyOwner::Input { package: Some(class), .. } = to {
                by_class.entry(class.to_string()).or_default();
            }
        }
        for (class, fills) in by_class {
            let new = crate::model::conventions::CONSTRUCTOR;
            let input = HashKeyOwner::named_input(Some(class.clone()), new);
            // One the class writes is the one that runs.
            if self.symbols.qualified_callables(new, &class).next().is_some() {
                continue;
            }
            let runner = self.constructor_runners.get(&class).cloned();
            // What `new` is called with whole reaches this callable first.
            let rewrites = self.input_aliases.iter().any(|(from, to)| {
                let writes = |name: &str| self.symbols.qualified_callables(name, &class).next().is_some() || self.modified_methods.contains(&(class.clone(), name.to_string()));
                let whole = match from {
                    HashKeyOwner::Input { name, slot: crate::model::file_analysis::InputSlot::Named, .. } => Some(name),
                    _ => None,
                };
                *to == input && whole.is_some_and(|name| writes(name))
            });
            if fills.is_empty() && !rewrites {
                continue;
            }
            let span = self.symbols.named(&class).next().map_or(Span { start: Point::new(0, 0), end: Point::new(0, 0) }, |s| s.selection_span);
            self.push_witness(Witness {
                attachment: WitnessAttachment::returns_of(class, new.to_string()),
                source: WitnessSource::Builder("constructor".into()),
                payload: WitnessPayload::Constructs(Box::new(Constructs { fills, runner, rewrites })),
                span,
            });
        }
    }
}
