//! Cursor context detection — all on-demand tree walking lives here.
//!
//! Rule: if it touches the tree, it goes in this module.
//! FileAnalysis handles resolution via table lookups; this module
//! figures out *what* the user is doing at the cursor.

use std::collections::HashSet;
use tree_sitter::{Node, Point, Tree};

use crate::cst::{node_to_span, Field, Kind, KnownText, NodeExt};
use crate::build::cursor_positions::CursorPosition;
use crate::model::class_names::{Called, ClassTable, Inherits};
use crate::model::conventions::{LanguageConventions, RuntimeVocabulary};
use crate::model::file_analysis::{
    object_of, ArgPlace, CrossFileLookup, FileAnalysis, InferredType, ParamInfo, ParamPass, Passed, Span, WrittenReceiver,
};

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
    Method { invocant_type: Option<InferredType>, receiver: WrittenReceiver },
    /// After `$var->{` or `$hash{` — hash key completion. Type is resolved when available.
    /// `held` is the owners of the keys the hash carries when it is the
    /// value another key holds (`$n->{next}{`): there the answer, even
    /// empty, since the variable's text names the level above.
    HashKey {
        owner_type: Option<InferredType>,
        var_text: String,
        source_sub: Option<String>,
        held: Option<crate::model::file_analysis::KeyOwners>,
        /// The hash, or the reference to it, as the source writes it.
        written: Option<WrittenReceiver>,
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
    /// Where a word names a class: in the import list of `use parent` or
    /// `use base`.
    Class(ClassAt),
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

/// A class being named in a slot that takes one.
#[derive(Debug, PartialEq)]
pub struct ClassAt {
    pub prefix: String,
    /// What an accepted name replaces, and whether it needs quotes, as in
    /// `RuntimeWordAt`.
    pub typed: Span,
    pub unquoted: bool,
    /// A package this file declares can be the class, too.
    pub declared_here: bool,
    /// The package at the cursor will inherit from the class, so it is not
    /// itself the one.
    pub inherits: bool,
    /// The slot's flag, where it can still be written.
    pub flag: Option<String>,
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
    /// What a method call is made on.
    pub receiver: Option<WrittenReceiver>,
    /// Zero-based index of the active parameter: the arguments before the
    /// cursor, by the commas and a first one written without
    /// ([`CallContext::lead`]).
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
    pub first_arg_string: Option<KnownText>,
    /// Where the callee's name token starts, when the tree states one:
    /// what names the call's ref (`FileAnalysis::callee_at`).
    pub name_start: Option<Point>,
    /// How the first argument is written, when no comma comes after it.
    pub lead: Option<LeadKind>,
    /// Where the cursor sits among the call's written arguments.
    pub site: ArgSite,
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
    /// The argument the cursor is in, whose key is being typed and so not
    /// already written.
    typing: Option<usize>,
    /// Each written argument's span.
    pub spans: Vec<(Point, Point)>,
}

impl ArgSite {
    /// The site among the arguments after the one holding `at`
    /// (`emit(ready => |)` → the handler's own arguments); `None` when the
    /// cursor is not past it.
    pub fn after(&self, at: Point) -> Option<ArgSite> {
        let k = self.spans.iter().position(|&(s, e)| s <= at && at < e)?;
        (self.place > k).then(|| self.past(k + 1))
    }

    /// The site among the arguments after the first `n`.
    pub fn past(&self, n: usize) -> ArgSite {
        ArgSite {
            place: self.place.saturating_sub(n),
            hash: self.hash.clone(),
            keys: self.keys.iter().skip(n).cloned().collect(),
            typing: self.typing.and_then(|t| t.checked_sub(n)),
            spans: self.spans.iter().skip(n).copied().collect(),
        }
    }

    /// How the argument at `place` reaches a callee taking `params`. Perl
    /// passes one flat list, so an argument past where the callee's names
    /// begin is a name or the value after it.
    pub fn passed(&self, params: &[ParamInfo], place: usize) -> Passed<'_> {
        let names = match params.iter().enumerate().find(|(_, p)| p.pass != ParamPass::Positional) {
            Some((n, p)) if p.pass.takes_name() && n <= place => n,
            _ => return Passed::Place(place),
        };
        let pair = names + (place - names) / 2 * 2;
        let name = self.keys.get(pair).and_then(Option::as_deref);
        // A name half typed is none of theirs yet.
        let settled = |n: &&str| self.typing != Some(pair) || params.iter().any(|p| p.label() == Some(*n));
        match name.filter(settled) {
            Some(name) => Passed::Name(name),
            None => Passed::NewName { used: self.names_after(names).collect() },
        }
    }

    /// Whether the cursor is at a key of the names a callee collects after
    /// `offset` places, and the names already written there.
    pub fn named_key_after(&self, offset: usize) -> (bool, HashSet<String>) {
        let at_key = self.place >= offset && (self.place - offset) % 2 == 0;
        (at_key, self.names_after(offset).map(str::to_string).collect())
    }

    /// The names already written among the pairs after `offset` places.
    fn names_after(&self, offset: usize) -> impl Iterator<Item = &str> {
        let pairs = self.keys.iter().enumerate().skip(offset).step_by(2);
        pairs.filter(|(i, _)| Some(*i) != self.typing).filter_map(|(_, k)| k.as_deref())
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
        keys: elements.iter().map(|e| extract_key_text(*e, source)).collect(),
        typing: elements.get(place).filter(|e| e.start_position() <= point).map(|_| place),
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
                        written: Some(WrittenReceiver::name(var_text, at)),
                    };
                }
            }
            // Direct hash access: $hash{. A lone sigil (`${`) names no hash:
            // it opens a braced variable name, the sigil trigger below.
            let var_text = extract_invocant_from_prefix(prefix);
            if var_text.len() > 1 && var_text.starts_with('$') {
                let at = Point::new(point.row, prefix.len() - var_text.len());
                let owner_type = resolve_text_invocant(var_text, at, analysis, module_index);
                return CursorContext::HashKey {
                    owner_type,
                    var_text: var_text.to_string(),
                    source_sub: None,
                    held: None,
                    written: None,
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
                let start = Point::new(point.row, prefix.len() - invocant.len());
                let invocant_type = resolve_text_invocant(invocant, start, analysis, module_index);
                return CursorContext::Method { invocant_type, receiver: WrittenReceiver::name(invocant, start) };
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

/// Whether `text` ends a term, so that a sigil glued to it is an operator.
fn ends_a_term(text: &str) -> bool {
    text.ends_with(|c: char| is_perl_word_char(c) || matches!(c, ')' | ']' | '}'))
}

/// Walk back through the prefix to find a `Word(::Word)*` package
/// name immediately preceding the cursor's `::`. Stops at any
/// non-identifier / non-`:` character.
///
/// Character-aware on purpose: Perl under `use utf8` allows Unicode
/// word characters in identifiers (e.g. `Acmé::Util`), so we can't
/// walk bytes — a UTF-8 continuation byte would stop the walkback
/// early.
/// TODO(cursor-path-from-tree): the cursor's enclosing node already knows
/// what is a qualified name. Rule: ask it, and walk the text only inside an
/// ERROR node.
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

/// Without an analysis there is no sub table or use-map to consult, so a
/// bareword is its own spelling and nothing else has an answer.
fn resolve_text_invocant(
    text: &str,
    start: Point,
    analysis: Option<&FileAnalysis>,
    module_index: Option<&dyn CrossFileLookup>,
) -> Option<InferredType> {
    use crate::model::conventions::InvocantText;
    match (analysis, InvocantText::parse(text)) {
        (Some(a), _) => a.written_receiver_type(&WrittenReceiver::name(text, start), module_index),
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

/// `node` and every node around it, innermost first.
fn outward(node: Node) -> impl Iterator<Item = Node> {
    let mut next = Some(node);
    std::iter::from_fn(move || {
        let here = next?;
        next = here.parent();
        Some(here)
    })
}

/// The context of a position the language's document marks. `conventions`
/// say which modules' import lists are a closed vocabulary, `classes` which
/// name classes, and `takes_a_class` whether what a call runs does at an
/// argument (`FileAnalysis::takes_a_class`): `None` where it does not, which
/// is code like any other. Whether another module's list has anything to offer
/// is the index's to say (`exports_nothing`).
pub fn context_of_position(
    position: CursorPosition,
    conventions: &LanguageConventions,
    classes: &ClassTable,
    takes_a_class: impl Fn(&Called, &ArgPlace) -> Option<Inherits>,
) -> Option<CursorContext> {
    let word = |vocabulary, typed, unquoted| CursorContext::RuntimeWord(RuntimeWordAt { vocabulary, typed, unquoted });
    Some(match position {
        CursorPosition::Module { prefix } => {
            CursorContext::UseStatement { module_prefix: prefix, in_import_list: false, module_name: None }
        }
        CursorPosition::Import { module, first, prefix, typed, unquoted } => {
            if let Some(row) = classes.import_list(&module) {
                return Some(CursorContext::Class(ClassAt {
                    prefix,
                    typed,
                    unquoted,
                    declared_here: row.finds_declared(first.as_deref()),
                    inherits: row.inherits.at_all(),
                    flag: row.flag().filter(|_| first.is_none()).map(str::to_string),
                }));
            }
            let vocabulary = RuntimeVocabulary::PragmaWords(module);
            if !conventions.runtime_words(&vocabulary).is_empty() {
                return Some(word(vocabulary, typed, unquoted));
            }
            let RuntimeVocabulary::PragmaWords(module) = vocabulary else { unreachable!("made above") };
            CursorContext::UseStatement { module_prefix: String::new(), in_import_list: true, module_name: Some(module) }
        }
        CursorPosition::Argument { called, place, prefix, typed } => {
            let inherits = takes_a_class(&called, &place)?.at_all();
            CursorContext::Class(ClassAt { prefix, typed, unquoted: false, declared_here: true, inherits, flag: None })
        }
        CursorPosition::Version { typed } => word(RuntimeVocabulary::Versions, typed, false),
        CursorPosition::DocCommand { typed } => word(RuntimeVocabulary::DocCommands, typed, false),
        CursorPosition::Jump { labels } => CursorContext::Jump { labels },
        CursorPosition::Caret { written, typed } => {
            let mut name = written.chars();
            CursorContext::Variable {
                sigil: name.next().unwrap_or_default(),
                prefix: name.as_str().to_string(),
                declaring: false,
                replaces: Some(typed),
            }
        }
    })
}

/// Whether a class named at the cursor is code the file has to have loaded,
/// so that accepting one may write its `use` line. In a string or a comment
/// the name is text; on a `package` line it is being declared; an `:isa` or
/// a `use` line loads what it names.
pub fn takes_use_line(tree: &Tree, point: Point) -> bool {
    let check_point = Point::new(point.row, point.column.saturating_sub(1));
    for n in around(tree.root_node().descendant_for_point_range(check_point, check_point)) {
        match n.kind_of() {
            Kind::StringLiteral
            | Kind::InterpolatedStringLiteral
            | Kind::QuotedWordList
            | Kind::CommandString
            | Kind::HeredocContent
            | Kind::HeredocToken
            | Kind::MatchRegexp
            | Kind::QuotedRegexp
            | Kind::SubstitutionRegexp
            | Kind::TransliterationExpression
            | Kind::Comment
            | Kind::Pod
            | Kind::DataSection
            | Kind::PackageStatement
            | Kind::ClassStatement
            | Kind::RoleStatement
            | Kind::Attribute
            | Kind::UseStatement => return false,
            // Code again inside any of those: `"@{[ Shop::‸ ]}"`, a class body.
            Kind::Block => return true,
            _ => {}
        }
    }
    true
}

/// Extract the invocant token from the text before `->` or `{`.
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
                                    return Some(method_context_on(parent, source, analysis, module_index));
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
                        return Some(method_context_on(invocant_node, source, analysis, module_index));
                    }
                }
            }
            Kind::HashElementExpression => {
                // Check if cursor is inside the {key} part
                if let Some(base) = current.named_child(0) {
                    if base.end_position() < point {
                        return Some(key_context_on(crate::cst::peel_groups(base), source, point, analysis, module_index));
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
                            written: None,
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
            Kind::Block | Kind::ClassStatement | Kind::PackageStatement => return None,
            kind if crate::cst::is_callable_boundary(kind) => return None,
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

/// The type of the value at `node`: a variable's at the cursor, where the
/// build recorded no read of it, else what the build recorded at its span.
fn resolve_node_type(
    node: Node,
    source: &[u8],
    analysis: &FileAnalysis,
    point: Point,
    module_index: Option<&dyn CrossFileLookup>,
) -> Option<InferredType> {
    let span = node_to_span(node);
    match node.kind_of() {
        Kind::Scalar | Kind::Array | Kind::Hash => {
            let text = node.utf8_text(source).ok()?;
            let at = analysis.read_at(span).unwrap_or(crate::model::witnesses::ReadPoint::position(point));
            analysis.variable_type_whole(text, at, module_index).or_else(|| analysis.expr_type_whole(span, module_index))
        }
        _ => analysis.expr_type_whole(span, module_index),
    }
}

#[cfg(test)]
pub fn resolve_expression_type(
    analysis: &FileAnalysis,
    node: Node,
    source: &[u8],
    module_index: Option<&dyn CrossFileLookup>,
) -> Option<InferredType> {
    resolve_node_type(node, source, analysis, node.start_position(), module_index)
}

/// The method slot on the receiver at `node`.
fn method_context_on(
    node: Node,
    source: &[u8],
    analysis: &FileAnalysis,
    module_index: Option<&dyn CrossFileLookup>,
) -> CursorContext {
    let receiver = crate::cst::written_receiver(node, source);
    CursorContext::Method { invocant_type: analysis.written_receiver_type(&receiver, module_index), receiver }
}

/// The key slot on the hash `base` yields: its type, its text, and, for
/// anything but a variable, whose keys its value carries.
fn key_context_on(
    base: Node,
    source: &[u8],
    point: Point,
    analysis: &FileAnalysis,
    module_index: Option<&dyn crate::model::file_analysis::CrossFileLookup>,
) -> CursorContext {
    // An expression's value answers alone: only a variable's text names whose
    // keys it holds. An element's value is what its key holds.
    let held = crate::cst::canonical_var_name(base, source).is_none().then(|| {
        let key = base.is(Kind::HashElementExpression).then(|| base.field(Field::Key)).flatten();
        analysis.value_keys_owner_at(node_to_span(base), key.map(|k| k.start_position()), module_index)
    });
    let named = crate::cst::canonical_var_name(base, source).map(crate::model::conventions::Invocant::assume_canonical);
    CursorContext::HashKey {
        written: Some(WrittenReceiver { invocant: named.unwrap_or(crate::model::conventions::Invocant::Expr), span: node_to_span(base) }),
        owner_type: resolve_node_type(base, source, analysis, point, module_index),
        var_text: base.utf8_text(source).unwrap_or("").to_string(),
        source_sub: None,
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
    // The expression an arrow follows, whatever its shape.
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
            _ if child.is_extra() => {}
            // The name being typed after the arrow.
            "method" | "bareword" | "function" if saw_arrow && child.end_position() >= point => {}
            _ if child.is_named() => {
                last_expr = Some(crate::cst::peel_groups(child));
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
        return Some(method_context_on(expr, source, analysis, module_index));
    }

    None
}

// ---- Call context detection (tree-based) ----

/// Find the enclosing function/method call at the cursor, if any.
/// Returns a CallContext with everything pre-computed from the tree.
pub fn find_call_context(tree: &Tree, source: &[u8], point: Point) -> Option<CallContext> {
    Some(call_context(find_call_at_cursor(tree, source, point)?, source, point))
}

/// The call whose callee's name the cursor is on (`fo|o(1)`, `foo|(1)`,
/// `$o->me|th`), innermost first. Its argument facts describe the call as
/// written; the cursor is in none of its arguments.
pub fn find_named_call(tree: &Tree, source: &[u8], point: Point) -> Option<CallContext> {
    let cursor = Cursor { at: point, written: None };
    let call = find_call_at_cursor_from(tree, source, point, &cursor, CallPart::Name)?;
    Some(call_context(call, source, point))
}

/// The cursor, and the last token written before it: spaces and comments
/// between the two belong to no node, and a call written without
/// parentheses has no closer to say it goes on (`shop_total 1, |`).
#[derive(Debug, Clone, Copy)]
struct Cursor {
    at: Point,
    written: Option<Written>,
}

/// The last token before a cursor.
#[derive(Debug, Clone, Copy)]
struct Written {
    /// Its last character.
    last: Point,
    end: Point,
    /// Whether it separates arguments, so another is to come.
    separator: bool,
}

impl Cursor {
    fn new(tree: &Tree, source: &[u8], at: Point) -> Cursor {
        Cursor { at, written: written_before(tree, source, at) }
    }

    /// Whether the cursor is still writing what ends at `end`, with nothing
    /// but space between: on the same line, or on any after a separator.
    fn goes_on_from(&self, end: Point) -> bool {
        self.written.is_some_and(|w| w.end == end && end < self.at && (w.separator || end.row == self.at.row))
    }
}

fn written_before(tree: &Tree, source: &[u8], at: Point) -> Option<Written> {
    let mut byte = crate::build::cursor_sentinel::point_to_byte(std::str::from_utf8(source).ok()?, at);
    loop {
        byte -= source[..byte].iter().rev().take_while(|b| b.is_ascii_whitespace()).count();
        let last = byte.checked_sub(1)?;
        let token = tree.root_node().descendant_for_byte_range(last, byte)?;
        if token.is(Kind::Comment) {
            byte = token.start_byte();
            continue;
        }
        let end = token.end_position();
        // A token the cursor is inside ends past it.
        let end = if token.end_byte() == byte { end } else { at };
        return Some(Written {
            last: Point::new(end.row, end.column.saturating_sub(1)),
            end,
            separator: is_separator(token, source),
        });
    }
}

/// `,` or `=>`, which is one.
fn is_separator(token: Node, source: &[u8]) -> bool {
    !token.is_named() && matches!(&source[token.byte_range()], b"," | b"=>")
}

/// The call a lone word before the cursor may be, its arguments still to
/// come (`shop_total |`): the tree has no call yet, so whether the word
/// names one is the caller's to ask.
pub fn find_bare_call(tree: &Tree, source: &[u8], point: Point) -> Option<CallContext> {
    let cursor = Cursor::new(tree, source, point);
    let last = cursor.written?.last;
    let word = tree.root_node().named_descendant_for_point_range(last, last)?;
    let holder = outward(word).nth(1)?;
    let lone = match word.kind_of() {
        Kind::Bareword => holder.field(Field::Name) != Some(word),
        Kind::Function => holder.field(Field::Function) != Some(word),
        _ => false,
    };
    if !lone || !cursor.goes_on_from(word.end_position()) {
        return None;
    }
    let name = word.utf8_text(source).ok()?;
    Some(call_context(CallParts::function(name, None, Some(word.start_position())), source, point))
}

/// A call as found in the tree.
struct CallParts<'a> {
    /// The callee's name.
    name: String,
    /// Whether it is a method call.
    is_method: bool,
    /// What a method call is made on.
    receiver: Option<WrittenReceiver>,
    /// The argument that stands ahead of the list.
    lead: Option<Lead<'a>>,
    /// The argument list.
    args: Option<Node<'a>>,
    /// Where the callee's name token starts, when the tree states one.
    name_start: Option<Point>,
}

impl<'a> CallParts<'a> {
    fn function(name: impl Into<String>, args: Option<Node<'a>>, name_start: Option<Point>) -> Self {
        CallParts { name: name.into(), is_method: false, receiver: None, lead: None, args, name_start }
    }

    fn method(name: &str, receiver: Option<WrittenReceiver>, args: Option<Node<'a>>, name_start: Option<Point>) -> Self {
        CallParts { is_method: true, receiver, ..CallParts::function(name, args, name_start) }
    }
}

/// A call's first argument, where the tree holds it apart from the list:
/// the block or handle written with no comma after it (`first { … } @a`,
/// `print {$fh} "x"`, `sort by_name @a`), or `map EXPR, LIST`'s expression.
#[derive(Debug, Clone, Copy)]
struct Lead<'a> {
    node: Node<'a>,
    /// The comma after it, where one is written.
    comma: Option<Node<'a>>,
}

impl<'a> Lead<'a> {
    /// The one `call` is written with, `None` where its first argument is in
    /// its list.
    fn of(call: Node<'a>, source: &[u8]) -> Option<Lead<'a>> {
        match call.kind_of() {
            Kind::MapGrepExpression | Kind::SortExpression => {
                let node = call.field(Field::Callback)?;
                let after = (0..call.child_count()).filter_map(|i| call.child(i)).find(|c| c.start_byte() >= node.end_byte());
                let comma = after.filter(|c| is_separator(*c, source));
                Some(Lead { node, comma })
            }
            _ => {
                let held = call.elements().find(|c| c.is(Kind::IndirectObject));
                // `print STDERR |`: a handle with nothing after it yet.
                let alone = || call.field(Field::Arguments).filter(|a| a.is(Kind::Filehandle));
                held.or_else(alone).map(|node| Lead { node, comma: None })
            }
        }
    }

    fn written(&self) -> Option<LeadKind> {
        let block = self.node.is(Kind::Block) || self.node.elements().next().is_some_and(|n| n.is(Kind::Block));
        self.comma.is_none().then_some(if block { LeadKind::Block } else { LeadKind::Word })
    }

    /// Whether the cursor has gone past it, to the arguments after it.
    fn passed(&self, cursor: Point) -> bool {
        self.comma.unwrap_or(self.node).end_position() <= cursor
    }
}

/// How a first argument with no comma after it is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LeadKind {
    Block,
    Word,
}
fn call_context(call: CallParts, source: &[u8], point: Point) -> CallContext {
    let CallParts { name, is_method, receiver, lead, args: args_node, name_start } = call;
    let in_list = args_node.map_or(0, |args| active_slot_in_node(args, point));
    let active_param = match lead {
        Some(lead) if lead.passed(point) => in_list + 1,
        Some(_) => 0,
        None => in_list,
    };

    let at_key_position = match args_node {
        Some(args) => count_separators_before(args, point) % 2 == 0,
        None => true, // no args yet = key position
    };

    let used_keys = match args_node {
        Some(args) => used_keys_in_pairs(args, source, point),
        None => HashSet::new(),
    };

    let first_arg_string = args_node.filter(|_| lead.is_none()).and_then(|args| first_arg_as_string(args, source));

    let listed = args_node.map(crate::cst::list_elements_or_self).unwrap_or_default();
    let written: Vec<Node> = lead.map(|l| l.node).into_iter().chain(listed).collect();
    let site = arg_site(&written, source, point);

    CallContext {
        name,
        is_method,
        receiver,
        active_param,
        at_key_position,
        used_keys,
        first_arg_string,
        name_start,
        lead: lead.and_then(|l| l.written()),
        site,
    }
}

/// If the first argument of a call is a string literal or bareword, return
/// its content. Used for string-dispatch signature help.
fn first_arg_as_string(args: Node, source: &[u8]) -> Option<KnownText> {
    let first = if args.is(Kind::ListExpression) || args.is(Kind::ParenthesizedExpression) {
        crate::cst::nth_element(args, 0)?
    } else {
        args
    };
    match first.kind_of() {
        Kind::StringLiteral | Kind::InterpolatedStringLiteral => {
            KnownText::quoted(first, source)
        }
        Kind::Bareword | Kind::AutoquotedBareword => KnownText::word(first, source),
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
    // From the last token written, which the argument being typed belongs
    // with (`f(g 1, |)` is `g`'s), then from what follows the cursor.
    let cursor = Cursor::new(tree, source, point);
    for pt in cursor.written.map(|w| w.last).into_iter().chain([point]) {
        if let Some(result) = find_call_at_cursor_from(tree, source, pt, &cursor, CallPart::Arguments) {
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
    fn holds(self, call: Node, callee: Node, cursor: &Cursor, source: &[u8]) -> bool {
        match self {
            CallPart::Name => callee.start_position() <= cursor.at && cursor.at <= callee.end_position(),
            CallPart::Arguments => in_arguments(call, callee, cursor, source),
        }
    }
}

/// Is `cursor` among the arguments of `call`, whose callee is `callee`?
/// They run from just past the callee's last character to the call's
/// closing `)` — or, for a parenless call, to the call's end and the space
/// after it (`Cursor::goes_on_from`), since a cursor there is still typing
/// the last argument or the next. A cursor on the callee or on what comes before it (a method's invocant) is naming
/// a callee, and one past the `)` has left the call: in both the walk goes
/// on to an enclosing call (`f($o->|m(1))` and `f(m(1)|, 2)` are `f`'s
/// argument). The callee is the last thing written before the arguments in
/// every call shape, and the closer the last thing after them, which is
/// why one pair of boundaries serves them all. A block or handle ahead of
/// the arguments is before them too: in a block the cursor writes statements.
fn in_arguments(call: Node, callee: Node, cursor: &Cursor, source: &[u8]) -> bool {
    let lead = Lead::of(call, source).filter(|l| l.comma.is_none());
    // The closer is the call's last child when that is a token past the
    // callee: every other call shape ends in a named node (its arguments).
    // A zero-width closer is one the parser recovered, not one written.
    let closer = call
        .child_count()
        .checked_sub(1)
        .and_then(|last| call.child(last))
        .filter(|c| !c.is_named() && *c != callee && c.start_byte() < c.end_byte());
    if cursor.at <= lead.map_or(callee, |l| l.node).end_position() {
        return false;
    }
    match closer {
        Some(c) => cursor.at <= c.start_position(),
        None => cursor.at <= call.end_position() || cursor.goes_on_from(call.end_position()),
    }
}

fn find_call_at_cursor_from<'a>(
    tree: &'a Tree,
    source: &'a [u8],
    start_point: Point,
    cursor: &Cursor,
    part: CallPart,
) -> Option<CallParts<'a>> {
    let node = tree.root_node().descendant_for_point_range(start_point, start_point)?;

    for node in outward(node).take(30) {
        match node.kind_of() {
            Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression
                if node.field(Field::Function).is_some_and(|f| part.holds(node, f, cursor, source)) =>
            {
                let fname = node.field(Field::Function)?;
                let name = fname.utf8_text(source).ok()?;
                let lead = Lead::of(node, source);
                let args = node.field(Field::Arguments).filter(|a| lead.is_none_or(|l| l.node != *a));
                return Some(CallParts { lead, ..CallParts::function(name, args, Some(fname.start_position())) });
            }
            // A builtin the grammar knows by its word (`lc $x`, `map { … } @a`).
            Kind::Func1opCallExpression | Kind::MapGrepExpression | Kind::SortExpression
                if node.child(0).is_some_and(|w| part.holds(node, w, cursor, source)) =>
            {
                let word = node.child(0)?;
                let args = node.field(Field::List).or_else(|| crate::cst::argument_list(node));
                let call = CallParts::function(word.utf8_text(source).ok()?, args, Some(word.start_position()));
                return Some(CallParts { lead: Lead::of(node, source), ..call });
            }
            // `$f->(…)`: the operand holds the callable.
            Kind::CoderefCallExpression
                if crate::cst::NodeExt::elements(&node).next().is_some_and(|o| part.holds(node, o, cursor, source)) =>
            {
                let operand = crate::cst::NodeExt::elements(&node).next()?;
                let name = operand.utf8_text(source).ok()?;
                let args = node.field(Field::Arguments);
                return Some(CallParts::function(name, args, Some(operand.start_position())));
            }
            Kind::MethodCallExpression
                if node.field(Field::Method).is_some_and(|m| part.holds(node, m, cursor, source)) =>
            {
                let mname = node.field(Field::Method)?;
                let name = mname.utf8_text(source).ok()?;
                let name_start = Some(mname.start_position());
                let receiver = node.field(Field::Invocant).map(|n| crate::cst::written_receiver(n, source));
                let args = node.field(Field::Arguments);
                if args.is_some() {
                    return Some(CallParts::method(name, receiver, args, name_start));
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
                return Some(CallParts::method(name, receiver, args_from_error, name_start));
            }
            // Recovery reads only arguments: a half-typed call's name is
            // still a word, and naming needs a callee the tree states.
            Kind::Error if part == CallPart::Arguments => {
                if let Some(result) = parse_call_from_error(node, source, cursor.at) {
                    return Some(result);
                }
                if let Some(result) = find_call_from_error_sibling(node, source, cursor.at) {
                    return Some(result);
                }
            }
            _ => {}
        }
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
            let receiver = call_node.field(Field::Invocant).map(|n| crate::cst::written_receiver(n, source));
            let args = call_node.field(Field::Arguments).or(args_node);
            Some(CallParts::method(name, receiver, args, Some(mname.start_position())))
        }
        Kind::FunctionCallExpression | Kind::AmbiguousFunctionCallExpression => {
            let fname = call_node.field(Field::Function)?;
            let name = fname.utf8_text(source).ok()?;
            let args = call_node.field(Field::Arguments).or(args_node);
            Some(CallParts::function(name, args, Some(fname.start_position())))
        }
        Kind::Bareword => {
            let name = call_node.utf8_text(source).ok()?;
            Some(CallParts::function(name, args_node, Some(call_node.start_position())))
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
    let mut func_name: Option<Node<'a>> = None;
    let mut method_name: Option<Node<'a>> = None;
    // The last finished expression: what an arrow after it is called on.
    let mut before_arrow: Option<Node<'a>> = None;
    let mut receiver: Option<Node<'a>> = None;
    let mut found_open_paren = false;
    let mut args_node: Option<Node<'a>> = None;

    for i in 0..error.child_count() {
        let child = error.child(i)?;
        if child.kind() == "->" {
            receiver = before_arrow;
            func_name = None;
        } else if child.is(Kind::Method) && receiver.is_some() {
            method_name = Some(child);
        } else if child.is(Kind::Bareword) || child.is(Kind::Function) {
            func_name = Some(child);
            before_arrow = Some(child);
        } else if child.kind() == "(" {
            found_open_paren = true;
        } else if child.is(Kind::ListExpression) && found_open_paren {
            args_node = Some(child);
        } else if child.is_named() {
            before_arrow = Some(child);
        }
    }
    let text = |n: Node| n.utf8_text(source).ok().map(str::to_string);

    if !found_open_paren {
        return None;
    }

    if let Some(name) = method_name.and_then(text) {
        Some(CallParts::method(&name, receiver.map(|n| crate::cst::written_receiver(n, source)), args_node, None))
    } else if let Some(name) = func_name.and_then(text) {
        Some(CallParts::function(name, args_node, None))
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
                    return Some(CallParts::function(text, args_node, None));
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
            crate::cst::Element::Word { text, .. } => Some(text.into()),
        })
        .collect()
}

/// Extract the text of a key node (bareword, string literal, etc.)
fn extract_key_text(node: Node, source: &[u8]) -> Option<String> {
    match node.kind_of() {
        Kind::AutoquotedBareword => node.utf8_text(source).ok().map(|s| s.to_string()),
        Kind::StringLiteral | Kind::InterpolatedStringLiteral => {
            KnownText::quoted(node, source).map(String::from)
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
            Some(s) => vec![crate::build::plugin::ArgInfo::word(s.clone(), crate::model::file_analysis::Span { start: point, end: point })],
            None => Vec::new(),
        };
        CallFrame {
            is_method: c.is_method,
            name: c.name.clone(),
            receiver_text: c.receiver.as_ref().and_then(|r| {
                let node = tree.root_node().descendant_for_point_range(r.span.start, r.span.end)?;
                Some(node.utf8_text(source).ok()?.to_string())
            }),
            receiver_isa: {
                let mut isa: Vec<String> = Vec::new();
                for class in analysis.written_receiver_classes(c.receiver.as_ref(), module_index).anywhere() {
                    analysis.for_each_ancestor_class(class, module_index, |above| {
                        if !isa.iter().any(|c| c == above) {
                            isa.push(above.to_string());
                        }
                        std::ops::ControlFlow::Continue(())
                    });
                }
                isa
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
    around(tree.root_node().named_descendant_for_point_range(point, point)).map(node_to_span).collect()
}

/// `node` and every node around it, innermost first.
fn around(mut node: Option<Node>) -> impl Iterator<Item = Node> {
    std::iter::from_fn(move || {
        let at = node?;
        node = at.parent();
        Some(at)
    })
}

#[cfg(test)]
#[path = "cursor_context_tests.rs"]
mod tests;
