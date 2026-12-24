//! What a call's caller does with its value, and which demands a return
//! arm runs under (`docs/adr/return-expr.md` §Demand).
//!
//! Both are read where the syntax states them: a call's demand from the
//! construct that holds it, an arm's from the conditions the document's
//! control structure (`queries/perl/ctl.scm`) has in force at it.

use super::control::ReturnsFrom;
use super::visit_calls::ArgsTaken;
use super::*;
use crate::model::witnesses::tags::UndefArm;
use crate::model::witnesses::{CallDemand, DemandSet, ScalarReads, SiteDemand};

/// A condition in force at a node: the test, and whether it held on the
/// way there.
#[derive(Clone, Copy)]
pub(super) struct InForce<'t> {
    pub cond: Node<'t>,
    pub holds: bool,
    /// The node sits in an arm of the branch `cond` tests; else `cond` is an
    /// earlier exit's test, which control has already passed.
    pub arm: bool,
}

/// One way a choice or a block ends: with a value, or with undef.
#[derive(Clone, Copy)]
pub(super) enum Way<'a> {
    Value(Node<'a>),
    /// Undef, as `UndefArm` spells it, on the path at the node.
    Undef(Node<'a>, UndefArm),
}

impl<'a> Way<'a> {
    /// `expr` as a way: `undef` and the empty list `()` (a
    /// `stub_expression`, undef in scalar context) end with undef.
    pub(super) fn of(expr: Node<'a>) -> Self {
        match expr.kind_of() {
            Kind::UndefExpression => Way::Undef(expr, UndefArm::Scalar),
            Kind::StubExpression => Way::Undef(expr, UndefArm::EmptyList),
            _ => Way::Value(expr),
        }
    }

    fn node(self) -> Node<'a> {
        match self {
            Way::Value(n) | Way::Undef(n, _) => n,
        }
    }
}

impl<'a> Builder<'a> {
    /// The demand the code around `call` puts on its value. `None` where
    /// the construct holding it states none this reader knows.
    pub(super) fn call_demand(&self, call: Node<'a>) -> Option<SiteDemand> {
        let list = Some(SiteDemand::Is(CallDemand::List));
        let scalar = Some(SiteDemand::Is(CallDemand::Scalar));
        let mut node = call;
        loop {
            let parent = self.syntax.parent(node)?;
            let field_is = |f: Field| parent.field(f) == Some(node);
            match parent.kind_of() {
                // A signature's default fills its scalar.
                _ if field_is(Field::Default) => return scalar,
                // A returned value goes where what the `return` ends hands it.
                _ if crate::cst::handed_back(parent).is_some() => match self.returns_from(parent) {
                    Some(ReturnsFrom::Block(ended)) => {
                        node = ended;
                        continue;
                    }
                    _ => return Some(SiteDemand::Caller),
                },
                // A deref's block (`@{ f() }`, `${ f() }`) gives the
                // reference it derefs: its last statement is read as one value.
                Kind::ExpressionStatement if self.ends_deref_block(parent) => return scalar,
                // A block whose value is its last statement's hands that
                // statement its own demand: a `do` / `eval` the demand on
                // it, a `map` callback a list, a `grep` / `sort` one a value.
                Kind::ExpressionStatement => {
                    if let Some(holder) = self.block_value_holder(parent) {
                        return match holder.kind_of() {
                            Kind::MapGrepExpression if self.builtin_call_name(holder).as_deref() == Some("map") => list,
                            Kind::MapGrepExpression | Kind::SortExpression => scalar,
                            _ => self.call_demand(holder),
                        };
                    }
                    return Some(match self.is_tail_statement(parent) {
                        true => SiteDemand::Caller,
                        false => SiteDemand::Is(CallDemand::Void),
                    })
                }
                Kind::AssignmentExpression if field_is(Field::Right) => {
                    return if crate::cst::assigns_list(parent) { list } else { scalar };
                }
                Kind::AssignmentExpression => return None,
                // A comma list hands its own demand to its last value; in
                // scalar demand the others are evaluated and dropped.
                Kind::ListExpression | Kind::ParenthesizedExpression => {
                    let last = self.syntax.is_last_element(parent, node);
                    match self.call_demand(parent)? {
                        SiteDemand::Is(CallDemand::List) => return list,
                        d if last => return Some(d),
                        SiteDemand::Is(_) => return Some(SiteDemand::Is(CallDemand::Void)),
                        SiteDemand::Caller => return None,
                    }
                }
                Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression | Kind::MethodCallExpression
                    if field_is(Field::Arguments) =>
                {
                    let one = crate::cst::callee_word(parent, self.source).is_some_and(crate::model::builtins::gives_operand_as_one_value);
                    return if one { scalar } else { list };
                }
                Kind::AnonymousArrayExpression
                | Kind::AnonymousHashExpression
                | Kind::SortExpression
                | Kind::RefgenExpression => return list,
                Kind::ForStatement | Kind::PostfixForExpression | Kind::MapGrepExpression if field_is(Field::List) => {
                    return list
                }
                // The arms of a choice take the choice's demand; what it
                // tests is read as one value.
                Kind::ConditionalExpression | Kind::PostfixConditionalExpression if !field_is(Field::Condition) => {
                    node = parent
                }
                Kind::LowprecLogicalExpression | Kind::BinaryExpression
                    if field_is(Field::Right) && self.syntax_branches(parent) =>
                {
                    node = parent
                }
                Kind::ConditionalExpression
                | Kind::PostfixConditionalExpression
                | Kind::ConditionalStatement
                | Kind::LoopStatement
                | Kind::LowprecLogicalExpression
                | Kind::BinaryExpression
                | Kind::EqualityExpression
                | Kind::RelationalExpression
                | Kind::UnaryExpression
                | Kind::LogicalNotExpression
                | Kind::Func1opCallExpression
                | Kind::ArrayElementExpression
                | Kind::HashElementExpression
                | Kind::InterpolatedStringLiteral => return scalar,
                Kind::MethodCallExpression if field_is(Field::Invocant) => return scalar,
                _ => return None,
            }
        }
    }

    /// What a `return` at `node` ends ([`super::control::returns_from`]).
    pub(super) fn returns_from(&self, node: Node<'a>) -> Option<ReturnsFrom<'a>> {
        super::control::returns_from(self.syntax, self.control_roles(), node)
    }

    /// The `return`s that end the block of `ended`, an `eval`, in source order.
    pub(super) fn returns_ending(&self, ended: Node<'a>) -> Vec<Node<'a>> {
        let Some(at) = self.syntax.lift(ended) else { return Vec::new() };
        at.descendants_of_kind(&[Kind::ReturnExpression])
            .map(|r| r.ts())
            .filter(|&r| self.returns_from(r) == Some(ReturnsFrom::Block(ended)))
            .collect()
    }

    /// The construct whose value is the value of `stmt`, the last statement
    /// of its block: a `do` / `eval` block, or a `map` / `grep` / `sort`
    /// callback.
    fn block_value_holder(&self, stmt: Node<'a>) -> Option<Node<'a>> {
        let block = self.syntax.parent(stmt).filter(|b| b.is(Kind::Block) && self.syntax.is_last_element(*b, stmt))?;
        let holder = self.syntax.parent(block)?;
        match holder.kind_of() {
            Kind::DoExpression | Kind::EvalExpression => Some(holder),
            Kind::MapGrepExpression | Kind::SortExpression if holder.field(Field::Callback) == Some(block) => Some(holder),
            _ => None,
        }
    }

    /// The statement whose value a `do` / `eval` block gives: its last,
    /// where that is an expression.
    pub(super) fn block_value(&self, holder: Node<'a>) -> Option<Node<'a>> {
        let block = crate::cst::NodeExt::elements(&holder).find(|b| b.is(Kind::Block))?;
        let last = crate::cst::last_element(block).filter(|s| s.is(Kind::ExpressionStatement))?;
        crate::cst::nth_element(last, 0)
    }

    /// Whether something keeps `expr`'s value once it is made: a variable, a
    /// list, a call or the caller, not a test, an operator, or nothing.
    pub(super) fn value_is_held(&self, expr: Node<'a>) -> bool {
        match self.call_demand(expr) {
            Some(SiteDemand::Is(CallDemand::Void)) => return false,
            Some(SiteDemand::Is(CallDemand::Scalar)) => {}
            _ => return true,
        }
        let mut node = expr;
        while let Some(parent) = self.syntax.parent(node) {
            let field_is = |f: Field| parent.field(f) == Some(node);
            match parent.kind_of() {
                Kind::AssignmentExpression => return field_is(Field::Right),
                Kind::MethodCallExpression => return field_is(Field::Invocant),
                // A choice hands on the arm it takes.
                Kind::ConditionalExpression if !field_is(Field::Condition) => {}
                Kind::LowprecLogicalExpression | Kind::BinaryExpression
                    if field_is(Field::Right) && self.syntax_branches(parent) => {}
                // A `do` or `eval` block hands on its last statement's value.
                Kind::ExpressionStatement if self.block_value_holder(parent).is_some() => {}
                Kind::Block | Kind::DoExpression | Kind::EvalExpression => {}
                _ => return false,
            }
            node = parent;
        }
        false
    }

    /// `expr`'s value as the slot holding it reads it: through the scalar
    /// operator where that slot asks for one value, else as it is.
    pub(super) fn slot_value(&self, expr: Node<'a>) -> crate::model::witnesses::WitnessPayload {
        use crate::model::witnesses::{WitnessAttachment, WitnessPayload};
        let of = WitnessAttachment::Expr(node_to_span(expr));
        match self.one_value_reads(expr) {
            Some(reads) => WitnessPayload::ScalarOf { of, reads },
            None => WitnessPayload::Edge(of),
        }
    }

    /// The scalar operator's rule for `expr` where the slot holding it asks
    /// for one value and its value there is not its value as written.
    pub(super) fn one_value_reads(&self, expr: Node<'a>) -> Option<ScalarReads> {
        let reads = self.scalar_reads(expr);
        (reads != ScalarReads::Value && self.call_demand(expr) == Some(SiteDemand::Is(CallDemand::Scalar))).then_some(reads)
    }

    /// The expression whose value `assign` stores: its right side `right`,
    /// read as the target reads it. A compound write stores the operator's
    /// result, and a plain one whose target reads `right` through the scalar
    /// operator its own value (`slot_value`); both are the assignment's.
    pub(super) fn stored_value(&self, assign: Node<'a>, right: Node<'a>) -> Node<'a> {
        let plain = crate::cst::assign_op(assign) == Some(crate::cst::AssignOp::Plain);
        if plain && self.one_value_reads(right).is_none() { right } else { assign }
    }

    /// Whether `stmt` is the last statement of a deref's block.
    fn ends_deref_block(&self, stmt: Node<'a>) -> bool {
        self.syntax
            .parent(stmt)
            .filter(|b| b.is(Kind::Block) && self.syntax.is_last_element(*b, stmt))
            .and_then(|b| self.syntax.parent(b))
            .is_some_and(|holder| holder.is(Kind::Varname))
    }

    /// Whether `expr`'s right operand runs only on one outcome of its left
    /// (`a || b`, `a and b`): a branch the control document declares.
    fn syntax_branches(&self, expr: Node<'a>) -> bool {
        super::control::branch_chain(self.syntax, self.control_roles(), expr).first().is_some_and(|arm| arm.cond.is_some())
    }

    /// Whether `stmt`'s value is the value of the callable it ends: the
    /// last statement of a sub's body, or of an arm of a branch that is.
    pub(super) fn is_tail_statement(&self, stmt: Node<'a>) -> bool {
        let mut stmt = stmt;
        loop {
            let Some(block) = self.syntax.parent(stmt) else { return false };
            if !block.is(Kind::Block) || !self.syntax.is_last_element(block, stmt) {
                return false;
            }
            let Some(holder) = self.syntax.parent(block) else { return false };
            match holder.kind_of() {
                kind if crate::cst::is_callable_boundary(kind) => return true,
                Kind::ConditionalStatement => stmt = holder,
                // An `elsif` / `else` arm nests inside its chain's statement.
                Kind::Elsif | Kind::Else => {
                    match self.syntax.ancestors(holder).find(|a| !matches!(a.kind_of(), Kind::Elsif | Kind::Else)) {
                        Some(chain) if chain.is(Kind::ConditionalStatement) => stmt = chain,
                        _ => return false,
                    }
                }
                _ => return false,
            }
        }
    }

    /// The conditions the control document has in force at `node`, innermost
    /// first, up to the callable holding it: each arm the climb passes
    /// through, every arm of its chain before it not taken, and each early
    /// exit earlier in an enclosing block (`return X unless C;` leaves C
    /// holding below it).
    pub(super) fn conditions_in_force(&self, node: Node<'a>) -> Vec<InForce<'a>> {
        let mut out = Vec::new();
        let mut path: Vec<Node<'a>> = vec![node];
        for p in self.syntax.ancestors(node) {
            let kind: Kind = p.kind_of();
            if crate::cst::is_callable_boundary(kind) || kind == Kind::SourceFile {
                break;
            }
            if let Some((Some(cond), arms)) = super::control::branch_at(self.syntax, self.control_roles(), p) {
                if let Some(&(holds, _)) = arms.iter().find(|(_, arm)| path.contains(arm)) {
                    out.push(InForce { cond, holds, arm: true });
                }
            }
            if kind == Kind::Block {
                let below = path.last().copied();
                let exits: Vec<InForce<'a>> = crate::cst::NodeExt::elements(&p)
                    .take_while(|&stmt| Some(stmt) != below)
                    .filter_map(|stmt| self.early_exit(stmt))
                    .collect();
                // Nearest first: the exit just above `node` is the innermost.
                out.extend(exits.into_iter().rev());
            }
            path.push(p);
        }
        out
    }

    /// The arity guard a `return` runs under: the innermost condition in
    /// force that tests the argument count, else none (`Default`).
    ///
    /// A guard tests what is left of `@_`; a branch counts the arguments
    /// past the invocant. So each value taken off `@_` ahead of the guard,
    /// but for the first off its front (the invocant), moves the branch up
    /// by one, and each value added moves it down:
    /// `my ($self, $name) = (shift, shift); return … unless @_` is the
    /// one-argument arm.
    ///
    /// Also whether a call in the guard's band may pass the `return` and
    /// return past the guarded arm: an arm of another test sits between them
    /// (`if (@_) { $fh->open(@_) or return undef } $fh`), or the guard is a
    /// conjunction whose other side is another test (`@_ > 0 && ref $_[0] ne
    /// 'HASH' and return`): the band is necessary for the return, not
    /// enough. Past an early exit the guard holds to the callable's end, so
    /// the band's later returns are its own.
    pub(super) fn arity_branch_at(&self, ret: Node<'a>) -> (ArityBranch, bool) {
        let mut tested_inside = false;
        let Some((branch, guard, in_arm)) = self.conditions_in_force(ret).into_iter().find_map(|c| {
            let keyword = if c.holds { "if" } else { "unless" };
            let found = super::arity::classify_arity_condition(c.cond, self.source, keyword).map(|b| (b, c.cond, c.arm));
            tested_inside |= found.is_none() && c.arm;
            found
        }) else {
            return (ArityBranch::Default, false);
        };
        // Counted where the guard tests `@_`, not at the arm it leaves.
        // TODO(function-arity-offset, array-types stack): the first shift is
        // taken for the invocant, which a call's arity does not count; a sub
        // called as a plain function (`_stash(name => @_)`) counts it. Rule:
        // offset by every shift, less one only where the window is headed
        // by the invocant (`seed_arg_windows`' method judgement), which needs
        // the band read after the walk.
        let Some(taken) = self.args_taken_before(guard) else {
            return (ArityBranch::Default, false);
        };
        let ahead = taken.back + if taken.front > 0 { taken.front - 1 } else { taken.front };
        let passed = |n: u32| u32::try_from(i64::from(n) + ahead).ok();
        let shifted = match branch {
            b if ahead == 0 => Some(b),
            ArityBranch::Zero => passed(0).map(ArityBranch::Exact),
            ArityBranch::Exact(n) => passed(n).map(ArityBranch::Exact),
            ArityBranch::AtMost(n) => passed(n).map(ArityBranch::AtMost),
            // Below zero, every call passes the test.
            ArityBranch::AtLeast(n) => Some(ArityBranch::AtLeast(passed(n).unwrap_or(0))),
            ArityBranch::Default => None,
        };
        let Some(branch) = shifted else {
            return (ArityBranch::Default, false);
        };
        let conjunction = guard.is(Kind::BinaryExpression);
        (branch, (tested_inside && in_arm) || conjunction)
    }

    /// How many arguments the edits of `@_` that run on every path before
    /// the statement of its callable's body holding `node` leave it short by,
    /// `None` past one whose count is not written. One under a branch, a
    /// loop, a statement modifier, an arm of a choice or short-circuit or a
    /// nested callable may not run, and is not counted.
    fn args_taken_before(&self, node: Node<'a>) -> Option<ArgsTaken> {
        let mut stmt = node;
        let mut body = None;
        for p in self.syntax.ancestors(node) {
            if crate::cst::is_callable_boundary(p.kind_of()) {
                break;
            }
            if p.is(Kind::Block) && self.syntax.parent(p).is_some_and(|h| crate::cst::is_callable_boundary(h.kind_of())) {
                body = Some(p);
                break;
            }
            stmt = p;
        }
        let Some(body) = body else { return Some(ArgsTaken::default()) };
        let mut taken = ArgsTaken::default();
        for before in crate::cst::NodeExt::elements(&body).take_while(|&e| e != stmt) {
            if !before.is(Kind::ExpressionStatement) {
                continue;
            }
            let mut stack = vec![before];
            while let Some(n) = stack.pop() {
                if let Some(count) = self.args_taken(n) {
                    let count = count?;
                    taken.front += count.front;
                    taken.back += count.back;
                    continue;
                }
                let kind: Kind = n.kind_of();
                if crate::cst::is_callable_boundary(kind) || crate::cst::MODIFIER_KINDS.contains(&kind) {
                    continue;
                }
                // Of a branch only the test runs on every path.
                if let Some((cond, _)) = super::control::branch_at(self.syntax, self.control_roles(), n) {
                    stack.extend(cond);
                    continue;
                }
                stack.extend(crate::cst::NodeExt::elements(&n));
            }
        }
        Some(taken)
    }

    /// The condition that holds below `stmt` because `stmt` leaves on its
    /// other outcome: a branch with one arm, that arm a `return`.
    fn early_exit(&self, stmt: Node<'a>) -> Option<InForce<'a>> {
        let construct = match stmt.kind_of() {
            Kind::ExpressionStatement => crate::cst::nth_element(stmt, 0)?,
            _ => stmt,
        };
        let (Some(cond), arms) = super::control::branch_at(self.syntax, self.control_roles(), construct)? else { return None };
        let [(holds, arm)] = arms.as_slice() else { return None };
        let leaves = match arm.kind_of() {
            Kind::Block => crate::cst::last_element(*arm).and_then(|s| crate::cst::nth_element(s, 0)).is_some_and(|e| crate::cst::handed_back(e).is_some()),
            _ => crate::cst::handed_back(*arm).is_some(),
        };
        leaves.then_some(InForce { cond, holds: !holds, arm: false })
    }

    /// The demands under which `cond` takes the outcome `holds`, where it
    /// tests the caller's demand (`wantarray`, `defined wantarray`);
    /// `None` for a test of anything else.
    pub(super) fn demands_where(&self, cond: Node<'a>, holds: bool) -> Option<DemandSet> {
        let list = DemandSet::of(CallDemand::List);
        let some = list.or(DemandSet::of(CallDemand::Scalar));
        let set = match cond.kind_of() {
            Kind::Func0opCallExpression | Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression
                if self.names_demand_test(cond) =>
            {
                list
            }
            Kind::Func1opCallExpression | Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
                let arg = crate::cst::call_args(cond).into_iter().next()?;
                let asked = crate::cst::callee_word(cond, self.source).and_then(crate::model::builtins::asks_of_operand);
                if asked != Some(crate::model::builtins::Asked::Defined) || !self.names_demand_test(arg) {
                    return None;
                }
                some
            }
            Kind::UnaryExpression if super::arity::raw_leading_op(cond, self.source) == "!" => {
                return self.demands_where(cond.field(Field::Operand)?, !holds)
            }
            Kind::LogicalNotExpression => return self.demands_where(crate::cst::nth_element(cond, 0)?, !holds),
            _ => return None,
        };
        Some(if holds { set } else { set.not() })
    }

    /// `wantarray` / `wantarray()`: the builtin that reports its caller's
    /// demand.
    fn names_demand_test(&self, node: Node<'a>) -> bool {
        let name = match node.kind_of() {
            Kind::Func0opCallExpression => node.child(0).and_then(|t| t.utf8_text(self.source).ok()),
            _ => node.field(Field::Function).and_then(|f| f.utf8_text(self.source).ok()),
        };
        name.is_some_and(crate::model::builtins::reports_call_demand)
    }

    /// The demands `node` runs under: those every condition in force that
    /// tests the demand leaves.
    pub(super) fn demands_at(&self, node: Node<'a>) -> DemandSet {
        self.conditions_in_force(node)
            .into_iter()
            .filter_map(|c| self.demands_where(c.cond, c.holds))
            .fold(DemandSet::ALL, DemandSet::and)
    }

    /// The ways out a returned `expr` takes, each with the demands it runs
    /// under and what it gives where one value is asked: one per arm of the
    /// choices, `do`s and `eval`s it is made of where an arm runs only under
    /// some demands or reads otherwise than as itself (`wantarray ? @rows :
    /// \@rows`, `eval { return $err if $bad; @rows }`); anything else is one.
    pub(super) fn ways_out(&self, expr: Node<'a>, runs: DemandSet) -> Vec<(Way<'a>, ArmDemand)> {
        let mut out = Vec::new();
        let mut apart = false;
        // A worklist, not recursion: choices nest as deep as the source.
        let mut pending = vec![(Way::of(expr), runs)];
        while let Some((way, runs)) = pending.pop() {
            let Way::Value(e) = way else {
                out.push((way, ArmDemand::runs(runs)));
                continue;
            };
            let at = pending.len();
            match e.kind_of() {
                Kind::ConditionalExpression => {
                    if let (Some(cond), Some(then), Some(other)) = (e.field(Field::Condition), e.field(Field::Consequent), e.field(Field::Alternative)) {
                        for (arm, holds) in [(other, false), (then, true)] {
                            let tested = self.demands_where(cond, holds);
                            apart |= tested.is_some();
                            pending.push((Way::of(arm), runs.and(tested.unwrap_or(DemandSet::ALL))));
                        }
                    }
                }
                Kind::DoExpression => pending.extend(self.block_value(e).map(|last| (Way::of(last), runs))),
                Kind::EvalExpression => {
                    pending.extend(self.eval_ways(e).into_iter().rev().map(|w| (w, runs.and(self.demands_at(w.node())))))
                }
                _ => {}
            }
            if pending.len() == at {
                let reads = self.scalar_reads(e);
                apart |= reads != ScalarReads::Value;
                out.push((way, ArmDemand { runs, reads }));
            }
        }
        if apart {
            out
        } else {
            vec![(Way::of(expr), ArmDemand::runs(runs))]
        }
    }

    /// What `eval`'s block leaves as its value: what each `return` out of it
    /// hands over, its last statement's value, and what a die inside it
    /// leaves: undef, the empty list where a list is asked. None for a block
    /// that states no value, or no block.
    pub(super) fn eval_ways(&self, eval: Node<'a>) -> Vec<Way<'a>> {
        let Some(last) = crate::cst::NodeExt::elements(&eval).find(|b| b.is(Kind::Block)).and_then(crate::cst::last_element) else {
            return Vec::new();
        };
        let mut ways: Vec<_> = self
            .returns_ending(eval)
            .into_iter()
            .map(|ret| crate::cst::nth_element(ret, 0).map_or(Way::Undef(ret, UndefArm::EmptyList), Way::of))
            .collect();
        match self.block_value(eval) {
            Some(end) if end.is(Kind::ReturnExpression) => {}
            Some(end) => ways.push(Way::of(end)),
            // The end of a block no `return` leaves is its one value, which a
            // statement that is no expression (`if`, `for`) doesn't state.
            None if ways.is_empty() => return ways,
            // Beside a `return`, an arm nothing types: any value.
            None => ways.push(Way::Value(last)),
        }
        ways.push(Way::Undef(eval, UndefArm::EmptyList));
        ways
    }

    /// What `expr` gives where one value is asked of it: the scalar
    /// operator's rule for its kind. A call to a sub reads its own demand;
    /// a builtin gives what its table row says it gives as one value.
    pub(super) fn scalar_reads(&self, expr: Node<'a>) -> ScalarReads {
        match expr.kind_of() {
            Kind::Array | Kind::Hash | Kind::ArrayDerefExpression | Kind::HashDerefExpression => ScalarReads::Count,
            Kind::SliceExpression | Kind::KeyvalExpression | Kind::AnonymousSliceExpression => ScalarReads::Last,
            Kind::ListExpression | Kind::ParenthesizedExpression => match crate::cst::last_element(expr) {
                Some(last) => match self.scalar_reads(last) {
                    ScalarReads::Value => ScalarReads::Of(node_to_span(last)),
                    reads => reads,
                },
                None => ScalarReads::Value,
            },
            // A list assignment read as one value is the count of its
            // right side (`my $n = () = /x/g`).
            Kind::AssignmentExpression if crate::cst::assigns_list(expr) => ScalarReads::Count,
            // The operator moves inside: the block's last value is read as
            // one, and its own value is an edge to that.
            Kind::DoExpression => self.block_value(expr).map_or(ScalarReads::Value, |last| self.scalar_reads(last)),
            Kind::MapGrepExpression | Kind::SortExpression | Kind::Func1opCallExpression => self
                .builtin_call_name(expr)
                .and_then(|n| crate::model::builtins::builtin_scalar_reads(&n))
                .unwrap_or(ScalarReads::Value),
            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression | Kind::Func0opCallExpression => self
                .scalar_callee_name(expr)
                .and_then(|n| crate::model::builtins::builtin_scalar_reads(&n))
                .unwrap_or(ScalarReads::Value),
            _ => ScalarReads::Value,
        }
    }

    /// The name a call spells its callee with.
    fn scalar_callee_name(&self, call: Node<'a>) -> Option<String> {
        match call.kind_of() {
            Kind::Func0opCallExpression => self.builtin_call_name(call),
            _ => self.forward_callee_name(call),
        }
    }
}
