//! The constant-fold table: the literals a name holds (strings, or one
//! callable or hash as written), keyed by what the name resolves to rather than
//! how it is spelled: `my $m` in two subs, `our @ISA` in two packages, and
//! `use constant M` in two packages are distinct entries. Reads are
//! positional (the latest write reaching the read), so a post-walk
//! reader sees the value its own site saw, not the walk's last write.
//!
//! Interim: the value lane (`docs/prompt-cfg-tier.md`, `Place` +
//! `JoinFold`) replaces this table. Until then a read sees the latest
//! write in source order, with no branch or loop joins.

use super::*;
use crate::cst::LiteralShape;
use crate::model::file_analysis::{Binding, StringPattern};
use crate::model::witnesses::ReadPoint;
use crate::model::conventions::{name_match_key, split_qualified, split_qualified_var, PERL_SPELLINGS};

/// What a write folds to: the literal values written into the name.
pub(super) enum Folded<'a> {
    /// The strings the name may hold (one per iteration for a loop binding).
    Strings(Vec<KnownText>),
    /// Strings with a part the source does not fix (`"$dir/web-lib.pl"`).
    /// No reader of `Strings` sees one.
    Partial(Vec<StringPattern>),
    /// The one callable written into it, as written: `sub {...}` or
    /// `\&name`. A reader takes it as if written at the read.
    Callable(Node<'a>),
    /// A write into a hash, as written, by its own name (`%h`) or through
    /// the scalar that refers to it.
    Table(super::name_lists::TableWrite<'a>),
    /// The expression whose truth it has: a test (`my $ok = ref $x`), or a
    /// `grep` whose count a scalar or an array is true by.
    Test(Node<'a>),
}

struct Write<'a> {
    at: Point,
    /// `None`: a write the fold can't name.
    value: Option<Folded<'a>>,
    /// Rename provenance for a scalar bound to exactly one string literal
    /// (`my $m = 'process'`): the literal's content span, stamped as
    /// `Ref.folded_from` on calls folded through it (rule #9).
    source: Option<Span>,
    /// A loop's binding: each value is one iteration, not one of the
    /// values the name may hold at once.
    iterates: bool,
}

#[derive(Default)]
pub(super) struct ConstTable<'a> {
    writes: std::collections::HashMap<Binding, Vec<Write<'a>>>,
    /// Base spellings that ever held a value. A read of any other name
    /// answers `None` without resolving its key, which keeps the scope
    /// lookup off the common miss (`$self`, `$class`, …).
    written: std::collections::HashSet<String>,
    /// One iteration of a loop binding, for a read that has to see the
    /// iterations one at a time (`Builder::per_iteration`).
    pinned: Option<(Binding, KnownText)>,
}

impl<'a> ConstTable<'a> {
    /// The write a read at `at` sees: the latest reaching it, ties to the
    /// later write.
    fn visible(&self, key: &Binding, at: ReadPoint) -> Option<&Write<'a>> {
        self.writes
            .get(key)?
            .iter()
            .filter(|w| at.reaches(w.at))
            .fold(None, |best: Option<&Write<'a>>, w| match best {
                Some(b) if b.at > w.at => Some(b),
                _ => Some(w),
            })
    }
}

impl<'a> Builder<'a> {
    /// `name` as written at `at`, from any phase: the scope is found by
    /// position.
    fn const_key(&self, name: &str, at: Point) -> Binding {
        self.binding_key_in(name, at, self.scope_at_point(at))
    }

    /// `name` as written at `at` during the walk, where the scope in force
    /// is in hand.
    pub(super) fn binding_key_here(&self, name: &str, at: Point) -> Binding {
        // A pass after the walk has no scope stack: the name binds in the
        // scope it is written in.
        let scope = self.scope_stack.last().copied().unwrap_or_else(|| self.scope_at_point(at));
        self.binding_key_in(name, at, scope)
    }

    /// Resolve a name as written at `at` in `scope`. A sigiled unqualified
    /// name binds to the innermost declaration visible there, by the rule
    /// `resolve_variable_refs` applies post-walk; an `our` declaration, an
    /// undeclared name, a qualified name and a bareword constant are
    /// package entries.
    pub(super) fn binding_key_in(&self, name: &str, at: Point, scope: ScopeId) -> Binding {
        if let Some((pkg, base)) = split_qualified_var(name, &PERL_SPELLINGS) {
            return Binding::Package(pkg.to_string(), base);
        }
        if let (Some(pkg), base) = split_qualified(name, &PERL_SPELLINGS) {
            return Binding::Package(PERL_SPELLINGS.qualifier_package(pkg).to_string(), base.to_string());
        }
        let use_pkg = self.package_at_pos(at);
        if name.starts_with(|c| PERL_SPELLINGS.is_sigil(c)) {
            // `@_` cannot be declared; a symbol for it is a mention.
            if crate::model::conventions::is_argument_array(name) {
                return crate::model::file_analysis::unbound_variable(&self.scopes, name, use_pkg.unwrap_or("main"), scope).0;
            }
            if let Some(sym) = self.visible_variable_decl(name, at, scope, use_pkg) {
                let sym = &self.symbols[sym.0 as usize];
                return match super::fold::our_gate(sym) {
                    Some(pkg) => Binding::Package(pkg.to_string(), name.to_string()),
                    None => Binding::Lexical(sym.id),
                };
            }
            return crate::model::file_analysis::unbound_variable(&self.scopes, name, use_pkg.unwrap_or("main"), scope).0;
        }
        Binding::Package(use_pkg.unwrap_or("main").to_string(), name.to_string())
    }

    /// The declaration a use of `name` at `at` binds to, of those the walk
    /// has reached, or the one whose statement `at` opens.
    fn visible_variable_decl(&self, name: &str, at: Point, scope: ScopeId, use_pkg: Option<&str>) -> Option<SymbolId> {
        use crate::model::file_analysis::{variable_use, FieldsSeen, VariableUse};
        let chain = crate::model::file_analysis::lookup_chain(&self.scopes, scope);
        let opened = |scope| self.symbols.variable_opened_at(name, scope, at, use_pkg.unwrap_or("main"));
        if let Some(id) = chain.scopes().find_map(opened) {
            return Some(id);
        }
        match variable_use(name, at, chain, use_pkg, &PERL_SPELLINGS, &self.symbols, FieldsSeen::AsDeclared) {
            VariableUse::Declared(id) => Some(id),
            VariableUse::Global { .. } | VariableUse::GatedOur => None,
        }
    }

    /// The write `read` sees: one reaching its site, which skips the
    /// statement a modifier's condition is evaluated before.
    fn visible_constant(&self, name: &str, read: Node<'a>) -> Option<&Write<'a>> {
        if !self.consts.written.contains(&name_match_key(name, &PERL_SPELLINGS)) {
            return None;
        }
        let at = self.read_point_of(read);
        self.consts.visible(&self.const_key(name, at.at), at)
    }

    /// The constant string values `name` holds where `read` is.
    pub(super) fn resolve_constant_strings(&self, name: &str, read: Node<'a>) -> Option<Vec<KnownText>> {
        if let Some((key, value)) = &self.consts.pinned {
            if self.consts.written.contains(&name_match_key(name, &PERL_SPELLINGS))
                && self.const_key(name, read.start_position()) == *key
            {
                return Some(vec![value.clone()]);
            }
        }
        match self.visible_constant(name, read)?.value.as_ref()? {
            Folded::Strings(values) => Some(values.clone()),
            Folded::Partial(_) | Folded::Callable(_) | Folded::Test(_) | Folded::Table(_) => None,
        }
    }

    /// The callable `name` holds where `read` is, as it was written
    /// (`my $h = sub {...}; get '/x' => $h` reads the `sub {...}`).
    pub(super) fn resolve_constant_callable(&self, name: &str, read: Node<'a>) -> Option<Node<'a>> {
        match self.visible_constant(name, read)?.value.as_ref()? {
            Folded::Callable(node) => Some(*node),
            Folded::Strings(_) | Folded::Partial(_) | Folded::Test(_) | Folded::Table(_) => None,
        }
    }

    /// The test `name` holds the outcome of where `read` is, as written. The
    /// table sees no branches: the reader checks that nothing else could
    /// have written the name (`Builder::held_test`).
    pub(super) fn resolve_constant_test(&self, name: &str, read: Node<'a>) -> Option<Node<'a>> {
        match self.visible_constant(name, read)?.value.as_ref()? {
            Folded::Test(node) => Some(*node),
            Folded::Strings(_) | Folded::Partial(_) | Folded::Callable(_) | Folded::Table(_) => None,
        }
    }

    /// The strings `name` may hold where `read` is, each as far as the source
    /// fixes it: one gap for a name the fold knows nothing about.
    pub(super) fn resolve_string_patterns(&self, name: &str, read: Node<'a>) -> Vec<StringPattern> {
        if let Some(values) = self.resolve_constant_strings(name, read) {
            return values.iter().map(StringPattern::from).collect();
        }
        match self.visible_constant(name, read).and_then(|w| w.value.as_ref()) {
            Some(Folded::Partial(patterns)) => patterns.clone(),
            _ => vec![StringPattern::gap()],
        }
    }

    /// The strings `expr` may spell, each as far as the source fixes it, one
    /// for each way the names in it may be set.
    pub(super) fn string_patterns(&self, expr: Node<'a>) -> Vec<StringPattern> {
        Choices::every(|choices| self.pattern_in(expr, choices))
    }

    /// The string `expr` is under `choices`. THE reader of a string
    /// expression: literals, interpolation, `.`-concatenation, a choice between
    /// two strings, and names the fold knows; anything else is a gap.
    pub(super) fn pattern_in(&self, expr: Node<'a>, choices: &mut Choices) -> StringPattern {
        let text = |known: Option<KnownText>| known.as_ref().map_or_else(StringPattern::gap, StringPattern::from);
        match (crate::cst::literal_shape(expr), expr.kind_of()) {
            (Some(LiteralShape::Str), _) => crate::cst::spelled(expr, self.source, &mut |part| self.scalar_in(part, choices)),
            (Some(LiteralShape::List), _) => {
                crate::cst::nth_element(expr, 0).map_or_else(StringPattern::gap, |first| self.pattern_in(first, choices))
            }
            // A fat comma's key is its text, whatever constant shares its name.
            (None, Kind::AutoquotedBareword) => text(KnownText::word(expr, self.source)),
            (None, Kind::BinaryExpression) if crate::cst::is_concat(expr) => {
                let mut side = |side| expr.field(side).map_or_else(StringPattern::gap, |o| self.pattern_in(o, choices));
                let head = side(Field::Left);
                head.then(&side(Field::Right))
            }
            (None, Kind::Scalar) => self.scalar_in(expr, choices),
            (None, Kind::Func0opCallExpression) => text(self.token_class(expr).map(KnownText::package)),
            (None, Kind::Array | Kind::Hash | Kind::Bareword) => {
                let name = expr.utf8_text(self.source).unwrap_or_default();
                choices.pick(name, || self.resolve_string_patterns(name, expr))
            }
            _ => match crate::cst::chosen_operands(expr) {
                Some(either) => choices.pick_at(expr, || {
                    let mut values: Vec<_> = either.into_iter().flat_map(|side| self.string_patterns(side)).collect();
                    values.sort_unstable();
                    values.dedup();
                    values
                }),
                None => self.path_made(expr, choices).unwrap_or_else(StringPattern::gap),
            },
        }
    }

    /// Which path `call` gives, where it calls a library's path function
    /// (`path_functions()`).
    pub(super) fn path_maker(&self, call: Node<'a>) -> Option<crate::build::plugin::PathMade> {
        match crate::cst::MethodCall::cast(call) {
            Some(method) => {
                let class = method.invocant().filter(|i| i.is(Kind::Bareword))?.utf8_text(self.source).ok()?;
                self.plugins.path_function(class, method.method()?.utf8_text(self.source).ok()?)
            }
            None => {
                let (module, name) = self.library_callee(crate::cst::callee_word(call, self.source)?, call.start_position())?;
                self.plugins.path_function(module, name)
            }
        }
    }

    fn path_made(&self, call: Node<'a>, choices: &mut Choices) -> Option<StringPattern> {
        let made = self.path_maker(call)?;
        let mut part = |node| self.pattern_in(node, choices);
        Some(match made {
            crate::build::plugin::PathMade::Joined => {
                StringPattern::joined_path(&crate::cst::call_args(call).into_iter().map(part).collect::<Vec<_>>())
            }
            crate::build::plugin::PathMade::Absolute => crate::cst::call_arg(call, 0).map(&mut part)?.absolute_path(),
        })
    }

    fn scalar_in(&self, scalar: Node<'a>, choices: &mut Choices) -> StringPattern {
        match self.scalar_name(scalar).filter(|_| scalar.is(Kind::Scalar)) {
            Some(name) => choices.pick(&name, || self.resolve_string_patterns(&name, scalar)),
            None => StringPattern::gap(),
        }
    }

    /// The constant strings a scalar holds where it is read, however it is
    /// braced.
    pub(super) fn scalar_strings(&self, scalar: Node<'a>) -> Vec<KnownText> {
        self.scalar_name(scalar).and_then(|name| self.resolve_constant_strings(&name, scalar)).unwrap_or_default()
    }

    /// A scalar as the fold keys it: `${name}` is `$name`. `None` for a
    /// dereference, which names no variable.
    fn scalar_name(&self, scalar: Node<'a>) -> Option<String> {
        let name = crate::cst::varname_child(scalar).filter(|n| n.named().next().is_none())?;
        name.utf8_text(self.source).ok().filter(|n| !n.is_empty()).map(|n| format!("${n}"))
    }

    /// `read` evaluated once per iteration of the innermost loop binding in
    /// force at `at`: `*{"P::$_"} = \&$_ for qw(a b)` pairs `P::a` with `a`,
    /// where folding each side over the whole list loses which goes with
    /// which. Without a loop binding, `read` runs once.
    pub(super) fn per_iteration<T>(&mut self, at: Node<'a>, mut read: impl FnMut(&Self) -> T) -> Vec<T> {
        let point = self.read_point_of(at);
        let innermost = self
            .consts
            .writes
            .iter()
            .filter_map(|(key, _)| Some((key, self.consts.visible(key, point)?)))
            .filter_map(|(key, w)| match &w.value {
                Some(Folded::Strings(values)) if w.iterates => Some((key, w.at, values)),
                _ => None,
            })
            .max_by_key(|(_, at, _)| *at)
            .map(|(key, _, values)| (key.clone(), values.clone()));
        let Some((key, values)) = innermost else { return vec![read(self)] };
        let out = values
            .into_iter()
            .map(|v| {
                self.consts.pinned = Some((key.clone(), v));
                read(self)
            })
            .collect();
        self.consts.pinned = None;
        out
    }

    /// The callable `value` passes, as written: `sub {...}` or `\&name`
    /// itself, or the one a scalar holds by constant fold.
    pub(super) fn passed_callable(&self, value: Node<'a>) -> Option<Node<'a>> {
        if crate::cst::is_written_callable(value) {
            return Some(value);
        }
        if value.is(Kind::Scalar) {
            return self.resolve_constant_callable(value.utf8_text(self.source).ok()?, value);
        }
        None
    }

    /// The source literal of a single-literal fold of `name` where `read` is.
    pub(super) fn constant_string_source(&self, name: &str, read: Node<'a>) -> Option<Span> {
        self.visible_constant(name, read)?.source
    }

    /// The one write: after `write` (the node the write belongs to), `name`
    /// folds to `values`. `None` (or an empty list) is a write the fold
    /// can't name, which clears it.
    pub(super) fn write_constant(&mut self, name: &str, write: Node<'_>, values: Option<Vec<KnownText>>) {
        self.push_constant(name, write.end_position(), values.map(Folded::Strings), None, false);
    }

    /// `write` does `edit` to the hash `name`.
    pub(super) fn write_table(&mut self, name: &str, write: Node<'_>, edit: super::name_lists::TableWrite<'a>) {
        self.push_constant(name, write.end_position(), Some(Folded::Table(edit)), None, false);
    }

    /// What was written into the hash `name` before `read`: the last write
    /// of all of it and the edits since.
    pub(super) fn table_writes(&self, name: &str, read: Node<'a>) -> Vec<super::name_lists::TableWrite<'a>> {
        if !self.consts.written.contains(&name_match_key(name, &PERL_SPELLINGS)) {
            return vec![];
        }
        let at = self.read_point_of(read);
        let mut writes: Vec<_> = self
            .consts
            .writes
            .get(&self.const_key(name, at.at))
            .into_iter()
            .flatten()
            .filter(|w| at.reaches(w.at))
            .map(|w| match w.value {
                Some(Folded::Table(edit)) => (w.at, Some(edit)),
                _ => (w.at, None),
            })
            .collect();
        writes.sort_by_key(|(at, _)| *at);
        // A write that is no table edit leaves nothing to read (`$h = f()`).
        let whole = writes.iter().rposition(|(_, edit)| matches!(edit, None | Some(super::name_lists::TableWrite::Whole(_))));
        writes.into_iter().skip(whole.unwrap_or(0)).filter_map(|(_, edit)| edit).collect()
    }

    /// After `write`, `name` holds `callable` (an anonymous sub or `\&name`).
    pub(super) fn write_constant_callable(&mut self, name: &str, write: Node<'_>, callable: Node<'a>) {
        self.push_constant(name, write.end_position(), Some(Folded::Callable(callable)), None, false);
    }

    /// After `write`, `name` is true where `test` held.
    pub(super) fn write_constant_test(&mut self, name: &str, write: Node<'_>, test: Node<'a>) {
        self.push_constant(name, write.end_position(), Some(Folded::Test(test)), None, false);
    }

    /// A loop's binding of `name`, one value per iteration, from `at` (where
    /// its body starts).
    pub(super) fn write_iteration(&mut self, name: &str, at: Point, values: Vec<KnownText>) {
        self.push_constant(name, at, Some(Folded::Strings(values)), None, true);
    }

    /// After `write`, `name` holds one of `patterns`: strings the source
    /// fixes only in part.
    pub(super) fn write_partial_strings(&mut self, name: &str, write: Node<'_>, patterns: Vec<StringPattern>) {
        self.push_constant(name, write.end_position(), Some(Folded::Partial(patterns)), None, false);
    }

    /// `write_constant` for a scalar bound to exactly one string literal,
    /// keeping the literal's span for rename.
    pub(super) fn write_constant_literal(&mut self, name: &str, write: Node<'_>, value: KnownText, source: Span) {
        self.push_constant(name, write.end_position(), Some(Folded::Strings(vec![value])), Some(source), false);
    }

    /// Bind the topic `$_` to `values` for the extent of `node`; the outer
    /// topic resumes at its end.
    pub(super) fn with_topic(&mut self, node: Node<'a>, values: Vec<KnownText>) {
        let outer = self.resolve_constant_strings("$_", node);
        self.push_constant("$_", node.start_position(), Some(Folded::Strings(values)), None, true);
        self.push_constant("$_", node.end_position(), outer.map(Folded::Strings), None, false);
    }

    fn push_constant(&mut self, name: &str, at: Point, value: Option<Folded<'a>>, source: Option<Span>, iterates: bool) {
        let value = value.filter(|v| !matches!(v, Folded::Strings(s) if s.is_empty()));
        let spelling = name_match_key(name, &PERL_SPELLINGS);
        if value.is_some() {
            self.consts.written.insert(spelling);
        } else if !self.consts.written.contains(&spelling) {
            // Clearing a name that never held a value changes no read.
            return;
        }
        let key = self.const_key(name, at);
        self.consts.writes.entry(key).or_default().push(Write { at, value, source, iterates });
    }
}
