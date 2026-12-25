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
struct Condition<'t> {
    cond: Node<'t>,
    holds: bool,
    /// The node sits in an arm of the branch `cond` tests; else `cond` is an
    /// earlier exit's test, which control has already passed.
    arm: bool,
}

/// What the conditions in force at a node prove together, folded as each is
/// met: a function of N early exits asks at each of them, so no asker may go
/// over them again.
#[derive(Clone, Copy, Default)]
pub(super) struct InForce<'t> {
    arity: ArityTest<'t>,
    /// The demands every condition that tests the demand leaves.
    demands: Option<DemandSet>,
}

/// What the conditions met so far say of the argument count.
#[derive(Clone, Copy, Default)]
enum ArityTest<'t> {
    /// None tests it, and none is an arm of another test.
    #[default]
    Exit,
    /// None tests it; the node sits in an arm of another test.
    Other,
    /// The innermost that does.
    Tests(ArityGuard<'t>),
}

impl<'t> InForce<'t> {
    /// `self` with `inner` in force inside it.
    fn within(self, inner: InForce<'t>) -> InForce<'t> {
        let arity = match (inner.arity, self.arity) {
            (ArityTest::Tests(g), _) => ArityTest::Tests(g),
            (ArityTest::Exit, outer) => outer,
            (ArityTest::Other, ArityTest::Tests(g)) => ArityTest::Tests(ArityGuard { tested_inside: true, ..g }),
            (ArityTest::Other, _) => ArityTest::Other,
        };
        let demands = match (self.demands, inner.demands) {
            (Some(a), Some(b)) => Some(a.and(b)),
            (a, b) => a.or(b),
        };
        InForce { arity, demands }
    }
}

#[derive(Clone, Copy)]
struct ArityGuard<'t> {
    branch: ArityBranch,
    guard: Node<'t>,
    in_arm: bool,
    /// An arm of another test sits between the node and the guard.
    tested_inside: bool,
}

/// The conditions a block's early exits leave holding, nearest last, each at
/// how many of the block's elements come before it.
pub(super) type Exits<'t> = std::rc::Rc<[(usize, InForce<'t>)]>;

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
        let at = self.syntax.lift(call)?;
        self.control_roles().kept.demands.from(
            at,
            |p| crate::cst::is_callable_boundary(p.kind_of()),
            |n, above| self.demand_under(n.ts(), n.up()?.ts(), above.flatten()),
        )
    }

    /// The demand `parent` puts on `node`, where the code around `parent`
    /// puts `above` on it.
    fn demand_under(&self, node: Node<'a>, parent: Node<'a>, above: Option<SiteDemand>) -> Option<SiteDemand> {
        let list = Some(SiteDemand::Is(CallDemand::List));
        let scalar = Some(SiteDemand::Is(CallDemand::Scalar));
        let field_is = |f: Field| parent.field(f) == Some(node);
        match parent.kind_of() {
            // A signature's default fills its scalar.
            _ if field_is(Field::Default) => scalar,
            // A returned value goes where what the `return` ends hands it.
            _ if crate::cst::handed_back(parent).is_some() => match self.returns_from(parent) {
                Some(ReturnsFrom::Block(ended)) => self.call_demand(ended),
                _ => Some(SiteDemand::Caller),
            },
            // A deref's block (`@{ f() }`, `${ f() }`) gives the
            // reference it derefs: its last statement is read as one value.
            Kind::ExpressionStatement if self.ends_deref_block(parent) => scalar,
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
                Some(match self.is_tail_statement(parent) {
                    true => SiteDemand::Caller,
                    false => SiteDemand::Is(CallDemand::Void),
                })
            }
            Kind::AssignmentExpression if field_is(Field::Right) => {
                if crate::cst::assigns_list(parent) { list } else { scalar }
            }
            Kind::AssignmentExpression => None,
            // A comma list hands its own demand to its last value; in
            // scalar demand the others are evaluated and dropped.
            Kind::ListExpression | Kind::ParenthesizedExpression => {
                let last = self.syntax.is_last_element(parent, node);
                match above? {
                    SiteDemand::Is(CallDemand::List) => list,
                    d if last => Some(d),
                    SiteDemand::Is(_) => Some(SiteDemand::Is(CallDemand::Void)),
                    SiteDemand::Caller => None,
                }
            }
            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression | Kind::MethodCallExpression
                if field_is(Field::Arguments) =>
            {
                let one = crate::cst::callee_word(parent, self.source).is_some_and(crate::model::builtins::gives_operand_as_one_value);
                if one { scalar } else { list }
            }
            Kind::AnonymousArrayExpression
            | Kind::AnonymousHashExpression
            | Kind::SortExpression
            | Kind::RefgenExpression => list,
            Kind::ForStatement | Kind::PostfixForExpression | Kind::MapGrepExpression if field_is(Field::List) => {
                list
            }
            // The arms of a choice take the choice's demand; what it
            // tests is read as one value.
            Kind::ConditionalExpression | Kind::PostfixConditionalExpression if !field_is(Field::Condition) => above,
            Kind::LowprecLogicalExpression | Kind::BinaryExpression
                if field_is(Field::Right) && self.syntax_branches(parent) =>
            {
                above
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
            | Kind::InterpolatedStringLiteral => scalar,
            Kind::MethodCallExpression if field_is(Field::Invocant) => scalar,
            _ => None,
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
        let Some(at) = self.syntax.lift(expr) else { return false };
        self.control_roles().kept.held.from(
            at,
            |p| crate::cst::is_callable_boundary(p.kind_of()),
            |n, above| {
                let Some(parent) = n.up().map(|p| p.ts()) else { return false };
                let above = above.unwrap_or(false);
                let field_is = |f: Field| parent.field(f) == Some(n.ts());
                match parent.kind_of() {
                    Kind::AssignmentExpression => field_is(Field::Right),
                    Kind::MethodCallExpression => field_is(Field::Invocant),
                    // A choice hands on the arm it takes.
                    Kind::ConditionalExpression if !field_is(Field::Condition) => above,
                    Kind::LowprecLogicalExpression | Kind::BinaryExpression
                        if field_is(Field::Right) && self.syntax_branches(parent) => above,
                    // A `do` or `eval` block hands on its last statement's value.
                    Kind::ExpressionStatement if self.block_value_holder(parent).is_some() => above,
                    Kind::Block | Kind::DoExpression | Kind::EvalExpression => above,
                    _ => false,
                }
            },
        )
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
        super::control::branch_at(self.syntax, self.control_roles(), expr).is_some_and(|(cond, arms)| cond.is_some() && !arms.is_empty())
    }

    /// Whether `stmt`'s value is the value of the callable it ends: the
    /// last statement of a sub's body, or of an arm of a branch that is.
    pub(super) fn is_tail_statement(&self, stmt: Node<'a>) -> bool {
        let Some(at) = self.syntax.lift(stmt).filter(|s| s.up().is_some_and(|b| b.kind_of::<Kind>() == Kind::Block)) else { return false };
        self.control_roles().kept.tails.from(
            at,
            |p| crate::cst::is_callable_boundary(p.kind_of()),
            |n, above| {
                let Some(p) = n.up() else { return false };
                let above = above.unwrap_or(false);
                match (n.kind_of(), p.kind_of()) {
                    (_, Kind::Block) => above && self.syntax.is_last_element(p.ts(), n.ts()),
                    (Kind::Block, holder) if crate::cst::is_callable_boundary(holder) => true,
                    // An `elsif` / `else` arm nests inside the arm before it.
                    (Kind::Block | Kind::Elsif | Kind::Else, Kind::ConditionalStatement | Kind::Elsif | Kind::Else) => above,
                    _ => false,
                }
            },
        )
    }

    /// What the conditions the control document has in force at `node` prove,
    /// up to the callable holding it: each arm the climb passes through,
    /// every arm of its chain before it not taken, and each early exit
    /// earlier in an enclosing block (`return X unless C;` leaves C holding
    /// below it).
    fn conditions_in_force(&self, node: Node<'a>) -> InForce<'a> {
        let Some(at) = self.syntax.lift(node) else { return InForce::default() };
        let roles = self.control_roles();
        self.control_roles().kept.in_force.from(
            at,
            |p| crate::cst::is_callable_boundary(p.kind_of()) || p.kind_of::<Kind>() == Kind::SourceFile,
            |n, above| {
                let mut found = above.unwrap_or_default();
                let Some(p) = n.up() else { return found };
                if p.kind_of::<Kind>() == Kind::Block && above.is_some() {
                    let exits = self.exits_of(p);
                    let before = self.syntax.element_index(p.ts(), n.ts()).unwrap_or(0);
                    if let Some((_, exit)) = exits[..exits.partition_point(|(i, _)| *i < before)].last() {
                        found = found.within(*exit);
                    }
                }
                // Of two constructs that name it as an arm, the inner tests last.
                let mut arms: Vec<_> = roles.branch_arms(self.syntax, n);
                arms.sort_by_key(|(by, _)| *by);
                for (_, (cond, holds)) in arms {
                    found = found.within(self.proves(Condition { cond, holds, arm: true }));
                }
                found
            },
        )
    }

    /// What the early exits of `block` leave holding, each with those before
    /// it.
    fn exits_of(&self, block: crate::cst::SyntaxNode<'_, 'a>) -> Exits<'a> {
        if let Some(known) = self.past_exits.borrow().get(&block.id()) {
            return known.clone();
        }
        let mut out: Vec<(usize, InForce<'a>)> = Vec::new();
        for (i, stmt) in crate::cst::NodeExt::elements(&block.ts()).enumerate() {
            if let Some(exit) = self.early_exit(stmt) {
                let before = out.last().map_or_else(InForce::default, |(_, f)| *f);
                out.push((i, before.within(self.proves(exit))));
            }
        }
        let out: Exits<'a> = out.into();
        self.past_exits.borrow_mut().insert(block.id(), out.clone());
        out
    }

    fn proves(&self, c: Condition<'a>) -> InForce<'a> {
        let keyword = if c.holds { "if" } else { "unless" };
        let arity = match super::arity::classify_arity_condition(c.cond, self.source, keyword) {
            Some(branch) => ArityTest::Tests(ArityGuard { branch, guard: c.cond, in_arm: c.arm, tested_inside: false }),
            None if c.arm => ArityTest::Other,
            None => ArityTest::Exit,
        };
        InForce { arity, demands: self.demands_where(c.cond, c.holds) }
    }

    /// The arity guard a `return` runs under: the innermost condition in
    /// force that tests the argument count, else none (`Default`).
    ///
    /// A guard tests what is left of `@_`; a branch counts what the call put
    /// there, a method's object included. So each value taken off `@_` ahead
    /// of the guard moves the branch up by one, and each value added moves it
    /// down: `my $self = shift; return … unless @_` is the arm of a call that
    /// passes its object alone, or nothing at all.
    ///
    /// Also whether a call in the guard's band may pass the `return` and
    /// return past the guarded arm: an arm of another test sits between them
    /// (`if (@_) { $fh->open(@_) or return undef } $fh`), or the guard is a
    /// conjunction whose other side is another test (`@_ > 0 && ref $_[0] ne
    /// 'HASH' and return`): the band is necessary for the return, not
    /// enough. Past an early exit the guard holds to the callable's end, so
    /// the band's later returns are its own.
    pub(super) fn arity_branch_at(&self, ret: Node<'a>) -> (ArityBranch, bool) {
        let ArityTest::Tests(ArityGuard { branch, guard, in_arm, tested_inside }) = self.conditions_in_force(ret).arity else {
            return (ArityBranch::Default, false);
        };
        // Counted where the guard tests `@_`, not at the arm it leaves.
        let Some(taken) = self.args_taken_before(guard) else {
            return (ArityBranch::Default, false);
        };
        let ahead = taken.front + taken.back;
        let passed = |n: u32| u32::try_from(i64::from(n) + ahead).ok();
        let shifted = match branch {
            b if ahead == 0 => Some(b),
            // Taking from an empty `@_` leaves it empty.
            ArityBranch::Zero | ArityBranch::Exact(0) => passed(0).map(ArityBranch::AtMost),
            ArityBranch::Exact(n) => passed(n).map(ArityBranch::Exact),
            ArityBranch::AtMost(n) => passed(n).map(ArityBranch::AtMost),
            // At or below zero, every call passes the test.
            ArityBranch::AtLeast(0) => Some(ArityBranch::AtLeast(0)),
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
    /// `None` past one whose count is not written. One under a branch
    /// statement, a loop, a statement modifier, one arm alone of a choice or
    /// short-circuit or a nested callable may not run, and is not counted.
    fn args_taken_before(&self, node: Node<'a>) -> Option<ArgsTaken> {
        let none = Some(ArgsTaken::default());
        let Some(at) = self.syntax.lift(node) else { return none };
        let found = self.control_roles().kept.body_statements.from(
            at,
            |p| crate::cst::is_callable_boundary(p.kind_of()),
            |n, above| {
                let p = n.up()?;
                let is_body = p.kind_of::<Kind>() == Kind::Block && p.up().is_some_and(|h| crate::cst::is_callable_boundary(h.kind_of()));
                if is_body { Some((n.ts(), p.ts())) } else { above.flatten() }
            },
        );
        let Some((stmt, body)) = found else { return none };
        let Some(id) = self.syntax.lift(body).map(|b| b.id()) else { return none };
        if !self.taken_before.borrow().contains_key(&id) {
            let mut taken = none;
            let mut before = std::collections::HashMap::new();
            for stmt in crate::cst::NodeExt::elements(&body) {
                before.insert(stmt.id(), taken);
                taken = taken.and_then(|t| self.args_taken_by(stmt, t));
            }
            self.taken_before.borrow_mut().insert(id, before);
        }
        self.taken_before.borrow()[&id].get(&stmt.id()).copied().unwrap_or(none)
    }

    /// `taken` with what the edits of `@_` in `stmt` take, `None` past one
    /// whose count is not written.
    fn args_taken_by(&self, stmt: Node<'a>, taken: ArgsTaken) -> Option<ArgsTaken> {
        if !stmt.is(Kind::ExpressionStatement) {
            return Some(taken);
        }
        self.args_taken_in(stmt, taken)
    }

    /// `args_taken_by` for one expression. A choice takes what both its
    /// outcomes do: `ref $_[0] ? ref shift : shift` takes one, whichever
    /// runs, and `$f ? shift : 1` is one that may not run.
    fn args_taken_in(&self, expr: Node<'a>, mut taken: ArgsTaken) -> Option<ArgsTaken> {
        let mut stack = vec![expr];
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
            if let Some((cond, arms)) = super::control::branch_at(self.syntax, self.control_roles(), n) {
                if let Some(cond) = cond {
                    taken = crate::util::stack::with_stack_headroom(|| self.args_taken_in(cond, taken))?;
                }
                let after = |holds: bool| match arms.iter().find(|(h, _)| *h == holds) {
                    Some((_, arm)) => crate::util::stack::with_stack_headroom(|| self.args_taken_in(*arm, taken)),
                    None => Some(taken),
                };
                let (then, other) = (after(true)?, after(false)?);
                if then == other {
                    taken = then;
                }
                continue;
            }
            stack.extend(crate::cst::NodeExt::elements(&n));
        }
        Some(taken)
    }

    /// The condition that holds below `stmt` because `stmt` leaves on its
    /// other outcome: a branch with one arm, that arm a `return`.
    fn early_exit(&self, stmt: Node<'a>) -> Option<Condition<'a>> {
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
        leaves.then_some(Condition { cond, holds: !holds, arm: false })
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
                let arg = crate::cst::call_arg(cond, 0)?;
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
        self.conditions_in_force(node).demands.unwrap_or(DemandSet::ALL)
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
