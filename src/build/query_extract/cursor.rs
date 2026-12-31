//! The pack document read at cursor time: the member accesses it states
//! over a tree the extractor never saw (the cursor sentinel's reparse,
//! `cursor_sentinel.rs`). Which nodes are member accesses, which is the
//! receiver and which token the operator, is the document's to say; the
//! sentinel asks here instead of keeping a table of node kinds.

use super::*;
use crate::model::file_analysis::{NameTable, MemberMode, MemberOp, MemberReach, SpaceAsk, SpaceSet, Span};
use std::cell::OnceCell;
use tree_sitter::Node;

/// One member access the document states: a `@ref.member.value` or
/// `@ref.member.call` token and the `@member.recv` its match joins.
#[derive(Clone, Copy)]
pub struct MemberSite<'t> {
    /// The access's own node: its read (`@expr.member`) or its call
    /// (`@expr.call`).
    pub node: Node<'t>,
    pub recv: Node<'t>,
    pub name: Node<'t>,
    pub mode: MemberMode,
    /// The operator token the match names (`@member.op`).
    pub op: Option<Node<'t>>,
}

/// What the document says of an operator token and the member after it.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct MemberFacts {
    /// Which operator the token is (`@member.op.<which>`).
    pub op: Option<MemberOp>,
    /// What the operator reaches (`@space.<name>[.<mark>]` on the token);
    /// `None` when it states none.
    pub offers: Option<MemberReach>,
    /// Words written after the operator that name no member
    /// (`#set! member.word`).
    pub words: Vec<String>,
    /// The namespaces the access's own name token searches.
    pub spaces: Option<SpaceAsk>,
    /// The member as written, where that is more than its name
    /// (`@member.spelled`: php's `$x`).
    pub spelled: Option<Span>,
}

/// A pack's document over one parsed buffer.
pub struct CursorDocument<'t, 's> {
    compiled: &'static CompiledPack,
    root: Node<'t>,
    source: &'s [u8],
    /// Built on the first structural predicate, over the whole tree, so a
    /// match rooted anywhere reads its real parent.
    syntax: OnceCell<crate::cst::SyntaxForest<'t>>,
}

impl<'t, 's> CursorDocument<'t, 's> {
    /// `None` when the document does not compile, which extraction reports.
    pub fn new(tree: &'t Tree, source: &'s [u8], pack: &LangPack) -> Option<Self> {
        let compiled = cached_query(&tree.language(), pack).ok()?;
        Some(CursorDocument { compiled, root: tree.root_node(), source, syntax: OnceCell::new() })
    }

    /// Every admitted match rooted in `under`'s subtree, or, with `bytes`,
    /// every one over the whole tree that touches that range.
    fn each_match(
        &self,
        under: Node<'t>,
        bytes: Option<std::ops::Range<usize>>,
        mut f: impl FnMut(usize, &[(Node<'t>, Capture)]),
    ) {
        use crate::build::query_run::From;
        let from = bytes.map_or(From::Tree, From::Bytes);
        let mut caps: Vec<(Node<'t>, Capture)> = Vec::new();
        crate::build::query_run::each_match(&self.compiled.query, under, self.source, from, |m| {
            let syntax = || self.syntax.get_or_init(|| crate::cst::SyntaxForest::new(self.root));
            if !crate::build::query_predicates::admits(&self.compiled.query, m, syntax) {
                return;
            }
            caps.clear();
            caps.extend(m.captures().iter().filter_map(|c| Some((c.node, self.compiled.captures[c.index as usize]?))));
            f(m.pattern_index, &caps);
        });
    }

    /// The member access a match states, if it states one.
    fn site_of(caps: &[(Node<'t>, Capture)]) -> Option<MemberSite<'t>> {
        let find = |want: &dyn Fn(Capture) -> bool| caps.iter().find(|(_, c)| want(*c)).map(|(n, _)| *n);
        let (name, mode) = caps.iter().find_map(|(n, c)| match c {
            Capture::Ref(RefCap::MemberValue) => Some((*n, MemberMode::Value)),
            Capture::Ref(RefCap::MemberCall) => Some((*n, MemberMode::Callable)),
            _ => None,
        })?;
        let recv = find(&|c| matches!(c, Capture::Member(MemberCap::Recv | MemberCap::RecvName)))?;
        let node = find(&|c| matches!(c, Capture::Expr(ExprCap::Member | ExprCap::Call)))?;
        let op = find(&|c| c == Capture::Member(MemberCap::Op));
        Some(MemberSite { node, recv, name, mode, op })
    }

    /// The member access whose name token holds byte `at`.
    pub fn member_named_at(&self, at: usize) -> Option<MemberSite<'t>> {
        let mut found = None;
        self.each_match(self.root, Some(at..at + 1), |_, caps| {
            if found.is_none() {
                found = Self::site_of(caps).filter(|s| s.name.start_byte() <= at && at < s.name.end_byte());
            }
        });
        found
    }

    /// The member access whose own node is `node`.
    pub fn member_at(&self, node: Node<'t>) -> Option<MemberSite<'t>> {
        let mut found = None;
        self.each_match(node, None, |_, caps| {
            if found.is_none() {
                found = Self::site_of(caps).filter(|s| s.node == node);
            }
        });
        found
    }

    /// What the document says of `site`'s operator and name token.
    pub fn facts(&self, site: &MemberSite<'t>) -> MemberFacts {
        let mut facts = MemberFacts::default();
        let query = &self.compiled.query;
        self.each_match(site.node, None, |pattern, caps| {
            for (node, cap) in caps {
                if Some(*node) == site.op {
                    match cap {
                        Capture::MemberOp(which) => facts.op = Some(which.op()),
                        Capture::Space { id, mark } => {
                            let r = facts.offers.unwrap_or_default();
                            let marked = |set: SpaceSet, m| if *mark == Some(m) { set.with(*id) } else { set };
                            facts.offers = Some(MemberReach {
                                spaces: r.spaces.with(*id),
                                forward: marked(r.forward, SpaceMark::Forward),
                                spelled: marked(r.spelled, SpaceMark::Spelled),
                            });
                        }
                        _ => {}
                    }
                    for s in query.property_settings(pattern) {
                        if *s.key == *SettingKey::MemberWord.spelling() {
                            if let Some(w) = s.value.as_deref().filter(|w| !facts.words.iter().any(|x| x == w)) {
                                facts.words.push(w.to_string());
                            }
                        }
                    }
                }
                if *node == site.name {
                    if let Capture::Space { id, mark } = cap {
                        let a = facts.spaces.unwrap_or_default();
                        facts.spaces = Some(SpaceAsk {
                            search: a.search.with(*id),
                            illegal: if *mark == Some(SpaceMark::Illegal) { a.illegal.with(*id) } else { a.illegal },
                        });
                    }
                }
                if *cap == Capture::Member(MemberCap::Spelled)
                    && node.start_byte() <= site.name.start_byte()
                    && site.name.end_byte() <= node.end_byte()
                {
                    facts.spelled = Some(Span { start: node.start_position(), end: node.end_position() });
                }
            }
        });
        // A member written as declared (`Foo::$x`) is one of the namespaces
        // whose members the operator has written so, and no bare word.
        if facts.spelled.is_some() {
            if let Some(r) = &mut facts.offers {
                r.spaces = r.spaces.within(r.spelled);
            }
            facts.words.clear();
        }
        facts
    }
}

impl<'t> CursorDocument<'t, '_> {
    /// The identity typed so far at byte `at`, where the document spells
    /// one a dependency map places: the widest identity-spelling capture
    /// around `at`, cut at `at`, its leading namespace separator dropped.
    /// A reference counts only when written absolute (led by the
    /// separator), and an import name only when its statement names no
    /// module or prefix of its own: then the name is a member of that
    /// module (`from a.b import C`, `use A\B\{C}`). A relative import
    /// (`from .m import`) names the file's own package, never a map's.
    pub fn identity_prefix_at(&self, at: usize, pack: &LangPack) -> Option<String> {
        let mut best: Option<(Node<'t>, IdentitySpelling)> = None;
        self.each_match(self.root, Some(at..at + 1), |_, caps| {
            let has = |want: ImportCap| caps.iter().any(|(_, c)| *c == Capture::Import(want));
            if has(ImportCap::Relative) {
                return;
            }
            let qualified = has(ImportCap::Module) || has(ImportCap::Prefix);
            for (n, cap) in caps {
                let Some(spelling) = cap.identity_spelling() else { continue };
                if qualified && *cap == Capture::Import(ImportCap::Name) {
                    continue;
                }
                if n.start_byte() > at || at > n.end_byte() {
                    continue;
                }
                if best.is_none_or(|(b, _)| n.end_byte() - n.start_byte() > b.end_byte() - b.start_byte()) {
                    best = Some((*n, spelling));
                }
            }
        });
        let (node, spelling) = best?;
        let typed = std::str::from_utf8(self.source.get(node.start_byte()..at)?).ok()?;
        let sep = pack.names.use_map_sep().unwrap_or_default();
        let absolute = !sep.is_empty() && typed.starts_with(sep);
        if spelling == IdentitySpelling::Reference && !absolute {
            return None;
        }
        Some(if absolute { &typed[sep.len()..] } else { typed }.to_string())
    }

    /// The name reference being typed at byte `at`: how much of it is
    /// written, and the tables its place in the source looks it up in. A
    /// word standing alone may yet become any of them (`Dog::`, `dog()`,
    /// `DOG`).
    pub fn name_at(&self, at: usize) -> Option<(String, &'static [NameTable])> {
        let mut found: Option<(Node<'t>, &'static [NameTable])> = None;
        self.each_match(self.root, Some(at..at + 1), |_, caps| {
            for (n, cap) in caps.iter().filter(|(n, _)| n.start_byte() <= at && at < n.end_byte()) {
                let Some(table) = cap.name_table() else { continue };
                let whole = caps.iter().find(|(s, c)| *c == Capture::RefSpelled && s.start_byte() <= n.start_byte() && n.end_byte() <= s.end_byte());
                let tables = match table {
                    NameTable::Class => &NameTable::ALL[..1],
                    NameTable::Function => &NameTable::ALL[1..2],
                    NameTable::Constant => &NameTable::ALL[..],
                };
                if found.is_none_or(|(_, seen)| seen.len() < tables.len()) {
                    found = Some((whole.map_or(*n, |(s, _)| *s), tables));
                }
            }
        });
        let (node, tables) = found?;
        Some((std::str::from_utf8(self.source.get(node.start_byte()..at)?).ok()?.to_string(), tables))
    }

    /// The call whose argument list holds byte `at`: the innermost
    /// `@arity.args` a callee token (`@ref.call`, `@ref.member.call`, a
    /// construction's `@member.recv`) joins, once `at` is past that token.
    pub fn call_around(&self, at: usize) -> Option<WrittenCall<'t>> {
        let mut best: Option<(Node<'t>, Node<'t>)> = None;
        self.each_match(self.root, Some(at..at + 1), |_, caps| {
            let Some(args) = caps
                .iter()
                .find(|(n, c)| *c == Capture::Arity(ArityCap::Args) && n.start_byte() < at && at < n.end_byte())
                .map(|(n, _)| *n)
            else {
                return;
            };
            // A construction (`new Foo(…)`) calls the constructor of what
            // its receiver token names, where its call's ref sits; a value call (`$g(…)`), the
            // callable the value it reads holds.
            let constructs = caps.iter().any(|(_, c)| *c == Capture::Expr(ExprCap::Construct));
            let Some(callee) = caps
                .iter()
                .find(|(n, c)| {
                    n.end_byte() < at
                        && (matches!(c, Capture::Ref(RefCap::Call | RefCap::MemberCall) | Capture::Expr(ExprCap::ReadVarName))
                            || (constructs && *c == Capture::Member(MemberCap::Recv)))
                })
                .map(|(n, _)| *n)
            else {
                return;
            };
            if best.is_none_or(|(b, _)| args.end_byte() - args.start_byte() < b.end_byte() - b.start_byte()) {
                best = Some((args, callee));
            }
        });
        let (args, callee) = best?;
        // The arguments of this list (in any match that states it), the
        // lists nested in it, whose arguments and labels are their own
        // calls', and every label written inside it.
        let mut own: Vec<Node<'t>> = Vec::new();
        let mut nested: Vec<Node<'t>> = Vec::new();
        let mut labels: Vec<Node<'t>> = Vec::new();
        self.each_match(self.root, Some(args.start_byte()..args.end_byte()), |_, caps| {
            let states_args = caps.iter().any(|(n, c)| *c == Capture::Arity(ArityCap::Args) && *n == args);
            for (n, c) in caps {
                let within = args.start_byte() <= n.start_byte() && n.end_byte() <= args.end_byte();
                match c {
                    Capture::Arity(ArityCap::Args) if *n != args && within => nested.push(*n),
                    Capture::Arity(ArityCap::Arg) if states_args && !n.is_extra() => own.push(*n),
                    Capture::Arity(ArityCap::Label) if within => labels.push(*n),
                    _ => {}
                }
            }
        });
        let inside = |n: &Node<'t>| nested.iter().any(|o| o.start_byte() <= n.start_byte() && n.end_byte() <= o.end_byte());
        own.retain(|n| !inside(n));
        own.sort_by_key(|n| n.start_byte());
        own.dedup();
        labels.retain(|n| !inside(n));
        Some(WrittenCall { args, callee, own, labels })
    }

    /// The text of `node`, less the sentinel where it is spliced in.
    fn typed(&self, node: Node<'t>) -> Option<String> {
        let text = std::str::from_utf8(self.source.get(node.start_byte()..node.end_byte())?).ok()?;
        Some(text.replace(crate::build::cursor_sentinel::SENTINEL, ""))
    }

    /// The argument of `site` the cursor at `at` writes.
    pub fn argument_at(&self, site: &WrittenCall<'t>, at: usize) -> ArgumentAt {
        let label = |arg: &Node<'t>| {
            site.labels.iter().find(|l| arg.start_byte() <= l.start_byte() && l.end_byte() <= arg.end_byte()).copied()
        };
        // Past every argument with no other begun, the last is still being
        // written (`f(a |)`): the sentinel would be the next one.
        let here = site.own.iter().rposition(|a| a.start_byte() <= at);
        let before = &site.own[..here.unwrap_or(0)];
        ArgumentAt {
            place: before.iter().filter(|a| label(a).is_none()).count(),
            label: here.and_then(|i| label(&site.own[i])).and_then(|l| self.typed(l)),
        }
    }

    /// The call argument at `at` where it is a bare word that may yet be a
    /// label (an `@arity.arg` whose whole text is the word `word_start..`),
    /// and the labels the call's other arguments already pass. An argument
    /// already past its word (`f(a: |`, `f(x + |`) is a value, never a label.
    pub fn label_site_at(&self, at: usize, word_start: usize) -> Option<LabelSite> {
        let site = self.call_around(at)?;
        let arg = site.own.iter().find(|a| a.start_byte() <= at && at <= a.end_byte())?;
        let word_end = at + crate::build::cursor_sentinel::SENTINEL.len();
        if arg.start_byte() != word_start || arg.end_byte() != word_end {
            return None;
        }
        Some(LabelSite {
            written: self.compiled.label_written.clone()?,
            callee: site.callee_span(),
            used: site.labels.iter().filter(|l| !(l.start_byte() <= at && at <= l.end_byte())).filter_map(|l| self.typed(*l)).collect(),
        })
    }
}

/// A call around the cursor, as the document states it.
pub struct WrittenCall<'t> {
    args: Node<'t>,
    callee: Node<'t>,
    /// Its arguments, in written order.
    own: Vec<Node<'t>>,
    /// The name tokens of the ones it passes by name.
    labels: Vec<Node<'t>>,
}

impl WrittenCall<'_> {
    /// The callee token, at its place in the buffer as written (it lies
    /// before the cursor, so the sentinel moved nothing).
    pub fn callee_span(&self) -> Span {
        Span { start: self.callee.start_position(), end: self.callee.end_position() }
    }

    pub fn callee_bytes(&self) -> std::ops::Range<usize> {
        self.callee.byte_range()
    }

    /// Whether the argument list parsed.
    pub fn parsed(&self) -> bool {
        !self.args.has_error()
    }
}

/// The argument a cursor is in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArgumentAt {
    /// How many arguments the call passes by place before it.
    pub place: usize,
    /// The name it is passed by, where it is.
    pub label: Option<String>,
}

/// A call argument being written as a bare word: where label completion
/// offers the callee's named inputs (`CursorDocument::label_site_at`).
#[derive(Debug, Clone, PartialEq)]
pub struct LabelSite {
    /// The callee token, at its place in the buffer as written (it lies
    /// before the cursor, so the sentinel moved nothing).
    pub callee: Span,
    /// The labels the call's other arguments already pass.
    pub used: Vec<String>,
    /// What follows a label as written (`#set! label.written`).
    pub written: String,
}
