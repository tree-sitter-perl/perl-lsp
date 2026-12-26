//! Cursor context detection — all on-demand tree walking lives here.
//!
//! Rule: if it touches the tree, it goes in this module.
//! FileAnalysis handles resolution via table lookups; this module
//! figures out *what* the user is doing at the cursor.

use std::collections::HashSet;
use tree_sitter::{Node, Point, Tree};

use crate::cst::{extract_call_name, is_callable_boundary, node_to_span, Field, Kind, NodeExt};
use crate::model::conventions::{jump_reach, parent_pragma, JumpReach, RuntimeVocabulary, PERL_CONVENTIONS, PERL_SPELLINGS};
use crate::model::file_analysis::{object_of, CrossFileLookup, FileAnalysis, InferredType, Span};
use crate::model::witnesses::ArgCount;

// ---- Types ----

/// What the user is doing at the cursor position.
/// Detected from the text before the cursor (no tree needed).
#[derive(Debug, PartialEq)]
pub enum CursorContext {
    /// A sigil (`$`, `@`, `%`) and the name typed after it, if any (`$|`,
    /// `$va|`): variable completion, narrowed by `prefix`. `declaring` when
    /// the variable is a new lexical's name (`my $|`, `state ($a, $|`).
    /// `replaces` is what an accepted name stands in for, sigil and braces
    /// included, where it is a caret name (`$^|`, `${^MA|}`): a client's own
    /// idea of a word stops short of the caret.
    Variable { sigil: char, prefix: String, declaring: bool, replaces: Option<Span> },
    /// After `->` — method completion. Type is resolved when available.
    /// `invocant_start` is where the invocant is written: what it reads
    /// there, the cursor past it may not (`shift->`).
    Method { invocant_type: Option<InferredType>, invocant_text: String, invocant_start: Point },
    /// After `$var->{` or `$hash{` — hash key completion. Type is resolved when available.
    /// `held` is the owners of the keys the hash carries when it is the
    /// value another key holds (`$n->{next}{`): there the answer, even
    /// empty, since the variable's text names the level above.
    HashKey {
        owner_type: Option<InferredType>,
        var_text: String,
        source_sub: Option<String>,
        held: Option<crate::model::file_analysis::KeyOwners>,
    },
    /// On a `use`/`require` line — completing module name or import list.
    UseStatement {
        /// Module name typed so far (e.g. "Mojo::Ba" or "" if just "use ")
        module_prefix: String,
        /// If true, cursor is inside the import list (qw, parens, or bare string after module)
        in_import_list: bool,
        /// The fully typed module name (only set when in_import_list is true)
        module_name: Option<String>,
    },
    /// Where only a word of the runtime's own closed vocabulary can stand.
    RuntimeWord(RuntimeWordAt),
    /// In the import list of `use parent` or `use base`.
    Parent(ParentAt),
    /// After `next`, `last`, `redo` or `goto`, where it has labels to name,
    /// the nearest first.
    Jump { labels: Vec<String> },
    /// After a `Package::` qualifier outside a `use`/`require` line —
    /// completion offers subs from that package (and inherited from
    /// its parents), not the global workspace symbol flood.
    QualifiedPath {
        /// The package text before the trailing `::` (e.g.
        /// `"Mojo::Util"`, `"MathUtils"`).
        package: String,
    },
    /// No specific trigger — general completion.
    General,
}

/// A position one of the runtime's own words fills.
#[derive(Debug, PartialEq)]
pub struct RuntimeWordAt {
    pub vocabulary: RuntimeVocabulary,
    /// The word under the cursor, which an accepted one replaces. The words
    /// hold `:` and `.`, where a client's own idea of a word stops short.
    pub typed: Span,
    /// The word has to be written as a string here: `use feature |`.
    pub unquoted: bool,
}

/// A parent class being named in a pragma's import list.
#[derive(Debug, PartialEq)]
pub struct ParentAt {
    pub prefix: String,
    /// What an accepted name replaces, and whether it needs quotes, as in
    /// `RuntimeWordAt`.
    pub typed: Span,
    pub unquoted: bool,
    /// A package this file declares can be the parent, too.
    pub declared_here: bool,
    /// The pragma's flag, where it can still be written.
    pub flag: Option<&'static str>,
}

/// Context about a function/method call enclosing the cursor.
/// Everything computed from the tree so callers need zero tree access.
/// `Clone` so it rides `Slot::ArgPosition` (`cursor_slot.rs`) as `CalleeCtx`
/// without forcing every consumer to hold the original borrow.
#[derive(Debug, Clone)]
pub struct CallContext {
    /// Name of the function or method being called.
    pub name: String,
    /// Whether this is a method call (via `->`) vs a function call.
    pub is_method: bool,
    /// The invocant text (e.g. `$self`, `Calculator`) for method calls.
    pub invocant: Option<String>,
    /// Where that invocant is written (`invocant_point`).
    pub invocant_start: Option<Point>,
    /// Zero-based index of the active parameter (comma count before cursor).
    pub active_param: usize,
    /// Whether the cursor is at a key position in key => value pairs
    /// (even separator count = key, odd = value).
    pub at_key_position: bool,
    /// Keys already typed at the call site (barewords/strings before `=>`).
    pub used_keys: HashSet<String>,
    /// The first argument as a constant string when it folds to a literal.
    /// Used by string-dispatch signature help (`$x->emit('ready', CURSOR)`
    /// looks this up against HashKeyDefs to surface handler params). `None`
    /// when the first arg is a variable/expression.
    pub first_arg_string: Option<String>,
    /// Where the callee's name token starts, when the tree states one:
    /// what names the call's ref (`FileAnalysis::callee_at`).
    pub name_start: Option<Point>,
    /// Where the cursor sits among the call's written arguments.
    pub site: ArgSite,
}

impl CallContext {
    /// Where the invocant is read, for a cursor at `cursor`: at its own text,
    /// which the arguments behind it may since have moved past.
    pub fn invocant_point(&self, cursor: Point) -> Point {
        self.invocant_start.unwrap_or(cursor)
    }
}

/// A call as the tree states it: its name, whether it is a method call, the
/// invocant and where it is written, the arguments, where the name starts.
type CallParts<'a> = (String, bool, Option<(String, Point)>, Option<Node<'a>>, Option<Point>);

/// The text of `node` and where it starts.
fn written_at(node: Node, source: &[u8]) -> Option<(String, Point)> {
    Some((node.utf8_text(source).ok()?.to_string(), node.start_position()))
}

/// Where the cursor sits among a call's written arguments, read off the
/// tree so a consumer can place it against the callee's parameters.
#[derive(Debug, Clone, Default)]
pub struct ArgSite {
    /// The written argument the cursor is in, or the one it starts.
    pub place: usize,
    /// When that argument is a hash literal the cursor is inside: whether
    /// the cursor is at one of its keys, and the keys it already writes.
    pub hash: Option<(bool, HashSet<String>)>,
    /// Each written argument's key text, where it is one.
    pub keys: Vec<Option<String>>,
    /// Each written argument's span.
    pub spans: Vec<(Point, Point)>,
}

impl ArgSite {
    /// The site among the arguments after the one holding `at`
    /// (`emit(ready => |)` → the handler's own arguments); `None` when the
    /// cursor is not past it.
    pub fn after(&self, at: Point) -> Option<ArgSite> {
        let k = self.spans.iter().position(|&(s, e)| s <= at && at < e)?;
        if self.place <= k {
            return None;
        }
        Some(ArgSite {
            place: self.place - (k + 1),
            hash: self.hash.clone(),
            keys: self.keys[k + 1..].to_vec(),
            spans: self.spans[k + 1..].to_vec(),
        })
    }

    /// Whether the cursor is at a key of the names a callee collects after
    /// `offset` places, and the names already written there.
    pub fn named_key_after(&self, offset: usize) -> (bool, HashSet<String>) {
        let at_key = self.place >= offset && (self.place - offset) % 2 == 0;
        let used = self.keys.iter().skip(offset).step_by(2).flatten().cloned().collect();
        (at_key, used)
    }
}

/// The site among `elements`, the written arguments of a call or region.
fn arg_site(elements: &[Node], source: &[u8], point: Point) -> ArgSite {
    let place = elements.iter().take_while(|e| e.end_position() <= point).count();
    let hash = elements
        .get(place)
        .filter(|h| h.is(Kind::AnonymousHashExpression) && h.start_position() < point)
        .map(|h| {
            let body = crate::cst::literal_body(*h);
            let at_key = body.id() == h.id() || count_separators_before(body, point) % 2 == 0;
            (at_key, used_keys_in_pairs(*h, source, point))
        });
    ArgSite {
        place,
        hash,
        // The key the cursor is in is being typed, not already written.
        keys: elements
            .iter()
            .enumerate()
            .map(|(i, e)| if i == place && e.start_position() <= point { None } else { extract_key_text(*e, source) })
            .collect(),
        spans: elements.iter().map(|e| (e.start_position(), e.end_position())).collect(),
    }
}

/// The site inside the array literal at `span` (a dispatch's handler
/// arguments, `enqueue(mail => [|])`); `None` when the cursor is outside it.
pub fn arg_site_in_array(tree: &Tree, source: &[u8], span: (Point, Point), point: Point) -> Option<ArgSite> {
    if !(span.0 < point && point < span.1) {
        return None;
    }
    let array = tree.root_node().descendant_for_point_range(span.0, span.1)?;
    if !array.is(Kind::AnonymousArrayExpression) || array.start_position() != span.0 || array.end_position() != span.1 {
        return None;
    }
    let body = crate::cst::literal_body(array);
    let elements: Vec<Node> = if body.id() == array.id() {
        array.named().filter(|n| !n.is_extra()).collect()
    } else {
        crate::cst::list_elements(body)
    };
    Some(arg_site(&elements, source, point))
}

// ---- Cursor context detection (text-only, no tree) ----

/// Detect what the user is doing at the cursor from the text before cursor.
/// When `analysis` is provided, also tries to resolve invocant/owner types.
pub fn detect_cursor_context(
    source: &str,
    point: Point,
    analysis: Option<&FileAnalysis>,
    module_index: Option<&dyn CrossFileLookup>,
) -> CursorContext {
    let line = match source.lines().nth(point.row) {
        Some(l) => l,
        None => return CursorContext::General,
    };
    let before = if point.column <= line.len() {
        &line[..point.column]
    } else {
        line
    };
    let trimmed = before.trim_end();

    // Check for hash key completion: $hash{ or $self->{ (including mid-word: $var->{ho)
    {
        let check = strip_trailing_identifier(trimmed);
        if check.ends_with('{') {
            let prefix = check[..check.len() - 1].trim_end();
            // Arrow hash access: $var->{
            if prefix.ends_with("->") {
                let var_prefix = prefix[..prefix.len() - 2].trim_end();
                let var_text = extract_invocant_from_prefix(var_prefix);
                if !var_text.is_empty() {
                    let at = Point::new(point.row, var_prefix.len() - var_text.len());
                    let owner_type = resolve_text_invocant(var_text, at, analysis, module_index);
                    return CursorContext::HashKey {
                        owner_type,
                        var_text: var_text.to_string(),
                        source_sub: None,
                        held: None,
                    };
                }
            }
            // Direct hash access: $hash{. A lone sigil (`${`) names no hash:
            // it opens a braced variable name, the sigil trigger below.
            let var_text = extract_invocant_from_prefix(prefix);
            if var_text.len() > 1 && var_text.starts_with('$') {
                let owner_type = resolve_text_invocant(var_text, point, analysis, module_index);
                return CursorContext::HashKey {
                    owner_type,
                    var_text: var_text.to_string(),
                    source_sub: None,
                    held: None,
                };
            }
        }
    }

    // Check for -> (method completion), including mid-word: $p->mag
    {
        let check = strip_trailing_identifier(trimmed);
        if check.ends_with("->") {
            let prefix = check[..check.len() - 2].trim_end();
            let invocant = extract_invocant_from_prefix(prefix);
            if !invocant.is_empty() {
                let invocant_start = Point::new(point.row, prefix.len() - invocant.len());
                let invocant_type = resolve_text_invocant(invocant, invocant_start, analysis, module_index);
                return CursorContext::Method {
                    invocant_type,
                    invocant_text: invocant.to_string(),
                    invocant_start,
                };
            }
        }
    }

    // Check for `Package::` qualifier — completion narrows to that
    // package's subs. Mid-word also OK: `MathUtils::s` → strip the
    // trailing identifier and detect the `::`.
    {
        let check = strip_trailing_identifier(trimmed);
        if let Some(pkg_text) = check.strip_suffix(crate::model::conventions::PERL_SEP) {
            let pkg = extract_package_from_prefix(pkg_text);
            if is_perl_package_name(&pkg) {
                return CursorContext::QualifiedPath { package: pkg };
            }
        }
    }

    // A variable: a sigil, and the name typed right after it (`$va|`), or a
    // bare sigil (`$|`, or the braced name it opens, `${|`). A sigil glued
    // to a term before it (`$a%b`, `)%x`) is an operator, and the word its
    // operand.
    let word = &before[strip_trailing_identifier(before).len()..];
    if let Some(caret) = caret_variable(line, before.len(), word, point) {
        return caret;
    }
    let head = if word.is_empty() { trimmed } else { &before[..before.len() - word.len()] };
    let brace = if word.is_empty() && head.ends_with('{') { "{" } else { "" };
    let head = &head[..head.len() - brace.len()];
    if let Some(last_char) = head.chars().last() {
        let glued = || ends_a_term(&head[..head.len() - last_char.len_utf8()]);
        if matches!(last_char, '$' | '@' | '%') && (word.is_empty() || !glued()) {
            let cursor = crate::build::cursor_sentinel::point_to_byte(source, point).min(source.len());
            let sigil_at = cursor - word.len() - brace.len() - last_char.len_utf8();
            return CursorContext::Variable {
                sigil: last_char,
                prefix: word.to_string(),
                declaring: declares_a_name(&source[..sigil_at]),
                replaces: None,
            };
        }
    }

    CursorContext::General
}

/// A caret name (`$^|`, `${^MA|}`), typed up to `cursor` in `line` with
/// `word` after its caret. Its prefix is spelled as the runtime's variables
/// are, brace and caret included.
fn caret_variable(line: &str, cursor: usize, word: &str, point: Point) -> Option<CursorContext> {
    let head = line[..cursor - word.len()].strip_suffix('^')?;
    let sigiled = head.strip_suffix('{').unwrap_or(head);
    let sigil = sigiled.chars().next_back().filter(|c| PERL_SPELLINGS.sigils.contains(c))?;
    let at = sigiled.len() - sigil.len_utf8();
    if ends_a_term(&sigiled[..at]) {
        return None;
    }
    let rest = &line[cursor..];
    let mut end = cursor + word_length(rest);
    if sigiled.len() < head.len() && line[end..].starts_with('}') {
        end += 1;
    }
    Some(CursorContext::Variable {
        sigil,
        prefix: line[sigiled.len()..cursor].to_string(),
        declaring: false,
        replaces: Some(Span { start: Point::new(point.row, at), end: Point::new(point.row, end) }),
    })
}

/// Whether `text` ends a term, so that a sigil glued to it is an operator.
fn ends_a_term(text: &str) -> bool {
    text.ends_with(|c: char| is_perl_word_char(c) || matches!(c, ')' | ']' | '}'))
}

/// How many bytes of `text` its leading word takes.
fn word_length(text: &str) -> usize {
    text.find(|c| !is_perl_word_char(c)).unwrap_or(text.len())
}

/// A POD command being typed: a `=` at the start of a line and a word.
pub fn doc_command_at(source: &str, point: Point) -> Option<CursorContext> {
    let line = source.lines().nth(point.row)?;
    let name = line.get(..point.column)?.strip_prefix('=')?;
    (word_length(name) == name.len())
        .then(|| CursorContext::RuntimeWord(runtime_word(RuntimeVocabulary::DocCommands, line, point, point.column)))
}

/// The slot of a word of `vocabulary`, `typed` bytes of it before the cursor.
fn runtime_word(vocabulary: RuntimeVocabulary, line: &str, point: Point, typed: usize) -> RuntimeWordAt {
    RuntimeWordAt { vocabulary, typed: typed_span(line, point, typed), unquoted: false }
}

/// The word around the cursor, `typed` bytes of it before.
fn typed_span(line: &str, point: Point, typed: usize) -> Span {
    let end = point.column + word_length(&line[point.column..]);
    Span { start: Point::new(point.row, point.column - typed), end: Point::new(point.row, end) }
}

/// The label a jump names: `next |`, `goto RE|`. `None` where no label is in
/// reach, since the operand may be any expression.
pub fn jump_at(tree: &Tree, source: &[u8], point: Point) -> Option<CursorContext> {
    let line = std::str::from_utf8(source).ok()?.lines().nth(point.row)?;
    let head = strip_trailing_identifier(line.get(..point.column)?);
    let jump = head.trim_end();
    let before = strip_trailing_identifier(jump);
    // `$next`, `->next` and `Foo::next` are names.
    if jump.len() == head.len() || before.ends_with(|c: char| PERL_SPELLINGS.sigils.contains(&c) || matches!(c, '&' | '>' | ':')) {
        return None;
    }
    let reach = jump_reach(&jump[before.len()..])?;
    let at = Point::new(point.row, before.len());
    let label = |statement: Node| Some(statement.field(Field::Label)?.utf8_text(source).ok()?.to_string());
    let mut labels = Vec::new();
    for node in upward(tree.root_node().descendant_for_point_range(at, at)?) {
        if is_callable_boundary(node.kind_of()) {
            break;
        }
        match reach {
            JumpReach::Around if node.is(Kind::StatementLabel) => {
                let looped = node.field(Field::Statement).is_some_and(|s| {
                    matches!(s.kind_of(), Kind::ForStatement | Kind::CstyleForStatement | Kind::LoopStatement | Kind::BlockStatement)
                });
                labels.extend(label(node).filter(|_| looped));
            }
            JumpReach::Around => {}
            JumpReach::Beside => labels.extend(node.named().filter(|n| n.is(Kind::StatementLabel)).filter_map(label)),
        }
    }
    (!labels.is_empty()).then_some(CursorContext::Jump { labels })
}

/// `node` and what it stands in, outward.
fn upward(node: Node) -> impl Iterator<Item = Node> {
    std::iter::successors(Some(node), |n| n.parent())
}

/// Walk back through the prefix to find a `Word(::Word)*` package
/// name immediately preceding the cursor's `::`. Stops at any
/// non-identifier / non-`:` character.
///
/// Character-aware on purpose: Perl under `use utf8` allows Unicode
/// word characters in identifiers (e.g. `Acmé::Util`), so we can't
/// walk bytes — a UTF-8 continuation byte would stop the walkback
/// early. TODO: ideally lean on the tree-sitter parser here — the
/// cursor's enclosing node already knows what's a qualified-name
/// token. For now the text walkback covers the common case and
/// degrades gracefully when the tree is mid-edit (ERROR nodes).
fn extract_package_from_prefix(prefix: &str) -> String {
    let end_byte = prefix.len();
    let mut start_byte = end_byte;
    for (idx, c) in prefix.char_indices().rev() {
        if is_perl_word_char(c) || c == ':' {
            start_byte = idx;
        } else {
            break;
        }
    }
    prefix[start_byte..end_byte].trim_start_matches(':').to_string()
}

/// Perl identifier character (under `use utf8`): a Unicode word
/// character — letter, digit, or underscore. The non-utf8 case is a
/// strict subset of this, so accepting Unicode here is at worst
/// over-permissive for non-utf8 files (the parser is the source of
/// truth either way; we're just narrowing completion scope).
fn is_perl_word_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Plausible package name: `Word(::Word)*`, each segment starts with
/// an alphabetic char or `_` and contains word chars. Rejects empty,
/// digit-leading, or trailing-`:` shapes.
fn is_perl_package_name(s: &str) -> bool {
    if s.is_empty() {
        return false;
    }
    for segment in s.split(crate::model::conventions::PERL_SEP) {
        let mut chars = segment.chars();
        match chars.next() {
            Some(c) if c.is_alphabetic() || c == '_' => {}
            _ => return false,
        }
        if !chars.all(is_perl_word_char) {
            return false;
        }
    }
    true
}

/// How many values `call` passes as written: up to the first argument that
/// may be any number of them.
fn written_count(call: tree_sitter::Node, source: &[u8]) -> ArgCount {
    if crate::cst::hands_args_on(call, source) {
        return ArgCount::AtLeast(0);
    }
    let args = crate::cst::call_args(call);
    let spread = args.iter().position(|a| crate::cst::is_flattening(*a));
    ArgCount::of_call(spread.unwrap_or(args.len()), spread.is_none())
}

/// Resolve the type of an arbitrary CST expression node.
///
/// Recursive tree walk that composes existing atoms:
/// - `scalar` → `inferred_type(var_text, point)`
/// - bareword (class name) → `Object(ClassName)`
/// - `method_call_expression` → resolve invocant → find method → return type
/// - `function_call_expression` → `sub_return_type(name)`
/// - `hash_element_expression` → resolve base (for chaining)
///
/// Used at query time (completion, goto-def, hover) — not during the build walk.
pub fn resolve_expression_type(
analysis: &FileAnalysis,
node: tree_sitter::Node,
source: &[u8],
module_index: Option<&dyn CrossFileLookup>,
) -> Option<InferredType> {
    // Tree-free first: the builder recorded the type of every
    // meaningful expression at its span (`Expr(span)` + the
    // `Expression(refidx)` call axis). Read it back by span — the
    // same chase `resolve_receiver` uses. The node-kind
    // walk below is the degradation path for the raw-cursor /
    // incomplete-ERROR case completion hits where no witness was
    // recorded (a node that never existed at build time).
    let span = Span {
        start: node.start_position(),
        end: node.end_position(),
    };
    if let Some(t) = analysis.expr_type_whole(span, module_index) {
        return Some(t);
    }
    let point = node.start_position();
    match node.kind_of() {
        Kind::Scalar => {
            let text = node.utf8_text(source).ok()?;
            // Route scalar-type resolution through the witness bag so
            // framework / branch / arity rules refine the answer. Keep the
            // index so a role-contract param (`$c`) resolves through
            // cross-file ancestry, not just the local `package_parents`.
            let at = analysis.read_at(span).unwrap_or(crate::model::witnesses::ReadPoint::position(point));
            analysis.variable_type_whole(text, at, module_index)
        }
        Kind::Package | Kind::Bareword => analysis.invocant_text_type(node.utf8_text(source).ok()?, point, module_index),
        Kind::ArrayElementExpression => {
            // `$arr[N]` — look up `@arr`'s Sequence shape via the
            // bag, project the index. The bag answer is whatever
            // the walker's last `push` / `my @arr = (...)`
            // contribution left on `Variable{"@arr", scope}`.
            let arr = node.field(Field::Array)?;
            let name = arr
                .named_child(0)
                .and_then(|n| n.utf8_text(source).ok())?;
            let idx_node = node.field(Field::Index)?;
            let idx: i32 = idx_node.utf8_text(source).ok()?.parse().ok()?;
            let arr_var = format!("@{}", name);
            analysis.variable_type_whole(&arr_var, crate::model::witnesses::ReadPoint::position(point), module_index)
                .and_then(|t| t.element(idx, &crate::model::file_analysis::Unordered))
        }
        Kind::MethodCallExpression => {
            let invocant_node = node.field(Field::Invocant)?;
            let invocant_type = resolve_expression_type(analysis, invocant_node, source, module_index)?;
            let method_name = node.field(Field::Method)?;
            let method_text = method_name.utf8_text(source).ok()?;
            if crate::model::conventions::is_constructor_name(method_text) {
                return analysis.constructed_by(&invocant_type, module_index);
            }
            analysis.member_value_type(&invocant_type, method_text, module_index, written_count(node, source))
        }
        Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
            let func_node = node.field(Field::Function)?;
            let name = func_node.utf8_text(source).ok()?;
            // Route through the arity-aware helper so fluent
            // arity dispatch (`return X unless @_`) can pick the
            // right branch when the caller's arg count is known.
            let returned = match analysis.imported_past_namesake(name, point, module_index) {
                Some((module, remote)) => analysis.find_method_return_type(&module, &remote, module_index, None),
                None => analysis.sub_return_type_at_arity_ctx(name, written_count(node, source), module_index),
            };
            returned.or_else(|| crate::model::builtins::builtin_returns(name).map(crate::model::witnesses::OneValueKind::ty))
        }
        Kind::Func1opCallExpression | Kind::Func0opCallExpression => {
            if crate::cst::shifts_arg_array(node, source) {
                return analysis.invocant_text_type("shift", point, module_index);
            }
            let name = node.child(0)?.utf8_text(source).ok()?;
            crate::model::builtins::builtin_returns(name).map(crate::model::witnesses::OneValueKind::ty)
        }
        Kind::HashElementExpression => {
            // For chaining: resolve the base expression
            let base = node.named_child(0)?;
            resolve_expression_type(analysis, base, source, module_index)
        }
        _ => None,
    }
}

/// Without an analysis there is no sub table or use-map to consult, so a
/// bareword is its own spelling and nothing else has an answer.
fn resolve_text_invocant(
    text: &str,
    point: Point,
    analysis: Option<&FileAnalysis>,
    module_index: Option<&dyn CrossFileLookup>,
) -> Option<InferredType> {
    use crate::model::conventions::InvocantText;
    match (analysis, InvocantText::parse(text)) {
        (Some(a), _) => a.invocant_text_type(text, point, module_index),
        (None, InvocantText::Bareword(b)) => Some(object_of(b.to_string())),
        (None, _) => None,
    }
}

/// Strip trailing identifier chars (partial method name typed so far).
/// `"$p->mag"` → `"$p->"`, `"$p->"` → `"$p->"` (unchanged).
/// Whether a variable written right after `before` is a name being
/// declared (`my $|`, `state ($a, $|`, `field $|`), which none of Perl's
/// own variables can be. Read from the text: the statement is an `ERROR`
/// node while its name is unwritten. A list declaration reaches back to its
/// open paren within the statement.
fn declares_a_name(before: &str) -> bool {
    let mut before = before.trim_end();
    if before.ends_with([',', '(']) {
        match before.rfind(['(', ')', ';', '{', '}']) {
            Some(open) if before[open..].starts_with('(') => before = before[..open].trim_end(),
            _ => return false,
        }
    }
    let word = &before[strip_trailing_identifier(before).len()..];
    crate::model::conventions::declares_new_lexical(word)
}

fn strip_trailing_identifier(s: &str) -> &str {
    let bytes = s.as_bytes();
    let mut i = bytes.len();
    while i > 0 {
        let ch = bytes[i - 1] as char;
        if ch.is_alphanumeric() || ch == '_' {
            i -= 1;
        } else {
            break;
        }
    }
    &s[..i]
}

/// A module-name or import-list slot: the cursor inside a `use`, `no` or `require`
/// statement whose keyword is on the cursor's line. The statement is the
/// tree's, so `use strict; my $z = Shop::‸` is not one; a half-typed
/// `use Shop::‸` swallows the next line into its statement, so the slot is
/// read only from the keyword's line, never across it.
pub fn use_context_at(tree: &Tree, source: &[u8], point: Point) -> Option<CursorContext> {
    let line = std::str::from_utf8(source).ok()?.lines().nth(point.row)?;
    // A client may ask past the line's end.
    let point = Point::new(point.row, point.column.min(line.len()));
    let check_point = if point.column > 0 { Point::new(point.row, point.column - 1) } else { point };
    let node = tree.root_node().descendant_for_point_range(check_point, check_point)?;
    let (stmt, is_require) = upward(node).find_map(|node| {
        let is_require = match node.kind_of() {
            Kind::UseStatement | Kind::UseVersionStatement => false,
            Kind::RequireExpression | Kind::RequireVersionExpression => true,
            // `use ‸` with nothing after it yet parses as an ERROR holding
            // the bare keyword token.
            Kind::Error => match node.child(0).filter(|k| !k.is_named())?.utf8_text(source).ok()? {
                "use" | "no" => false,
                "require" => true,
                _ => return None,
            },
            _ => return None,
        };
        Some((node, is_require))
    })?;
    let start = stmt.start_position();
    if start.row != point.row || point.column < start.column {
        return None;
    }
    let typed = line.get(start.column..point.column)?;
    let after = typed.trim_start_matches(is_perl_word_char);
    // `use‸` is still the keyword.
    if !after.starts_with(char::is_whitespace) {
        return None;
    }
    let text = after.trim_start();
    if is_version_prefix(text) {
        return Some(CursorContext::RuntimeWord(runtime_word(RuntimeVocabulary::Versions, line, point, text.len())));
    }
    if let Some(at) = text.find(|c| !is_perl_word_char(c) && c != ':').filter(|_| !is_require) {
        let (module, list) = text.split_at(at);
        let vocabulary = RuntimeVocabulary::PragmaWords(module.to_string());
        if !PERL_CONVENTIONS.runtime_words(&vocabulary).is_empty() {
            let (word, unquoted) = import_word(list)?;
            let at = runtime_word(vocabulary, line, point, word.len());
            return Some(CursorContext::RuntimeWord(RuntimeWordAt { unquoted, ..at }));
        }
        if let Some(pragma) = parent_pragma(module) {
            let (word, unquoted) = import_word(list)?;
            let before = &list[..list.len() - word.len()];
            let first = !before.trim_start().trim_start_matches("qw").contains(is_perl_word_char);
            return Some(CursorContext::Parent(ParentAt {
                prefix: word.to_string(),
                typed: typed_span(line, point, word.len()),
                unquoted,
                declared_here: pragma.loads_nothing.is_none_or(|flag| before.contains(flag)),
                flag: pragma.loads_nothing.filter(|_| first),
            }));
        }
    }
    Some(detect_use_context(text, is_require))
}

/// `v5`, `v5.`, `v5.3`: a version being typed, which no module's name is.
fn is_version_prefix(text: &str) -> bool {
    text.strip_prefix('v').is_some_and(|number| {
        number.starts_with(|c: char| c.is_ascii_digit()) && number.chars().all(|c| c.is_ascii_digit() || c == '.')
    })
}

/// The word being typed at the end of `list`, an import list as far as the
/// cursor, and whether it stands outside any quotes. `None` where none can
/// start: past the statement's end, or after a string no comma follows.
fn import_word(list: &str) -> Option<(&str, bool)> {
    let mut start = 0;
    // The closing delimiter, and whether blanks part words inside it.
    let mut quoted: Option<(char, bool)> = None;
    let mut closed = false;
    let mut chars = list.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let next = at + c.len_utf8();
        if let Some((close, words)) = quoted {
            if c == close {
                (quoted, closed) = (None, true);
            } else if words && c.is_whitespace() {
                start = next;
            }
            continue;
        }
        let opens_qw = list[at..].strip_prefix("qw").filter(|_| at == start).and_then(|rest| {
            let open = rest.trim_start().chars().next().filter(|c| !is_perl_word_char(*c))?;
            Some((open, at + "qw".len() + (rest.len() - rest.trim_start().len())))
        });
        if let Some((open, open_at)) = opens_qw {
            while chars.next_if(|(i, _)| *i <= open_at).is_some() {}
            start = open_at + open.len_utf8();
            let close = match open {
                '(' => ')',
                '[' => ']',
                '{' => '}',
                '<' => '>',
                same => same,
            };
            quoted = Some((close, true));
        } else if matches!(c, '\'' | '"') {
            quoted = Some((c, false));
            start = next;
        } else if c == ';' {
            return None;
        } else if !is_perl_word_char(c) && !matches!(c, ':' | '-') {
            closed &= c.is_whitespace();
            start = next;
        }
    }
    (quoted.is_some() || !closed).then_some((&list[start..], quoted.is_none()))
}

/// Extract the invocant token from the text before `->` or `{`.
/// Detect whether we're completing a module name or an import list on a use/require line.
/// `text` is the content after "use " / "require ", up to the cursor position.
fn detect_use_context(text: &str, is_require: bool) -> CursorContext {
    // Skip special pragmas that don't take module-style arguments
    if text.starts_with("utf8") || text.starts_with("constant ")
        || text.starts_with("lib ")
    {
        return CursorContext::General;
    }

    // Find the module name: sequence of word chars and :: up to whitespace/paren/quote/semicolon
    let module_end = text.find(|c: char| c.is_whitespace() || c == '(' || c == '\'' || c == '"' || c == ';')
        .unwrap_or(text.len());
    let module_prefix = &text[..module_end];

    // If there's content after the module name, we're in the import list
    let rest = text[module_end..].trim_start();
    if !rest.is_empty() && !module_prefix.is_empty() && !is_require {
        return CursorContext::UseStatement {
            module_prefix: String::new(),
            in_import_list: true,
            module_name: Some(module_prefix.to_string()),
        };
    }

    // Still typing the module name
    CursorContext::UseStatement {
        module_prefix: module_prefix.to_string(),
        in_import_list: false,
        module_name: None,
    }
}

fn extract_invocant_from_prefix(prefix: &str) -> &str {
    let bytes = prefix.as_bytes();
    let end = bytes.len();
    let mut i = end;
    while i > 0 {
        i -= 1;
        let ch = bytes[i] as char;
        if ch.is_alphanumeric() || ch == '_' || ch == ':' {
            continue;
        }
        if ch == '$' || ch == '@' || ch == '%' {
            return &prefix[i..end];
        }
        return &prefix[i + 1..end];
    }
    &prefix[..end]
}

// ---- Tree-based cursor context detection ----

/// Detect cursor context using the tree + analysis for expression type resolution.
///
/// Handles cases the text-based detector can't: call-expression invocants
/// like `get_config()->` or `$obj->get_bar()->`.
///
/// Returns `None` if no expression-based context is detected (caller should
/// fall back to text-based detection).
#[cfg(test)]
pub fn detect_cursor_context_tree(
    tree: &Tree,
    source: &[u8],
    point: Point,
    analysis: &FileAnalysis,
) -> Option<CursorContext> {
    detect_cursor_context_tree_with_index(tree, source, point, analysis, None)
}

/// Variant that threads a module index through for cross-file type
/// resolution. Callers that have an index (the LSP completion path)
/// use this so chained calls like `$c->helper_root->...` see methods
/// declared in other files — without the index, `$c->users` can't
/// resolve to the helper's synthetic return type and completion
/// falls through to the untyped path.
pub fn detect_cursor_context_tree_with_index(
    tree: &Tree,
    source: &[u8],
    point: Point,
    analysis: &FileAnalysis,
    module_index: Option<&dyn crate::model::file_analysis::CrossFileLookup>,
) -> Option<CursorContext> {
    // Find the node at/just before the cursor
    let check_point = if point.column > 0 {
        Point::new(point.row, point.column - 1)
    } else {
        point
    };
    let node = tree.root_node().descendant_for_point_range(check_point, check_point)?;

    // Walk up looking for an incomplete method_call_expression or hash_element_expression
    let mut current = node;
    for _ in 0..20 {
        match current.kind_of() {
            Kind::MethodCallExpression => {
                // Check if cursor is after -> (in the method position)
                if let Some(invocant_node) = current.field(Field::Invocant) {
                    if invocant_node.end_position() < point {
                        // `$obj->Foo::Bar::` / `$obj->Foo::ba` — a fully-qualified
                        // method is being typed. The qualifier names the dispatch
                        // PACKAGE, so complete its subs (same as a bare `Foo::Bar::`),
                        // not the invocant's own methods. SUPER isn't a package, so
                        // it falls through to ordinary method completion.
                        if let Some(method) = current.field(Field::Method) {
                            if let Ok(mtext) = method.utf8_text(source) {
                                if let crate::model::conventions::MethodToken::Qualified {
                                    package, ..
                                } = crate::model::conventions::MethodToken::parse(mtext)
                                {
                                    let ms = method.start_position();
                                    let past_qualifier = point.row == ms.row
                                        && point.column >= ms.column + package.len() + 2;
                                    if past_qualifier && is_perl_package_name(package) {
                                        return Some(CursorContext::QualifiedPath {
                                            package: package.to_string(),
                                        });
                                    }
                                }
                            }
                        }
                        // stub_expression means the parser absorbed "()" from a function
                        // call like `get_config()->`. The real invocant is the parent
                        // ambiguous_function_call_expression (i.e. the full `get_config()` call).
                        if invocant_node.is(Kind::StubExpression) {
                            if let Some(parent) = current.parent() {
                                if parent.is(Kind::AmbiguousFunctionCallExpression)
                                    || parent.is(Kind::FunctionCallExpression)
                                {
                                    let invocant_text = parent.utf8_text(source).unwrap_or("").to_string();
                                    let invocant_type = resolve_node_type(parent, source, analysis, point, module_index);
                                    return Some(CursorContext::Method { invocant_type, invocant_text, invocant_start: parent.start_position() });
                                }
                            }
                        }
                        // Only a cursor in the method-NAME slot completes a
                        // method. When the method token is fully typed and the
                        // cursor sits BEYOND it — inside the argument list,
                        // e.g. `$schema->resultset('Arti|st')` — this is an
                        // argument position, not a method slot; fall through so
                        // a string interior doesn't masquerade as `$obj->`.
                        // An incomplete `$obj->|` has no method child and still
                        // wants Method.
                        if let Some(method) = current.field(Field::Method) {
                            if point > method.end_position() {
                                current = current.parent()?;
                                continue;
                            }
                        }
                        let invocant_text = invocant_node.utf8_text(source).unwrap_or("").to_string();
                        let invocant_type = resolve_node_type(invocant_node, source, analysis, point, module_index);
                        return Some(CursorContext::Method { invocant_type, invocant_text, invocant_start: invocant_node.start_position() });
                    }
                }
            }
            Kind::HashElementExpression => {
                // Check if cursor is inside the {key} part
                if let Some(base) = current.named_child(0) {
                    if base.end_position() < point {
                        return Some(key_context_on(base, source, point, analysis, module_index));
                    }
                }
            }
            Kind::AnonymousHashExpression => {
                // `{ key => ... }` literal. If it lives as a positional
                // argument to a method/function call, the hash's owner
                // is the called sub — mirror of "inside ->{…}" detection
                // so `foo($x, { | })` completes against foo()'s final
                // hashref-arg keys. Only trigger when the cursor is at
                // a key position inside the literal (even-comma count).
                if let Some(call_name) = enclosing_call_for_hash_arg(current, source) {
                    if cursor_at_hash_key_slot(current, point) {
                        return Some(CursorContext::HashKey {
                            owner_type: None,
                            var_text: String::new(),
                            source_sub: Some(call_name),
                            held: None,
                        });
                    }
                }
            }
            Kind::Error => {
                // Incomplete expression: look for `expr->{` or `expr->` patterns
                // in error recovery
                if let Some(ctx) = detect_from_error_node(tree.root_node(), current, source, point, analysis, module_index) {
                    return Some(ctx);
                }
            }
            _ => {}
        }
        current = current.parent()?;
    }
    None
}

/// For an `anonymous_hash_expression` node, find the enclosing
/// method/function call whose argument list contains it. Returns the
/// callee name; None when the hash literal lives outside any call
/// (e.g. `my $cfg = { ... }` — a pure constructor, no caller context).
/// Used by cursor-context detection to route `foo($x, { | })` to the
/// callee's HashKey completions without touching the core's hash-
/// ownership model.
fn enclosing_call_for_hash_arg(hash_node: Node, source: &[u8]) -> Option<String> {
    // Walk up until we find the call whose args include this hash.
    // Stop at a sub-scope boundary (block/sub-body) so we don't
    // leak across function boundaries.
    let mut n = hash_node;
    for _ in 0..16 {
        let parent = n.parent()?;
        match parent.kind_of() {
            Kind::MethodCallExpression => {
                let method = parent.field(Field::Method)?;
                return method.utf8_text(source).ok().map(|s| s.to_string());
            }
            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
                let func = parent.field(Field::Function)?;
                return func.utf8_text(source).ok().map(|s| s.to_string());
            }
            Kind::Block | Kind::SubroutineDeclarationStatement
            | Kind::MethodDeclarationStatement | Kind::AnonymousSubroutineExpression
            | Kind::ClassStatement | Kind::PackageStatement => return None,
            _ => {}
        }
        n = parent;
    }
    None
}

/// Inside an `anonymous_hash_expression`, determine whether the cursor
/// sits at a key slot (even number of `,`/`=>` separators since the
/// opening `{`). Matches the call-arg key-vs-value counting.
fn cursor_at_hash_key_slot(hash_node: Node, point: Point) -> bool {
    count_separators_before(hash_node, point) % 2 == 0
}

/// Resolve the type of a tree-sitter node used as an invocant or hash owner.
/// Handles both simple variables (via `inferred_type`) and complex expressions.
fn resolve_node_type(
    node: Node,
    source: &[u8],
    analysis: &FileAnalysis,
    point: Point,
    module_index: Option<&dyn crate::model::file_analysis::CrossFileLookup>,
) -> Option<InferredType> {
    match node.kind_of() {
        Kind::Scalar | Kind::Array | Kind::Hash => {
            let text = node.utf8_text(source).ok()?;
            let at = analysis
                .read_at(node_to_span(node))
                .unwrap_or(crate::model::witnesses::ReadPoint::position(point));
            analysis.variable_type_whole(text, at, module_index)
        }
        _ => resolve_expression_type(analysis, node, source, module_index),
    }
}

/// The key slot on the hash `base` yields: its type, its text, the sub it
/// calls, and, for an element, whose keys the value under its key carries.
fn key_context_on(
    base: Node,
    source: &[u8],
    point: Point,
    analysis: &FileAnalysis,
    module_index: Option<&dyn crate::model::file_analysis::CrossFileLookup>,
) -> CursorContext {
    // An element's level answers alone: the variable its text spells holds
    // the level above. An array element's level has no key owner.
    let held = matches!(base.kind_of(), Kind::HashElementExpression | Kind::ArrayElementExpression).then(|| {
        base.is(Kind::HashElementExpression)
            .then(|| base.field(Field::Key))
            .flatten()
            .map(|key| analysis.held_keys_owner_at(key.start_position(), module_index))
            .unwrap_or_default()
    });
    CursorContext::HashKey {
        owner_type: resolve_node_type(base, source, analysis, point, module_index),
        var_text: base.utf8_text(source).unwrap_or("").to_string(),
        source_sub: extract_call_name(base, source),
        held,
    }
}

/// Try to detect expression context from an ERROR node.
///
/// When typing `get_config()->` or `$obj->get_bar()->`, tree-sitter often
/// wraps the incomplete expression in an ERROR node. Look for patterns like:
/// - `[call_expr] -> [method?]` → method completion on call expression
/// - `[call_expr] -> {` → hash key completion on call expression
fn detect_from_error_node(
    root: Node,
    error: Node,
    source: &[u8],
    point: Point,
    analysis: &FileAnalysis,
    module_index: Option<&dyn crate::model::file_analysis::CrossFileLookup>,
) -> Option<CursorContext> {
    let mut last_expr: Option<Node> = None;
    let mut saw_arrow = false;
    let mut saw_brace = false;
    // Where the last child before the cursor opens, when it is a `{` no
    // arrow leads to.
    let mut opens: Option<Point> = None;

    for i in 0..error.child_count() {
        let child = error.child(i)?;
        if child.start_position() > point {
            break;
        }
        opens = None;

        match child.kind() {
            "method_call_expression" | "function_call_expression"
            | "ambiguous_function_call_expression" | "hash_element_expression"
            | "scalar" | "array" | "hash" | "bareword" | "package" => {
                last_expr = Some(child);
                saw_arrow = false;
                saw_brace = false;
            }
            "->" => {
                saw_arrow = true;
                saw_brace = false;
            }
            "{" if saw_arrow => {
                saw_brace = true;
            }
            "{" => opens = Some(child.start_position()),
            _ => {}
        }
    }

    if !saw_arrow {
        // A `{` straight after a subscript opens the next one on that
        // element's value (`$n->{next}{`): the arrow between subscripts is
        // implicit, and the finished element sits before the error. The
        // outermost element ending there is the one subscripted.
        let opens = opens?;
        let before = Point::new(opens.row, opens.column.checked_sub(1)?);
        let mut within = root;
        loop {
            if matches!(within.kind_of(), Kind::HashElementExpression | Kind::ArrayElementExpression)
                && within.end_position() == opens
            {
                return Some(key_context_on(within, source, point, analysis, module_index));
            }
            within = (0..within.child_count())
                .filter_map(|i| within.child(i))
                .find(|c| c.start_position() <= before && before < c.end_position())?;
        }
    }

    if let Some(expr) = last_expr {
        if saw_brace {
            return Some(key_context_on(expr, source, point, analysis, module_index));
        }
        let text = expr.utf8_text(source).unwrap_or("").to_string();
        let resolved_type = resolve_node_type(expr, source, analysis, point, module_index);
        return Some(CursorContext::Method { invocant_type: resolved_type, invocant_text: text, invocant_start: expr.start_position() });
    }

    None
}

// ---- Call context detection (tree-based) ----

/// Find the enclosing function/method call at the cursor, if any.
/// Returns a CallContext with everything pre-computed from the tree.
pub fn find_call_context(tree: &Tree, source: &[u8], point: Point) -> Option<CallContext> {
    call_context(find_call_at_cursor(tree, source, point)?, source, point)
}

/// The call whose callee's name the cursor is on (`fo|o(1)`, `foo|(1)`,
/// `$o->me|th`), innermost first. Its argument facts describe the call as
/// written; the cursor is in none of its arguments.
pub fn find_named_call(tree: &Tree, source: &[u8], point: Point) -> Option<CallContext> {
    call_context(find_call_at_cursor_from(tree, source, point, point, CallPart::Name)?, source, point)
}

fn call_context<'a>(
    (name, is_method, invocant, args_node, name_start): CallParts<'a>,
    source: &'a [u8],
    point: Point,
) -> Option<CallContext> {

    let active_param = match args_node {
        Some(args) => active_slot_in_node(args, point),
        None => 0,
    };

    let at_key_position = match args_node {
        Some(args) => count_separators_before(args, point) % 2 == 0,
        None => true, // no args yet = key position
    };

    let used_keys = match args_node {
        Some(args) => used_keys_in_pairs(args, source, point),
        None => HashSet::new(),
    };

    let first_arg_string = args_node.and_then(|args| first_arg_as_string(args, source));

    let site = match args_node {
        Some(args) => arg_site(&crate::cst::list_elements_or_self(args), source, point),
        None => ArgSite::default(),
    };

    let (invocant, invocant_start) = invocant.unzip();
    Some(CallContext {
        name,
        is_method,
        invocant,
        invocant_start,
        active_param,
        at_key_position,
        used_keys,
        first_arg_string,
        name_start,
        site,
    })
}

/// If the first argument of a call is a string literal or bareword, return
/// its content. Used for string-dispatch signature help.
fn first_arg_as_string(args: Node, source: &[u8]) -> Option<String> {
    let first = if args.is(Kind::ListExpression) || args.is(Kind::ParenthesizedExpression) {
        crate::cst::nth_element(args, 0)?
    } else {
        args
    };
    match first.kind_of() {
        Kind::StringLiteral | Kind::InterpolatedStringLiteral => {
            Some(crate::cst::string_content_text(first, source).unwrap_or_default())
        }
        Kind::Bareword | Kind::AutoquotedBareword => {
            first.utf8_text(source).ok().map(|s| s.to_string())
        }
        _ => None,
    }
}

/// Find call context at cursor — walks up from cursor to find enclosing call.
/// Returns (function/method name, is_method, invocant text, arguments node).
fn find_call_at_cursor<'a>(
    tree: &'a Tree,
    source: &'a [u8],
    point: Point,
) -> Option<CallParts<'a>> {
    // Try at cursor, then one column back (cursor may be right after `(` or `,`)
    let try_points = if point.column > 0 {
        vec![point, Point::new(point.row, point.column - 1)]
    } else {
        vec![point]
    };

    for pt in try_points {
        if let Some(result) = find_call_at_cursor_from(tree, source, pt, point, CallPart::Arguments) {
            return Some(result);
        }
    }

    // Fallback: cursor may be in trailing whitespace after an ERROR node.
    let root = tree.root_node();
    for i in 0..root.child_count() {
        if let Some(child) = root.child(i) {
            if child.is(Kind::Error)
                && child.end_position().row == point.row
                && child.end_position() <= point
            {
                if let Some(result) = parse_call_from_error(child, source, point) {
                    return Some(result);
                }
                if let Some(result) = find_call_from_error_sibling(child, source, point) {
                    return Some(result);
                }
            }
        }
    }
    None
}

/// Which part of a call the cursor must be in for the call to be the
/// cursor's: its arguments (completion's slots, signature help's active
/// parameter) or its callee's name (signature help shown while naming it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallPart {
    Name,
    Arguments,
}

impl CallPart {
    fn holds(self, call: Node, callee: Node, cursor: Point) -> bool {
        match self {
            CallPart::Name => callee.start_position() <= cursor && cursor <= callee.end_position(),
            CallPart::Arguments => in_arguments(call, callee, cursor),
        }
    }
}

/// Is `cursor` among the arguments of `call`, whose callee is `callee`?
/// They run from just past the callee's last character to the call's
/// closing `)` — or, for a parenless call, to the call's end, since a
/// cursor at the end of the last argument is still typing it. A cursor on
/// the callee or on what comes before it (a method's invocant) is naming
/// a callee, and one past the `)` has left the call: in both the walk goes
/// on to an enclosing call (`f($o->|m(1))` and `f(m(1)|, 2)` are `f`'s
/// argument). The callee is the last thing written before the arguments in
/// every call shape, and the closer the last thing after them, which is
/// why one pair of boundaries serves them all.
fn in_arguments(call: Node, callee: Node, cursor: Point) -> bool {
    // The closer is the call's last child when that is a token: every
    // other call shape ends in a named node (its arguments or callee). A
    // zero-width closer is one the parser recovered, not one written.
    let closer = call
        .child_count()
        .checked_sub(1)
        .and_then(|last| call.child(last))
        .filter(|c| !c.is_named() && c.start_byte() < c.end_byte());
    let end = closer.map_or(call.end_position(), |c| c.start_position());
    cursor > callee.end_position() && cursor <= end
}

fn find_call_at_cursor_from<'a>(
    tree: &'a Tree,
    source: &'a [u8],
    start_point: Point,
    cursor: Point,
    part: CallPart,
) -> Option<CallParts<'a>> {
    let mut node = tree
        .root_node()
        .descendant_for_point_range(start_point, start_point)?;

    for _ in 0..30 {
        match node.kind_of() {
            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression
                if node.field(Field::Function).is_some_and(|f| part.holds(node, f, cursor)) =>
            {
                let fname = node.field(Field::Function)?;
                let name = fname.utf8_text(source).ok()?;
                let args = node.field(Field::Arguments);
                return Some((name.to_string(), false, None, args, Some(fname.start_position())));
            }
            // `$f->(…)`: the operand holds the callable.
            Kind::CoderefCallExpression
                if crate::cst::NodeExt::elements(&node).next().is_some_and(|o| part.holds(node, o, cursor)) =>
            {
                let operand = crate::cst::NodeExt::elements(&node).next()?;
                let name = operand.utf8_text(source).ok()?;
                let args = node.field(Field::Arguments);
                return Some((name.to_string(), false, None, args, Some(operand.start_position())));
            }
            Kind::MethodCallExpression
                if node.field(Field::Method).is_some_and(|m| part.holds(node, m, cursor)) =>
            {
                let mname = node.field(Field::Method)?;
                let name = mname.utf8_text(source).ok()?;
                let name_start = Some(mname.start_position());
                let invocant = node
                    .field(Field::Invocant)
                    .and_then(|n| written_at(n, source));
                let args = node.field(Field::Arguments);
                if args.is_some() {
                    return Some((name.to_string(), true, invocant, args, name_start));
                }
                // No arguments field — check if next sibling is an ERROR with `(`
                let args_from_error = node
                    .parent()
                    .and_then(|p| p.next_sibling())
                    .filter(|s| s.is(Kind::Error))
                    .and_then(|err| {
                        for i in 0..err.child_count() {
                            if let Some(c) = err.child(i) {
                                if c.is(Kind::ListExpression) {
                                    return Some(c);
                                }
                            }
                        }
                        None
                    });
                return Some((name.to_string(), true, invocant, args_from_error, name_start));
            }
            // Recovery reads only arguments: a half-typed call's name is
            // still a word, and naming needs a callee the tree states.
            Kind::Error if part == CallPart::Arguments => {
                if let Some(result) = parse_call_from_error(node, source, cursor) {
                    return Some(result);
                }
                if let Some(result) = find_call_from_error_sibling(node, source, cursor) {
                    return Some(result);
                }
            }
            _ => {}
        }
        node = node.parent()?;
    }
    None
}

/// When an ERROR node contains just `(` and optional args, the actual call expression
/// may be in a preceding sibling.
fn find_call_from_error_sibling<'a>(
    error: Node<'a>,
    source: &'a [u8],
    _point: Point,
) -> Option<CallParts<'a>> {
    let mut args_node: Option<Node<'a>> = None;
    for i in 0..error.child_count() {
        if let Some(child) = error.child(i) {
            if child.is(Kind::ListExpression) {
                args_node = Some(child);
            }
        }
    }

    let prev = error.prev_sibling()?;
    let call_node = if prev.is(Kind::ExpressionStatement) {
        prev.named_child(0)?
    } else {
        prev
    };

    match call_node.kind_of() {
        Kind::MethodCallExpression => {
            let mname = call_node.field(Field::Method)?;
            let name = mname.utf8_text(source).ok()?;
            let invocant = call_node
                .field(Field::Invocant)
                .and_then(|n| written_at(n, source));
            let args = call_node.field(Field::Arguments).or(args_node);
            Some((name.to_string(), true, invocant, args, Some(mname.start_position())))
        }
        Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
            let fname = call_node.field(Field::Function)?;
            let name = fname.utf8_text(source).ok()?;
            let args = call_node.field(Field::Arguments).or(args_node);
            Some((name.to_string(), false, None, args, Some(fname.start_position())))
        }
        Kind::Bareword => {
            let name = call_node.utf8_text(source).ok()?;
            Some((name.to_string(), false, None, args_node, Some(call_node.start_position())))
        }
        _ => None,
    }
}

/// Parse a call expression from an ERROR node.
fn parse_call_from_error<'a>(
    error: Node<'a>,
    source: &'a [u8],
    _cursor: Point,
) -> Option<CallParts<'a>> {
    let mut func_name: Option<(String, Point)> = None;
    let mut method_name: Option<String> = None;
    let mut invocant: Option<(String, Point)> = None;
    let mut has_arrow = false;
    let mut found_open_paren = false;
    let mut args_node: Option<Node<'a>> = None;

    for i in 0..error.child_count() {
        let child = error.child(i)?;

        if matches!(child.kind_of(), Kind::Scalar | Kind::Array | Kind::Hash | Kind::Package) {
            invocant = written_at(child, source);
        } else if child.kind() == "->" {
            has_arrow = true;
            if invocant.is_none() {
                invocant = func_name.take();
            }
        } else if child.is(Kind::Method) && has_arrow {
            method_name = child.utf8_text(source).ok().map(|s| s.to_string());
        } else if child.is(Kind::Bareword) || child.is(Kind::Function) {
            func_name = written_at(child, source);
        } else if child.kind() == "(" {
            found_open_paren = true;
        } else if child.is(Kind::ListExpression) && found_open_paren {
            args_node = Some(child);
        }
    }

    if !found_open_paren {
        return None;
    }

    if let Some(name) = method_name {
        Some((name, true, invocant, args_node, None))
    } else if let Some((name, _)) = func_name {
        Some((name, false, None, args_node, None))
    } else {
        // Recover function name from source text before `(`
        let paren_byte = (0..error.child_count())
            .filter_map(|i| error.child(i))
            .find(|c| c.kind() == "(")
            .map(|c| c.start_byte());
        if let Some(pb) = paren_byte {
            let start = error.start_byte();
            if pb > start {
                let text = std::str::from_utf8(&source[start..pb]).unwrap_or("").trim();
                if !text.is_empty()
                    && text
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                {
                    return Some((text.to_string(), false, None, args_node, None));
                }
            }
        }
        None
    }
}

// ---- Counting helpers ----

/// Index of the positional-argument slot the cursor is sitting in,
/// scoped to a single call-args / container node: the number of
/// top-level separators (`,` and `=>` alike — a fat comma is a comma)
/// the cursor has passed.
///
///   `enqueue('t', [a], {})` cursor inside `[a]` → one separator passed → slot 1.
///   `enqueue(t => [a], {})` cursor inside `[a]` → one separator passed → slot 1.
pub fn active_slot_in_node(node: Node, cursor: Point) -> usize {
    let scope = item_scope(node);
    // Only `list_expression` carries comma-separated slots. Single-arg
    // calls like `url_for('Users#list')` pass the argument NODE
    // directly as `arguments` (per the tree-sitter-perl CLAUDE.md
    // note), so `scope` is the `string_literal` itself — iterating
    // its named children counts INTERNAL structure (the lone
    // `string_content`) and double-trips the "past this slot"
    // boundary when the cursor reaches the content's end. That makes
    // dispatch completion flip to `active_param=1` at the exact
    // closing-quote cursor position the user lands on with `i` to
    // edit inside the string.
    if !scope.is(Kind::ListExpression) {
        return 0;
    }
    // A slot is passed once the separator after it is: an element ending
    // at the cursor is still being written (`f(g(3)|, 2)` is in slot 0).
    count_separators_before(scope, cursor)
}

/// tree-sitter-perl wraps multi-item container contents in an inner
/// `list_expression`, so `[a, b, c]` parses as an
/// `anonymous_array_expression` whose only named child is a
/// `list_expression` holding the items. Callers want to iterate the
/// items directly — descend through that single-child wrapper.
fn item_scope(node: Node) -> Node {
    let named: Vec<_> = node.elements().collect();
    if named.len() == 1 && named[0].is(Kind::ListExpression) {
        return named[0];
    }
    node
}

/// Count both `,` and `=>` separators before cursor at top-level depth.
/// Even count = key position, odd count = value position.
fn count_separators_before(node: Node, cursor: Point) -> usize {
    let mut count = 0;
    let mut depth = 0;
    for i in 0..node.child_count() {
        if let Some(child) = node.child(i) {
            if child.start_position() >= cursor {
                break;
            }
            match child.kind() {
                "(" | "[" | "{" => depth += 1,
                ")" | "]" | "}" => {
                    if depth > 0 {
                        depth -= 1;
                    }
                }
                "," | "=>" if depth == 0 => count += 1,
                _ => {}
            }
        }
    }
    count
}

/// Collect keys already present in the innermost hash literal at
/// the cursor position. Returns an empty set when the cursor isn't
/// inside one. Completion uses this to avoid re-offering a key the
/// user has already written.
pub fn used_keys_in_enclosing_hash(tree: &Tree, source: &[u8], point: Point) -> HashSet<String> {
    let check_point = if point.column > 0 {
        Point::new(point.row, point.column - 1)
    } else {
        point
    };
    let Some(mut node) = tree.root_node().descendant_for_point_range(check_point, check_point)
        else { return HashSet::new() };
    for _ in 0..16 {
        if node.is(Kind::AnonymousHashExpression) {
            // A cursor inside one of the literal's values (`{ a => $h{‸} }`)
            // is some other slot: the literal's keys say nothing about it.
            let in_value = crate::cst::pairs(node, source).into_iter().any(|(_, value)| {
                let span = value.span();
                span.start <= check_point && check_point < span.end
            });
            if in_value {
                return HashSet::new();
            }
            return used_keys_in_pairs(node, source, point);
        }
        let Some(parent) = node.parent() else { break };
        node = parent;
    }
    HashSet::new()
}

/// The keys of a pair list — call arguments or a hash literal — paired by
/// position, so `'a', 1` names `a` exactly as `a => 1` does. The key the
/// cursor is in is being typed, not already written.
fn used_keys_in_pairs(container: Node, source: &[u8], point: Point) -> HashSet<String> {
    crate::cst::pairs(container, source)
        .into_iter()
        .filter(|(key, _)| !key.covers(point))
        .filter_map(|(key, _)| match key {
            crate::cst::Element::Node(n) => extract_key_text(n, source),
            crate::cst::Element::Word { text, .. } => Some(text),
        })
        .collect()
}

/// Extract the text of a key node (bareword, string literal, etc.)
fn extract_key_text(node: Node, source: &[u8]) -> Option<String> {
    match node.kind_of() {
        Kind::AutoquotedBareword => node.utf8_text(source).ok().map(|s| s.to_string()),
        Kind::StringLiteral | Kind::InterpolatedStringLiteral => {
            Some(crate::cst::string_content_text(node, source).unwrap_or_default())
        }
        Kind::StringContent => node.utf8_text(source).ok().map(|s| s.to_string()),
        _ => None, // dynamic keys — don't include
    }
}

// ---- Plugin query-hook context ----

/// Build the `SigHelpQueryContext` / `CompletionQueryContext` a plugin
/// query hook consumes. Extracts the innermost call at the cursor, the
/// innermost nested container (array/hash), and the enclosing package.
/// Returns `None` when no enclosing call exists and no plugin could
/// plausibly claim the slot.
///
/// Lives in cursor_context.rs (rule #6 — this is cursor-position
/// analysis) so the plugin hook wiring in symbols.rs stays an adapter
/// and doesn't walk the tree directly (rule #3).
pub fn build_plugin_query_context(
    analysis: &FileAnalysis,
    tree: &Tree,
    source: &[u8],
    point: Point,
    module_index: Option<&dyn CrossFileLookup>,
) -> Option<crate::build::plugin::SigHelpQueryContext> {
    use crate::build::plugin::{CallFrame, ContainerFrame, ContainerKind, SigHelpQueryContext};

    let call_ctx = find_call_context(tree, source, point);
    let call = call_ctx.as_ref().map(|c| {
        // Minimal arg list: just the first positional as a folded string
        // when available. Dispatcher plugins (Minion, mojo-events) need
        // the task / event name to look up the right Handler. We don't
        // walk the full arg list here — that would duplicate the
        // builder's extraction at cursor time, and plugins that need
        // more can request richer context via a future extension.
        let args = match c.first_arg_string.as_ref() {
            Some(s) => vec![crate::build::plugin::ArgInfo {
                text: s.clone(),
                string_value: Some(s.clone()),
                string_values: vec![s.clone()],
                span: crate::model::file_analysis::Span {
                    start: point,
                    end: point,
                },
                content_span: None,
                value_shape: crate::build::plugin::ValueShape::Str(s.clone()),
                sub_params: Vec::new(),
                callable_return_edge: None,
                ref_sub_name: None,
            }],
            None => Vec::new(),
        };
        CallFrame {
            is_method: c.is_method,
            name: c.name.clone(),
            receiver_text: c.invocant.clone(),
            // Every class the receiver may be, joined: a union receiver
            // reaches the hook as the union it is.
            receiver_type: {
                let classes: Vec<_> = analysis
                    .invocant_text_classes(c.invocant.as_deref(), c.invocant_point(point), module_index)
                    .into_iter()
                    .map(object_of)
                    .collect();
                crate::model::file_analysis::join_all(&classes, &analysis.type_order(None))
            },
            args,
            cursor_arg_index: c.active_param,
        }
    });

    // Innermost nested container: walk up from cursor to find the
    // first anonymous_array_expression or anonymous_hash_expression
    // before we exit the enclosing call. Returned alongside an
    // optional `use M ...` module name when the matched container
    // is the args of a use statement — lets plugins claim use-line
    // option-key completion (`use DDP { caller_info => 1 }`) without
    // the core hard-coding any specific module.
    let (container, current_use_module) = {
        let mut n = tree.root_node().descendant_for_point_range(point, point);
        let mut found: Option<ContainerFrame> = None;
        let mut found_node: Option<Node> = None;
        while let Some(node) = n {
            match node.kind_of() {
                Kind::AnonymousArrayExpression => {
                    found = Some(ContainerFrame {
                        kind: ContainerKind::Array,
                        active_slot: active_slot_in_node(node, point),
                        existing_keys: Vec::new(),
                    });
                    found_node = Some(node);
                    break;
                }
                Kind::AnonymousHashExpression => {
                    let used = used_keys_in_enclosing_hash(tree, source, point);
                    found = Some(ContainerFrame {
                        kind: ContainerKind::Hash,
                        active_slot: active_slot_in_node(node, point),
                        existing_keys: used.into_iter().collect(),
                    });
                    found_node = Some(node);
                    break;
                }
                Kind::MethodCallExpression | Kind::FunctionCallExpression
                | Kind::AmbiguousFunctionCallExpression => break,
                _ => {}
            }
            n = node.parent();
        }
        // If the matched container is a direct child of a use_statement,
        // surface the module name. Walking only one level up is correct:
        // the parser shape is `use_statement → anonymous_hash_expression`
        // (no list_expression intermediary at the args level for the
        // hash form). Bail on anything more nested — that's not a
        // use-line args slot.
        let use_module = found_node.and_then(|hash| {
            let parent = hash.parent()?;
            if !parent.is(Kind::UseStatement) { return None; }
            let module = parent.field(Field::Module)?;
            module.utf8_text(source).ok().map(|s| s.to_string())
        });
        (found, use_module)
    };

    let current_package = analysis.package_at(point).map(|s| s.to_string());

    if call.is_none() && container.is_none() { return None; }
    Some(SigHelpQueryContext {
        call,
        cursor_inside: container,
        current_package,
        current_use_module,
    })
}

// ---- Selection ranges (tree-based) ----

/// Build selection range spans from innermost to outermost node.
pub fn selection_ranges(tree: &Tree, point: Point) -> Vec<Span> {
    let mut node = match tree
        .root_node()
        .named_descendant_for_point_range(point, point)
    {
        Some(n) => n,
        None => return vec![],
    };

    let mut ranges = vec![node_to_span(node)];
    while let Some(parent) = node.parent() {
        ranges.push(node_to_span(parent));
        node = parent;
    }
    ranges
}

#[cfg(test)]
#[path = "cursor_context_tests.rs"]
mod tests;
