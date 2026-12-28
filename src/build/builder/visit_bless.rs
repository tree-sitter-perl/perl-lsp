//! `bless` semantics: promotion of a plain ref to an instance
//! (`bless $ref, $class` → `ClassName`), class-argument resolution, and
//! the receiver-polymorphic constructor idiom (`bless X, ref $x || $x`).

use super::*;

impl<'a> Builder<'a> {
    pub(super) fn is_bless_call(&self, node: Node<'a>) -> bool {
        if matches!(node.kind_of(), Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression) {
            if let Some(func) = node.field(Field::Function) {
                return func.utf8_text(self.source).ok() == Some("bless");
            }
        }
        false
    }

    /// `bless $ref, $class` promotes `$ref`'s type from its hashref/
    /// arrayref rep to `ClassName($class)` — after the bless the value IS
    /// an instance, so `$self->method` resolves. The new class lands on the
    /// first arg past the call, as any write does: the call's own arguments
    /// (`bless $o, $o->class`) still read what `$o` was. A class nothing
    /// determines leaves `$ref` an object of an unknown one: whatever class
    /// it had, it no longer has.
    ///
    pub(super) fn visit_bless_call(&mut self, node: Node<'a>) {
        if let Some(p) = self.current_package.clone() {
            self.blessing_packages.insert(p);
        }
        let args = self.extract_call_args(node);
        let obj = match args.first() {
            Some(n) => *n,
            None => return,
        };
        // `bless $h->{k}, $class`: the call's own value is what `k` holds.
        if matches!(obj.kind_of(), Kind::HashElementExpression | Kind::ArrayElementExpression) {
            self.emit_expr_witness(node);
            let made = crate::model::witnesses::WrittenValue::Of(crate::model::witnesses::WitnessAttachment::Expr(node_to_span(node)));
            let edit = super::extract::ContainerEdit { key: None, write: node };
            self.record_key_write_through(obj, Some(made), true, self.current_scope(), Some(edit));
            return;
        }
        let (true, Ok(name)) = (obj.is(Kind::Scalar), obj.utf8_text(self.source)) else { return };
        let (name, scope) = (name.to_string(), self.current_scope());
        let landing = super::extract::past_node(self.syntax, node);
        self.blesses_of_variables.push((node, name.clone()));
        let Some(payload) = self.blessed_payload(obj, args.get(1).copied()) else { return };
        self.push_reset_marker(name.clone(), scope, landing.start);
        self.push_witness(crate::model::witnesses::Witness {
            attachment: crate::model::witnesses::WitnessAttachment::Variable { name, scope },
            source: crate::model::witnesses::WitnessSource::Builder("bless_class".into()),
            payload,
            span: landing,
        });
    }

    /// The object `bless obj, class` makes, holding what `obj` refers to. The
    /// class is source text where it is spelled, the current package where it
    /// is left out (Perl's one-arg bless takes `__PACKAGE__`, never the
    /// receiver), and any other argument is a value whose class is read at
    /// query time (`$class`, `shift`, `ref $self || $self` all read the
    /// receiver through `@_`). `None` outside any package.
    pub(super) fn blessed_payload(&mut self, obj: Node<'a>, class: Option<Node<'a>>) -> Option<crate::model::witnesses::WitnessPayload> {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let class: WitnessPayload = match class {
            Some(c) => match self.bless_class_spelled(c) {
                Some(class) => self.class_named(class).into(),
                None => self.bless_class_value(c),
            },
            None => {
                let class = self.current_package.clone()?;
                self.class_named(class).into()
            }
        };
        let obj = crate::cst::peel_groups(obj);
        self.emit_expr_witness(obj);
        Some(WitnessPayload::Blessed { held: WitnessAttachment::Expr(node_to_span(obj)), class: Box::new(class) })
    }

    /// The class a `bless`'s class argument spells: `__PACKAGE__`, or a
    /// string / bareword literal. Any other argument is a value whose class
    /// the query reads (`bless_class_value`).
    pub(super) fn bless_class_spelled(&self, class_node: Node<'a>) -> Option<String> {
        let class_node = crate::cst::peel_groups(class_node);
        if let Some(class) = self.token_class(class_node) {
            return Some(class);
        }
        self.literal_arg_string(class_node).filter(|s| !s.is_empty())
    }

    /// A blessed value whose class argument is an expression (`bless $r,
    /// ref $x`, `bless {}, $class`): a new object of the class that
    /// expression names (`ProjectionStep::Constructed`).
    pub(super) fn bless_class_value(&mut self, class_node: Node<'a>) -> crate::model::witnesses::WitnessPayload {
        let class_node = crate::cst::peel_groups(class_node);
        self.emit_expr_witness(class_node);
        crate::model::witnesses::WitnessPayload::Projected {
            base: crate::model::witnesses::WitnessAttachment::Expr(node_to_span(class_node)),
            step: crate::model::witnesses::ProjectionStep::Constructed,
        }
    }
}
