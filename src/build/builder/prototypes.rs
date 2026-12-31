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

use std::collections::{BTreeMap, HashMap, HashSet};
use tree_sitter::{InputEdit, Node, Parser, Point, Tree};

use crate::build::plugin::{PluginRegistry, StubSub};
use crate::cst::perl::{Field, Kind};
use crate::cst::{GlobWrite, NodeExt, SigiledArg};
use crate::model::builtins::{builtin_kind, runs_over_a_sub, BuiltinKind};
use crate::model::conventions::{
    prototype_is_unary, prototype_slots, prototype_takes_block, split_qualified, takes_by_reference, PrototypeSlot, PERL_ROOT_PACKAGE, PERL_SEP,
    PERL_SPELLINGS,
};
use crate::model::file_analysis::{prototype_changes_calls, CallForms, CalledName, PackageCalls, PrototypeFacts, PrototypeRow};

/// What the pre-walk pass collects for the plan: the prototypes the file
/// declares, the modules it uses, and its calls.
#[derive(Default)]
pub(super) struct PrototypeSurvey<'t> {
    /// Each declared sub: its prototype, by the attribute (`:prototype($)`)
    /// and by the parentheses after the name (`sub f($)`) where the grammar
    /// read them as a prototype. Whether `signatures` is on there is the
    /// grammar's call: the feature mostly arrives through a module that
    /// re-imports it, which no `use` line in the file names.
    declared: HashMap<SubKey<'t>, Declared<'t>>,
    /// The package of the last sub declared by each name.
    last_declared: HashMap<&'t str, &'t str>,
    /// What each glob the file gives a sub holds (`*info = sub (&) { … }`).
    installed: HashMap<SubKey<'t>, Installed<'t>>,
    modules: HashSet<&'t str>,
    /// Each package the file names (declares, uses or requires), and where
    /// it first does.
    named: HashMap<&'t str, usize>,
    calls: Vec<Call<'t>>,
    /// Its calls with parentheses: they say where the arguments end, and a
    /// prototype still says which are passed by reference.
    closed_calls: Vec<Call<'t>>,
    /// Its `try { … } catch { … }` statements: calls, where a module
    /// provides `try`. Each with the node written after it.
    tries: Vec<(Call<'t>, Option<Node<'t>>)>,
    /// Those of `tries` the visit has not left yet, innermost last.
    open_tries: Vec<usize>,
    /// The packages in force where the visit is, innermost last, each with
    /// the byte it ends at.
    packages: Vec<(usize, &'t str)>,
    /// Where each block around the visit ends, innermost last.
    open_blocks: Vec<usize>,
    /// Each `BEGIN` and each sub around the visit, innermost last: where it
    /// ends, and whether its code runs before the file is all read.
    open_code: Vec<(usize, bool)>,
}

/// A sub's package and its name in it.
type SubKey<'t> = (&'t str, &'t str);

/// The sub `name` is, written in `package`.
fn sub_key<'t>(package: &'t str, name: &'t str) -> SubKey<'t> {
    let (owner, leaf) = split_qualified(name, &PERL_SPELLINGS);
    (owner.map_or(package, |owner| PERL_SPELLINGS.qualifier_package(owner)), leaf)
}

/// The sub a glob was last given.
#[derive(Clone, Copy)]
struct Installed<'t> {
    sub: Handed<'t>,
    /// Where the glob is written.
    at: usize,
    /// Given in a `BEGIN`: only then do the file's own calls below it have the
    /// prototype. Another file loads this one whole, and has it either way.
    compiling: bool,
}

/// What a glob is given, as far as its prototype goes.
#[derive(Clone, Copy)]
enum Handed<'t> {
    /// `sub (&) { … }`.
    Stating(&'t str),
    /// `\&name`, `*name`: the sub of that name, written in that package.
    SameAs { package: &'t str, name: &'t str },
}

/// A call and the package it is written in.
#[derive(Clone, Copy)]
struct Call<'t> {
    node: Node<'t>,
    package: &'t str,
}

#[derive(Default, Clone)]
struct Declared<'t> {
    attribute: Option<&'t str>,
    parens: Option<&'t str>,
    /// Where the last declaration with a prototype starts: perl checks no
    /// call before it.
    at: usize,
}

impl<'t> Declared<'t> {
    fn prototype(&self) -> Option<&'t str> {
        self.attribute.or(self.parens)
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
/// the parentheses. A bare `:prototype` states none.
pub(super) fn declared_prototypes<'t>(sub_node: Node<'t>, src: &'t [u8]) -> Vec<(Spelled, &'t str)> {
    let parens = sub_node.elements().find(|c| c.is(Kind::Prototype)).and_then(|p| p.text(src));
    let parens = parens.map(|text| (Spelled::Parens, text.trim().trim_start_matches('(').trim_end_matches(')')));
    let attributes = sub_node.field(Field::Attributes).into_iter().flat_map(|l| l.elements()).filter(|a| a.field_text(Field::Name, src) == Some("prototype"));
    parens.into_iter().chain(attributes.filter_map(|a| Some((Spelled::Attribute, a.field_text(Field::Value, src)?)))).collect()
}

/// The prototype in force for the sub declared at `sub_node`: the
/// attribute's, which Perl lets override the parentheses.
pub(super) fn stated_prototype<'t>(sub_node: Node<'t>, src: &'t [u8]) -> Option<&'t str> {
    declared_prototypes(sub_node, src).last().map(|(_, slots)| *slots)
}

/// The name of the glob at `node`, where the source spells all of it: `*name`,
/// `*{"Pkg::name"}`.
/// TODO(glob-prototype-computed-name): `*$name = sub (&) { … }` over a list of
/// names folds only in the walk, after this pass. Rule: a glob whose name is
/// one of a list of strings the file spells gives each of them the prototype,
/// as `*name = sub (&) { … }` does.
fn glob_name<'t>(node: Node<'t>, src: &'t [u8]) -> Option<&'t str> {
    let head = Some(node).filter(|n| n.is(Kind::Glob))?.elements().next()?;
    let Some(inner) = head.elements().next() else { return head.text(src) };
    let value = inner.is(Kind::Block).then(|| inner.elements().next()?.elements().next()).flatten()?;
    let content = crate::cst::string_content(value)?;
    // An escape or a variable in it is a child of the content.
    content.elements().next().is_none().then(|| content.text(src)).flatten()
}

/// What a glob given `value`, in `package`, holds. A choice holds either.
fn handed<'t>(value: Node<'t>, package: &'t str, src: &'t [u8]) -> Option<Handed<'t>> {
    let same = |name| Handed::SameAs { package, name };
    match value.kind_of() {
        Kind::AnonymousSubroutineExpression => declared_prototypes(value, src).last().map(|(_, slots)| Handed::Stating(slots)),
        Kind::Glob => glob_name(value, src).map(same),
        Kind::RefgenExpression => {
            let sub = value.elements().next().filter(|n| n.is(Kind::Function))?;
            let name = sub.elements().next().filter(|name| name.elements().next().is_none())?;
            name.text(src).map(same)
        }
        Kind::ConditionalExpression => {
            [Field::Consequent, Field::Alternative].into_iter().find_map(|arm| handed(value.field(arm)?, package, src))
        }
        _ => None,
    }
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

/// The word the grammar reads as Perl's own `try` statement, whichever
/// module gives it.
const TRY: &str = "try";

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
        while let Some(&i) = self.open_tries.last().filter(|i| !n.is_extra() && self.tries[**i].0.node.end_byte() <= n.start_byte()) {
            self.tries[i].1 = Some(n);
            self.open_tries.pop();
        }
        while self.packages.last().is_some_and(|(end, _)| *end <= n.start_byte()) {
            self.packages.pop();
        }
        while self.open_blocks.last().is_some_and(|end| *end <= n.start_byte()) {
            self.open_blocks.pop();
        }
        while self.open_code.last().is_some_and(|(end, _)| *end <= n.start_byte()) {
            self.open_code.pop();
        }
        let package = self.packages.last().map_or(PERL_ROOT_PACKAGE, |(_, name)| name);
        let call = Call { node: n, package };
        match n.kind_of() {
            Kind::AmbiguousFunctionCallExpression => self.calls.push(call),
            Kind::FunctionCallExpression => self.closed_calls.push(call),
            Kind::TryStatement => {
                self.open_tries.push(self.tries.len());
                self.tries.push((call, None));
            }
            Kind::PackageStatement | Kind::ClassStatement => {
                let Some(name) = n.field_text(Field::Name, src) else { return };
                self.named.entry(name).or_insert(n.start_byte());
                // `package X;` lasts to the end of the block it stands in.
                let end = if n.elements().any(|c| c.is(Kind::Block)) { n.end_byte() } else { self.open_blocks.last().copied().unwrap_or(usize::MAX) };
                self.packages.push((end, name));
            }
            Kind::Block | Kind::BlockStatement => self.open_blocks.push(n.end_byte()),
            Kind::SubroutineDeclarationStatement => {
                let Some(name) = n.field_text(Field::Name, src) else { return };
                self.open_code.push((n.end_byte(), false));
                let key = sub_key(package, name);
                self.last_declared.insert(key.1, key.0);
                let d = self.declared.entry(key).or_default();
                for (spelled, slots) in declared_prototypes(n, src) {
                    match spelled {
                        Spelled::Parens => d.parens = Some(slots),
                        Spelled::Attribute => d.attribute = Some(slots),
                    }
                    d.at = n.start_byte();
                }
            }
            Kind::AnonymousSubroutineExpression | Kind::AnonymousMethodExpression | Kind::MethodDeclarationStatement => self.open_code.push((n.end_byte(), false)),
            Kind::PhaserStatement => {
                let word = n.child(0).and_then(|word| word.text(src));
                self.open_code.push((n.end_byte(), word == Some("BEGIN")));
            }
            Kind::AssignmentExpression => self.visit_install(n, package, src),
            Kind::UseStatement => {
                if let Some(module) = n.field_text(Field::Module, src) {
                    self.modules.insert(module);
                    self.named.entry(module).or_insert(n.start_byte());
                }
            }
            Kind::RequireExpression => {
                if let Some(module) = n.elements().next().filter(|m| m.is(Kind::Bareword)).and_then(|m| m.text(src)) {
                    self.named.entry(module).or_insert(n.start_byte());
                }
            }
            _ => {}
        }
    }

    /// `*name = sub (&) { … }`, `*name = \&other`, `*name = *other`, alone or
    /// in a list. One under `local` is gone before any later code compiles.
    fn visit_install(&mut self, assign: Node<'t>, package: &'t str, src: &'t [u8]) {
        for write in crate::cst::glob_writes(assign, &|n| crate::cst::entry_gives(n, &|_| None)) {
            if !write.local {
                self.install(&write, assign, package, src);
            }
        }
    }

    fn install(&mut self, write: &GlobWrite<'t>, assign: Node<'t>, package: &'t str, src: &'t [u8]) {
        let Some(name) = glob_name(write.glob, src) else { return };
        let Some(mut sub) = write.value.and_then(|value| handed(value, package, src)) else { return };
        // The glob takes what the other one holds here, so no chain is left
        // to follow.
        if let Handed::SameAs { package, name } = sub {
            sub = self.installed.get(&sub_key(package, name)).map_or(sub, |other| other.sub);
        }
        let new = Installed { sub, at: assign.start_byte(), compiling: self.open_code.last().is_some_and(|(_, compiling)| *compiling) };
        let held = self.installed.entry(sub_key(package, name)).or_insert(new);
        if new.compiling || !held.compiling {
            *held = new;
        }
    }

    /// What a `BEGIN` gave the glob a call of `name` in `package` reads, over
    /// a sub the file declares above it.
    fn installed_for_calls(&self, package: &str, name: &str) -> Option<Installed<'t>> {
        let key = sub_key(package, name);
        let declared_at = self.declared.get(&key).map_or(0, |own| own.at);
        self.installed.get(&key).copied().filter(|i| i.compiling && i.at >= declared_at)
    }

    /// The stubbed subs in force, by the name a call may write: a module's
    /// where the file uses it, and any by its full name (`AE::cv { … }`),
    /// which says its package itself, whichever `use` loaded it.
    fn stubbed<'p>(&self, plugins: &'p PluginRegistry) -> HashMap<&'p str, &'p str> {
        plugins
            .stub_subs()
            .flat_map(|s| {
                let used = self.modules.contains(s.package.as_str());
                [Some(s.full_name.as_str()), used.then_some(s.name.as_str())].map(|name| Some((name?, s.prototype.as_str())))
            })
            .flatten()
            .collect()
    }

    fn in_force<'s, 'i>(&'s self, plugins: &'i PluginRegistry, imported: &'i [PrototypeRow]) -> InForce<'s, 't, 'i> {
        InForce {
            survey: self,
            stubbed: self.stubbed(plugins),
            imported: imported.iter().map(|r| ((r.package.as_str(), r.name.as_str()), r.prototype.as_str())).collect(),
        }
    }

    /// What the file says of prototypes, for the analysis: read off the file
    /// as written, with the imported ones it is being read with beside it.
    pub(super) fn facts(&self, src: &[u8], plugins: &PluginRegistry, imported: &[PrototypeRow]) -> PrototypeFacts {
        let force = self.in_force(plugins, &[]);
        let own = self.declared.iter().filter_map(|(key, d)| Some((*key, d.prototype()?)));
        // Whoever loads the file finds what the glob was given last.
        let installed = self.installed.iter().filter_map(|(key, i)| Some((*key, force.handed(i.sub)?)));
        let declared = own.chain(installed).collect::<BTreeMap<SubKey<'_>, &str>>().into_iter();
        let declared: Vec<PrototypeRow> = declared
            .filter(|(_, prototype)| prototype_changes_calls(prototype))
            .map(|((package, name), prototype)| PrototypeRow { package: package.into(), name: name.into(), prototype: prototype.into() })
            .collect();

        let mut forms: BTreeMap<(&str, &str), CallForms> = BTreeMap::new();
        let mut called = |package, name, written: CallForms| {
            // A call of a glob that holds another name's sub is a call of that.
            let (package, name) = match self.installed_for_calls(package, name).map(|i| i.sub) {
                Some(Handed::SameAs { package, name }) => (package, name),
                _ => (package, name),
            };
            let key = sub_key(package, name);
            let own = self.declared.contains_key(&key) || self.installed.contains_key(&key);
            // One the file declares or a plugin states is not the module's to say.
            if !written.is_empty() && !own && !force.stubbed.contains_key(name) && builtin_kind(name) != Some(BuiltinKind::Function) {
                *forms.entry((package, name)).or_default() |= written;
            }
        };
        for (tried, _) in self.tries.iter().filter(|(t, _)| t.node.field(Field::CatchExpr).is_none()) {
            called(tried.package, TRY, CallForms::BLOCK);
        }
        for call in &self.calls {
            let Some(name) = call.node.field_text(Field::Function, src) else { continue };
            called(call.package, name, open_forms(call.node, src) | sigiled_forms(call.node, src));
        }
        for call in &self.closed_calls {
            let Some(name) = call.node.field_text(Field::Function, src) else { continue };
            called(call.package, name, sigiled_forms(call.node, src));
        }
        let mut calls: Vec<PackageCalls> = Vec::new();
        for ((package, name), forms) in forms {
            if calls.last().is_none_or(|p| p.package != package) {
                calls.push(PackageCalls { package: package.to_string(), names: Vec::new() });
            }
            calls.last_mut().expect("pushed above").names.push(CalledName { name: name.into(), forms });
        }
        calls.iter_mut().for_each(|p| p.names.shrink_to_fit());
        PrototypeFacts { declared, calls, read_with: imported.to_vec() }
    }

    /// The text the prototypes in force imply: parentheses around a unary
    /// call's argument, `sub` before a block-first call's block (with a
    /// comma past it when arguments follow), and `\` before an array, hash or
    /// scalar a slot takes by reference (`sub mypush(\@@)`: `mypush @l, 1`
    /// passes `\@l`); empty when no call reads differently with them.
    /// `imported` holds what other files give the subs this one calls.
    pub(super) fn plan(&self, src: &[u8], plugins: &PluginRegistry, imported: &[PrototypeRow]) -> Insertions {
        if self.calls.is_empty() && self.closed_calls.is_empty() && self.tries.is_empty() {
            return Vec::new();
        }
        let force = self.in_force(plugins, imported);
        let mut out: Insertions = Vec::new();
        for call in self.calls.iter().chain(&self.closed_calls) {
            let Some(name) = call.node.field_text(Field::Function, src) else { continue };
            let Some(slots) = force.at(call.package, name, call.node.start_byte()).filter(|p| takes_by_reference(p)) else { continue };
            // A block written before the arguments fills the first slot.
            let filled = call.node.elements().any(|c| c.is(Kind::IndirectObject)) as usize;
            for (arg, slot) in crate::cst::call_args(call.node).into_iter().zip(prototype_slots(slots).into_iter().skip(filled)) {
                let sigiled = crate::cst::sigiled_arg(arg, src);
                let referenced = match slot {
                    PrototypeSlot::Rest => break,
                    PrototypeSlot::Value => false,
                    PrototypeSlot::Reference => sigiled.is_some(),
                    PrototypeSlot::ContainerReference => sigiled == Some(SigiledArg::Container),
                };
                if referenced {
                    out.push((arg.start_byte(), "\\"));
                }
            }
        }
        for (tried, after) in &self.tries {
            plan_try(tried.node, *after, src, &|name| force.takes_block(tried.package, name), &mut out);
        }
        for call in &self.calls {
            let Some(name) = call.node.field_text(Field::Function, src) else { continue };
            if let Some((body, more)) = force.takes_block(call.package, name).then(|| block_argument(call.node, src)).flatten() {
                out.push((body.start_byte(), "sub "));
                if more {
                    out.push((body.end_byte(), ","));
                }
                continue;
            }
            let last = |node| force.last_argument(Call { node, package: call.package }, src);
            let Some(operand) = last(call.node) else { continue };
            let Some(callee) = call.node.field(Field::Function) else { continue };
            let end = effective_end(operand, &last);
            // Nothing swallowed: `f $x;` already reads as `f($x)`.
            if end == call.node.end_byte() {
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

/// The prototypes in force over a file, the first of these to name a sub
/// deciding: the sub a `BEGIN` gave its glob, the file's own declaration of it
/// (one with no prototype too), a plugin's stub, the module it is imported
/// from, a sub of the name another package of the file declares.
struct InForce<'s, 't, 'i> {
    survey: &'s PrototypeSurvey<'t>,
    stubbed: HashMap<&'i str, &'i str>,
    imported: HashMap<SubKey<'i>, &'i str>,
}

impl<'t> InForce<'_, 't, '_> {
    /// The prototype a call of `name` written in `package` is read with.
    /// A sub Perl runs its own function over is read with none of its own.
    fn of(&self, package: &str, name: &str) -> Option<&str> {
        let installed = self.survey.installed_for_calls(package, name).filter(|_| !runs_over_a_sub(name));
        installed.and_then(|i| self.handed(i.sub)).or_else(|| self.declared(package, name))
    }

    /// `of`, for a call at byte `call`: one above the file's own declaration
    /// is checked against nothing.
    fn at(&self, package: &str, name: &str, call: usize) -> Option<&str> {
        let key = sub_key(package, name);
        let above = |at: usize| at >= call;
        match self.survey.installed_for_calls(package, name) {
            Some(i) if above(i.at) => None,
            None if self.survey.declared.get(&key).is_some_and(|own| above(own.at)) => None,
            _ => self.of(package, name),
        }
    }

    /// The prototype of what a glob was given.
    fn handed(&self, sub: Handed<'t>) -> Option<&str> {
        match sub {
            Handed::Stating(prototype) => Some(prototype),
            Handed::SameAs { package, name } => self.declared(package, name),
        }
    }

    /// The prototype of `name`, whatever its glob was given.
    fn declared(&self, package: &str, name: &str) -> Option<&str> {
        let own = &self.survey.declared;
        let key = sub_key(package, name);
        if let Some(own) = own.get(&key).filter(|_| !runs_over_a_sub(name)) {
            return own.prototype();
        }
        let elsewhere = || {
            let package = self.survey.last_declared.get(name).filter(|_| !runs_over_a_sub(name))?;
            own.get(&(*package, name))?.prototype()
        };
        self.stubbed.get(name).or_else(|| self.imported.get(&(package, name))).copied().or_else(elsewhere)
    }

    fn takes_block(&self, package: &str, name: &str) -> bool {
        self.of(package, name).is_some_and(prototype_takes_block)
    }

    fn is_unary(&self, package: &str, name: &str) -> bool {
        self.of(package, name).is_some_and(prototype_is_unary)
    }

    /// The argument a parenless call ends at, where the grammar may have given
    /// it more: a unary callee's one, or the class of an indirect-object call
    /// with a comma after it (`f(new Foo, 1)` is `f(Foo->new, 1)`).
    fn last_argument(&self, call: Call<'t>, src: &[u8]) -> Option<Node<'t>> {
        let callee = call.node.field_text(Field::Function, src)?;
        if self.is_unary(call.package, callee) {
            return operand(call.node, src);
        }
        let (site, class) = crate::cst::indirect_object_before_a_comma(call.node, src)?;
        self.runs_on_its_class(site, call.package, src).then_some(class)
    }

    /// Whether the file alone says perl reads `meth Class` as a method call: it
    /// names the package above the call and has no sub `Class`.
    /// TODO(indirect-list-unnamed-class): a class only another file names keeps
    /// the grammar's reading here. Rule: the build records the call, and the
    /// file is read again where the index has the class, as it is for a
    /// prototype another file declares (`owed_prototypes`).
    fn runs_on_its_class(&self, site: crate::cst::IndirectObjectCall<'t>, package: &str, src: &[u8]) -> bool {
        let (Some(verb), Some(class)) = (site.method.text(src), site.class.text(src)) else { return false };
        builtin_kind(verb).is_none()
            && self.survey.named.get(class).is_some_and(|at| *at < site.method.start_byte())
            && !self.survey.declared.contains_key(&sub_key(package, class))
    }
}

/// What a parenless call is written with that a unary or a block-first
/// prototype may read differently. A call counts as open-ended wherever its
/// argument might stop early: how far a unary callee's argument reaches turns
/// on the callees inside it.
fn open_forms(call: Node<'_>, src: &[u8]) -> CallForms {
    let mut forms = CallForms::default();
    if block_argument(call, src).is_some() {
        forms |= CallForms::BLOCK;
    }
    let args = call.field(Field::Arguments);
    let whole = |a: &Node<'_>| a.is(Kind::Scalar) || crate::cst::whole_container(*a).is_some();
    let runs_on = |a: &Node<'_>| a.elements().last().is_some_and(|last| last.end_byte() == a.end_byte());
    if args.is_some_and(|a| !whole(&a) && runs_on(&a)) {
        forms |= CallForms::OPEN_ENDED;
    }
    forms
}

/// What a call passes that a by-reference slot takes `\` of.
fn sigiled_forms(call: Node<'_>, src: &[u8]) -> CallForms {
    let mut forms = CallForms::default();
    for arg in crate::cst::call_args(call) {
        forms |= match crate::cst::sigiled_arg(arg, src) {
            Some(SigiledArg::Container) => CallForms::CONTAINER,
            Some(SigiledArg::Scalar) => CallForms::SCALAR,
            Some(SigiledArg::SubOrGlob) => CallForms::SUB_OR_GLOB,
            None => continue,
        };
    }
    forms
}

/// The block a block-first callee's parenless call starts its arguments
/// with, and whether arguments follow it. The grammar, not knowing the
/// prototype, reads it as an anonymous hash (`lives { … }`,
/// `lives { … } +{ … }`) or, with other arguments after it, as an indirect object (`try_ok { … } 'name'`).
fn block_argument<'t>(call: Node<'t>, src: &[u8]) -> Option<(Node<'t>, bool)> {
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
    args.is(Kind::AnonymousHashExpression).then(|| (args, starts_a_term(&src[args.end_byte()..])))
}

/// Whether what follows a block argument is the next argument. The grammar
/// reads `{ … } +{ … }` as a sum; perl looks for a term past the block, so a
/// character that may start one does, and a doubled one (`&&`, `//`) is its
/// operator.
fn starts_a_term(rest: &[u8]) -> bool {
    match rest.trim_ascii_start() {
        [first @ (b'+' | b'-' | b'%' | b'&' | b'*' | b'<' | b'/'), second, ..] => second != first && !matches!(second, b'=' | b'>'),
        _ => false,
    }
}

/// A `try` a module provides (`use Try::Tiny`, `use Error ':try'`) is a call
/// given anonymous subs: each block has an `@_` of its own, and a `return`
/// in it leaves the block. The grammar reads the word as Perl's own `try`
/// statement, so `::` before it makes it a name, and the clauses after it are
/// its later arguments: `::try sub { … }, catch sub { … };`. A `catch ($e)`
/// is the language's own form, which these modules do not have.
fn plan_try(tried: Node<'_>, after: Option<Node<'_>>, src: &[u8], takes_block: &dyn Fn(&str) -> bool, out: &mut Insertions) {
    if !takes_block(TRY) || tried.field(Field::CatchExpr).is_some() {
        return;
    }
    let bodies: Vec<Node<'_>> =
        [Field::TryBlock, Field::CatchBlock, Field::FinallyBlock].into_iter().filter_map(|f| tried.field(f)).collect();
    out.push((tried.start_byte(), PERL_SEP));
    for (i, body) in bodies.iter().enumerate() {
        out.push((body.start_byte(), "sub "));
        if i + 1 < bodies.len() || after.is_some_and(|n| is_clause(n, src, takes_block)) {
            out.push((body.end_byte(), ","));
        }
    }
}

/// Whether what follows a `try` statement is a clause the grammar left out of
/// it: a second `catch E with { … }`, an `otherwise { … }`.
fn is_clause(after: Node<'_>, src: &[u8], takes_block: &dyn Fn(&str) -> bool) -> bool {
    Some(after)
        .filter(|n| n.is(Kind::ExpressionStatement))
        .and_then(|statement| crate::cst::nth_element(statement, 0))
        .filter(|call| call.is(Kind::AmbiguousFunctionCallExpression))
        .and_then(|call| call.field_text(Field::Function, src))
        .is_some_and(|name| name == "catch" || takes_block(name))
}

/// The one argument a unary callee takes: the first element, cut down its
/// left side past every operator that binds looser than a named unary
/// operator (`f $x < 3` is `f($x) < 3`; `ArrayRef[Str] | Undef` is
/// `ArrayRef([Str]) | Undef`).
fn operand<'t>(call: Node<'t>, src: &[u8]) -> Option<Node<'t>> {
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

/// Where `node` ends once the calls on its right edge give back what they
/// swallowed: `last` says which argument a call ends at.
fn effective_end<'t>(mut node: Node<'t>, last: &dyn Fn(Node<'t>) -> Option<Node<'t>>) -> usize {
    loop {
        let swallowed = node.is(Kind::AmbiguousFunctionCallExpression).then(|| last(node)).flatten();
        match swallowed.or_else(|| node.elements().last().filter(|last| last.end_byte() == node.end_byte())) {
            Some(inner) => node = inner,
            None => return node.end_byte(),
        }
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
