//! The reparse phase for Perl prototypes (`docs/adr/reparse-stratification.md`).
//!
//! A parenless call takes every element to its right unless its callee's
//! prototype says it is a named unary operator, and the grammar cannot see
//! a prototype. So the first parse reads `isa => ArrayRef[Str], default => 1`
//! as `ArrayRef([Str], default => 1)`. This plans the parentheses the
//! prototypes imply, parses the text with them in, and edits them back out
//! of the tree: every node of the corrected tree then sits at its position
//! in the file as written, and the parentheses are zero-width tokens. No
//! reader maps a span.

use std::collections::{HashMap, HashSet};
use tree_sitter::{InputEdit, Node, Parser, Point, Tree};

use crate::build::plugin::{PluginRegistry, StubSub};
use crate::cst::perl::{Field, Kind};
use crate::cst::NodeExt;
use crate::model::conventions::{prototype_is_unary, prototype_slots, prototype_takes_block, takes_by_reference, PrototypeSlot, PERL_SEP};

/// What the pre-walk pass collects for the plan: the prototypes the file
/// declares, the modules it uses, and its parenless calls.
#[derive(Default)]
pub(super) struct PrototypeSurvey<'t> {
    /// Each declared sub: what its prototype makes of a parenless call, by
    /// the attribute (`:prototype($)`) and by the parentheses after the
    /// name (`sub f($)`)
    /// where the grammar read them as a prototype. Whether `signatures` is
    /// on there is the grammar's call: the feature mostly arrives through a
    /// module that re-imports it, which no `use` line in the file names.
    declared: HashMap<&'t str, Declared<'t>>,
    modules: HashSet<&'t str>,
    calls: Vec<Node<'t>>,
    /// Its calls with parentheses: they say where the arguments end, and a
    /// prototype still says which are passed by reference.
    closed_calls: Vec<Node<'t>>,
    /// Its `try { … } catch { … }` statements: calls, where a module
    /// provides `try`. Each with the node written after it.
    tries: Vec<(Node<'t>, Option<Node<'t>>)>,
    /// Those of `tries` the visit has not left yet, innermost last.
    open_tries: Vec<usize>,
}

#[derive(Default, Clone, Copy)]
struct Declared<'t> {
    attribute: Option<Shape>,
    parens: Option<Shape>,
    /// The prototype, by whichever spelling, where one of its slots takes
    /// its argument by reference, and where the declaration starts: perl
    /// checks no call before it.
    by_reference: Option<(&'t str, usize)>,
}

impl<'t> Declared<'t> {
    fn references(&mut self, slots: &'t str, at: usize) {
        self.by_reference = takes_by_reference(slots).then_some((slots, at));
    }
}

/// How a sub states its prototype.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Spelled {
    /// `sub f(\@@) { … }`, where the grammar reads the parentheses as one.
    Parens,
    /// `sub f :prototype(\@@) { … }`.
    Attribute,
}

/// The prototypes the sub declared at `sub_node` states, the text between
/// the parentheses.
pub(super) fn declared_prototypes<'t>(sub_node: Node<'t>, src: &'t [u8]) -> Vec<(Spelled, &'t str)> {
    let parens = sub_node.elements().find(|c| c.is(Kind::Prototype)).and_then(|p| p.text(src));
    let parens = parens.map(|text| (Spelled::Parens, text.trim().trim_start_matches('(').trim_end_matches(')')));
    let attributes = sub_node.field(Field::Attributes).into_iter().flat_map(|l| l.elements()).filter(|a| a.field_text(Field::Name, src) == Some("prototype"));
    parens.into_iter().chain(attributes.map(|a| (Spelled::Attribute, a.field_text(Field::Value, src).unwrap_or_default()))).collect()
}

/// The subs a plugin's stub declares, or why `text` is no stub: it is made of
/// `package NAME;` lines and `sub NAME(PROTOTYPE);` declarations.
pub(crate) fn stub_subs(text: &str) -> Result<Vec<StubSub>, String> {
    let src = text.as_bytes();
    let tree = super::with_fragment_parser(|p| p.parse(src, None)).ok_or("it does not parse")?;
    let mut package: Option<&str> = None;
    let mut subs = Vec::new();
    for line in tree.root_node().elements() {
        let written = line.text(src).unwrap_or_default();
        let name = line.field_text(Field::Name, src);
        match line.kind_of() {
            _ if line.has_error() => return Err(format!("`{written}` is not Perl code")),
            Kind::PackageStatement if line.elements().count() == 1 => package = name,
            Kind::SubroutineDeclarationStatement if line.field(Field::Body).is_none() => {
                let package = package.ok_or_else(|| format!("`{written}` is in no package"))?;
                let (Some(name), [(_, prototype)]) = (name, &declared_prototypes(line, src)[..]) else {
                    return Err(format!("`{written}` states no prototype"));
                };
                subs.push(StubSub {
                    package: package.into(),
                    name: name.into(),
                    full_name: format!("{package}{PERL_SEP}{name}"),
                    prototype: prototype.to_string(),
                });
            }
            _ => return Err(format!("a stub holds `package NAME;` and `sub NAME(PROTOTYPE);`, not `{written}`")),
        }
    }
    match subs.is_empty() {
        true => Err("a stub declares no sub".into()),
        false => Ok(subs),
    }
}

/// What a prototype makes of a parenless call of its sub.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Shape {
    /// A named unary operator: one argument.
    Unary,
    /// A block first, read as an anonymous sub.
    Block,
    /// Nothing the reparse reads differently.
    Other,
}

impl Shape {
    fn of(proto: &str) -> Shape {
        match () {
            _ if prototype_is_unary(proto) => Shape::Unary,
            _ if prototype_takes_block(proto) => Shape::Block,
            _ => Shape::Other,
        }
    }
}

/// Byte offsets in the file, ascending, and the text put at each.
pub(super) type Insertions = Vec<(usize, &'static str)>;

impl<'t> PrototypeSurvey<'t> {
    /// Modules in force beside the file's own `use` lines: ones a plugin's
    /// `use` brought during the walk.
    pub(super) fn add_modules(&mut self, modules: &'t [String]) {
        self.modules.extend(modules.iter().map(String::as_str));
    }

    /// Every node of the file, each before its children.
    pub(super) fn visit(&mut self, n: Node<'t>, src: &'t [u8]) {
        while let Some(&i) = self.open_tries.last().filter(|i| !n.is_extra() && self.tries[**i].0.end_byte() <= n.start_byte()) {
            self.tries[i].1 = Some(n);
            self.open_tries.pop();
        }
        match n.kind_of() {
            Kind::AmbiguousFunctionCallExpression => self.calls.push(n),
            Kind::FunctionCallExpression => self.closed_calls.push(n),
            Kind::TryStatement => {
                self.open_tries.push(self.tries.len());
                self.tries.push((n, None));
            }
            Kind::SubroutineDeclarationStatement => {
                let Some(name) = n.field_text(Field::Name, src) else { return };
                let d = self.declared.entry(name).or_default();
                for (spelled, slots) in declared_prototypes(n, src) {
                    let shape = Some(Shape::of(slots));
                    match spelled {
                        Spelled::Parens => d.parens = shape,
                        Spelled::Attribute => d.attribute = shape,
                    }
                    d.references(slots, n.start_byte());
                }
            }
            Kind::UseStatement => {
                if let Some(module) = n.field_text(Field::Module, src) {
                    self.modules.insert(module);
                }
            }
            _ => {}
        }
    }

    /// The text the prototypes in force imply: parentheses around a unary
    /// call's argument, `sub` before a block-first call's block (with a
    /// comma past it when arguments follow), and `\` before an array, hash or
    /// scalar a slot takes by reference (`sub mypush(\@@)`: `mypush @l, 1`
    /// passes `\@l`); empty when no call reads differently with them.
    pub(super) fn plan(&self, src: &[u8], plugins: &PluginRegistry) -> Insertions {
        if self.calls.is_empty() && self.closed_calls.is_empty() && self.tries.is_empty() {
            return Vec::new();
        }
        // TODO(cross-file-prototypes), owner: the whole-program epic. A unary
        // prototype another file's SOURCE declares (`sub isaFilename($)` in a
        // module this file uses) belongs in this set too: the sub's prototype
        // is a fact on its symbol, projected on the Surface, and a file that
        // uses the declaring module reads it here unless it declares the name
        // itself. That makes a file's parse a function of its dependencies'
        // facts, so the engine has to rebuild a consumer when the fact lands
        // or moves and stamp a stored analysis by the facts it was built with.
        // A module's stubbed subs, unless the file declares the name. One
        // called by its full name (`AE::cv { … }`) says its package itself,
        // whichever `use` loaded it.
        let shaped = |shape: Shape| -> HashSet<&str> {
            let mut names: HashSet<&str> = plugins
                .stub_subs()
                .filter(|s| Shape::of(&s.prototype) == shape)
                .flat_map(|s| {
                    let used = self.modules.contains(s.package.as_str());
                    [Some(s.full_name.as_str()), used.then_some(s.name.as_str())]
                })
                .flatten()
                .filter(|name| !self.declared.contains_key(name))
                .collect();
            names.extend(self.declared.iter().filter(|(_, d)| d.attribute.or(d.parens) == Some(shape)).map(|(n, _)| *n));
            names
        };
        let (unary, block) = (shaped(Shape::Unary), shaped(Shape::Block));
        let mut out: Insertions = Vec::new();
        for call in self.calls.iter().chain(&self.closed_calls) {
            let Some(d) = call.field_text(Field::Function, src).and_then(|name| self.declared.get(name)) else { continue };
            let Some((slots, _)) = d.by_reference.filter(|(_, at)| *at < call.start_byte()) else { continue };
            // A block written before the arguments fills the first slot.
            let filled = call.elements().any(|c| c.is(Kind::IndirectObject)) as usize;
            for (arg, slot) in crate::cst::call_args(*call).into_iter().zip(prototype_slots(slots).into_iter().skip(filled)) {
                let referenced = match slot {
                    PrototypeSlot::Rest => break,
                    PrototypeSlot::Value => false,
                    PrototypeSlot::Reference => crate::cst::whole_container(arg).is_some() || arg.is(Kind::Scalar),
                    PrototypeSlot::ContainerReference => crate::cst::whole_container(arg).is_some(),
                };
                if referenced {
                    out.push((arg.start_byte(), "\\"));
                }
            }
        }
        for (tried, after) in &self.tries {
            plan_try(*tried, *after, src, &block, &mut out);
        }
        for call in &self.calls {
            if let Some((body, more)) = block_argument(*call, src, &block) {
                out.push((body.start_byte(), "sub "));
                if more {
                    out.push((body.end_byte(), ","));
                }
                continue;
            }
            let Some(operand) = operand(*call, src, &unary) else { continue };
            let Some(callee) = call.field(Field::Function) else { continue };
            let end = effective_end(operand, src, &unary);
            // Nothing swallowed: `f $x;` already reads as `f($x)`.
            if end == call.end_byte() {
                continue;
            }
            out.push((callee.end_byte(), "("));
            out.push((end, ")"));
        }
        // At one offset a close comes before an open.
        out.sort_by_key(|(at, text)| (*at, match *text {
            "\\" => 2,
            "(" | "sub " | PERL_SEP => 1,
            _ => 0,
        }));
        out
    }
}

/// The block a block-first callee's parenless call starts its arguments
/// with, and whether arguments follow it. The grammar, not knowing the
/// prototype, reads it as an anonymous hash (`lives { … }`) or, with
/// arguments after it, as an indirect object (`try_ok { … } 'name'`).
fn block_argument<'t>(call: Node<'t>, src: &[u8], block: &HashSet<&str>) -> Option<(Node<'t>, bool)> {
    if !block.contains(call.field_text(Field::Function, src)?) {
        return None;
    }
    if let Some(object) = call.elements().find(|c| c.is(Kind::IndirectObject)) {
        // The braces are the object's own when what they hold reads as
        // statements (`lives { return; … }`), else a block inside it.
        let body = match object.elements().find(|c| c.is(Kind::Block)) {
            Some(block) => block,
            None => Some(object).filter(|o| src.get(o.start_byte()) == Some(&b'{'))?,
        };
        return Some((body, call.field(Field::Arguments).is_some()));
    }
    let args = call.field(Field::Arguments)?;
    args.is(Kind::AnonymousHashExpression).then_some((args, false))
}

/// A `try` a module provides (`use Try::Tiny`, `use Error ':try'`) is a call
/// given anonymous subs: each block has an `@_` of its own, and a `return`
/// in it leaves the block. The grammar reads the word as Perl's own `try`
/// statement, so `::` before it makes it a name, and the clauses after it are
/// its later arguments: `::try sub { … }, catch sub { … };`. A `catch ($e)`
/// is the language's own form, which these modules do not have.
fn plan_try(tried: Node<'_>, after: Option<Node<'_>>, src: &[u8], block: &HashSet<&str>, out: &mut Insertions) {
    if !block.contains("try") || tried.field(Field::CatchExpr).is_some() {
        return;
    }
    let bodies: Vec<Node<'_>> =
        [Field::TryBlock, Field::CatchBlock, Field::FinallyBlock].into_iter().filter_map(|f| tried.field(f)).collect();
    out.push((tried.start_byte(), PERL_SEP));
    for (i, body) in bodies.iter().enumerate() {
        out.push((body.start_byte(), "sub "));
        if i + 1 < bodies.len() || after.is_some_and(|n| is_clause(n, src, block)) {
            out.push((body.end_byte(), ","));
        }
    }
}

/// Whether what follows a `try` statement is a clause the grammar left out of
/// it: a second `catch E with { … }`, an `otherwise { … }`.
fn is_clause(after: Node<'_>, src: &[u8], block: &HashSet<&str>) -> bool {
    Some(after)
        .filter(|n| n.is(Kind::ExpressionStatement))
        .and_then(|statement| crate::cst::nth_element(statement, 0))
        .filter(|call| call.is(Kind::AmbiguousFunctionCallExpression))
        .and_then(|call| call.field_text(Field::Function, src))
        .is_some_and(|name| name == "catch" || block.contains(name))
}

/// The one argument a unary callee takes: the first element, cut down its
/// left side past every operator that binds looser than a named unary
/// operator (`f $x < 3` is `f($x) < 3`; `ArrayRef[Str] | Undef` is
/// `ArrayRef([Str]) | Undef`).
fn operand<'t>(call: Node<'t>, src: &[u8], unary: &HashSet<&str>) -> Option<Node<'t>> {
    let callee = call.field_text(Field::Function, src)?;
    if !unary.contains(callee) {
        return None;
    }
    let args = call.field(Field::Arguments)?;
    let mut operand = if args.is(Kind::ListExpression) { crate::cst::nth_element(args, 0)? } else { args };
    loop {
        let left = match operand.kind_of() {
            Kind::RelationalExpression | Kind::EqualityExpression | Kind::AssignmentExpression => {
                operand.field(Field::Left)
            }
            Kind::ConditionalExpression => operand.field(Field::Condition),
            Kind::BinaryExpression => operand
                .field_text(Field::Operator, src)
                .is_some_and(|o| matches!(o, "|" | "&" | "^" | "&&" | "||" | "//" | ".." | "..."))
                .then(|| operand.field(Field::Left))
                .flatten(),
            _ => None,
        };
        match left {
            Some(left) => operand = left,
            None => return Some(operand),
        }
    }
}

/// Where `node` ends once the unary calls on its right edge give back what
/// they swallowed.
fn effective_end(node: Node<'_>, src: &[u8], unary: &HashSet<&str>) -> usize {
    if node.is(Kind::AmbiguousFunctionCallExpression) {
        if let Some(operand) = operand(node, src, unary) {
            return effective_end(operand, src, unary);
        }
    }
    match node.elements().last() {
        Some(last) if last.end_byte() == node.end_byte() => effective_end(last, src, unary),
        _ => node.end_byte(),
    }
}

/// `src` parsed with `ins` in it, reusing `first`, and read in `src`'s own
/// coordinates. `None` when the text is not UTF-8 or the parser gives up.
pub(super) fn parse_with_insertions(parser: &mut Parser, src: &[u8], ins: &Insertions, first: &Tree) -> Option<Tree> {
    let src = std::str::from_utf8(src).ok()?;
    let mut text = String::with_capacity(src.len() + ins.len());
    // Each insertion's start in the transformed text, with its point: one
    // pass over the text for all of them.
    let mut sites: Vec<(usize, usize, Point)> = Vec::with_capacity(ins.len());
    let (mut prev, mut row, mut line_start) = (0usize, 0usize, 0usize);
    for (at, s) in ins {
        let base = text.len();
        let gap = &src[prev..*at];
        if let Some(i) = gap.rfind('\n') {
            row += gap.bytes().filter(|b| *b == b'\n').count();
            line_start = base + i + 1;
        }
        text.push_str(gap);
        let start = text.len();
        sites.push((start, s.len(), Point { row, column: start - line_start }));
        text.push_str(s);
        prev = *at;
    }
    text.push_str(&src[prev..]);

    let mut old = first.clone();
    for (start, len, p) in &sites {
        old.edit(&InputEdit {
            start_byte: *start,
            old_end_byte: *start,
            new_end_byte: start + len,
            start_position: *p,
            old_end_position: *p,
            new_end_position: Point { row: p.row, column: p.column + len },
        });
    }
    let mut tree = parser.parse(&text, Some(&old))?;
    // Last first, so the earlier offsets still hold.
    for (start, len, p) in sites.into_iter().rev() {
        tree.edit(&InputEdit {
            start_byte: start,
            old_end_byte: start + len,
            new_end_byte: start,
            start_position: p,
            old_end_position: Point { row: p.row, column: p.column + len },
            new_end_position: p,
        });
    }
    Some(tree)
}

#[cfg(test)]
#[path = "prototypes_tests.rs"]
mod tests;
