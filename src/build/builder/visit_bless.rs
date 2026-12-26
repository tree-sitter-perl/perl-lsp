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
    /// Class for the 2nd arg: the receiver idiom is deferred to the call
    /// site; `__PACKAGE__` or a string/bareword literal is its text; any
    /// other expression is read at query time; a missing 2nd arg (`bless
    /// {}`) is the current package (Perl's one-arg bless blesses into the
    /// caller's package).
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
        let class = match args.get(1) {
            Some(class_node) => match self.bless_class_spelled(*class_node) {
                Some(c) => c,
                None => {
                    // `bless $obj, $class` makes `$obj` the new object of
                    // the class `$class` names from here on.
                    let Ok(text) = obj.utf8_text(self.source) else { return };
                    if !obj.is(Kind::Scalar) {
                        return;
                    }
                    let landing = super::extract::past_node(self.syntax, node);
                    self.push_reset_marker(text.to_string(), self.current_scope(), landing.start);
                    let payload = self.bless_class_value(*class_node);
                    self.push_witness(crate::model::witnesses::Witness {
                        attachment: crate::model::witnesses::WitnessAttachment::Variable {
                            name: text.to_string(),
                            scope: self.current_scope(),
                        },
                        source: crate::model::witnesses::WitnessSource::Builder("bless_class".into()),
                        payload,
                        span: landing,
                    });
                    return;
                }
            },
            // One-arg `bless {}` blesses into the current package.
            None => match self.current_package.clone() {
                Some(p) => p,
                None => return,
            },
        };
        if let (true, Ok(name)) = (obj.is(Kind::Scalar), obj.utf8_text(self.source)) {
            let landing = super::extract::past_node(self.syntax, node);
            let stated = crate::model::witnesses::StatedType::class(class);
            self.push_type_constraint(TypeConstraint::stated(name.to_string(), self.current_scope(), landing, stated));
        }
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
