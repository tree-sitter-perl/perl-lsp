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
    /// an instance, so `$self->method` resolves. We push a `ClassName` TC
    /// on the first arg scoped at the bless statement; the temporal fold
    /// makes it win for queries past this point. Honest-miss when the class
    /// isn't statically determinable (a computed `$class` that doesn't
    /// resolve to a class name) — no TC, the value keeps its rep type.
    ///
    /// Class resolution for the 2nd arg: `$class`/`shift`/`$_[0]` →
    /// enclosing class via the bag's FirstParam projection; `__PACKAGE__`
    /// → current package; a string/bareword literal → its text; a missing
    /// 2nd arg (`bless {}`) → current package (Perl's one-arg bless blesses
    /// into the caller's package).
    pub(super) fn visit_bless_call(&mut self, node: Node<'a>) {
        if let Some(p) = self.current_package.clone() {
            self.blessing_packages.insert(p);
        }
        let args = self.extract_call_args(node);
        let obj = match args.first() {
            Some(n) => *n,
            None => return,
        };
        // Receiver-polymorphic statement bless — the Bugzilla::Object idiom
        // (`bless($object, $class) if $object; return $object;`). The class
        // is the CALL SITE's receiver, not a name resolvable here, so a
        // concrete TC can't carry it: push the deferred witness on the
        // VARIABLE (see `push_receiver_bless_witness`). The concrete TC
        // below still fires when the class ALSO resolves statically
        // (`$class` from `shift` → enclosing class via FirstParam): that
        // concrete witness is the in-body baseline; the deferred one wins
        // at real call sites via reducer order.
        if obj.is(Kind::Scalar) {
            if let Ok(text) = obj.utf8_text(self.source) {
                let text = text.to_string();
                self.push_receiver_bless_witness(&text, node);
            }
        }
        let class = match args.get(1) {
            Some(class_node) => match self.bless_class_of(*class_node) {
                Some(c) => c,
                None => return, // honest miss — class undeterminable
            },
            // One-arg `bless {}` blesses into the current package.
            None => match self.current_package.clone() {
                Some(p) => p,
                None => return,
            },
        };
        self.push_var_type_constraint(obj, node, InferredType::ClassName(class));
    }

    /// If `bless_node` is a bless whose class argument denotes the RECEIVER
    /// (`bless X, $class` / `ref $x || $x` — `bless_class_is_receiver`),
    /// push the deferred `ReturnExpr::ReceiverOr(enclosing)` witness on
    /// `var_name` — the receiver-polymorphic ctor's variable half. A
    /// concrete TC can't carry "the call site's class"; the deferred
    /// payload rides the variable, the return-arm chase reaches it through
    /// `Edge(Variable)` with the caller's receiver threaded
    /// (`query_variable_with_visited`), and `ReturnExprReducer` substitutes
    /// at each call site — so an inherited `$class->new` types to the
    /// subclass it was called on, cross-file included. Temporal: the
    /// witness carries the bless span; pre-bless queries keep the rep type.
    /// Returns whether a witness was pushed.
    pub(super) fn push_receiver_bless_witness(&mut self, var_name: &str, bless_node: Node<'a>) -> bool {
        if !self.is_bless_call(bless_node) {
            return false;
        }
        let args = self.extract_call_args(bless_node);
        let Some(class_node) = args.get(1) else { return false };
        if !self.bless_class_is_receiver(*class_node) {
            return false;
        }
        let re = match self.current_package.clone() {
            Some(pkg) => {
                crate::model::witnesses::ReturnExpr::ReceiverOr(InferredType::ClassName(pkg))
            }
            None => crate::model::witnesses::ReturnExpr::Receiver,
        };
        self.push_witness(crate::model::witnesses::Witness {
            attachment: crate::model::witnesses::WitnessAttachment::Variable {
                name: var_name.to_string(),
                scope: self.current_scope(),
            },
            source: crate::model::witnesses::WitnessSource::Builder("bless_receiver".into()),
            payload: crate::model::witnesses::WitnessPayload::ReturnExpr(crate::model::witnesses::ReturnExpr::New(Box::new(re))),
            // A write: zero-width at its site, so it holds from there on
            // rather than only inside the call.
            span: Span { start: bless_node.start_position(), end: bless_node.start_position() },
        });
        true
    }

    /// Does this `bless`-class argument denote the RECEIVER (the call-site
    /// invocant) rather than a fixed class? Matches the receiver-polymorphic
    /// constructor idiom: a bare invocant (`shift` / `$self` / `$class` /
    /// `$_[0]`), `ref <invocant>`, or `<a> || <b>` / `<a> // <b>` where a side
    /// denotes the receiver (`ref $class || $class`). A string / bareword /
    /// `__PACKAGE__` is NOT the receiver — it blesses into a fixed class. When
    /// true the bless returns `ReturnExpr::ReceiverOr`, so an inherited ctor /
    /// `SUPER::new` chain types to whatever subclass it was called on.
    pub(super) fn bless_class_is_receiver(&self, node: Node<'a>) -> bool {
        let node = crate::cst::peel_groups(node);
        if self.is_shift_call(node) {
            return true;
        }
        match node.kind_of() {
            Kind::Scalar => crate::cst::is_conventional_invocant_scalar(node, self.source),
            Kind::ArrayElementExpression => crate::cst::is_positional_receiver(node, self.source),
            // `ref <invocant>`
            Kind::Func1opCallExpression => {
                node.child(0).and_then(|c| c.utf8_text(self.source).ok()) == Some("ref")
                    && crate::cst::nth_element(node, 0)
                        .map_or(false, |op| self.bless_class_is_receiver(op))
            }
            // `<a> || <b>` / `<a> // <b>` — receiver if either side is.
            Kind::BinaryExpression => {
                matches!(self.get_operator_text(node).as_deref(), Some("||") | Some("//"))
                    && (0..node.named_child_count())
                        .filter_map(|i| node.named_child(i))
                        .any(|c| self.bless_class_is_receiver(c))
            }
            _ => false,
        }
    }

    /// Resolve a `bless`'s class argument to a class name. String/bareword
    /// literals read directly; everything else routes through the same
    /// invocant-class resolver used for method receivers (so `$class` from
    /// `shift`, `__PACKAGE__`, etc. resolve identically).
    pub(super) fn bless_class_of(&self, class_node: Node<'a>) -> Option<String> {
        let class_node = crate::cst::peel_groups(class_node);
        if let Some(class) = self.bless_class_spelled(class_node) {
            return Some(class);
        }
        // TODO(bless-reads-ref-tag): the registry now lowers `ref $x` to
        // `$x`'s class (`RefTagOf::names`), but this build-time path reads
        // syntax, not the bag; this arm and the `ref` arm of
        // `bless_class_is_receiver` go once bless asks the bag (removing them
        // today loses 135 census answers).
        // `bless $r, ref $x` (the clone idiom) blesses into `$x`'s class: the
        // 2nd arg `ref EXPR` yields EXPR's class *name*, so the bless target is
        // EXPR's resolved class. `ref EXPR` as a general value is a String, so
        // this unwrap lives here (the class slot) rather than in the generic
        // invocant resolver.
        if class_node.is(Kind::Func1opCallExpression)
            && class_node.child(0).and_then(|c| c.utf8_text(self.source).ok()) == Some("ref")
        {
            return class_node
                .named_child(0)
                .and_then(|operand| self.resolve_invocant_class_tree(operand));
        }
        self.resolve_invocant_class_tree(class_node)
    }

    /// The class a `bless`'s class argument spells in the source — a
    /// string / bareword / `__PACKAGE__` — rather than holds as a value.
    pub(super) fn bless_class_spelled(&self, class_node: Node<'a>) -> Option<String> {
        let class_node = crate::cst::peel_groups(class_node);
        // `__PACKAGE__` parses as a func0op call (not a bareword), which
        // `invocant_type_at_node`'s bareword arm doesn't catch.
        if let Some(class) = self.token_class(class_node) {
            return Some(class);
        }
        self.literal_arg_string(class_node).filter(|s| !s.is_empty())
    }

    /// A `bless` whose class argument is a value, not a spelling (`bless
    /// {…}, ref $obj`): under a call into the sub around it, the class that
    /// value names, read from the bag with the call's arguments bound
    /// (`ReturnExpr::Called`). The build-time reading stays as the answer
    /// outside a call.
    pub(super) fn push_bless_class_read(&mut self, bless_node: Node<'a>, class_node: Node<'a>) {
        use crate::model::witnesses::{ReturnExpr, Witness, WitnessAttachment, WitnessPayload, WitnessSource};
        if self.bless_class_spelled(class_node).is_some() {
            return;
        }
        let class_node = crate::cst::peel_groups(class_node);
        self.emit_expr_witness(class_node);
        let span = node_to_span(bless_node);
        let w = Witness {
            attachment: WitnessAttachment::Expr(span),
            source: WitnessSource::Builder("bless_class".into()),
            payload: WitnessPayload::ReturnExpr(ReturnExpr::Called(Box::new(ReturnExpr::New(Box::new(
                ReturnExpr::Of(WitnessAttachment::Expr(node_to_span(class_node))),
            ))))),
            span,
        };
        if !self.bag.for_attachment(&w.attachment).iter().any(|o| o.payload == w.payload) {
            self.push_witness(w);
        }
    }
}
