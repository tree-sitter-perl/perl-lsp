//! Typed view over the tree-sitter-perl CST.
//!
//! The sanctioned tree consumers (`builder.rs`, `cursor_context.rs`, plugin
//! emit hooks) speak to tree-sitter through this module instead of raw
//! `child_by_field_name` / `kind() == "..."` pokes. The point is that each
//! grammar trap is encoded exactly once:
//!
//! - `=>` is a comma that autoquotes its LHS — pair walking
//!   ([`pair_items`]) is separator-agnostic by construction, so the
//!   plain-comma spelling can't be silently dropped.
//! - a plain comma list is flat (tree-sitter-perl ≥1.1.4), but EXPLICIT parens
//!   still nest a sub-list (`a => (b => c)` → `a, (b, c)`) — [`flatten_list`]
//!   splices the wrapper so a linear scan sees every pair.
//! - call arguments may arrive as a bare node or a `list_expression` /
//!   `parenthesized_expression` — [`call_args`] always yields the flat
//!   positional sequence.
//!
//! Typed wrappers are declared with [`typed_node!`]; accessors return what
//! the grammar *means*. Name-level Perl conventions (constructor names,
//! conventional invocants) live in `conventions.rs` — this module re-exports
//! them so tree-side callers have one import.

use tree_sitter::Node;

use crate::model::conventions::Sigil;
use crate::model::file_analysis::{ArgPlace, Binding, CountedCall, PathStep, Place, Slot, Slots, Span, WrittenReceiver};
use tree_sitter::Point;

pub(crate) mod perl;
pub(crate) mod pod;
mod known_text;
mod syntax;
#[cfg(test)]
#[path = "cst/grouping_tests.rs"]
mod grouping_tests;
pub use known_text::KnownText;
pub(crate) use known_text::{spelled, Choices};
pub(crate) use perl::{Field, Kind};
pub(crate) use syntax::{Climbed, Injection, NodeFacts, NodeId, Structure, SyntaxForest, SyntaxNode};

/// Ergonomic accessors every tree consumer wants; `use crate::cst::NodeExt`
/// instead of re-spelling `utf8_text(..).ok()` chains.
/// A field of some grammar's vocabulary (`perl::Field`, `pod::Field`): the
/// id the grammar's own tables give it, read off a generated enum.
pub(crate) trait GrammarField: Copy {
    fn id(self) -> std::num::NonZeroU16;
}

/// A node kind of some grammar's vocabulary, read off a node's kind id.
pub(crate) trait GrammarKind: Copy + PartialEq {
    fn from_id(id: u16) -> Self;
    /// The id a node of this kind reports. `Token` and `Error` stand for
    /// many ids or none of the grammar's, so a scan by id names neither.
    fn id(self) -> u16;
}

pub(crate) trait NodeExt<'a>: Sized {
    /// The node's source text. `None` only on invalid UTF-8.
    fn text(&self, src: &'a [u8]) -> Option<&'a str>;
    /// Text of a named field's child.
    fn field_text(&self, field: impl GrammarField, src: &'a [u8]) -> Option<&'a str>;
    /// The value in `field`: the child, or what a redundant paren around it
    /// holds ([`grouped_value`]). `my $o = (A->new)` reads as `A->new` does,
    /// so no reader has to remember that a value may be parenthesized.
    fn field(&self, field: impl GrammarField) -> Option<Node<'a>>;
    /// The child in `field` as written, paren and all: for a reader whose
    /// subject is the grouping itself.
    fn field_raw(&self, field: impl GrammarField) -> Option<Node<'a>>;
    /// Every child in `field`, for a field the grammar repeats per slot.
    fn fields(&self, field: impl GrammarField) -> Vec<Node<'a>>;
    /// The node's kind, in the vocabulary of the grammar that parsed it.
    fn kind_of<K: GrammarKind>(&self) -> K;
    /// Whether the node is of `kind`.
    fn is<K: GrammarKind>(&self, kind: K) -> bool;
    /// The node's span, in `FileAnalysis` coordinates.
    fn span(&self) -> Span;
    /// Named children, by index (no `TreeCursor` borrow gymnastics).
    fn named(&self) -> NamedChildren<'a>;
    /// Named children minus trivia ([`is_trivia`]): what a positional read
    /// ("the first argument", "the last statement", "the k-th pair") means.
    fn elements(&self) -> Elements<'a>;
}

impl<'a> NodeExt<'a> for Node<'a> {
    fn text(&self, src: &'a [u8]) -> Option<&'a str> {
        self.utf8_text(src).ok()
    }
    fn field_text(&self, field: impl GrammarField, src: &'a [u8]) -> Option<&'a str> {
        self.field(field).and_then(|n| n.text(src))
    }
    fn field(&self, field: impl GrammarField) -> Option<Node<'a>> {
        let raw = self.child_by_field_id(field.id().get())?;
        Some(grouped_value(*self, Some(field.id().get()), raw))
    }
    fn field_raw(&self, field: impl GrammarField) -> Option<Node<'a>> {
        self.child_by_field_id(field.id().get())
    }
    fn fields(&self, field: impl GrammarField) -> Vec<Node<'a>> {
        self.children_by_field_id(field.id(), &mut self.walk()).collect()
    }
    fn kind_of<K: GrammarKind>(&self) -> K {
        K::from_id(self.kind_id())
    }
    fn is<K: GrammarKind>(&self, kind: K) -> bool {
        self.kind_of::<K>() == kind
    }
    fn span(&self) -> Span {
        node_to_span(*self)
    }
    fn named(&self) -> NamedChildren<'a> {
        NamedChildren { node: *self, idx: 0 }
    }
    fn elements(&self) -> Elements<'a> {
        Elements(self.named())
    }
}

/// The parts of a pattern Perl puts values into: all but those a comment
/// holds. `(?# … )` is one in any pattern, and `# …` to the end of its line
/// under `/x`. Neither starts inside `[…]`, and Perl looks for both afresh
/// past each value it put in.
pub(crate) fn pattern_code<'a>(syn: &SyntaxForest<'a>, content: Node<'a>, src: &[u8]) -> Vec<Node<'a>> {
    let modifiers = syn.parent(content).and_then(|p| p.field(Field::Modifiers)).and_then(|m| m.text(src)).unwrap_or_default();
    let extended = modifiers.contains('x');
    let end = content.end_byte().min(src.len());
    let mut at = content.start_byte();
    let mut code = Vec::new();
    for part in content.elements() {
        let mut in_class = false;
        while at < part.start_byte() {
            let closer = match src[at] {
                b'(' if !in_class && src[at..end].starts_with(b"(?#") => Some(b')'),
                b'#' if !in_class && extended => Some(b'\n'),
                _ => None,
            };
            match src[at] {
                b'[' => in_class = true,
                b']' => in_class = false,
                // What it escapes is passed over with it.
                b'\\' => at += 1,
                _ => {}
            }
            if let Some(closer) = closer {
                at = src[at..end].iter().position(|b| *b == closer).map_or(end, |k| at + k);
            }
            at += 1;
        }
        // Past its start already where a comment ran over it.
        if at == part.start_byte() {
            code.push(part);
            at = part.end_byte();
        }
    }
    code
}

/// The replacement of an `s///e` (or `/ee`, which evals the result once
/// more): Perl compiles it as code, the grammar reads it as a string.
pub(crate) fn eval_replacement<'a>(node: Node<'a>, src: &[u8]) -> Option<Node<'a>> {
    if !node.is(Kind::SubstitutionRegexp) {
        return None;
    }
    if !node.field(Field::Modifiers)?.text(src)?.contains('e') {
        return None;
    }
    node.elements().find(|c| c.is(Kind::Replacement))
}

/// Whether `node` is an `s///` or `tr///` that may change the string it is
/// run on. With `/r` it makes a new one, and a `tr` that maps every
/// character to itself (`tr/a-z//`) only counts.
pub(crate) fn edits_its_target(node: Node, src: &[u8]) -> bool {
    if !matches!(node.kind_of(), Kind::SubstitutionRegexp | Kind::TransliterationExpression) {
        return false;
    }
    let modifiers = node.field(Field::Modifiers).and_then(|m| m.text(src)).unwrap_or_default();
    if modifiers.contains('r') {
        return false;
    }
    let mapped = || {
        let to = node.elements().find(|c| c.is(Kind::Replacement)).and_then(|r| r.text(src)).unwrap_or_default();
        !to.is_empty() && node.field(Field::Content).and_then(|c| c.text(src)) != Some(to)
    };
    node.is(Kind::SubstitutionRegexp) || modifiers.contains(['d', 's']) || mapped()
}

/// The builtin whose work an operator of the grammar's own does: `<$fh>` is
/// `readline($fh)`, `` `ls` `` is `readpipe('ls')`, `<*.c>` is `glob('*.c')`.
pub(crate) fn builtin_written_as_operator(node: Node) -> Option<&'static str> {
    match node.kind_of() {
        Kind::ReadlineExpression => Some("readline"),
        Kind::CommandString | Kind::CommandHeredocToken => Some("readpipe"),
        Kind::FileglobExpression => Some("glob"),
        _ => None,
    }
}

/// The loops that test a condition before each pass.
pub(crate) const TESTED_LOOPS: &[Kind] = &[Kind::LoopStatement, Kind::CstyleForStatement, Kind::PostfixLoopExpression];

/// Whether a loop runs its body while its test fails (`until`).
pub(crate) fn runs_until(node: Node) -> bool {
    node.children(&mut node.walk()).any(|c| !c.is_named() && c.kind() == "until")
}

/// The test of `node` that assigns `$_` for each pass, where it is a
/// `while` or a C-style `for` whose whole test reads one value more
/// (`while (<$fh>)`).
pub(crate) fn test_into_the_topic<'a>(node: Node<'a>, src: &'a [u8]) -> Option<Node<'a>> {
    if !TESTED_LOOPS.contains(&node.kind_of()) {
        return None;
    }
    if runs_until(node) {
        return None;
    }
    let test = node.field(Field::Condition)?;
    let test = if test.is(Kind::ExpressionStatement) { nth_element(test, 0)? } else { test };
    let name = builtin_written_as_operator(test).or_else(|| callee_word(test, src))?;
    crate::model::builtins::LOOPS_INTO_THE_TOPIC.contains(&crate::model::conventions::core_function(name)).then_some(test)
}

/// Whether a pattern holds a group that captures. `Unsure` where part of it
/// is a value (`/$re/`), which may bring groups of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Groups {
    None,
    Some,
    Unsure,
}

/// What a pattern operator does to the text it is bound to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PatternOp {
    /// `m//`, or a match by a value (`$s =~ $re`): in a list its groups, all
    /// its matches with `/g`.
    Match { every: bool, groups: Groups },
    /// `!~`: whether it does not match.
    Refuses,
    /// `s///` and `tr///`: how many it changed or found.
    Counts,
    /// `s///r` and `tr///r`: the changed text.
    Copies,
}

/// The pattern operator `node` is, bound by `=~` or run on `$_`.
pub(crate) fn pattern_op(node: Node, src: &[u8]) -> Option<PatternOp> {
    let modifiers = |n: Node| n.field(Field::Modifiers).and_then(|m| m.text(src).map(str::to_string)).unwrap_or_default();
    match node.kind_of() {
        Kind::MatchRegexp => Some(PatternOp::Match { every: modifiers(node).contains('g'), groups: groups_of(node, src) }),
        Kind::SubstitutionRegexp | Kind::TransliterationExpression => {
            Some(if modifiers(node).contains('r') { PatternOp::Copies } else { PatternOp::Counts })
        }
        Kind::BinaryExpression => match operator_token(node)? {
            "!~" => Some(PatternOp::Refuses),
            "=~" => Some(pattern_op(node.field(Field::Right)?, src).unwrap_or(PatternOp::Match { every: false, groups: Groups::Unsure })),
            _ => None,
        },
        _ => None,
    }
}

/// The groups of the pattern the match `node` writes.
pub(crate) fn groups_of(node: Node, src: &[u8]) -> Groups {
    let Some(content) = node.field(Field::Content) else { return Groups::None };
    match content.text(src) {
        Some(text) if crate::model::conventions::pattern_captures(text) => Groups::Some,
        Some(_) if content.elements().all(|c| c.is(Kind::EscapeSequence)) => Groups::None,
        _ => Groups::Unsure,
    }
}

pub(crate) fn node_to_span(node: Node) -> Span {
    Span {
        start: node.start_position(),
        end: node.end_position(),
    }
}

/// Narrow `node`'s span to the bare tail after the last `::` in `text` (rule
/// #7): for a qualified name (`Foo::Bar::baz`) the renamable / highlightable
/// token is `baz`, not the whole path — so rename rewrites only the tail and
/// the qualifier survives, while the ref's `target_name` keeps the full path.
/// No `::` → the node's own span. FQ identifiers are single-line tokens, so
/// the tail column is `start.column + byte_offset_of_tail`.
/// The spans of the outermost error nodes under `root`, in source order:
/// the text the parser could not read. Only a subtree that holds an error
/// is entered, so a clean tree costs one check.
pub(crate) fn unreadable_spans(root: Node) -> Vec<Span> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.is_error() {
            out.push(node_to_span(n));
        } else if n.has_error() {
            let mut w = n.walk();
            let kids: Vec<Node> = n.children(&mut w).collect();
            stack.extend(kids.into_iter().rev());
        }
    }
    out
}

pub(crate) fn fq_tail_span(node: Node, text: &str) -> Span {
    let sep = crate::model::conventions::PERL_SEP;
    match text.rfind(sep) {
        Some(idx) => {
            let s = node.start_position();
            Span {
                start: tree_sitter::Point { row: s.row, column: s.column + idx + sep.len() },
                end: node.end_position(),
            }
        }
        None => node_to_span(node),
    }
}

/// The qualifier of a qualified name (`Foo::Bar` of `Foo::Bar::baz`,
/// `$Foo::Bar::VERSION`, `&Foo::Bar::baz`): its span and text, as written.
/// The sigils before the name are not part of it. `None` for an
/// unqualified name and a name spanning lines. Whether the qualifier names
/// a package is `conventions::qualifier_names_a_package`'s to say.
pub(crate) fn fq_qualifier_span<'t>(node: Node, text: &'t str) -> Option<(Span, &'t str)> {
    let sep = crate::model::conventions::PERL_SEP;
    let s = node.start_position();
    if node.end_position().row != s.row {
        return None;
    }
    let body = text.trim_start_matches(['$', '@', '%', '&', '*']);
    let lead = text.len() - body.len();
    let qualifier = &body[..body.rfind(sep)?];
    let span = Span {
        start: tree_sitter::Point { row: s.row, column: s.column + lead },
        end: tree_sitter::Point { row: s.row, column: s.column + lead + qualifier.len() },
    };
    Some((span, qualifier))
}

pub(crate) struct NamedChildren<'a> {
    node: Node<'a>,
    idx: usize,
}

impl<'a> Iterator for NamedChildren<'a> {
    type Item = Node<'a>;
    fn next(&mut self) -> Option<Node<'a>> {
        while self.idx < self.node.named_child_count() {
            let i = self.idx;
            self.idx += 1;
            if let Some(c) = self.node.named_child(i as u32) {
                return Some(c);
            }
        }
        None
    }
}

impl Drop for NamedChildren<'_> {
    fn drop(&mut self) {
        crate::util::ghost_stats::count_by("tree.listed", self.idx as u64);
    }
}

/// [`NodeExt::elements`].
pub(crate) struct Elements<'a>(NamedChildren<'a>);

impl<'a> Iterator for Elements<'a> {
    type Item = Node<'a>;
    fn next(&mut self) -> Option<Node<'a>> {
        let parent = self.0.node;
        self.0.by_ref().find(|c| !is_trivia(*c)).map(|c| grouped_value(parent, None, c))
    }
}

/// The value a query capture names. A capture is a raw read of the tree, so
/// the capture seam passes each node through here to give it the value
/// [`NodeExt::field`] would have.
pub(crate) fn captured_value<'a>(parent: Option<Node<'a>>, node: Node<'a>) -> Node<'a> {
    let Some(parent) = parent else { return node };
    let is = |f: Field| parent.field_raw(f).is_some_and(|c| c.id() == node.id());
    let field = [Field::Left, Field::Right].into_iter().find(|f| is(*f));
    grouped_value(parent, field.map(|f| GrammarField::id(f).get()), node)
}

/// `child` of `parent`, or the one value a redundant paren around it holds:
/// `($x)` is `$x`, `((A->new))` is `A->new`. A paren holding a list, or
/// nothing, stays what it is. A unary plus does nothing in Perl but say an
/// expression starts here (`+{ a => 1 }`), so it is a grouping too. Every
/// value read goes through here ([`NodeExt::field`], [`NodeExt::elements`]),
/// so the grouping is invisible unless the paren is itself the syntax
/// ([`group_is_syntax`]).
fn grouped_value<'a>(parent: Node<'a>, field: Option<u16>, child: Node<'a>) -> Node<'a> {
    if !matches!(child.kind_of(), Kind::ParenthesizedExpression | Kind::UnaryExpression) || !is_perl(child) {
        return child;
    }
    let mut value = child;
    while let Some(operand) = plus_operand(value) {
        value = operand;
    }
    if value.is(Kind::ParenthesizedExpression) && group_is_syntax(parent, field) {
        return value;
    }
    while let Some(one) = sole_value(value) {
        value = one;
    }
    value
}

/// `node`, or the one value it groups: [`grouped_value`] for a node whose
/// place rules out a paren that is itself the syntax (a branch's arm or
/// test), so no parent is asked.
pub(crate) fn ungrouped(node: Node) -> Node {
    let mut value = node;
    while let Some(one) = is_perl(value).then(|| sole_value(value)).flatten() {
        value = one;
    }
    value
}

/// What a unary plus stands before: `$x` of `+$x`.
fn plus_operand(node: Node) -> Option<Node> {
    let plus = node.is(Kind::UnaryExpression) && operator_token(node) == Some("+");
    plus.then(|| node.field_raw(Field::Operand)).flatten()
}

/// The one value a paren holds, when it holds exactly one and no list, or
/// the one a unary plus stands before.
fn sole_value(paren: Node) -> Option<Node> {
    if let Some(operand) = plus_operand(paren) {
        return Some(operand);
    }
    if !paren.is(Kind::ParenthesizedExpression) {
        return None;
    }
    let mut inside = NamedChildren { node: paren, idx: 0 }.filter(|c| !is_trivia(*c));
    match (inside.next(), inside.next()) {
        (Some(one), None) if !one.is(Kind::ListExpression) => Some(one),
        _ => None,
    }
}

/// The part of `node` its value ends with, short of the closer of every
/// redundant paren that ends it: what a paren holds, or a last child that
/// ends where `node` does. `None`: it ends with its own token.
/// [`SyntaxForest::value_end`] follows it all the way down.
fn ends_with(node: Node) -> Option<Node> {
    if let Some(inner) = is_perl(node).then(|| sole_value(node)).flatten() {
        return Some(inner);
    }
    let last = node.child(node.child_count().saturating_sub(1))?;
    (last.is_named() && !is_trivia(last) && last.end_byte() == node.end_byte()).then_some(last)
}

/// The places Perl gives a paren a meaning of its own, so it is no
/// grouping: an assignment's target (`($x) = f()` assigns in list context),
/// the list a list-context assignment stores (`@a = ('x')` and
/// `my ($x) = ('x')` assign a one-element list, where `$a = ('x')` is the
/// string), and `\(@a)` (a reference to each element).
fn group_is_syntax(parent: Node, field: Option<u16>) -> bool {
    let left = Some(GrammarField::id(Field::Left).get());
    let right = Some(GrammarField::id(Field::Right).get());
    match parent.kind_of() {
        Kind::AssignmentExpression => field == left || (field == right && assigns_list(parent)),
        Kind::RefgenExpression => true,
        _ => false,
    }
}

/// Whether `assign` assigns in list context: its target is an array, a
/// hash, a slice or a list of targets, declared or not.
pub(crate) fn assigns_list(assign: Node) -> bool {
    let Some(mut target) = assign.field_raw(Field::Left) else { return false };
    if matches!(target.kind_of(), Kind::VariableDeclaration | Kind::LocalizationExpression) {
        if target.field_raw(Field::Variables).is_some() {
            return true;
        }
        let Some(named) = (NamedChildren { node: target, idx: 0 }).find(|c| !is_trivia(*c)) else { return false };
        target = named;
    }
    matches!(
        target.kind_of(),
        Kind::Array
            | Kind::Hash
            | Kind::ParenthesizedExpression
            | Kind::ListExpression
            | Kind::StubExpression
            | Kind::SliceExpression
            | Kind::KeyvalExpression
            | Kind::ArrayDerefExpression
            | Kind::HashDerefExpression
    )
}

/// Whether Perl's grammar parsed `node`: the typed view serves POD trees
/// too, and a kind id means nothing across grammars. Asked by name, not by
/// `Language` equality: on wasm a tree read on another thread than the one
/// that parsed it hands out a copy of its grammar, which compares unequal.
fn is_perl(node: Node) -> bool {
    node.language().name() == tree_sitter::Language::new(ts_parser_perl::LANGUAGE).name()
}

/// Declare a zero-copy typed wrapper for one grammar node kind. Generated
/// surface: `cast(node)` (kind-checked) and one `Option<Node>`-returning
/// accessor per listed field.
macro_rules! typed_node {
    ($(#[$meta:meta])* $name:ident($kind:ident) { $($(#[$fmeta:meta])* $field:ident: $variant:ident),* $(,)? }) => {
        $(#[$meta])*
        #[derive(Clone, Copy)]
        pub(crate) struct $name<'a>(Node<'a>);

        impl<'a> $name<'a> {
            pub(crate) fn cast(node: Node<'a>) -> Option<Self> {
                node.is(Kind::$kind).then_some(Self(node))
            }
            $(
                $(#[$fmeta])*
                pub(crate) fn $field(&self) -> Option<Node<'a>> {
                    self.0.field(Field::$variant)
                }
            )*
        }
    };
}

typed_node! {
    /// `$obj->method(args)` / `$obj->$dyn(...)` / `Class->Pkg::method`.
    MethodCall(MethodCallExpression) {
        invocant: Invocant,
        method: Method,
    }
}

/// What an `assignment_expression`'s operator does to the value, grouped by
/// the result it produces. Every compound operator is `LHS = LHS op RHS`, so
/// the group decides both the new value of the target and the value of the
/// expression itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AssignOp {
    /// `=` — the value is the RHS.
    Plain,
    /// `||=` — the old value when true, else the RHS.
    OrElse,
    /// `//=` — the old value when defined, else the RHS.
    DefinedOr,
    /// `&&=` — the RHS when the old value is true, else the (false) old value.
    AndThen,
    /// `.=` — string append.
    Append,
    /// `x=` — string repetition.
    Repeat,
    /// Arithmetic and shift ops — a number.
    Numeric,
    /// `|=` / `&=` / `^=` — a number, unless both operands are strings, when
    /// Perl does the op per character and the result is a string.
    Bitwise,
}

impl AssignOp {
    /// Whether the value can be the RHS itself, so facts about the RHS (its
    /// type, the call it came from) are facts about the target.
    pub(crate) fn carries_rhs(self) -> bool {
        matches!(self, AssignOp::Plain | AssignOp::OrElse | AssignOp::DefinedOr | AssignOp::AndThen)
    }
}

/// Where an assignment's write lands (or an in-place edit's,
/// [`scalar_edit_target`]): after the whole expression, so every
/// read inside it — the RHS of `$n = $n->parent`, the implicit read of
/// `$x ||= …` — sees the value being replaced. A declaration is the
/// exception: its RHS can't name the variable it declares, and the facts a
/// declaration must not kill (a parameter assertion) sit on its binding
/// token, so it writes there.
pub(crate) fn assignment_write_point<'t>(syntax: &SyntaxForest<'t>, assign: Node<'t>) -> tree_sitter::Point {
    match assign.field(Field::Left) {
        Some(left) if left.is(Kind::VariableDeclaration) => left.start_position(),
        _ => syntax.value_end(assign),
    }
}

/// The scalar an increment or decrement writes in place (`$x++`, `--$x`):
/// an edit whose value is its own expression, written where the expression
/// ends, as an assignment's is ([`assignment_write_point`]). `None` for any
/// other node, and for an element (`$h{k}++`), which is a part write.
pub(crate) fn scalar_edit_target(node: Node) -> Option<Node> {
    if !matches!(node.kind_of(), Kind::PostincExpression | Kind::PreincExpression) {
        return None;
    }
    node.field(Field::Operand).filter(|o| o.is(Kind::Scalar))
}

/// The one scalar an assignment stores (`$x = …`, `my $x = …`, `$h{k} = …`),
/// whose new value is the assignment's own value. `None` for any other
/// node and for a list assignment (`my ($x) = …`, `($a, $b) = …`).
pub(crate) fn scalar_assign_target(node: Node) -> Option<Node> {
    if !node.is(Kind::AssignmentExpression) {
        return None;
    }
    let left = node.field(Field::Left)?;
    let target = if left.is(Kind::VariableDeclaration) { left.field(Field::Variable)? } else { left };
    matches!(target.kind_of(), Kind::Scalar | Kind::HashElementExpression | Kind::ArrayElementExpression).then_some(target)
}

/// The operator of an `assignment_expression`, or of a signature parameter's
/// default. `None` for any other kind, or an operator this table doesn't know.
pub(crate) fn assign_op(node: Node) -> Option<AssignOp> {
    let named = |op: &str| {
        Some(match op {
            "=" => AssignOp::Plain,
            "||=" => AssignOp::OrElse,
            "//=" => AssignOp::DefinedOr,
            "&&=" => AssignOp::AndThen,
            ".=" => AssignOp::Append,
            "x=" => AssignOp::Repeat,
            "+=" | "-=" | "*=" | "/=" | "%=" | "**=" | "<<=" | ">>=" => AssignOp::Numeric,
            "|=" | "&=" | "^=" => AssignOp::Bitwise,
            _ => return None,
        })
    };
    match node.kind_of() {
        Kind::AssignmentExpression => named(operator_token(node)?),
        // The grammar names no field for a parameter's: it is the one of
        // its tokens this table knows.
        Kind::OptionalParameter | Kind::NamedParameter => {
            (0..node.child_count()).filter_map(|i| node.child(i)).filter(|c| !c.is_named()).find_map(|c| named(c.kind()))
        }
        _ => None,
    }
}

/// `LEFT . RIGHT`.
pub(crate) fn is_concat(node: Node) -> bool {
    node.is(Kind::BinaryExpression) && operator_token(node) == Some(".")
}

/// The operands one of which is the value of `node`: both arms of `C ? A : B`,
/// both sides of `A || B` and `A // B`.
pub(crate) fn chosen_operands(node: Node) -> Option<[Node; 2]> {
    let sides = match node.kind_of() {
        Kind::ConditionalExpression => [Field::Consequent, Field::Alternative],
        Kind::BinaryExpression if matches!(operator_token(node), Some("||" | "//")) => [Field::Left, Field::Right],
        _ => return None,
    };
    Some([node.field(sides[0])?, node.field(sides[1])?])
}

/// The path of a `do FILE`, which the grammar gives the kind of an `eval`.
pub(crate) fn do_file_path(node: Node) -> Option<Node> {
    let file = node.is(Kind::EvalExpression).then(|| node.named().find(|c| c.is(Kind::Filename)))??;
    file.elements().next()
}

/// The shape of a literal, whatever grammar kind spells it. Readers match on
/// the shape, so a spelling the grammar splits across kinds (a list with or
/// without parens, a single- or double-quoted string) is one arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LiteralShape {
    /// `qw(a b)`.
    Qw,
    /// `'a'` / `"a"`.
    Str,
    /// `a, b` or `(a, b)` / `(a)`. The empty list `()` is a `stub_expression`,
    /// which callers that want it name.
    List,
    /// `[a, b]`.
    ArrayRef,
    /// `{a => 1}`.
    HashRef,
}

/// `None` for anything that isn't a literal.
pub(crate) fn literal_shape(node: Node) -> Option<LiteralShape> {
    Some(match node.kind_of() {
        Kind::QuotedWordList => LiteralShape::Qw,
        Kind::StringLiteral | Kind::InterpolatedStringLiteral => LiteralShape::Str,
        Kind::ListExpression | Kind::ParenthesizedExpression => LiteralShape::List,
        Kind::AnonymousArrayExpression => LiteralShape::ArrayRef,
        Kind::AnonymousHashExpression => LiteralShape::HashRef,
        _ => return None,
    })
}

/// A value whose spelling is its type: a ref constructor or quote-like
/// whatever it holds, a scalar literal, or a list, operator or ternary
/// whose every operand is one.
pub(crate) fn is_literal_value(node: Node) -> bool {
    match node.kind_of() {
        Kind::AnonymousArrayExpression
        | Kind::AnonymousHashExpression
        | Kind::AnonymousSubroutineExpression
        | Kind::AnonymousMethodExpression
        | Kind::QuotedRegexp
        | Kind::QuotedWordList
        | Kind::RefgenExpression
        | Kind::StringLiteral
        | Kind::InterpolatedStringLiteral
        | Kind::Number
        | Kind::UndefExpression
        | Kind::StubExpression => true,
        // Which branch runs is the condition's business; either way the
        // value is one of two literals.
        Kind::ConditionalExpression => [Field::Consequent, Field::Alternative]
            .into_iter()
            .all(|f| node.field(f).is_some_and(is_literal_value)),
        Kind::ListExpression
        | Kind::ParenthesizedExpression
        | Kind::UnaryExpression
        | Kind::BinaryExpression
        | Kind::EqualityExpression
        | Kind::RelationalExpression
        | Kind::LogicalNotExpression => {
            let mut operands = node.elements().peekable();
            operands.peek().is_some() && operands.all(is_literal_value)
        }
        _ => false,
    }
}

/// A list literal ([`LiteralShape::List`]).
pub(crate) fn is_list_literal(node: Node) -> bool {
    literal_shape(node) == Some(LiteralShape::List)
}

/// The operator a binary or unary expression is written with (`x`, `..`, `or`, `+`).
fn operator_token<'t>(node: Node<'t>) -> Option<&'t str> {
    node.field(Field::Operator).map(|o| o.kind())
}

/// Whether a binary operator makes a list where one is wanted: a range, or
/// `(LIST) x N` / `qw(…) x N`, which repeats a group of values and not one
/// string. The paren is what says so, so it is read unpeeled: `('q') x 3` is
/// three values, `'q' x 3` one.
pub(crate) fn makes_a_list(node: Node) -> bool {
    match operator_token(node) {
        Some(".." | "...") => true,
        Some("x") => node
            .field_raw(Field::Left)
            .is_some_and(|l| matches!(l.kind_of(), Kind::ParenthesizedExpression | Kind::QuotedWordList)),
        _ => false,
    }
}

/// Every kind that hands an argument list to code: the call kinds, and a
/// `use`/`no` line, which is `Module->import(LIST)` (or `unimport`) run at
/// compile time.
pub(crate) const ARGUMENT_TAKERS: [Kind; 6] = [
    Kind::FunctionCallExpression,
    Kind::AmbiguousFunctionCallExpression,
    Kind::MethodCallExpression,
    Kind::CoderefCallExpression,
    Kind::Func1opCallExpression,
    Kind::UseStatement,
];

/// The node holding a call's arguments ([`ARGUMENT_TAKERS`]): the
/// `arguments` field, a named unary's operand, a use line's `LIST`.
pub(crate) fn argument_list<'a>(call: Node<'a>) -> Option<Node<'a>> {
    match call.kind_of() {
        Kind::Func1opCallExpression => nth_element(call, 0),
        Kind::UseStatement => {
            let named = [call.field_raw(Field::Module), call.field_raw(Field::Version)];
            call.elements().find(|e| !named.contains(&Some(*e)))
        }
        _ => call.field(Field::Arguments),
    }
}

/// What an expression that ends its callable hands the caller.
pub(crate) enum HandedBack<'a> {
    /// A value it spells: a `return`'s, or that of the sub a `goto &f` runs
    /// in this one's place. `None` for a bare `return;`.
    Value(Option<Node<'a>>),
    /// `goto EXPR` picks a sub or a label as it runs, so its value may be any.
    Unseen,
}

/// What `node` hands its callable's caller, for a `return` or a `goto` out of
/// it. A `goto LABEL` stays in the code around it and hands nothing back.
pub(crate) fn handed_back<'a>(node: Node<'a>) -> Option<HandedBack<'a>> {
    match node.kind_of() {
        Kind::ReturnExpression => Some(HandedBack::Value(nth_element(node, 0))),
        Kind::GotoExpression => {
            let to = nth_element(node, 0)?;
            // `&f`, `&$f`, `&{..}`: a call by its sub. `f()` is one by its
            // word, whose value is what the `goto` takes.
            let by_sub = |call: Node<'a>| call.field(Field::Function).is_some_and(|f| nth_element(f, 0).is_some());
            match to.kind_of() {
                Kind::Label => None,
                Kind::FunctionCallExpression if by_sub(to) => Some(HandedBack::Value(Some(to))),
                _ => Some(HandedBack::Unseen),
            }
        }
        _ => None,
    }
}

/// The code value a call runs: `$f` in `$f->(1)`, `&$f(1)`, `&{ $f };`.
/// `None` for a call by name.
pub(crate) fn called_value<'a>(call: Node<'a>) -> Option<Node<'a>> {
    match call.kind_of() {
        Kind::CoderefCallExpression => nth_element(call, 0),
        Kind::FunctionCallExpression => {
            let by = nth_element(call.field(Field::Function)?, 0)?;
            match by.is(Kind::CodeDerefExpression) {
                true => lone_expression(nth_element(by, 0)?),
                false => nth_element(by, 0).filter(|v| v.is(Kind::Scalar)),
            }
        }
        _ => None,
    }
}

/// The sub a call names with its sigil (`&f`, `&f(1)`, `&Foo::f;`), without
/// it: always a sub, never the builtin of that name. `None` for a call by
/// its word, and for one of a value (`&$f`, `&{..}`).
pub(crate) fn sub_by_sigil<'a>(call: Node<'a>, src: &'a [u8]) -> Option<&'a str> {
    let named = call.is(Kind::FunctionCallExpression).then(|| call.field_text(Field::Function, src)).flatten()?;
    named.strip_prefix('&').filter(|n| !n.is_empty() && n.chars().all(|c| c.is_alphanumeric() || c == '_' || c == ':'))
}

/// `&f;` / `&$f;`: a call by sigil with no parentheses, which runs its sub on
/// the caller's own `@_`. `&f()` passes an empty list, and `defined &f` runs
/// nothing.
pub(crate) fn hands_args_on<'t>(syn: &SyntaxForest<'t>, call: Node<'t>, src: &[u8]) -> bool {
    is_bare_sigil(call, src) && sub_taken_by(syn, call, src) != Some(SubTaker::Names)
}

/// What takes a sub written by its sigil with no parentheses as the sub
/// itself. Each looks a string up as the sub's name, whatever `strict refs`
/// says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SubTaker {
    /// `\&$f`, `defined &$f`, `exists &$f`, `undef &$f`: runs nothing, and
    /// takes an undef as it takes a string.
    Names,
    /// `goto &$f`: runs the sub in this one's place.
    Runs,
}

/// The [`SubTaker`] of the sub `node` writes: `&$f`, the `{ $f }` of
/// `&{ $f }`, or the call the grammar reads `&f` as. `None` where it is
/// called.
pub(crate) fn sub_taken_by<'t>(syn: &SyntaxForest<'t>, node: Node<'t>, src: &[u8]) -> Option<SubTaker> {
    let mut sub = node;
    if sub.is(Kind::CodeDerefExpression) {
        sub = syn.parent(sub)?;
    }
    if sub.is(Kind::Function) {
        let holder = syn.parent(sub)?;
        // `\&f` has the name as its operand, with no call around it.
        if holder.is(Kind::RefgenExpression) {
            return Some(SubTaker::Names);
        }
        sub = holder;
    }
    if !is_bare_sigil(sub, src) {
        return None;
    }
    let taker = syn.parent(sub)?;
    match taker.kind_of() {
        Kind::RefgenExpression | Kind::UndefExpression => Some(SubTaker::Names),
        Kind::GotoExpression => Some(SubTaker::Runs),
        // `\(&f, &g)` takes a reference to each.
        _ if is_list_literal(taker) => {
            // The list, then the parens around it.
            let around = syn.parent(taker)?;
            let around = if is_list_literal(around) { syn.parent(around)? } else { around };
            around.is(Kind::RefgenExpression).then_some(SubTaker::Names)
        }
        _ => crate::model::builtins::asks_of_operand(callee_word(taker, src)?).map(|_| SubTaker::Names),
    }
}

/// `&f` / `&$f` written with no parentheses after it, or `$f->&*`.
fn is_bare_sigil(call: Node<'_>, src: &[u8]) -> bool {
    if call.is(Kind::AmperDerefExpression) {
        return true;
    }
    call.is(Kind::FunctionCallExpression)
        && call.field_text(Field::Function, src).is_some_and(|f| f.starts_with('&'))
        && call.field(Field::Arguments).is_none()
        && !call.utf8_text(src).is_ok_and(|t| t.ends_with(')'))
}

/// The sub `defined &f` / `exists &f` asks about.
pub(crate) struct AskedSub<'t, 's> {
    pub(crate) node: Node<'t>,
    pub(crate) name: &'s str,
}

pub(crate) fn asked_sub<'t, 's>(call: Node<'t>, src: &'s [u8]) -> Option<AskedSub<'t, 's>>
where
    't: 's,
{
    crate::model::builtins::asks_of_operand(callee_word(call, src)?)?;
    let node = peel_groups(call.elements().next()?);
    // `defined &f()` calls it.
    let name = sub_by_sigil(node, src).filter(|_| is_bare_sigil(node, src))?;
    Some(AskedSub { node, name })
}

/// The word a call names its callee by (`f(..)`, `f ..`, a named unary);
/// `None` for a method, a coderef call or a use line, whose callee is a
/// value or a class's `import`.
pub(crate) fn callee_word<'a>(call: Node<'a>, src: &'a [u8]) -> Option<&'a str> {
    match call.kind_of() {
        Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => call.field_text(Field::Function, src),
        Kind::Func1opCallExpression => call.child(0)?.utf8_text(src).ok(),
        _ => None,
    }
}

/// A call's arguments ([`argument_list`]) as a flat positional sequence:
/// a bare single node or a `list_expression` / `parenthesized_expression`
/// wrapper — callers never see the difference.
pub(crate) fn call_args<'a>(call_node: Node<'a>) -> Vec<Node<'a>> {
    let Some(args) = argument_list(call_node) else {
        return Vec::new();
    };
    if is_list_literal(args) {
        args.elements().collect()
    } else {
        vec![args]
    }
}

/// Where each of a call's arguments sits among the values it passes.
pub(crate) fn arg_places<'t>(syntax: &SyntaxForest<'t>, elements: &[Node<'t>]) -> Vec<ArgPlace> {
    places_among(elements, |call| follows_arrow(syntax, call))
}

/// [`arg_places`] for a reader that asks where an argument sits and never what
/// an arrow leads to, so it needs no forest.
pub(crate) fn value_places(elements: &[Node]) -> Vec<ArgPlace> {
    places_among(elements, |_| false)
}

fn places_among<'t>(elements: &[Node<'t>], after_arrow: impl Fn(Node<'t>) -> bool) -> Vec<ArgPlace> {
    let counts: Vec<ListCount> = elements.iter().map(|el| list_count(*el)).collect();
    // Asked once a call, not once an argument.
    let calls: Vec<(usize, bool)> = (0..elements.len())
        .filter(|&i| counts[i] == ListCount::Call)
        .map(|i| (i, after_arrow(elements[i])))
        .collect();
    let values = |cs: &[ListCount]| {
        cs.iter().try_fold(0u32, |n, c| match c {
            ListCount::Exactly(k) => Some(n + k),
            ListCount::Call => Some(n + 1),
            ListCount::Even => Some(n + 2),
            ListCount::Unknown => None,
        })
    };
    (0..elements.len())
        .map(|i| {
            let from_start = values(&counts[..i]);
            let from_end = values(&counts[i + 1..]);
            let counted = |before: bool| {
                let on_side = move |&&(j, _): &&(usize, bool)| if before { j < i } else { j > i };
                calls.iter().filter(on_side).map(move |&(j, after_arrow)| CountedCall { span: node_to_span(elements[j]), before, after_arrow })
            };
            let mut as_one: Vec<CountedCall> = Vec::new();
            if from_start.is_some() {
                as_one.extend(counted(true));
            }
            if from_end.is_some() {
                as_one.extend(counted(false));
            }
            let as_one = as_one.into_boxed_slice();
            ArgPlace { from_start, from_end, as_one }
        })
        .collect()
}

/// The receiver at `node`, as the build records one.
pub(crate) fn written_receiver(node: Node, source: &[u8]) -> WrittenReceiver {
    let invocant = written_invocant(node, source).unwrap_or(crate::model::conventions::Invocant::Expr);
    WrittenReceiver { invocant, span: node_to_span(node) }
}

/// The `n`-th of [`call_args`], reading no argument past it.
pub(crate) fn call_arg(call_node: Node<'_>, n: usize) -> Option<Node<'_>> {
    let args = argument_list(call_node)?;
    match is_list_literal(args) {
        true => nth_element(args, n),
        false => (n == 0).then_some(args),
    }
}

/// Flatten a pair-list container's children into one token stream, splicing
/// EVERY nested `list_expression` / `parenthesized_expression` inline. A plain
/// comma list is already flat, but explicit parens (`a => (b => c)`) nest a
/// sub-list — and that's pure *grouping* in Perl:
/// a bare list always flattens into its surroundings (`key => (a, b)` IS
/// `key, a, b`; the grouped-value spelling is the ref `[a, b]`). So we descend
/// nested groups wherever they appear, yielding the flat sibling sequence a
/// single linear scan can pair over. Ref literals (`[...]`, `{...}`) are NOT
/// groups and stay whole. Comments and POD are skipped ([`is_trivia`]).
pub(crate) fn flatten_list<'a>(list: Node<'a>, out: &mut Vec<Node<'a>>) {
    let count = list.child_count();
    for i in 0..count {
        let Some(child) = list.child(i) else { continue };
        if is_list_literal(child) {
            flatten_list(child, out);
        } else if !is_trivia(child) {
            out.push(child);
        }
    }
}

/// The named elements of a grouping container — a `parenthesized_expression`
/// or `list_expression` — with nested groups spliced inline: [`flatten_list`]
/// minus the punctuation. `($a, $b)` is `parenthesized_expression` over a
/// `list_expression`, `($a)` is `parenthesized_expression` over the scalar,
/// and a bare `$a, $b` is a `list_expression`; all three yield their scalars.
/// Callers gate on the container kind — a non-group node yields its own
/// children.
pub(crate) fn list_elements<'a>(list: Node<'a>) -> Vec<Node<'a>> {
    let mut flat = Vec::new();
    flatten_list(list, &mut flat);
    flat.into_iter().filter(|n| n.is_named()).collect()
}

/// A value's list elements: a grouping container's spliced elements, or
/// the value itself when it is a single expression (`qw(...)`, a call).
pub(crate) fn list_elements_or_self<'a>(node: Node<'a>) -> Vec<Node<'a>> {
    if is_list_literal(node) {
        list_elements(node)
    } else {
        vec![node]
    }
}

/// Whether a value is a list written with nothing in it: `()`, `qw()`.
pub(crate) fn is_empty_list(node: Node, src: &[u8]) -> bool {
    list_elements_or_self(node).into_iter().all(|n| {
        let mut words = Vec::new();
        if n.is(Kind::QuotedWordList) {
            qw_word_spans(n, src, &mut words);
            return words.is_empty();
        }
        n.is(Kind::StubExpression)
    })
}

/// Peel transparent grouping wrappers — a `parenthesized_expression`, a
/// unary plus or a single-element `list_expression` — down to the expression inside.
/// These are pure grouping in Perl (`($x)` IS `$x`), so descending changes
/// no semantics; a call/deref/element-access does, and is left alone.
/// Loops, so nested `(($x))` collapse.
pub(crate) fn peel_groups(mut node: Node) -> Node {
    loop {
        if let Some(operand) = plus_operand(node) {
            node = operand;
            continue;
        }
        if !is_list_literal(node) {
            return node;
        }
        let mut named = node.elements();
        match (named.next(), named.next()) {
            (Some(inner), None) => node = inner,
            _ => return node, // empty, or a real multi-element list
        }
    }
}

/// What a `refgen_expression` (`\X`) takes a reference to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RefgenOperand {
    /// `\&name`, `\&$v`, `\&{..}`.
    Code,
    /// `\%h`, `\$r->%*`.
    Hash,
    /// `\@l`, `\$r->@*`.
    Array,
    /// `\$x`, `\(...)`, `\"str"`: nothing the lattice models.
    Other,
}

/// A callable as written: `sub {...}`, `method {...}` or `\&name`.
pub(crate) fn is_written_callable(node: Node) -> bool {
    match node.kind_of() {
        _ if is_anonymous_callable(node) => true,
        Kind::RefgenExpression => matches!(refgen_operand(node), Some(RefgenOperand::Code)),
        _ => false,
    }
}

/// Whether a value may be a code reference, for all its shape says: a call, a
/// lookup or a choice may give one, a literal or a reference to data can't.
pub(crate) fn may_yield_code(node: Node) -> bool {
    match node.kind_of() {
        Kind::RefgenExpression => matches!(refgen_operand(node), Some(RefgenOperand::Code)),
        Kind::Array | Kind::Hash => false,
        _ => literal_shape(node).is_none(),
    }
}

/// What one pass of a `map` gives: the block's last expression, or the
/// expression of `map EXPR, LIST`.
pub(crate) fn map_pass_value(call: Node) -> Option<Node> {
    let cb = call.field(Field::Callback)?;
    if !cb.is(Kind::Block) {
        return Some(cb);
    }
    let last = cb.elements().last()?;
    if !last.is(Kind::ExpressionStatement) {
        return None;
    }
    last.elements().next()
}

/// The test a `grep` keeps an element by: the block's last expression, or
/// the expression of `grep EXPR, LIST`. `None` for a `map`.
pub(crate) fn grep_test(call: Node) -> Option<Node> {
    is_grep(call).then(|| map_pass_value(call)).flatten()
}

/// The token that ends the pass of a `map`, `grep` or modifier `for`: its
/// block's closing brace, or the comma or keyword after its expression. No
/// expression spans it, and all the pass runs is before it.
pub(crate) fn pass_end(syntax: &SyntaxForest, pass: Node) -> Span {
    match pass.is(Kind::Block) {
        true => pass.child(pass.child_count().saturating_sub(1)),
        false => syntax.lift(pass).and_then(|n| n.next()).map(|n| n.ts()),
    }
    .map_or_else(|| Span { start: pass.end_position(), end: pass.end_position() }, node_to_span)
}

/// `grep BLOCK LIST` or `grep EXPR, LIST`.
pub(crate) fn is_grep(call: Node) -> bool {
    call.is(Kind::MapGrepExpression) && call.child(0).is_some_and(|word| word.kind() == "grep")
}

/// The kinds that run a part of themselves over and over.
pub(crate) const LOOP_KINDS: &[Kind] = &[
    Kind::ForStatement,
    Kind::CstyleForStatement,
    Kind::LoopStatement,
    Kind::PostfixForExpression,
    Kind::PostfixLoopExpression,
    Kind::MapGrepExpression,
    Kind::SortExpression,
];

/// The test a `grep` callback is, where it is nothing else: the expression,
/// or the one a block holds. A block that does more may change what it tests.
pub(crate) fn lone_test(callback: Node) -> Option<Node> {
    match callback.is(Kind::Block) {
        true => lone_expression(callback),
        false => Some(callback),
    }
}

/// `\my @z` names the declared variable, not the declaration.
pub(crate) fn refgen_operand(refgen: Node) -> Option<RefgenOperand> {
    let operand = refgen.elements().next()?;
    let operand = if operand.is(Kind::VariableDeclaration) {
        operand.field(Field::Variable)?
    } else {
        operand
    };
    Some(match operand.kind_of() {
        Kind::Function => RefgenOperand::Code,
        _ => match whole_container(operand) {
            Some(Sigil::Hash) => RefgenOperand::Hash,
            Some(Sigil::Array) => RefgenOperand::Array,
            _ => RefgenOperand::Other,
        },
    })
}

/// The entry of an export list that names what a glob gets from `value`:
/// `\%h` fills the hash alone, `*g` every slot, and what may be code is
/// spelled bare.
pub(crate) fn exported_as(value: Node, name: &str) -> String {
    let sigil = match (value.kind_of(), refgen_operand(value)) {
        (Kind::Glob, _) => "*",
        (Kind::RefgenExpression, Some(RefgenOperand::Hash)) => "%",
        (Kind::RefgenExpression, Some(RefgenOperand::Array)) => "@",
        (Kind::RefgenExpression, Some(RefgenOperand::Other)) => "$",
        _ => "",
    };
    format!("{sigil}{name}")
}

/// The container deref around `elem`: `@{$h->{k}}` / `%{$h->{k}}` (a
/// container whose varname is a block holding `elem`) and `$h->{k}->@*` /
/// `$h->{k}->%*`. `None` when `elem` is not the whole deref operand.
pub(crate) fn deref_container_of<'t>(syn: &SyntaxForest<'t>, elem: Node<'t>) -> Option<Node<'t>> {
    let mut up = syn.ancestors(elem);
    let p = up.next()?;
    if matches!(p.kind_of(), Kind::ArrayDerefExpression | Kind::HashDerefExpression) {
        return Some(p);
    }
    if !p.is(Kind::ExpressionStatement) {
        return None;
    }
    up.next().filter(|b| b.is(Kind::Block))?;
    up.next().filter(|v| v.is(Kind::Varname))?;
    up.next().filter(|c| matches!(c.kind_of(), Kind::Array | Kind::Hash))
}

/// The assignment whose target list holds `node` as an element:
/// `($h->{k}, $x) = …`. A direct target (`$h->{k} = …`) is not in a list.
pub(crate) fn list_assignment_target_of<'t>(syn: &SyntaxForest<'t>, node: Node<'t>) -> Option<Node<'t>> {
    let mut up = syn.ancestors(node).peekable();
    let mut group = up.next().filter(|g| is_list_literal(*g))?;
    while let Some(outer) = up.next_if(|g| is_list_literal(*g)) {
        group = outer;
    }
    let assign = up.next().filter(|a| a.is(Kind::AssignmentExpression))?;
    (assign.field(Field::Left)? == group).then_some(assign)
}

/// `node` is stored into: an assignment's left side, a list
/// assignment's target, or the operand of `++` / `--`.
pub(crate) fn is_assignment_target<'t>(syn: &SyntaxForest<'t>, node: Node<'t>) -> bool {
    assignment_targeting(syn, node).is_some()
        || syn.parent(node).is_some_and(|p| matches!(p.kind_of(), Kind::PostincExpression | Kind::PreincExpression))
        || list_assignment_target_of(syn, node).is_some()
}

/// Whether the place `node` reads is written where it stands: stored into,
/// edited in place (`=~ s///`), or handed out by reference.
pub(crate) fn is_written_through<'t>(syn: &SyntaxForest<'t>, node: Node<'t>, src: &[u8]) -> bool {
    is_assignment_target(syn, node)
        || syn.parent(node).is_some_and(|p| {
            p.is(Kind::RefgenExpression)
                || p.is(Kind::BinaryExpression)
                    && p.field(Field::Left) == Some(node)
                    && p.field(Field::Right).is_some_and(|r| edits_its_target(r, src))
        })
}

/// What an assignment's target names through `local`: `local $h{k} = v`
/// assigns `$h{k}` as `$h{k} = v` does (the localizing saves the old value
/// for the dynamic scope's end). A target that localizes a list or nothing
/// is itself.
pub(crate) fn localized_target(target: Node) -> Node {
    if target.is(Kind::LocalizationExpression) {
        let mut named = (NamedChildren { node: target, idx: 0 }).filter(|c| !is_trivia(*c));
        if let (Some(one), None) = (named.next(), named.next()) {
            return one;
        }
    }
    target
}

/// One glob an assignment gives a value.
pub(crate) struct GlobWrite<'a> {
    pub glob: Node<'a>,
    /// What it is given, `None` where the source does not say which value of
    /// the list that is (`(*f, *g) = @subs{qw(f g)}`).
    pub value: Option<Node<'a>>,
    /// Under `local`: the glob has what it had again once the block ends.
    pub local: bool,
}

/// The globs `assign` gives a value, in order: `*f = V`, `(*f, *g) = LIST`,
/// and either under `local`. `gives` says how many values an entry of the
/// list gives.
pub(crate) fn glob_writes<'a>(
    assign: Node<'a>,
    gives: &dyn Fn(Node<'a>) -> crate::model::file_analysis::EntryGives,
) -> Vec<GlobWrite<'a>> {
    let (Some(left), Some(right)) = (assign.field(Field::Left), assign.field(Field::Right)) else { return vec![] };
    let target = localized_target(left);
    let local = target != left;
    if target.is(Kind::Glob) {
        return vec![GlobWrite { glob: target, value: Some(right), local }];
    }
    if !is_list_literal(target) {
        return vec![];
    }
    let targets = list_elements(target);
    if !targets.iter().any(|t| localized_target(*t).is(Kind::Glob)) {
        return vec![];
    }
    let mut values = list_elements_or_self(right).into_iter();
    let mut lined_up = true;
    let mut writes = Vec::new();
    for slot in targets {
        // An array or hash takes all that is left.
        if is_flattening(slot) {
            break;
        }
        let value = if lined_up { values.next() } else { None };
        if lined_up && value.is_none() {
            break;
        }
        let count = value.map(gives);
        // `my @all` and `my ($a, $b)` take more than one.
        let takes_one = !slot.is(Kind::VariableDeclaration) || slot.field(Field::Variable).is_some_and(|v| !is_flattening(v));
        lined_up = takes_one && count.is_some_and(|c| c.is_one());
        let glob = localized_target(slot);
        if glob.is(Kind::Glob) {
            let value = value.filter(|_| count != Some(crate::model::file_analysis::EntryGives::List));
            writes.push(GlobWrite { glob, value, local: local || glob != slot });
        }
    }
    writes
}

/// Whether a loop runs while assigning `node` to a list gives it values
/// (`while (my ($k, $v) = each %h)`): the test counts them, so the body runs
/// only where there were some.
pub(crate) fn is_listed_by_a_loop_test<'t>(syn: &SyntaxForest<'t>, node: Node<'t>) -> bool {
    let Some(assign) = syn.parent(node).filter(|p| p.is(Kind::AssignmentExpression) && p.field(Field::Right) == Some(node)) else { return false };
    let to_list = assign.field_raw(Field::Left).is_some_and(|l| is_list_literal(l) || l.field(Field::Variables).is_some());
    to_list
        && syn.parent(assign).is_some_and(|p| {
            matches!(p.kind_of(), Kind::LoopStatement | Kind::CstyleForStatement | Kind::PostfixLoopExpression) && p.field(Field::Condition) == Some(assign)
        })
}

/// Whether a `local` saves the element `node` is or reaches: `$h{a}{b}`
/// and `$h{a}` in `local $h{a}{b}`, alone or in a list.
pub(crate) fn is_localized<'t>(syn: &SyntaxForest<'t>, node: Node<'t>) -> bool {
    let Some(at) = syn.lift(node) else { return false };
    let holds = |p: Node<'t>| is_list_literal(p) || matches!(p.kind_of(), Kind::HashElementExpression | Kind::ArrayElementExpression);
    syn.localized.from(at, |p| !holds(p.ts()), |n, above| {
        let Some(p) = n.up().map(|p| p.ts()) else { return false };
        p.is(Kind::LocalizationExpression) || above.unwrap_or(false) && (is_list_literal(p) || element_base(p) == Some(n.ts()))
    })
}

/// The assignment `node` is the target of, through a `local` around it.
pub(crate) fn assignment_targeting<'t>(syn: &SyntaxForest<'t>, node: Node<'t>) -> Option<Node<'t>> {
    let mut target = node;
    let mut parent = syn.parent(node)?;
    if parent.is(Kind::LocalizationExpression) && localized_target(parent) == node {
        target = parent;
        parent = syn.parent(parent)?;
    }
    (parent.is(Kind::AssignmentExpression) && parent.field(Field::Left) == Some(target)).then_some(parent)
}

/// `undef X`, `local X` or `delete X` (through any parens): an operator
/// that leaves what `node` holds without its value, without assigning one.
pub(crate) fn is_value_reset_target<'t>(syn: &SyntaxForest<'t>, node: Node<'t>, source: &[u8]) -> bool {
    let mut cur = node;
    let mut parent = syn.parent(node);
    while let Some(p) = parent.filter(|p| is_list_literal(*p) && peel_groups(*p) == cur) {
        cur = p;
        parent = syn.parent(p);
    }
    parent.is_some_and(|p| match p.kind_of() {
        Kind::UndefExpression | Kind::LocalizationExpression => true,
        _ => callee_word(p, source).is_some_and(crate::model::builtins::removes_its_element_argument),
    })
}

/// `meth Class(ARGS)` / `meth Class ARGS` / `meth Class` — the spelling Perl
/// may read as the indirect-object method call `Class->meth(ARGS)`. The
/// grammar parses it as a call to `meth` whose argument is a call to (or a
/// bareword naming) `Class`. Shape only: whether Perl reads it as a method
/// call depends on which names are subs and packages at that point, which
/// the caller decides.
#[derive(Clone, Copy)]
pub(crate) struct IndirectObjectCall<'a> {
    pub method: Node<'a>,
    pub class: Node<'a>,
    /// The call's arguments, when it has any.
    pub arguments: Option<Node<'a>>,
}

pub(crate) fn indirect_object_call<'a>(node: Node<'a>, src: &[u8]) -> Option<IndirectObjectCall<'a>> {
    if !node.is(Kind::AmbiguousFunctionCallExpression) && !is_closed_by_reparse(node) {
        return None;
    }
    indirect_object_of(node, node.field(Field::Arguments)?, src)
}

/// `meth Class, REST` / `meth Class(ARGS), REST`: the same spelling with a
/// comma after it. Read as a method call it ends at the comma, and the
/// grammar gives the list to `meth`. With it, the node the call ends at.
pub(crate) fn indirect_object_before_a_comma<'a>(node: Node<'a>, src: &[u8]) -> Option<(IndirectObjectCall<'a>, Node<'a>)> {
    if !node.is(Kind::AmbiguousFunctionCallExpression) {
        return None;
    }
    let list = node.field(Field::Arguments).filter(|a| a.is(Kind::ListExpression))?;
    // `meth Class ARGS` with no parentheses takes the whole list.
    let first = nth_element(list, 0).filter(|n| !n.is(Kind::AmbiguousFunctionCallExpression))?;
    Some((indirect_object_of(node, first, src)?, first))
}

/// A call whose parentheses the reparse phase put in and took out again:
/// the file writes none.
fn is_closed_by_reparse(node: Node<'_>) -> bool {
    node.is(Kind::FunctionCallExpression) && node.child(1).is_some_and(|open| open.start_byte() == open.end_byte())
}

fn indirect_object_of<'a>(node: Node<'a>, inner: Node<'a>, src: &[u8]) -> Option<IndirectObjectCall<'a>> {
    use crate::model::conventions::{is_bareword_class_name, PERL_SPELLINGS};
    let method = node.field(Field::Function)?;
    let (class, arguments) = match inner.kind_of() {
        Kind::Bareword => (inner, None),
        Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
            (inner.field(Field::Function)?, inner.field(Field::Arguments))
        }
        _ => return None,
    };
    // The method token is one plain identifier; a `&name`, a deref or a
    // qualified name is not.
    let method_text = method.utf8_text(src).ok()?;
    if !is_bareword_class_name(method_text, &PERL_SPELLINGS)
        || crate::model::file_analysis::split_qualified(method_text, &PERL_SPELLINGS).0.is_some()
    {
        return None;
    }
    if !is_bareword_class_name(class.utf8_text(src).ok()?, &PERL_SPELLINGS) {
        return None;
    }
    Some(IndirectObjectCall { method, class, arguments })
}

/// The word a call starts with where no parenthesis touches it: `f LIST`,
/// `f (LIST)`, never `f(LIST)`.
pub(crate) fn word_before_a_list<'a>(call: Node<'a>, src: &[u8]) -> Option<Node<'a>> {
    if !call.is(Kind::AmbiguousFunctionCallExpression) && !call.is(Kind::FunctionCallExpression) {
        return None;
    }
    let word = call.field(Field::Function)?;
    (src.get(word.end_byte()) != Some(&b'(')).then_some(word)
}

/// The call whose argument list `node` is the first of.
pub(crate) fn verb_it_opens<'a>(syntax: &SyntaxForest<'a>, node: Node<'a>) -> Option<Node<'a>> {
    let mut list = node;
    let mut up = syntax.parent(node)?;
    if up.is(Kind::ListExpression) {
        if syntax.element_index(up, node) != Some(0) {
            return None;
        }
        list = up;
        up = syntax.parent(up)?;
    }
    let calls = up.is(Kind::AmbiguousFunctionCallExpression) || up.is(Kind::FunctionCallExpression);
    (calls && up.field(Field::Arguments).is_some_and(|a| a.id() == list.id())).then_some(up)
}

/// First named child of `node` (each group-peeled) whose kind satisfies
/// `pred` — the "pull the single typed operand out of a call" primitive.
/// The kind-filter callback keeps it reusable across callers.
pub(crate) fn first_named_child_where<'a>(
    node: Node<'a>,
    pred: impl Fn(Kind) -> bool,
) -> Option<Node<'a>> {
    node.named().map(peel_groups).find(|c| pred(c.kind_of()))
}


/// How [`pair_items`] treats a flattening element (`%other`, `@_`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Spreads {
    /// An element like any other: strict key/value alternation.
    AsElements,
    /// One slot that flattens to an even count at runtime, skipped as a
    /// unit so the pairs after it stay aligned.
    AsUnits,
}

/// One element of a pair walk: a node, or one word of a `qw` list. The
/// grammar keeps a whole `qw` list as one node, but each of its words is an
/// element of the list it sits in: `{ A => 1, qw/B 2/ }` holds four.
#[derive(Clone, Debug)]
pub(crate) enum Element<'a> {
    Node(Node<'a>),
    Word { list: Node<'a>, text: KnownText, span: Span },
}

impl<'a> Element<'a> {
    /// The element's node: for a word, the `qw` list it sits in.
    pub(crate) fn node(&self) -> Node<'a> {
        match self {
            Element::Node(n) => *n,
            Element::Word { list, .. } => *list,
        }
    }

    /// The element's node, when it is one: a word has none of its own.
    pub(crate) fn as_node(&self) -> Option<Node<'a>> {
        match self {
            Element::Node(n) => Some(*n),
            Element::Word { .. } => None,
        }
    }

    /// Where the element is written: a word's own span, not its list's.
    pub(crate) fn span(&self) -> Span {
        match self {
            Element::Node(n) => node_to_span(*n),
            Element::Word { span, .. } => *span,
        }
    }

    /// Whether the element is written over `point`, ends included.
    pub(crate) fn covers(&self, point: Point) -> bool {
        let span = self.span();
        span.start <= point && point <= span.end
    }
}

/// One position of a pair walk.
pub(crate) enum PairItem<'a> {
    Pair(Element<'a>, Element<'a>),
    /// A flattening element, under [`Spreads::AsUnits`].
    Spread(Node<'a>),
    /// A trailing key with no value.
    Dangling(Element<'a>),
}

impl<'a> PairItem<'a> {
    /// The key and value, when this position is a pair.
    pub(crate) fn into_pair(self) -> Option<(Element<'a>, Element<'a>)> {
        match self {
            PairItem::Pair(k, v) => Some((k, v)),
            PairItem::Spread(_) | PairItem::Dangling(_) => None,
        }
    }
}

/// The pair walk every positional key/value reader shares: `children` paired
/// `elem[2k]` → key, `elem[2k+1]` → value, separators and trivia skipped, a
/// `qw` list's words each an element.
pub(crate) fn pair_items<'a>(children: &[Node<'a>], spreads: Spreads, src: &[u8]) -> Vec<PairItem<'a>> {
    let mut elements = Vec::new();
    for &c in children {
        if !is_list_element(c) {
            continue;
        }
        if c.is(Kind::QuotedWordList) {
            let mut words = Vec::new();
            qw_word_spans(c, src, &mut words);
            elements.extend(words.into_iter().map(|(text, span)| Element::Word { list: c, text, span }));
        } else {
            elements.push(Element::Node(c));
        }
    }
    let mut out = Vec::new();
    let mut elements = elements.into_iter();
    while let Some(key) = elements.next() {
        if let Element::Node(n) = key {
            if spreads == Spreads::AsUnits && is_flattening(n) {
                out.push(PairItem::Spread(n));
                continue;
            }
        }
        match elements.next() {
            Some(value) => out.push(PairItem::Pair(key, value)),
            None => {
                out.push(PairItem::Dangling(key));
                break;
            }
        }
    }
    out
}

/// A node the grammar declares an extra (Perl: comment, POD, heredoc body):
/// it can sit between any two tokens, so it is never an element of the list,
/// argument or block around it. Counting one shifts every later position.
pub(crate) fn is_trivia(node: Node) -> bool {
    node.is_extra()
}

/// The `n`-th element of `node` ([`NodeExt::elements`]).
pub(crate) fn nth_element(node: Node, n: usize) -> Option<Node> {
    node.elements().nth(n)
}

/// The last element of `node` ([`NodeExt::elements`]).
pub(crate) fn last_element(node: Node) -> Option<Node> {
    node.elements().last()
}

/// Every child of `node`, punctuation included, minus trivia: the token
/// stream a separator-aware scan walks.
pub(crate) fn children_without_trivia(node: Node) -> Vec<Node> {
    (0..node.child_count())
        .filter_map(|i| node.child(i))
        .filter(|c| !is_trivia(*c))
        .collect()
}

fn is_list_element(node: Node) -> bool {
    node.is_named() && !is_trivia(node)
}

/// The list a `{…}` / `[…]` literal holds, in either spelling: `{ a => 1 }`
/// or `{ (a => 1) }`. The literal itself when it holds one bare element.
/// Callers walk this rather than the literal's own children, which also
/// carry its braces and any comment inside them.
pub(crate) fn literal_body(literal: Node) -> Node {
    if is_list_literal(literal) {
        return literal;
    }
    literal.named().find(|c| is_list_literal(*c)).unwrap_or(literal)
}

/// The key/value pairs of a container: a bare `list_expression` /
/// `parenthesized_expression`, or an `anonymous_hash_expression` (walked
/// through [`literal_body`]). [`flatten_list`] then [`pair_items`] under
/// [`Spreads::AsElements`], pairs only: a `qw` word is an element like any
/// other, so `(qw(host localhost), port => 80)` holds two pairs.
pub(crate) fn pairs<'a>(container: Node<'a>, src: &[u8]) -> Vec<(Element<'a>, Element<'a>)> {
    let list = if container.is(Kind::AnonymousHashExpression) {
        literal_body(container)
    } else {
        container
    };
    let mut children = Vec::new();
    flatten_list(list, &mut children);
    pair_items(&children, Spreads::AsElements, src)
        .into_iter()
        .filter_map(PairItem::into_pair)
        .collect()
}

/// [`pairs`] with each flattening element (`%$defaults`) kept as one unit, so
/// what follows it stays aligned, and a trailing key kept. The container may
/// also be a `qw` list, whose words pair up.
pub(crate) fn pair_units<'a>(container: Node<'a>, src: &[u8]) -> Vec<PairItem<'a>> {
    let mut children = Vec::new();
    match container.is(Kind::QuotedWordList) {
        true => children.push(container),
        false => flatten_list(literal_body(container), &mut children),
    }
    pair_items(&children, Spreads::AsUnits, src)
}

/// The `varname` child of a variable node (`scalar` / `array` / `hash` /
/// `container_variable`). For nontrivial derefs (`${$h{k}}`) the child is a
/// `block`, not a `varname` — this returns `None` there, so a `Some` is
/// always a simple identifier.
pub(crate) fn varname_child<'a>(node: Node<'a>) -> Option<Node<'a>> {
    node.named().find(|c| c.is(Kind::Varname))
}

/// Whether `node` names the sub's argument array: `@_` itself, or the
/// container of a `$_[N]` slot read.
pub(crate) fn names_arg_array(node: Node, src: &[u8]) -> bool {
    matches!(node.kind_of(), Kind::Array | Kind::ContainerVariable)
        && varname_child(node).and_then(|v| v.utf8_text(src).ok()) == Some("_")
}

/// How a value hands over the rest of a sub's arguments, if it does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ArgRest {
    /// The list itself: `@_`, or a list ending in it (`(retries => 3, @_)`,
    /// defaults a caller's pairs override). The binding's sigil says what
    /// it collects.
    List,
    /// A hash built of it (`{@_}`, `{retries => 3, @_}`): the pairs, whatever
    /// holds the reference.
    Hash,
}

/// Whether `value` collects the rest of the sub's arguments. A ternary does
/// when either arm does (`@_ == 1 ? %{$_[0]} : @_`): the binding may hold them.
pub(crate) fn collects_arg_rest(value: Node, src: &[u8]) -> Option<ArgRest> {
    let ends_in_args = |list: Node| list_elements_or_self(list).last().is_some_and(|e| names_arg_array(*e, src));
    match value.kind_of() {
        Kind::AnonymousHashExpression => {
            // `{@_}` holds its one element bare, with no list around it.
            let body = literal_body(value);
            let last = if body == value { value.elements().last() } else { list_elements(body).last().copied() };
            last.is_some_and(|e| names_arg_array(e, src)).then_some(ArgRest::Hash)
        }
        Kind::ConditionalExpression => [Field::Consequent, Field::Alternative]
            .into_iter()
            .filter_map(|f| value.field(f))
            .find_map(|arm| collects_arg_rest(arm, src)),
        _ if names_arg_array(value, src) => Some(ArgRest::List),
        _ if is_list_literal(value) => ends_in_args(value).then_some(ArgRest::List),
        _ => None,
    }
}

/// The constant keys a hash slice names (`@h{qw(a b)}`, `%h{'a', 'b'}`,
/// `$r->@{...}`), each with its span, and the node it slices; `None` for an
/// array slice. A key that is not a constant is left out.
pub(crate) fn hash_slice_keys<'a>(node: Node<'a>, src: &[u8]) -> Option<(Node<'a>, Vec<(String, Span)>)> {
    if !matches!(node.kind_of(), Kind::SliceExpression | Kind::KeyvalExpression) {
        return None;
    }
    let base = node.field(Field::Hash).or_else(|| node.field(Field::Hashref))?;
    let SliceSlots::Hash(keys) = slice_slots(node, src) else { return None };
    let named = keys.into_iter().filter_map(|k| match k {
        SliceKey::Named(key, at) => Some((key, at)),
        SliceKey::Computed(_) => None,
    });
    Some((base, named.collect()))
}

/// One key or index a slice's subscript lists: a constant with where it is
/// written, or an expression, which may give any key and, unless it gives one
/// value, any number of them.
pub(crate) enum SliceKey<'a, T> {
    Named(T, Span),
    Computed(Node<'a>),
}

/// The keys a slice names, in order.
pub(crate) enum SliceSlots<'a> {
    Hash(Vec<SliceKey<'a, String>>),
    Array(Vec<SliceKey<'a, i32>>),
}

/// The list a slice reads or writes slots by: the `(0, 1)` of `@a[0, 1]` and
/// of `(LIST)[0, 1]`.
pub(crate) fn slice_subscript<'a>(slice: Node<'a>) -> Option<Node<'a>> {
    let sliced = [Field::Hash, Field::Hashref, Field::Array, Field::Arrayref, Field::List].into_iter().find_map(|f| slice.field(f));
    slice.elements().find(|c| Some(*c) != sliced)
}

/// Whether an array, hash or list slice is by one key (`(stat $f)[7]`,
/// `@h{a}`): it is written for the one value it picks, and is that element.
pub(crate) fn picks_one(slice: Node) -> bool {
    matches!(slice.kind_of(), Kind::SliceExpression | Kind::AnonymousSliceExpression)
        && slice_subscript(slice).is_some_and(|key| entry_gives(key, &|_| None).is_one())
}

/// The slots a slice reads or writes. A list slice's are positions.
pub(crate) fn slice_slots<'a>(slice: Node<'a>, src: &[u8]) -> SliceSlots<'a> {
    let hash = slice.field(Field::Hash).or_else(|| slice.field(Field::Hashref)).is_some();
    let listed = slice_subscript(slice).map(list_elements_or_self).unwrap_or_default();
    match hash {
        true => SliceSlots::Hash(slice_keys(listed, src, |e| match e.kind_of() {
            Kind::AutoquotedBareword => e.utf8_text(src).ok().map(|t| (t.to_string(), e.span())),
            Kind::StringLiteral | Kind::InterpolatedStringLiteral => string_value(e, src).map(|(t, at)| (t.into(), at)),
            _ => None,
        }, Some)),
        false => SliceSlots::Array(slice_keys(listed, src, |e| constant_index(e, src).map(|i| (i, e.span())), |word| word.parse().ok())),
    }
}

/// `listed` as slice keys: a `qw` list's words each one, and any other
/// element what `constant` reads of it.
fn slice_keys<'a, T>(
    listed: Vec<Node<'a>>,
    src: &[u8],
    constant: impl Fn(Node<'a>) -> Option<(T, Span)>,
    word: impl Fn(String) -> Option<T>,
) -> Vec<SliceKey<'a, T>> {
    let mut out = Vec::new();
    for e in listed {
        if e.is(Kind::QuotedWordList) {
            let mut words = Vec::new();
            qw_word_spans(e, src, &mut words);
            out.extend(words.into_iter().map(|(w, at)| word(w.into()).map_or(SliceKey::Computed(e), |k| SliceKey::Named(k, at))));
        } else {
            out.push(constant(e).map_or(SliceKey::Computed(e), |(k, at)| SliceKey::Named(k, at)));
        }
    }
    out
}

/// The index an array subscript spells as a whole number (`0`, `-1`).
pub(crate) fn constant_index(index: Node, src: &[u8]) -> Option<i32> {
    index.utf8_text(src).ok()?.parse().ok()
}

/// The first and last index of a range between two written whole numbers
/// (`0..2`, `-3..-1`).
pub(crate) fn constant_range(node: Node, src: &[u8]) -> Option<(i32, i32)> {
    if !matches!(operator_token(node), Some(".." | "...")) {
        return None;
    }
    Some((constant_index(node.field(Field::Left)?, src)?, constant_index(node.field(Field::Right)?, src)?))
}

/// `$_[N]`: the index of a read of one argument slot.
pub(crate) fn arg_slot_index<'a>(node: Node<'a>, src: &[u8]) -> Option<Node<'a>> {
    if !node.is(Kind::ArrayElementExpression) {
        return None;
    }
    let array = node.field(Field::Array)?;
    (array.is(Kind::ContainerVariable) && names_arg_array(array, src))
        .then(|| node.field(Field::Index))
        .flatten()
}

/// The end of the argument array (`0` its first slot, `-1` its last) a
/// `shift` or `pop` written with no argument takes off (`shift`,
/// `shift()`, `CORE::shift`): it defaults to that array.
pub(crate) fn bare_list_end_taken(node: Node, src: &[u8]) -> Option<i32> {
    let name = match node.kind_of() {
        Kind::Bareword => node.utf8_text(src).ok(),
        _ if argument_list(node).is_none() => callee_word(node, src),
        _ => None,
    };
    name.and_then(crate::model::builtins::takes_list_end)
}

/// `shift`, or `shift @_` spelled out: one pull off the head of the
/// argument array.
pub(crate) fn shifts_arg_array(node: Node, src: &[u8]) -> bool {
    if bare_list_end_taken(node, src) == Some(0) {
        return true;
    }
    callee_word(node, src).and_then(crate::model::builtins::takes_list_end) == Some(0)
        && matches!(call_args(node)[..], [a] if a.is(Kind::Array) && names_arg_array(a, src))
}

/// `no Module LIST`: a `use_statement` led by the `no` keyword (the grammar
/// has no `no_statement` kind).
pub(crate) fn is_negated_use(node: Node) -> bool {
    (0..node.child_count()).filter_map(|i| node.child(i)).any(|c| !c.is_named() && c.kind() == "no")
}

/// The name token of a braced variable spelling (`${name}`, `@{ name }`) —
/// the `varname` child, braces excluded. `None` for the plain spelling and
/// for derefs (`${$ref}`, `@{[ ... ]}`).
pub(crate) fn braced_varname<'a>(node: Node<'a>) -> Option<Node<'a>> {
    let vn = varname_child(node)?;
    let braced = (0..node.child_count()).filter_map(|i| node.child(i)).any(|c| c.kind() == "{");
    (braced && vn.named_child_count() == 0).then_some(vn)
}

/// Canonical sigiled spelling of a variable node: `${ sner }` → `$sner`
/// (the grammar's `varname` child already excludes the braces). `None`
/// for deref spellings (`${$ref}` — the varname child wraps a `block`,
/// not a bare identifier) and non-variable nodes.
pub(crate) fn canonical_var_name<'a>(node: Node<'a>, src: &'a [u8]) -> Option<String> {
    let sigil = match node.kind_of() {
        Kind::Scalar => '$',
        Kind::Array => '@',
        Kind::Hash => '%',
        _ => return None,
    };
    let vn = varname_child(node)?;
    if vn.named_child_count() > 0 {
        return None;
    }
    Some(format!("{}{}", sigil, vn.text(src)?))
}

/// The receiver at `node`: a variable by its canonical name (`${sner}` is
/// `$sner`, the variable's key in the bag), anything else as written.
pub(crate) fn written_invocant(node: Node, src: &[u8]) -> Option<crate::model::conventions::Invocant> {
    use crate::model::conventions::{Invocant, PERL_SPELLINGS};
    match canonical_var_name(node, src) {
        Some(var) => Some(Invocant::assume_canonical(var)),
        None => node.text(src).map(|text| Invocant::written(text, &PERL_SPELLINGS)),
    }
}

/// Canonical variable name for a container access: `$foo[0]` reads `@foo`,
/// `$foo{k}` reads `%foo`, `@foo{...}` slices `%foo`. Resolves the access
/// node + its parent's shape to the *declared* variable's sigil + bare name.
/// `None` = not a container-element access (caller keeps the raw text).
pub(crate) fn canonical_container_name<'a>(
    syn: &SyntaxForest<'a>,
    node: Node<'a>,
    src: &'a [u8],
) -> Option<String> {
    if deref_operand(node).is_some() {
        return None;
    }
    let bare = varname_child(node)?.text(src)?;
    Some(format!("{}{}", container_sigil(syn, node)?.char(), bare))
}

/// The sigil of the aggregate a container access reads — `@` for `$a[0]`,
/// `@a[..]`, `%a[..]`, `$#a`; `%` for `$h{k}`, `@h{..}`, `%h{..}`. The
/// access node's own sigil never says it: a slice is always `@`.
pub(crate) fn container_sigil<'t>(syn: &SyntaxForest<'t>, node: Node<'t>) -> Option<Sigil> {
    if node.is(Kind::Arraylen) {
        return Some(Sigil::Array);
    }
    let parent = syn.parent(node)?;
    match parent.kind_of() {
        Kind::ArrayElementExpression => Some(Sigil::Array),
        Kind::HashElementExpression => Some(Sigil::Hash),
        Kind::SliceExpression | Kind::KeyvalExpression => {
            if parent.field(Field::Array).is_some_and(|c| c == node) {
                Some(Sigil::Array)
            } else if parent.field(Field::Hash).is_some_and(|c| c == node) {
                Some(Sigil::Hash)
            } else {
                None
            }
        }
        _ => None,
    }
}

/// What a deref node dereferences its operand as: `${..}` / `$$x` a
/// scalar, `@{..}` / `@$x` an array, `%{..}` / `%$x` a hash, an element,
/// slice or `$#` access the aggregate it reads, `&{..}` / `&$x` code,
/// `*{..}` a glob.
pub(crate) fn deref_sigil<'t>(syn: &SyntaxForest<'t>, node: Node<'t>) -> Option<Sigil> {
    match node.kind_of() {
        Kind::Scalar => Some(Sigil::Scalar),
        Kind::Array => Some(Sigil::Array),
        Kind::Hash => Some(Sigil::Hash),
        Kind::Function | Kind::CodeDerefExpression => Some(Sigil::Code),
        Kind::Glob | Kind::GlobDerefExpression => Some(Sigil::Glob),
        Kind::ContainerVariable | Kind::SliceContainerVariable | Kind::KeyvalContainerVariable | Kind::Arraylen => {
            container_sigil(syn, node)
        }
        _ => None,
    }
}

/// What a deref spelling dereferences: the `block` of `@{EXPR}` /
/// `${EXPR}[0]` / `$#{EXPR}` / `&{EXPR}`, or the inner `scalar` of `@$x` /
/// `$$x[0]` / `$#$x` / `&$x`. `None` for a named variable — its `varname`
/// is a bare leaf.
pub(crate) fn deref_operand<'a>(node: Node<'a>) -> Option<Node<'a>> {
    let holder = match node.kind_of() {
        Kind::CodeDerefExpression | Kind::GlobDerefExpression => node,
        _ => varname_child(node)?,
    };
    holder.named().find(|c| matches!(c.kind_of(), Kind::Block | Kind::Scalar))
}

/// The expression a deref dereferences: the inner scalar of `@$x`, or the
/// lone expression of `@{EXPR}`. `None` for a named variable or a block
/// that is more than one expression.
pub(crate) fn deref_operand_expr<'a>(node: Node<'a>) -> Option<Node<'a>> {
    let operand = deref_operand(node)?;
    match operand.is(Kind::Block) {
        true => lone_expression(operand),
        false => Some(operand),
    }
}

/// The one expression `block` holds; `None` for a block that is more.
fn lone_expression<'a>(block: Node<'a>) -> Option<Node<'a>> {
    let mut stmts = block.elements();
    let stmt = stmts.next().filter(|s| s.is(Kind::ExpressionStatement))?;
    let mut exprs = stmt.elements();
    let expr = exprs.next()?;
    (stmts.next().is_none() && exprs.next().is_none()).then_some(expr)
}

/// The reference an array or hash, a slice of one or its length is reached
/// through: `$r` in `@$r`, `%{ $r }`, `$r->%*`, `@$r{…}`, `$r->@[0]` and
/// `$#$r`. `None` for a named one.
pub(crate) fn container_reference<'a>(node: Node<'a>) -> Option<Node<'a>> {
    match node.kind_of() {
        Kind::ArrayDerefExpression | Kind::HashDerefExpression | Kind::ArraylenDerefExpression => node.elements().next(),
        Kind::SliceExpression | Kind::KeyvalExpression => {
            let through = node.field(Field::Hashref).or_else(|| node.field(Field::Arrayref));
            through.or_else(|| node.field(Field::Hash).or_else(|| node.field(Field::Array)).and_then(deref_operand_expr))
        }
        _ => deref_operand_expr(node),
    }
}

/// The sigil of the array or hash `node` is the whole of (`@a`, `%$r`,
/// `$r->@*`), however it is reached.
pub(crate) fn whole_container(node: Node) -> Option<Sigil> {
    match node.kind_of() {
        Kind::Array | Kind::ArrayDerefExpression => Some(Sigil::Array),
        Kind::Hash | Kind::HashDerefExpression => Some(Sigil::Hash),
        _ => None,
    }
}

/// What a call hands a prototype's by-reference slot (`\@`, `\$`, `\&`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SigiledArg {
    /// `@l`, `%$r`, `my @l`.
    Container,
    /// `$x`, `$h{k}`, `$l[0]`, `$#l`, `my $x`.
    Scalar,
    /// `&f`, `&$f`, `$f->&*`, `*f`.
    SubOrGlob,
}

/// The [`SigiledArg`] `arg` is; `None` for a value, which such a slot
/// refuses.
/// TODO(sliced-reference-argument): `f(@l[0, 1])` of `sub f(\$)` passes a
/// reference to the slice's last element, where `\@l[0, 1]` is one to each:
/// the slice is left as written, and so is an assignment (`f(my $x = 1)`),
/// whose `\` needs parentheses. Rule: each is read as the reference perl passes,
/// to the slice's last element and to the variable assigned.
pub(crate) fn sigiled_arg(arg: Node<'_>, src: &[u8]) -> Option<SigiledArg> {
    let named = match arg.kind_of() {
        Kind::VariableDeclaration => arg.field(Field::Variable)?,
        _ => localized_target(arg),
    };
    if whole_container(named).is_some() {
        return Some(SigiledArg::Container);
    }
    match named.kind_of() {
        Kind::Scalar | Kind::HashElementExpression | Kind::ArrayElementExpression | Kind::Arraylen => Some(SigiledArg::Scalar),
        Kind::AmperDerefExpression | Kind::Glob => Some(SigiledArg::SubOrGlob),
        _ => is_bare_sigil(named, src).then_some(SigiledArg::SubOrGlob),
    }
}

/// The variable a call's argument declares (`wrap my %h => …`). A `\` before
/// it, written or put there for a by-reference prototype, hands over the same
/// variable.
pub(crate) fn declared_argument(arg: Node<'_>) -> Option<Node<'_>> {
    let declared = match arg.kind_of() {
        Kind::RefgenExpression => arg.elements().next()?,
        _ => arg,
    };
    declared.is(Kind::VariableDeclaration).then_some(declared)
}

/// The sigil of the array or hash an assignment to `left` stores whole
/// (`@a = …`, `my %h = …`, `local @a = …`, `%$r = …`).
pub(crate) fn assigned_container(left: Node) -> Option<Sigil> {
    let declared = left.field(Field::Variable).filter(|_| left.is(Kind::VariableDeclaration));
    whole_container(declared.unwrap_or_else(|| localized_target(left)))
}

/// [`whole_container`] reached through a reference (`%$r`): a write of it
/// is a write to what the reference holds, and names no variable.
pub(crate) fn whole_referent(node: Node) -> Option<Sigil> {
    whole_container(node).filter(|_| !matches!(node.kind_of(), Kind::Array | Kind::Hash) || deref_operand(node).is_some())
}

/// The deref `node` is the operand of (`@$r`, `@{ $r }`, `$r->@*`), if
/// any. Only an ancestor that can hold a deref operand is asked for one
/// (one reached through its `varname`, or a code/glob deref): asking every
/// ancestor scans each one's children, which on a long list or a big
/// block is a scan per variable inside it (XML::Twig: 47 s).
pub(crate) fn deref_of<'t>(syn: &SyntaxForest<'t>, node: Node<'t>) -> Option<Node<'t>> {
    let mut below = node;
    for a in syn.ancestors(node).take(4) {
        let holds = below.is(Kind::Varname) || matches!(a.kind_of(), Kind::CodeDerefExpression | Kind::GlobDerefExpression);
        if (holds && deref_operand_expr(a) == Some(node))
            || (matches!(a.kind_of(), Kind::ArrayDerefExpression | Kind::HashDerefExpression) && a.elements().next() == Some(node))
        {
            return Some(a);
        }
        below = a;
    }
    None
}

/// Binds the variable spellings a place is written with. The reader knows
/// the shape; only the builder knows what a name denotes where it is written.
pub(crate) trait PlaceBinder {
    /// The root variable `spelling` written at `at`. `None` stops the read:
    /// a root the caller has no use for.
    fn root(&mut self, spelling: &str, at: Point) -> Option<Binding>;
    /// A key or index variable.
    fn key(&mut self, spelling: &str, at: Point) -> Binding;
}

/// A place read off its spelling.
pub(crate) struct PlaceRead {
    pub place: Place,
    /// Every subscript names its slots: a constant or a plain scalar. A
    /// computed subscript reads as any slot, which a disturbance may be
    /// but a narrowing subject may not.
    pub exact: bool,
    /// The spellings of the key variables, in path order.
    pub key_vars: Vec<String>,
}

/// The place `node` denotes: a variable, an element or slice of one, or
/// a deref of one, through any nesting. `$x->{a}{b}`, `$x->{a}->{b}`,
/// `$$x{a}{b}` and `${$x}{a}{b}` read the same; a value-rooted access
/// (`f()->{a}`) is no place.
pub(crate) fn read_place<'t>(
    syn: &SyntaxForest<'t>,
    node: Node<'t>,
    src: &[u8],
    binder: &mut impl PlaceBinder,
) -> Option<PlaceRead> {
    let mut read = PlaceRead { place: place_root(syn, node, src, binder)?, exact: true, key_vars: Vec::new() };
    let mut steps = Vec::new();
    collect_steps(node, src, binder, &mut read, &mut steps)?;
    read.place.path = steps;
    Some(read)
}

fn is_variable_kind(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Scalar | Kind::Array | Kind::Hash | Kind::ContainerVariable | Kind::SliceContainerVariable | Kind::KeyvalContainerVariable
    )
}

/// The base of an element or slice access and whether a deref sits
/// between it and the subscript: a named container (`$h{a}`, `@h{..}`)
/// is subscripted directly, anything else through the reference it holds.
fn access_base(node: Node) -> Option<(Node, bool)> {
    for field in [Field::Hash, Field::Array] {
        if let Some(c) = node.field(field) {
            return Some((c, false));
        }
    }
    for field in [Field::Hashref, Field::Arrayref] {
        if let Some(c) = node.field(field) {
            return Some((c, true));
        }
    }
    Some((node.elements().next()?, true))
}

/// The element or slice access that subscripts `node`, however the deref
/// between them is spelled: `$x->{a}{b}`, `${$x->{a}}{b}`, `@{$x->{a}}{..}`
/// and `$x->{a}->@{..}` all subscript `$x->{a}`.
pub(crate) fn subscript_of<'t>(syn: &SyntaxForest<'t>, node: Node<'t>) -> Option<Node<'t>> {
    let base_of = |base: Node<'t>| {
        let access = syn.parent(base)?;
        let subscripts = matches!(
            access.kind_of(),
            Kind::HashElementExpression | Kind::ArrayElementExpression | Kind::SliceExpression | Kind::KeyvalExpression
        );
        (subscripts && access_base(access).is_some_and(|(b, _)| b == base)).then_some(access)
    };
    base_of(node).or_else(|| base_of(deref_of(syn, node)?))
}

/// The operand an element access subscripts through the reference it
/// holds (`$x` in `$x->[0]`, `$x->{a}` in `$x->{a}[0]`); `None` for a
/// named container (`$a[0]`, `$h{k}`).
pub(crate) fn element_deref_base(node: Node) -> Option<Node> {
    access_base(node).and_then(|(base, through_ref)| through_ref.then_some(base))
}

/// What `node` dereferences, and what as: by a sigil (`@$x`, `@{$x}{…}`,
/// `$$x[0]`, `&$x`) or by an arrow (`$x->{k}`, `$x->@{…}`, `$x->%*`, `$x->$#*`,
/// `$x->()`, `$x->&*`). A sigil written over an access is met at the
/// container under it.
pub(crate) fn dereferenced<'t>(syn: &SyntaxForest<'t>, node: Node<'t>) -> Option<(Node<'t>, Sigil)> {
    let first = |sigil| Some((node.elements().next()?, sigil));
    match node.kind_of() {
        Kind::HashElementExpression => Some((element_deref_base(node)?, Sigil::Hash)),
        Kind::ArrayElementExpression => Some((element_deref_base(node)?, Sigil::Array)),
        Kind::SliceExpression | Kind::KeyvalExpression => {
            let as_a = |field, sigil| Some((node.field(field)?, sigil));
            as_a(Field::Hashref, Sigil::Hash).or_else(|| as_a(Field::Arrayref, Sigil::Array))
        }
        Kind::HashDerefExpression => first(Sigil::Hash),
        Kind::ArrayDerefExpression | Kind::ArraylenDerefExpression => first(Sigil::Array),
        Kind::CoderefCallExpression | Kind::AmperDerefExpression => first(Sigil::Code),
        _ => Some((deref_operand_expr(node)?, deref_sigil(syn, node)?)),
    }
}

/// How many element accesses stack from `node` down to the variable or
/// value they subscript (`$h{a}{b}` is 2).
pub(crate) fn element_chain_depth(node: Node) -> usize {
    let mut n = node;
    let mut depth = 1;
    while let Some((c, _)) = access_base(n).filter(|(c, _)| matches!(c.kind_of(), Kind::HashElementExpression | Kind::ArrayElementExpression)) {
        depth += 1;
        n = c;
    }
    depth
}

/// The operand an element or slice access subscripts: the named container
/// (`%h` of `$h{k}`) or the expression holding the reference (`$x` of
/// `$x->[0]`).
pub(crate) fn element_base(node: Node) -> Option<Node> {
    access_base(node).map(|(base, _)| base)
}

/// A scalar variable read as itself (`$x`), not through a deref (`$$x`).
pub(crate) fn is_plain_scalar(node: Node) -> bool {
    node.is(Kind::Scalar) && deref_operand(node).is_none()
}

/// A deref whose receiver is no plain variable: the receiver and the form.
/// `$x->{a}{k}`'s receiver is `$x->{a}`; `$$x[0]`'s is `$$x`.
pub(crate) fn deref_of_part(node: Node) -> Option<(Node, crate::model::file_analysis::DerefForm)> {
    use crate::model::file_analysis::DerefForm;
    let (receiver, form) = match node.kind_of() {
        Kind::HashElementExpression => (element_deref_base(node)?, DerefForm::HashKey),
        Kind::ArrayElementExpression => (element_deref_base(node)?, DerefForm::ArrayIndex),
        Kind::CoderefCallExpression => (node.elements().next()?, DerefForm::Call),
        _ => return None,
    };
    (!is_plain_scalar(receiver)).then_some((receiver, form))
}

/// The autovivification category of an element access: the context of
/// the outermost access in its chain, since `$x->{a}{b} = 1` stores
/// through `$x->{a}` too, and `exists $x->{a}{b}` probes through it.
pub(crate) fn vivify_context<'t>(syn: &SyntaxForest<'t>, node: Node<'t>, src: &[u8]) -> crate::model::file_analysis::VivifyContext {
    use crate::model::file_analysis::{VivifyAccess, VivifyContext};
    let mut n = node;
    let parent = loop {
        let Some(p) = syn.parent(n) else { return VivifyContext::Is(VivifyAccess::Fetch) };
        let through = matches!(p.kind_of(), Kind::HashElementExpression | Kind::ArrayElementExpression)
            && access_base(p).is_some_and(|(base, _)| base == n);
        if through || matches!(p.kind_of(), Kind::ParenthesizedExpression | Kind::LocalizationExpression) {
            n = p;
            continue;
        }
        break p;
    };
    let is_left = parent.field(Field::Left) == Some(n);
    let is_condition = parent.field(Field::Condition) == Some(n);
    match parent.kind_of() {
        Kind::AssignmentExpression if is_left => VivifyContext::Is(VivifyAccess::Store),
        Kind::AssignmentExpression => VivifyContext::Is(VivifyAccess::Fetch),
        Kind::Func1opCallExpression | Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
            use crate::model::builtins::{asks_of_operand, removes_its_element_argument, Asked};
            match callee_word(parent, src) {
                Some(op) if asks_of_operand(op) == Some(Asked::Exists) => VivifyContext::Is(VivifyAccess::Exists),
                Some(op) if removes_its_element_argument(op) => VivifyContext::Is(VivifyAccess::Delete),
                _ => VivifyContext::FetchOrStore,
            }
        }
        Kind::ConditionalStatement | Kind::LoopStatement | Kind::ConditionalExpression if is_condition => {
            VivifyContext::Is(VivifyAccess::Fetch)
        }
        Kind::ExpressionStatement
        | Kind::BinaryExpression
        | Kind::EqualityExpression
        | Kind::RelationalExpression
        | Kind::UnaryExpression
        | Kind::AnonymousArrayExpression
        | Kind::AnonymousHashExpression
        | Kind::StringContent
        | Kind::ReturnExpression => VivifyContext::Is(VivifyAccess::Fetch),
        _ => VivifyContext::FetchOrStore,
    }
}

/// The variable a place hangs off, bound; a deref spelling's operand
/// leads to it.
fn place_root<'t>(syn: &SyntaxForest<'t>, node: Node<'t>, src: &[u8], binder: &mut impl PlaceBinder) -> Option<Place> {
    match node.kind_of() {
        Kind::HashElementExpression | Kind::ArrayElementExpression | Kind::SliceExpression | Kind::KeyvalExpression => {
            place_root(syn, access_base(node)?.0, src, binder)
        }
        k if is_variable_kind(k) => match deref_operand(node) {
            Some(_) => place_root(syn, deref_operand_expr(node)?, src, binder),
            None => {
                let spelling = match k {
                    Kind::Scalar | Kind::Array | Kind::Hash => canonical_var_name(node, src)?,
                    _ => canonical_container_name(syn, node, src)?,
                };
                Some(Place::variable(binder.root(&spelling, node.start_position())?))
            }
        },
        _ => None,
    }
}

/// The steps from the root to `node`, outermost last.
fn collect_steps(
    node: Node,
    src: &[u8],
    binder: &mut impl PlaceBinder,
    read: &mut PlaceRead,
    steps: &mut Vec<PathStep>,
) -> Option<()> {
    let kind: Kind = node.kind_of();
    if is_variable_kind(kind) {
        if deref_operand(node).is_some() {
            collect_steps(deref_operand_expr(node)?, src, binder, read, steps)?;
            steps.push(PathStep::Deref);
        }
        return Some(());
    }
    let (base, through_ref) = access_base(node)?;
    collect_steps(base, src, binder, read, steps)?;
    if through_ref {
        steps.push(PathStep::Deref);
    }
    let hash = match kind {
        Kind::HashElementExpression | Kind::ArrayElementExpression => kind == Kind::HashElementExpression,
        Kind::SliceExpression | Kind::KeyvalExpression => {
            node.field(Field::Hash).or_else(|| node.field(Field::Hashref)).is_some()
        }
        _ => return None,
    };
    let slots = match kind {
        Kind::HashElementExpression => RawSlots::One(read_slot(node.field(Field::Key)?, src, binder, read, true)),
        Kind::ArrayElementExpression => RawSlots::One(read_slot(node.field(Field::Index)?, src, binder, read, false)),
        _ => read_slice_slots(node.elements().find(|c| *c != base), src, binder, read, hash),
    };
    steps.push(match (hash, slots) {
        (true, slots) => PathStep::Hash(slots.map(SlotName::into_key)),
        (false, slots) => PathStep::Array(slots.map(SlotName::into_index)),
    });
    Some(())
}

/// What a place access reads through to reach its own place: the base of
/// an element or slice (`$x` of `$x->{a}`), or the operand of a deref
/// spelling (`$x` of `$$x{a}`, `@{$x}`). That inner node is a read of the
/// longer place, not an access of its own.
pub(crate) fn place_inner(node: Node) -> Option<Node> {
    match node.kind_of() {
        Kind::HashElementExpression | Kind::ArrayElementExpression | Kind::SliceExpression | Kind::KeyvalExpression => {
            access_base(node).map(|(b, _)| b)
        }
        k if is_variable_kind(k) => deref_operand_expr(node),
        _ => None,
    }
}

/// A subscript before it is typed as a hash key or an array index.
enum SlotName {
    Const(String),
    Var(Binding),
    Unknown,
}

impl SlotName {
    fn into_key(self) -> Option<Slot<String>> {
        match self {
            SlotName::Const(k) => Some(Slot::Const(k)),
            SlotName::Var(b) => Some(Slot::Var(b)),
            SlotName::Unknown => None,
        }
    }

    fn into_index(self) -> Option<Slot<i64>> {
        match self {
            SlotName::Const(i) => i.parse().ok().map(Slot::Const),
            SlotName::Var(b) => Some(Slot::Var(b)),
            SlotName::Unknown => None,
        }
    }
}

/// Slots whose names are not all known yet; one unknown name widens the
/// step to every slot.
enum RawSlots {
    One(SlotName),
    Many(Vec<SlotName>),
    All,
}

impl RawSlots {
    fn map<T>(self, f: impl Fn(SlotName) -> Option<Slot<T>>) -> Slots<T> {
        match self {
            RawSlots::One(n) => f(n).map_or(Slots::All, Slots::One),
            RawSlots::Many(ns) => ns.into_iter().map(f).collect::<Option<Vec<_>>>().map_or(Slots::All, Slots::Many),
            RawSlots::All => Slots::All,
        }
    }
}

fn read_slot(sub: Node, src: &[u8], binder: &mut impl PlaceBinder, read: &mut PlaceRead, autoquotes: bool) -> SlotName {
    let name = match sub.kind_of() {
        Kind::AutoquotedBareword if autoquotes => sub.text(src).map(|t| SlotName::Const(t.to_string())),
        Kind::Number => sub.text(src).map(|t| SlotName::Const(t.to_string())),
        Kind::StringLiteral | Kind::InterpolatedStringLiteral if autoquotes => {
            string_content_text(sub, src).map(|t| SlotName::Const(t.into()))
        }
        Kind::Scalar => canonical_var_name(sub, src).map(|v| {
            let b = binder.key(&v, sub.start_position());
            read.key_vars.push(v);
            SlotName::Var(b)
        }),
        _ => None,
    };
    name.unwrap_or_else(|| {
        read.exact = false;
        SlotName::Unknown
    })
}

fn read_slice_slots(
    keys: Option<Node>,
    src: &[u8],
    binder: &mut impl PlaceBinder,
    read: &mut PlaceRead,
    hash: bool,
) -> RawSlots {
    let Some(keys) = keys else {
        read.exact = false;
        return RawSlots::All;
    };
    if keys.is(Kind::QuotedWordList) {
        let mut words = Vec::new();
        qw_word_spans(keys, src, &mut words);
        return RawSlots::Many(words.into_iter().map(|(w, _)| SlotName::Const(w.into())).collect());
    }
    let elems = if is_list_literal(keys) { list_elements(keys) } else { vec![keys] };
    RawSlots::Many(elems.into_iter().map(|e| read_slot(e, src, binder, read, hash)).collect())
}

/// Per-word `(text, span)` pairs of a `quoted_word_list`, multi-line
/// aware (rows/cols tracked through internal whitespace).
pub(crate) fn qw_word_spans(qw_node: Node, src: &[u8], results: &mut Vec<(KnownText, Span)>) {
    for j in 0..qw_node.named_child_count() {
        let Some(sc) = qw_node.named_child(j as u32) else { continue };
        if !sc.is(Kind::StringContent) {
            continue;
        }
        let Ok(text) = sc.utf8_text(src) else { continue };
        let sc_start = sc.start_position();
        let bytes = text.as_bytes();
        let mut row = sc_start.row;
        let mut col = sc_start.column;
        let mut i = 0;
        while i < bytes.len() {
            while i < bytes.len() && bytes[i].is_ascii_whitespace() {
                if bytes[i] == b'\n' {
                    row += 1;
                    col = 0;
                } else {
                    col += 1;
                }
                i += 1;
            }
            let word_start = tree_sitter::Point { row, column: col };
            let word_begin = i;
            while i < bytes.len() && !bytes[i].is_ascii_whitespace() {
                col += 1;
                i += 1;
            }
            if i > word_begin {
                results.push((
                    KnownText::listed(&text[word_begin..i]),
                    Span { start: word_start, end: tree_sitter::Point { row, column: col } },
                ));
            }
        }
    }
}

/// The `string_content` child of a quoted node, whatever the quote flavour
/// (`'…'`, `q{…}`, `qq!…!`, a heredoc). An empty literal has none.
pub(crate) fn string_content(node: Node) -> Option<Node> {
    node.named().find(|c| c.is(Kind::StringContent))
}

/// The span inside the quotes, where what is written there is the string: no
/// name has a place in `"copy_$type"`.
pub(crate) fn written_content_span(node: Node) -> Option<Span> {
    let content = string_content(node)?;
    let written = content.named().all(|c| matches!(c.kind_of(), Kind::EscapedDelimiter | Kind::EscapeSequence));
    written.then(|| node_to_span(content))
}

/// A quoted node's value ([`KnownText::quoted`]) and the span it occupies.
/// `None` for an empty literal, which has no content to point at.
pub(crate) fn string_value(node: Node, src: &[u8]) -> Option<(KnownText, Span)> {
    let content = string_content(node)?;
    Some((KnownText::quoted(node, src)?, node_to_span(content)))
}

/// `string_value`'s text alone.
pub(crate) fn string_content_text(node: Node, src: &[u8]) -> Option<KnownText> {
    string_value(node, src).map(|(text, _)| text)
}

/// Whether a bareword is the name its statement or call is about (a sub's
/// own name, a package's, a module's, the function a call names), not a
/// value of its own. `no Foo;` is a `use_statement` here too.
pub(crate) fn is_name_slot<'t>(syn: &SyntaxForest<'t>, node: Node<'t>) -> bool {
    let Some(parent) = syn.parent(node) else { return false };
    match parent.kind_of() {
        Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
            parent.field(Field::Function).is_some_and(|f| f.id() == node.id())
        }
        Kind::SubroutineDeclarationStatement
        | Kind::MethodDeclarationStatement
        | Kind::PackageStatement
        | Kind::ClassStatement
        | Kind::UseStatement
        | Kind::RequireExpression => true,
        _ => false,
    }
}

/// The declared name a variable node reads: `$x` for `$x` and `${x}`, `@x`
/// for `$x[0]`, `@x[..]` and `$#x`, `%x` for `$x{k}`. `None` for a deref
/// (its operand is a node of its own) and for any other node.
pub(crate) fn variable_named<'t>(syn: &SyntaxForest<'t>, node: Node<'t>, src: &'t [u8]) -> Option<String> {
    match node.kind_of() {
        Kind::ContainerVariable | Kind::SliceContainerVariable | Kind::KeyvalContainerVariable | Kind::Arraylen => {
            canonical_container_name(syn, node, src)
        }
        _ => canonical_var_name(node, src),
    }
}

/// Span of the `string_content` inside a quoted node (selection span);
/// the whole node when there is none (empty string).
pub(crate) fn string_content_span(node: Node) -> Span {
    node_to_span(string_content(node).unwrap_or(node))
}

/// The template node a `map` callback contributes. `map EXPR, LIST` is
/// the callback itself; `map { ... } LIST` (the block form — at least
/// as idiomatic) yields the block's tail expression, since Perl
/// returns the last evaluated expression. A tail that is a lexical
/// scalar bound exactly once by a plain `my $x = EXPR;` in the same
/// block chases to that EXPR (`map { my $n = "Role::$_"; $n }`) — the
/// same one-binding rule as the `my $m = 'process'` constant fold,
/// applied block-locally where the builder's constant table can't
/// reach (the template still holds an unresolved `$_`). A tail that's
/// conditional, re-assigned, or not an expression statement is an
/// honest miss: no fold beats a wrong parent.
fn map_callback_template<'a>(cb: Node<'a>, src: &[u8]) -> Option<Node<'a>> {
    if !cb.is(Kind::Block) {
        return Some(cb);
    }
    let stmts: Vec<Node> = cb.elements().collect();
    if stmts.is_empty() || !stmts.iter().all(|s| s.is(Kind::ExpressionStatement)) {
        return None;
    }
    let tail = stmts.last()?.named_child(0)?;
    if !tail.is(Kind::Scalar) {
        return Some(tail);
    }
    let name = tail.utf8_text(src).ok()?;
    let mut init: Option<Node> = None;
    for s in &stmts[..stmts.len() - 1] {
        let Some(expr) = s.named_child(0) else { continue };
        if !expr.is(Kind::AssignmentExpression) {
            continue;
        }
        let Some(left) = expr.field(Field::Left) else { continue };
        let declares = left.is(Kind::VariableDeclaration)
            && left
                .named()
                .any(|c| c.is(Kind::Scalar) && c.utf8_text(src).ok() == Some(name));
        if declares {
            if init.is_some() {
                return None; // two bindings — not a static value
            }
            // Structural RHS pick (last named child that isn't the
            // left side) rather than the `right:` field — field
            // presence has drifted across grammar versions; structure
            // hasn't.
            let mut rhs = None;
            for i in 0..expr.named_child_count() {
                if let Some(c) = expr.named_child(i as u32) {
                    if c.id() != left.id() {
                        rhs = Some(c);
                    }
                }
            }
            init = Some(rhs?);
        } else if left.utf8_text(src).ok() == Some(name) {
            return None; // re-assigned after (or instead of) the decl
        }
    }
    init
}

/// Strings of a list-ish node — qw(), paren/comma lists, arrayrefs,
/// bare string literals — with per-word spans, INCLUDING the case
/// where `node` itself is the leaf (a parenless call's `arguments` IS
/// the qw/string node). What isn't a whole literal (bareword constants,
/// `@list` variables, `keys %h`, an interpolation) goes through `fold`: syntax lives here, constant
/// resolution stays with the caller that has the state for it.
/// `map "PREFIX$_", LIST` — the string-template map over a literal
/// list is statically foldable: each produced string is the template
/// with `$_` replaced by the list element, and its span is the
/// ELEMENT's own span, so per-name refs (role parents, package lists)
/// land on the word that produced them. `map` only (`grep` filters, it
/// doesn't transform). The crm idiom that motivated
/// it: `with map "GenericCo::Sheets::Roles::$_", qw/CSV DB/;`.
fn map_built_strings<'t>(
    node: Node<'t>,
    src: &[u8],
    fold: &mut dyn FnMut(Node<'t>) -> Vec<(KnownText, Span)>,
) -> Vec<(KnownText, Span)> {
    let Some(kw) = node.child(0) else { return vec![] };
    if kw.utf8_text(src).ok() != Some("map") {
        return vec![];
    }
    let Some(cb) = node.field(Field::Callback) else { return vec![] };
    let Some(cb) = map_callback_template(cb, src) else { return vec![] };
    if !cb.is(Kind::InterpolatedStringLiteral) {
        return vec![];
    }
    let Some(list) = node.field(Field::List) else { return vec![] };
    string_list(list, src, fold)
        .into_iter()
        .flat_map(|(element, span)| {
            let texts = Choices::every(|choices| {
                spelled(cb, src, &mut |part| match part.utf8_text(src) {
                    Ok("$_" | "${_}") => (&element).into(),
                    Ok(name) => choices.pick(name, || fold(part).iter().map(|(text, _)| text.into()).collect()),
                    Err(_) => crate::model::file_analysis::StringPattern::gap(),
                })
            });
            let texts = KnownText::all(&texts).unwrap_or_default();
            texts.into_iter().map(move |text| (text, span)).collect::<Vec<_>>()
        })
        .collect()
}

pub(crate) fn string_list<'t>(
    node: Node<'t>,
    src: &[u8],
    fold: &mut dyn FnMut(Node<'t>) -> Vec<(KnownText, Span)>,
) -> Vec<(KnownText, Span)> {
    string_list_with_residue(node, src, fold).0
}

/// The list items `string_list` hands to its caller's `fold`: names, and the
/// operators that make a list of what they are handed (`sort keys %h`).
fn is_folded_by_the_caller(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::Bareword
            | Kind::AutoquotedBareword
            | Kind::Array
            | Kind::SortExpression
            | Kind::Func1opCallExpression
            | Kind::FunctionCallExpression
            | Kind::AmbiguousFunctionCallExpression
    )
}

/// `string_list`, additionally reporting RESIDUE: `true` when at least
/// one list item did not fold to literal strings — a runtime-generated
/// element (`with ReportProxy(type => ...)`, an unresolvable bareword
/// constant, a `map` whose template we can't fold). Callers recording
/// structural facts (parent edges, export lists) use the flag to mark
/// the record incomplete instead of silently dropping the item and
/// presenting a partial list as the whole truth.
pub(crate) fn string_list_with_residue<'t>(
    node: Node<'t>,
    src: &[u8],
    fold: &mut dyn FnMut(Node<'t>) -> Vec<(KnownText, Span)>,
) -> (Vec<(KnownText, Span)>, bool) {
    let mut results = Vec::new();
    let residue = read_strings(node, src, fold, &mut results);
    (results, residue)
}

/// Add the strings `node` gives to `out`; whether some of it gave none.
fn read_strings<'t>(
    node: Node<'t>,
    src: &[u8],
    fold: &mut dyn FnMut(Node<'t>) -> Vec<(KnownText, Span)>,
    out: &mut Vec<(KnownText, Span)>,
) -> bool {
    let found = match literal_shape(node) {
        Some(LiteralShape::Qw) => {
            qw_word_spans(node, src, out);
            return false;
        }
        Some(LiteralShape::Str) => string_value(node, src).map_or_else(|| fold(node), |value| vec![value]),
        Some(LiteralShape::List | LiteralShape::ArrayRef) => {
            let mut residue = false;
            for item in node.elements() {
                residue |= read_strings(item, src, fold, out);
            }
            return residue;
        }
        Some(LiteralShape::HashRef) => vec![],
        None => match node.kind_of() {
            kind if is_folded_by_the_caller(kind) => fold(node),
            Kind::MapGrepExpression => {
                let built = map_built_strings(node, src, fold);
                if built.is_empty() { fold(node) } else { built }
            }
            // `our @EXPORT = our @EXPORT_OK = qw(f)`: what it stores.
            Kind::AssignmentExpression if assign_op(node) == Some(AssignOp::Plain) => {
                return node.field(Field::Right).is_none_or(|stored| read_strings(stored, src, fold, out));
            }
            // `()`
            Kind::StubExpression => return false,
            // A call's arguments are not what it gives.
            _ => vec![],
        },
    };
    let residue = found.is_empty();
    out.extend(found);
    residue
}

/// Where a lexical declared at `decl` comes into force. Perl introduces a
/// `my` once the statement declaring it is done (`my $x = $x` reads the
/// outer `$x`); one declared in a control header (`if (my $x = …)`,
/// `while (my $l = <$fh>)`) is in force from the header's block on.
pub(crate) fn declaration_in_force_from<'t>(syn: &SyntaxForest<'t>, decl: Node<'t>) -> tree_sitter::Point {
    let from = syn.lift(decl).and_then(|at| {
        syn.in_force_from.from(at, |p| matches!(p.kind_of(), Kind::ExpressionStatement | Kind::Block | Kind::SourceFile), |n, above| {
            let p = n.up()?.ts();
            if p.is(Kind::ExpressionStatement) {
                return Some(p.end_position());
            }
            let header_of = p.field(Field::Block).filter(|b| b.id() != n.ts().id());
            header_of.map(|block| block.start_position()).or(above.flatten())
        })
    });
    from.unwrap_or_else(|| decl.end_position())
}

/// A call on a variable or place whose callee `tag_of` names as reporting
/// what a reference is: which function, and the operand.
pub(crate) fn ref_tag_call<'a>(
    node: Node<'a>,
    src: &[u8],
    tag_of: impl Fn(&str) -> Option<crate::model::file_analysis::RefTagFn>,
) -> Option<(crate::model::file_analysis::RefTagFn, Node<'a>)> {
    let (via, operand) = ref_tag_operand(node, src, tag_of)?;
    is_subject(operand).then_some((via, operand))
}

/// [`ref_tag_call`] for any one-term operand (`ref shift`, `ref $x->m`).
/// A list or an operator expression in the operand slot is the grammar
/// reading a named unary as a list operator (`blessed $a, blessed $b`,
/// `blessed $p ? $p : f()`), not one operand.
pub(crate) fn ref_tag_operand<'a>(
    node: Node<'a>,
    src: &[u8],
    tag_of: impl Fn(&str) -> Option<crate::model::file_analysis::RefTagFn>,
) -> Option<(crate::model::file_analysis::RefTagFn, Node<'a>)> {
    let (name, operand) = one_operand_call(node)?;
    let name = name.utf8_text(src).ok()?;
    matches!(
        operand.kind_of(),
        Kind::Scalar
            | Kind::HashElementExpression
            | Kind::ArrayElementExpression
            | Kind::Func0opCallExpression
            | Kind::Func1opCallExpression
            | Kind::FunctionCallExpression
            | Kind::MethodCallExpression
    )
    .then_some((tag_of(name)?, operand))
}

/// A one-operand call on a variable or place (`f($x)`, `f $self->{k}`,
/// `defined $x`) whose callee name `callee` recognises: its answer, and the
/// operand. A call or deref operand (`ref(f($x))`) names nothing a guard
/// could narrow.
pub(crate) fn subject_call<'a, T>(
    node: Node<'a>,
    src: &[u8],
    callee: impl FnOnce(&str) -> Option<T>,
) -> Option<(T, Node<'a>)> {
    let (name, operand) = one_operand_call(node)?;
    if !is_subject(operand) {
        return None;
    }
    Some((callee(name.utf8_text(src).ok()?)?, operand))
}

/// A variable or a place in one, the operand a guard can narrow.
fn is_subject(operand: Node<'_>) -> bool {
    matches!(operand.kind_of(), Kind::Scalar | Kind::HashElementExpression | Kind::ArrayElementExpression)
}

/// A named call with one operand, parens or not: its callee's name node and
/// the operand, groups peeled.
fn one_operand_call(node: Node<'_>) -> Option<(Node<'_>, Node<'_>)> {
    let (name, operand) = match node.kind_of() {
        Kind::Func1opCallExpression => (node.child(0)?, node.named().find(|c| !c.is(Kind::Comment))?),
        Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
            (node.field(Field::Function)?, node.field(Field::Arguments)?)
        }
        _ => return None,
    };
    Some((name, peel_groups(operand)))
}

/// The kinds whose body runs when called, not where it is written.
pub(crate) const CALLABLE_KINDS: &[Kind] = &[
    Kind::SubroutineDeclarationStatement,
    Kind::MethodDeclarationStatement,
    Kind::AnonymousSubroutineExpression,
    Kind::AnonymousMethodExpression,
];

/// Is `node` a callable written where a value goes, `sub {...}` or
/// `method {...}`?
pub(crate) fn is_anonymous_callable(node: Node) -> bool {
    matches!(node.kind_of(), Kind::AnonymousSubroutineExpression | Kind::AnonymousMethodExpression)
}

/// Does the callable `node` declares hold its receiver without writing it?
/// Perl's `method` does, in `$self`.
pub(crate) fn supplies_receiver(node: Node) -> bool {
    matches!(node.kind_of(), Kind::MethodDeclarationStatement | Kind::AnonymousMethodExpression)
}

/// Does a node of `kind` open a callable body? A climb that asks what runs
/// around a node stops here.
pub(crate) fn is_callable_boundary(kind: Kind) -> bool {
    CALLABLE_KINDS.contains(&kind)
}

/// The statement-modifier kinds: `STMT if G` / `unless`, `STMT while G` /
/// `until`, `STMT for LIST`.
pub(crate) const MODIFIER_KINDS: &[Kind] =
    &[Kind::PostfixConditionalExpression, Kind::PostfixLoopExpression, Kind::PostfixForExpression];

/// A statement modifier's head: its condition, or the list a `for`
/// modifier runs over. `None` for any other node.
pub(crate) fn modifier_head<'a>(modifier: Node<'a>) -> Option<Node<'a>> {
    match modifier.kind_of() {
        Kind::PostfixConditionalExpression | Kind::PostfixLoopExpression => modifier.field(Field::Condition),
        Kind::PostfixForExpression => modifier.field(Field::List),
        _ => None,
    }
}

/// A statement modifier whose head runs before the statement written ahead
/// of it, as `(statement, head)`. `do BLOCK while G` runs its block first,
/// so it is not one.
pub(crate) fn modifier_runs_head_first<'a>(modifier: Node<'a>) -> Option<(Node<'a>, Node<'a>)> {
    let head = modifier_head(modifier)?;
    let stmt = nth_element(modifier, 0).filter(|s| *s != head)?;
    // TODO(do-loop-node): the grammar gives `do BLOCK while G` the node
    // `STMT while G` has; a node of its own would make this a kind.
    let body_first = modifier.is(Kind::PostfixLoopExpression) && stmt.is(Kind::DoExpression);
    (!body_first).then_some((stmt, head))
}

/// `$v->{k}` (arrow deref of the scalar's referent) vs `$foo{k}`
/// (element of `%foo` spelled with a `$` sigil): same node kind,
/// different variable — only the arrow form goes through the scalar.
/// The arrow is an anonymous token, so detect it in the source gap
/// between the container and the subscript.
pub(crate) fn element_arrow_deref(element: Node, src: &[u8]) -> bool {
    let Some(container) = element.named_child(0) else { return false };
    let Some(sub) = element
        .field(Field::Key)
        .or_else(|| element.field(Field::Index))
    else {
        return false;
    };
    src.get(container.end_byte()..sub.start_byte())
        .is_some_and(|gap| gap.windows(2).any(|w| w == b"->"))
}

/// True when this node is the *container* of an element access —
/// `$c` in `$c->{k}` / `$c->[0]` / `$foo{k}` / `$foo[0]`. The element
/// expressions put the key/index in a named field; the container is the
/// other (first) named child. Element-access bases keep the reference
/// in hand; every other read position (call argument, RHS alias, list,
/// invocant, sigil deref) lets it escape to code that may mutate it.
pub(crate) fn is_element_access_base<'t>(syn: &SyntaxForest<'t>, node: Node<'t>) -> bool {
    let mut up = syn.ancestors(node);
    let Some(parent) = up.next() else { return false };
    match parent.kind_of() {
        Kind::HashElementExpression | Kind::ArrayElementExpression => {
            parent.named_child(0).is_some_and(|c| c == node)
        }
        // Postfix deref slice (`$h->@{…}` / `$h->%{…}` / `$a->@[…]`):
        // the scalar fills the hashref/arrayref field. A slice READ
        // copies values out — it can't mutate the referent.
        Kind::SliceExpression | Kind::KeyvalExpression => {
            parent.field(Field::Hashref).is_some_and(|c| c == node)
                || parent.field(Field::Arrayref).is_some_and(|c| c == node)
        }
        // Sigil-deref slice (`@$h{…}`): the scalar sits under the
        // container's varname. Plain sigil derefs (`%$h`, `$$h`) keep
        // their escape classification — only slice containers are
        // value-copying reads.
        Kind::Varname => up.next().is_some_and(|gp| {
            matches!(
                gp.kind_of(),
                Kind::SliceContainerVariable | Kind::KeyvalContainerVariable
            )
        }),
        _ => false,
    }
}

/// `Class->m(...)` — a method call whose invocant names a class (`Foo::Bar`
/// or `__PACKAGE__`), whatever the method. `None` for a variable or
/// positional invocant. The caller resolves `__PACKAGE__`.
pub(crate) fn class_invocant<'a>(node: Node<'a>, src: &'a [u8]) -> Option<Node<'a>> {
    use crate::model::conventions::InvocantText;
    let call = MethodCall::cast(node)?;
    let inv_node = call.invocant()?;
    let inv = inv_node.text(src)?;
    match InvocantText::parse(inv) {
        InvocantText::CurrentPackage => Some(inv_node),
        // A computed receiver (`(ref $self)->new`) parses to a leading `(`
        // that classifies as Bareword; only a real package name is a class.
        InvocantText::Bareword(b) if crate::model::conventions::is_bareword_class_name(b, &crate::model::conventions::PERL_SPELLINGS) => Some(inv_node),
        InvocantText::Bareword(_)
        | InvocantText::Scalar(_)
        | InvocantText::NonScalar(_)
        | InvocantText::PositionalReceiver => None,
    }
}

/// The scalar a dynamic method call dispatches through: `$o->$cb(...)`,
/// `$o->${cb}`, `$o->$$cb`. The `method:` field is always a `method` node,
/// wrapping the scalar for these spellings and a bare name otherwise.
pub(crate) fn dynamic_method_scalar(call: Node) -> Option<Node> {
    call.field(Field::Method)?.named_child(0).filter(|c| c.is(Kind::Scalar))
}

/// How many values an argument adds to a call's flat list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ListCount {
    Exactly(u32),
    /// A hash's pairs: some even number, so the parity after it holds.
    Even,
    /// A call: one value as written. Returning a list there misreads the
    /// pairs after it, which the `list-in-pairs` lint says.
    Call,
    /// An array, a slice or a list operator: any number.
    Unknown,
}

impl ListCount {
    /// The count inside a group, where a call is one value.
    fn inner(self) -> ListCount {
        if self == ListCount::Call { ListCount::Exactly(1) } else { self }
    }

    /// Two counts one after the other.
    fn then(self, next: ListCount) -> ListCount {
        use ListCount::*;
        match (self.inner(), next.inner()) {
            (Exactly(a), Exactly(b)) => Exactly(a + b),
            (Even, Even) => Even,
            (Even, Exactly(n)) | (Exactly(n), Even) if n % 2 == 0 => Even,
            _ => Unknown,
        }
    }

    /// One count or the other (a ternary's arms).
    fn or(self, other: ListCount) -> ListCount {
        use ListCount::*;
        let even = |c: ListCount| matches!(c, Even) || matches!(c, Exactly(n) if n % 2 == 0);
        let (a, b) = (self.inner(), other.inner());
        if a == b {
            a
        } else if even(a) && even(b) {
            Even
        } else {
            Unknown
        }
    }
}

/// The values `node` adds to a call's flat argument list.
pub(crate) fn list_count(node: Node) -> ListCount {
    match node.kind_of() {
        Kind::Hash | Kind::HashDerefExpression | Kind::KeyvalExpression => ListCount::Even,
        Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression | Kind::MethodCallExpression => {
            ListCount::Call
        }
        Kind::MapGrepExpression | Kind::SortExpression | Kind::QuotedWordList => ListCount::Unknown,
        Kind::StubExpression => ListCount::Exactly(0),
        Kind::ConditionalExpression => match (node.field(Field::Consequent), node.field(Field::Alternative)) {
            (Some(c), Some(a)) => list_count(c).or(list_count(a)),
            _ => ListCount::Unknown,
        },
        _ if is_list_literal(node) => {
            list_elements(node).into_iter().fold(ListCount::Exactly(0), |n, el| n.then(list_count(el)))
        }
        _ if is_flattening(node) || makes_a_list(node) => ListCount::Unknown,
        _ => ListCount::Exactly(1),
    }
}

/// Whether `element` is written as a key's value, after a `=>`. Perl reads
/// `,` the same, so this says what the writer meant and decides nothing about
/// what a list holds.
pub(crate) fn follows_arrow<'t>(syn: &SyntaxForest<'t>, element: Node<'t>) -> bool {
    let outer = syn.parent_raw(element).filter(|p| p.is(Kind::ParenthesizedExpression)).unwrap_or(element);
    let before = std::iter::successors(syn.prev_sibling(outer), |n| syn.prev_sibling(*n)).find(|n| !n.is_extra());
    before.is_some_and(|n| !n.is_named() && n.kind() == "=>")
}

/// An argument that flattens into any number of values in list context:
/// an array or hash, a deref of one, or a slice by more than one key.
pub(crate) fn is_flattening(node: Node) -> bool {
    matches!(
        node.kind_of(),
        Kind::Array
            | Kind::Hash
            | Kind::ArrayDerefExpression
            | Kind::HashDerefExpression
            | Kind::ContainerVariable
            | Kind::KeyvalExpression
    ) || matches!(node.kind_of(), Kind::SliceExpression | Kind::AnonymousSliceExpression) && !picks_one(node)
}

/// How many values `node` gives as an entry of a list by its syntax alone:
/// one for a scalar, an element or key read, a literal (an autoquoted
/// bareword among them: `key => 1`), a reference, and an
/// operator that makes one value; a call's one value or its list
/// (`EntryGives::Call`); a list of a length only its value says for
/// anything else — an array or hash, a dereference, a slice, a block's last
/// value. `builtin` answers for a call of a builtin, whose table row says
/// whether it gives one value or a list, and nothing for any other call.
/// [`list_count`] asks the other way round (a call counts as one so a
/// misread pair can be linted).
pub(crate) fn entry_gives<'a>(
    node: Node<'a>,
    builtin: &dyn Fn(Node<'a>) -> Option<crate::model::file_analysis::EntryGives>,
) -> crate::model::file_analysis::EntryGives {
    use crate::model::file_analysis::EntryGives::{self, Call, List, One};
    let of = |n: Option<Node<'a>>| n.map_or(List, |n| entry_gives(n, builtin));
    // What one of several expressions gives, whichever is read.
    let either = |a: EntryGives, b: EntryGives| match (a, b) {
        (One, One) => One,
        (List, _) | (_, List) => List,
        _ => Call,
    };
    match node.kind_of() {
        Kind::Scalar
        | Kind::ScalarDerefExpression
        | Kind::ArrayElementExpression
        | Kind::HashElementExpression
        | Kind::Arraylen
        | Kind::ArraylenDerefExpression
        | Kind::Number
        | Kind::StringLiteral
        | Kind::InterpolatedStringLiteral
        | Kind::AutoquotedBareword
        | Kind::HeredocToken
        | Kind::QuotedRegexp
        | Kind::AnonymousArrayExpression
        | Kind::AnonymousHashExpression
        | Kind::AnonymousSubroutineExpression
        | Kind::AnonymousMethodExpression
        | Kind::Glob
        | Kind::UnaryExpression
        | Kind::LogicalNotExpression
        | Kind::PreincExpression
        | Kind::PostincExpression
        | Kind::EqualityExpression
        | Kind::RelationalExpression
        | Kind::SubstitutionRegexp
        | Kind::TransliterationExpression
        | Kind::UndefExpression => One,
        Kind::SliceExpression | Kind::AnonymousSliceExpression if picks_one(node) => One,
        // `\(@a)` takes a reference to each value the group gives.
        Kind::RefgenExpression => match node.elements().next() {
            Some(operand) if is_list_literal(operand) => List,
            _ => One,
        },
        Kind::BinaryExpression | Kind::LowprecLogicalExpression => match operator_token(node) {
            // The right side is read where the whole is, so it gives what
            // the whole gives when the left side does not decide.
            Some("||" | "//" | "&&" | "or" | "and") => of(node.field(Field::Right)),
            // A match gives its captures; the other pattern operators one
            // value.
            Some("=~") => match node.field(Field::Right).map(|r| r.kind_of()) {
                Some(Kind::SubstitutionRegexp | Kind::TransliterationExpression) => One,
                _ => List,
            },
            Some("!~") => One,
            _ if makes_a_list(node) => List,
            _ => One,
        },
        Kind::ConditionalExpression => {
            either(of(node.field(Field::Consequent)), of(node.field(Field::Alternative)))
        }
        Kind::AssignmentExpression => {
            of(node.field(Field::Left))
        }
        Kind::VariableDeclaration => {
            of(node.field(Field::Variable))
        }
        Kind::FunctionCallExpression
        | Kind::AmbiguousFunctionCallExpression
        | Kind::Func0opCallExpression
        | Kind::Func1opCallExpression => builtin(node).unwrap_or(Call),
        // A word that is no string calls the sub it names, a constant above
        // all, which may give any number of values.
        Kind::MethodCallExpression | Kind::CoderefCallExpression | Kind::Bareword => Call,
        _ => List,
    }
}

