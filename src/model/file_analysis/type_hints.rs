//! Inlay type hints: the type a declaration holds or a callable returns,
//! shown only where the declaration doesn't already spell it
//! (`docs/adr/inlay-hints.md`).

use super::*;

/// One hint at the end of a declaration's name. Its label's pieces name
/// what they name (`TypeLabel`); its text is what the editor shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeHint {
    pub at: Point,
    pub label: TypeLabel,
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
        let mut hints = Vec::new();
        for sym in self.symbols() {
            let at = sym.selection_span.end;
            if !range.contains(&at) {
                continue;
            }
            let label = match sym.kind {
                SymKind::Variable => self.variable_hint(sym, module_index),
                SymKind::Sub | SymKind::Method => self.return_hint(sym, module_index),
                _ => None,
            };
            if let Some(label) = label {
                hints.push(TypeHint { at, label });
            }
        }
        hints
    }

    fn variable_hint(&self, sym: &Symbol, module_index: Option<&dyn CrossFileLookup>) -> Option<TypeLabel> {
        // The receiver's class is the enclosing one: it says nothing.
        if self.is_receiver(sym) {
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
        let at = crate::model::witnesses::ReadPoint::position(sym.span.start);
        let ty = self.inferred_type_via_bag_ctx(&sym.name, at, module_index).and_then(Shown::known)?;
        let spelled = match initializer {
            Some(Initializer::Literal) => true,
            Some(Initializer::NamedClassCall(class)) => ty.is_exactly(class),
            Some(Initializer::Opaque) => false,
            // TODO(pack-initializer-kind): a pack mints no initializer
            // fact, so its scalars keep the blanket rule until its query
            // document captures the literal forms.
            None => ty.is_plain_scalar(),
        };
        if spelled || sym.sigil_states(&ty) {
            return None;
        }
        Some(TypeLabel::text(": ").then(self.display_type_brief_of(sym, &ty)))
    }

    fn return_hint(
        &self,
        sym: &Symbol,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<TypeLabel> {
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
        let rt = self.symbol_return_type_via_bag_ctx(sym.id, None, module_index).and_then(Shown::known)?;
        Some(match self.return_relation_with(sym, &rt, module_index) {
            Some(ReturnRelation::Receiver(receiver)) => TypeLabel::text(format!("→ {receiver}")),
            Some(ReturnRelation::ReceiversClass) => TypeLabel::text("→ Self"),
            None => TypeLabel::text("→ ").then(self.render_type_brief(&rt)),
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
        let rt = self.symbol_return_type_via_bag_ctx(sym.id, None, module_index).and_then(Shown::known)?;
        self.return_relation_with(sym, &rt, module_index)
    }

    fn return_relation_with(
        &self,
        sym: &Symbol,
        rt: &Shown,
        module_index: Option<&dyn CrossFileLookup>,
    ) -> Option<ReturnRelation> {
        // Only a class can carry the receiver's marks back.
        rt.names_a_class().then(|| self.probe_receiver(sym, module_index)).flatten()
    }

    /// Ask by calling `sym` on a receiver of its own class carrying two
    /// marks no source mints: one on the value, one on its class. The
    /// value mark comes back only when the receiver itself does (through
    /// any calls in between); a construction on the receiver's class keeps
    /// the class mark alone (`ReturnExpr::New`).
    fn probe_receiver(&self, sym: &Symbol, module_index: Option<&dyn CrossFileLookup>) -> Option<ReturnRelation> {
        let package = sym.package.clone()?;
        let mark = |key: &str, scope| Mark { ns: PROBE.into(), key: key.into(), value: String::new(), scope };
        let (value, class) = (mark("value", MarkScope::Value), mark("class", MarkScope::Class));
        let receiver = object_of(package).marked(vec![value.clone(), class.clone()]);
        let returned = self.symbol_return_type_with_receiver(sym.id, None, module_index, Some(receiver))?;
        let marks = returned.marks();
        if marks.contains(&value) {
            // Spelled as the callable writes its receiver. One it never
            // declares (php's `$this`) has no symbol to spell it by yet
            // (`TODO(pack-receiver-symbol)`), and reads as the class it is.
            return Some(match self.declared_receiver(sym) {
                Some(name) => ReturnRelation::Receiver(name),
                None => ReturnRelation::ReceiversClass,
            });
        }
        marks.contains(&class).then_some(ReturnRelation::ReceiversClass)
    }

    /// The receiver the callable declares: its invocant parameter, by the
    /// name written there (`my $self = shift`, python's `self`), or the one
    /// its body holds with no parameter written (Corinna's `$self`).
    fn declared_receiver(&self, sym: &Symbol) -> Option<String> {
        if let Some(p) = self.params_of(sym).iter().find(|p| p.is_invocant()) {
            return Some(p.name.clone());
        }
        let body = self.scopes.iter().find(|s| s.owner == Some(sym.id))?;
        self.symbols.declared_directly_in(body.id)
            .iter()
            .map(|&id| self.symbol(id))
            .find(|s| s.flags.contains(SymbolFlags::RECEIVER))
            .map(|s| s.name.clone())
    }
}

/// The namespace of the marks `probe_receiver` asks with. Plugin marks are
/// namespaced by plugin id, which never starts with a space.
const PROBE: &str = " receiver-probe";
