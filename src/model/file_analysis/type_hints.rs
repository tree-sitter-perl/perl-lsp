//! Inlay type hints: the type a declaration holds or a callable returns,
//! shown only where the declaration doesn't already spell it
//! (`docs/adr/inlay-hints.md`).

use super::*;

/// One hint at the end of a declaration's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeHint {
    pub at: Point,
    pub label: String,
}

/// What a callable hands back relative to the receiver it is called on.
/// The inlay hint and hover both read it, so the two never disagree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReturnRelation {
    /// The receiver itself, by the callable's own spelling of it (`$self`,
    /// `$s`, `$this`, `self`): the method chains.
    Receiver(String),
    /// A value of whatever class the call is made on (`bless {}, $class`):
    /// `Self`. Not a claim that the value is new.
    ReceiversClass,
}

impl FileAnalysis {
    /// The type hints whose position lies in `range`, answered across files
    /// through `module_index` like every other query verb.
    pub fn type_hints(
        &self,
        range: std::ops::RangeInclusive<Point>,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Vec<TypeHint> {
        // One type query per declaration in range: a pass, so answers the
        // declarations share (an inherited slot's writes) are derived once.
        let _pass = self.query_pass(module_index);
        let mut receiver_reads: Option<HashMap<Span, SymbolId>> = None;
        let mut hints = Vec::new();
        for sym in self.symbols() {
            let at = sym.selection_span.end;
            if !range.contains(&at) {
                continue;
            }
            let label = match sym.kind {
                SymKind::Variable => self.variable_hint(sym, module_index),
                SymKind::Sub | SymKind::Method => {
                    let reads = receiver_reads.get_or_insert_with(|| self.receiver_read_spans());
                    self.return_hint(sym, reads, module_index)
                }
                _ => None,
            };
            if let Some(label) = label {
                hints.push(TypeHint { at, label });
            }
        }
        hints
    }

    fn variable_hint(&self, sym: &Symbol, module_index: Option<&dyn CrossFileLookup>) -> Option<String> {
        // The receiver's class is the enclosing one: it says nothing.
        if sym.flags.contains(SymbolFlags::RECEIVER) {
            return None;
        }
        let initializer = match &sym.detail {
            // No declaration in the source to hang a hint on: a use the
            // runtime (`@_`, `$_`) or a first write (`$x = 1`, no strict)
            // brings into being.
            SymbolDetail::Variable { decl_kind: DeclKind::Implicit | DeclKind::Mention, .. } => return None,
            SymbolDetail::Variable { initializer, .. } => Some(initializer),
            _ => None,
        };
        // A type written in the source (`int c`, `Box b`): the hint would
        // echo it.
        let place = crate::model::witnesses::WitnessAttachment::Place(Box::new(self.declared_place(sym.id)));
        if self.witnesses.has_declared_bound(&place) {
            return None;
        }
        let ty = self.inferred_type_via_bag_ctx(&sym.name, crate::model::witnesses::ReadPoint::position(sym.span.start), module_index)?;
        if !ty.is_known() {
            return None;
        }
        let spelled = match initializer {
            Some(Initializer::Literal) => true,
            Some(Initializer::NamedClassCall(class)) => matches!(&ty, InferredType::ClassName(c) if c == class),
            Some(Initializer::Opaque) => false,
            // TODO(pack-initializer-kind): a pack mints no initializer
            // fact, so its scalars keep the blanket rule until its query
            // document captures the literal forms.
            None => matches!(ty, InferredType::Numeric) || ty.is_string(),
        };
        if spelled || sym.sigil_states(&ty) {
            return None;
        }
        Some(format!(": {}", self.display_type_of(sym, &ty)))
    }

    fn return_hint(
        &self,
        sym: &Symbol,
        receiver_reads: &HashMap<Span, SymbolId>,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<String> {
        // Plugin-made callables return their own plumbing (Mojo helper
        // proxies, DBIC wrappers); hover carries what is useful.
        if sym.namespace.is_framework() {
            return None;
        }
        // An anonymous sub's value is read wherever it lands (the variable
        // or slot it is stored in shows its type); at the `sub` itself the
        // reader is looking at the body.
        if sym.flags.contains(SymbolFlags::ANONYMOUS) {
            return None;
        }
        if !matches!(sym.detail, SymbolDetail::Sub { .. }) || sym.flags.contains(SymbolFlags::DECLARED_RETURN) {
            return None;
        }
        let rt = self.symbol_return_type_via_bag_ctx(sym.id, None, module_index).filter(InferredType::is_known)?;
        Some(match self.return_relation_with(sym, &rt, receiver_reads, module_index) {
            Some(ReturnRelation::Receiver(receiver)) => format!("→ {receiver}"),
            Some(ReturnRelation::ReceiversClass) => "→ Self".to_string(),
            None => format!("→ {}", self.render_type(&rt)),
        })
    }

    /// How `sym`'s return relates to its receiver, if it does.
    pub fn return_relation(
        &self,
        sym: &Symbol,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<ReturnRelation> {
        if !matches!(sym.detail, SymbolDetail::Sub { .. }) {
            return None;
        }
        let rt = self.symbol_return_type_via_bag_ctx(sym.id, None, module_index).filter(InferredType::is_known)?;
        self.return_relation_with(sym, &rt, &self.receiver_read_spans(), module_index)
    }

    fn return_relation_with(
        &self,
        sym: &Symbol,
        rt: &InferredType,
        receiver_reads: &HashMap<Span, SymbolId>,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<ReturnRelation> {
        if let Some(receiver) = self.returned_receiver(sym, receiver_reads) {
            return Some(ReturnRelation::Receiver(receiver));
        }
        (rt.class_name().is_some() && self.returns_receivers_class(sym, module_index))
            .then_some(ReturnRelation::ReceiversClass)
    }

    /// Every span a receiver variable is read at, and the receiver read
    /// there. A receiver written after its binding (`$self = $self->up`)
    /// may hold anything by the time it is read, so it has none.
    fn receiver_read_spans(&self) -> HashMap<Span, SymbolId> {
        self.symbols()
            .iter()
            .filter(|s| s.flags.contains(SymbolFlags::RECEIVER) && !self.reassigned_vars.contains(&s.id))
            .flat_map(|s| {
                self.refs_to_symbol(s.id).iter().filter_map(|&i| self.refs().get(i)).map(move |r| (r.span, s.id))
            })
            .collect()
    }

    /// The receiver's own spelling (`$self`, `$this`, `self`) when every
    /// way out of the callable hands back the receiver it was called on.
    fn returned_receiver(&self, sym: &Symbol, receiver_reads: &HashMap<Span, SymbolId>) -> Option<String> {
        use crate::model::witnesses::{tags, WitnessAttachment, WitnessPayload};
        let arms = WitnessAttachment::SymbolReturnArm(sym.id);
        let mut values = Vec::new();
        for w in self.witnesses.iter_attachment(&arms) {
            match &w.payload {
                WitnessPayload::Edge(WitnessAttachment::Expr(span)) => values.push(*span),
                WitnessPayload::Fact { family, .. } if family == tags::FACT_UNDEF_ARM => return None,
                _ => {}
            }
        }
        // The callable's own receiver: one declared inside it, so a closure
        // handing back its outer sub's `$self` doesn't count.
        let mut receiver = None;
        for span in &values {
            let id = *receiver_reads.get(span)?;
            let declared = self.symbols().get(id.0 as usize)?;
            if !(sym.span.start <= declared.span.start && declared.span.end <= sym.span.end) {
                return None;
            }
            receiver = Some(declared);
        }
        Some(receiver?.name.clone())
    }

    /// Whether the callable returns an instance of whatever class it is
    /// called on (`bless {}, $class`): asked by calling
    /// it on a receiver carrying a mark no source can mint, and seeing the
    /// mark come back.
    fn returns_receivers_class(&self, sym: &Symbol, module_index: Option<&dyn CrossFileLookup>) -> bool {
        let Some(package) = sym.package.clone() else { return false };
        let probe = Mark { ns: SELF_PROBE.into(), key: SELF_PROBE.into(), value: String::new() };
        let receiver = InferredType::branded(InferredType::ClassName(package), vec![probe.clone()]);
        matches!(
            self.symbol_return_type_with_receiver(sym.id, None, module_index, Some(receiver)),
            Some(InferredType::Branded { marks, .. }) if marks.contains(&probe)
        )
    }
}

/// The namespace of the receiver mark `returns_receivers_class` probes
/// with. Plugin marks are namespaced by plugin id, which never starts with
/// a space.
const SELF_PROBE: &str = " self-probe";
