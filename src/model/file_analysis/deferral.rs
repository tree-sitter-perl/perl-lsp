//! What a deferred fact waits on: a question minted with the fact and
//! decided where a copy is handed to a reader, with the index in hand.

use super::*;

/// What a deferred site waits on. Closed: every input is a typed fact the
/// producer minted, so a decider never searches the analysis for the site.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Question {
    /// `package` descends from a class under any of `prefixes` — a
    /// plugin's `ClassIsa` trigger the file alone did not fire.
    ClassIsaPrefix { package: String, prefixes: Vec<String> },
    /// `class` is `ancestor` or descends from it: a plugin's role-contract
    /// param type (`register($self, $app)` types `$app` only in a
    /// Mojolicious::Plugin), whose ancestry may run through files the
    /// builder cannot see.
    Isa { class: String, ancestor: String },
    /// `meth Class(ARGS)` reads as `Class->meth(ARGS)`.
    IndirectCall(Box<IndirectSite>),
    /// A sub nothing declares a method reads as one: its first argument is
    /// the invocant. Only where no caller is in hand (a call fills `@_`
    /// itself).
    ReadsAsMethod(InvocantSaid),
}

/// What the file says of how a sub is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum InvocantSaid {
    /// The parameter's name says invocant (`$self`, `$class`).
    Name,
    /// The file calls the sub as a function and never by its name as a
    /// method, or its package exports it.
    Function,
    /// Nothing: the sub is a method only in a class, as this file shows
    /// the package (`PackageFacts::is_class`). Another file declaring it
    /// does not count: one blessing `package main` would make every
    /// script's helpers methods.
    Unsaid { local_class: bool },
}

impl InvocantSaid {
    /// Whether the sub's first argument is its invocant: a name that says
    /// so is one; a sub called or exported as a function, or one in a
    /// package the file never makes a class, has none. A guard in the body
    /// does not say: `ref $e eq 'ARRAY'` types its own side, and past it
    /// the argument is still what the sub is called on.
    pub fn verdict(self) -> Verdict {
        match self {
            InvocantSaid::Name | InvocantSaid::Unsaid { local_class: true } => Verdict::Yes,
            InvocantSaid::Function | InvocantSaid::Unsaid { local_class: false } => Verdict::No,
        }
    }
}

/// An indirect-object site (`new Foo(1)`) the file alone cannot decide.
/// Perl decides it as it compiles the statement (toke.c `intuit_method`):
/// a sub named `Class` makes it a function call; a verb that is no sub
/// makes it a method call; a verb that is a sub makes it a method call
/// only where `Class` is a package. What a bare `use` exported, and which
/// packages exist, only the index says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndirectSite {
    pub verb: String,
    pub class: String,
    /// The verb is a sub declared or explicitly imported before the site.
    pub verb_is_sub: bool,
    /// The file named `class` as a package before the site (declared,
    /// `use`d or `require`d).
    pub class_named: bool,
    /// The `use`s before the site, in its package, whose bindings only
    /// their module's export surface says (a bare `use`, a `:tag`).
    pub exporters: Vec<Import>,
}

impl IndirectSite {
    /// Read without the index: a method call only on a package the file
    /// named, so an unindexed `use Test::More; ok Foo(1)` stays the call
    /// it reads as.
    fn undecided(&self) -> Verdict {
        if self.class_named { Verdict::Yes } else { Verdict::No }
    }

    fn decide(&self, index: Option<&dyn CrossFileLookup>) -> Verdict {
        let Some(index) = index else { return self.undecided() };
        let exported = |name: &str| self.exporters.iter().any(|import| import.binds_through(name, index).is_some());
        if exported(&self.class) {
            return Verdict::No;
        }
        if !self.verb_is_sub && !exported(&self.verb) {
            return Verdict::Yes;
        }
        // The program loads every package the index holds before the
        // statement compiles, as far as one file can tell.
        if self.class_named || index.holds_class(&self.class, Acquire::Land) {
            Verdict::Yes
        } else {
            Verdict::No
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verdict {
    Yes,
    No,
}

/// What a question reads to decide itself.
pub trait DecideFacts {
    fn parents(&self) -> &dyn LocalParents;
    fn index(&self) -> Option<&dyn CrossFileLookup>;
}

/// An analysis with the index it is asked under.
pub struct InFile<'a> {
    pub fa: &'a FileAnalysis,
    pub index: Option<&'a dyn CrossFileLookup>,
}

impl DecideFacts for InFile<'_> {
    fn parents(&self) -> &dyn LocalParents {
        &self.fa.packages
    }
    fn index(&self) -> Option<&dyn CrossFileLookup> {
        self.index
    }
}

impl Question {
    /// The one decider.
    pub fn decide(&self, facts: &dyn DecideFacts) -> Verdict {
        match self {
            Question::ClassIsaPrefix { package, prefixes } => {
                let holds = prefixes
                    .iter()
                    .any(|prefix| class_isa_prefix(package, prefix, facts.parents(), facts.index()));
                if holds { Verdict::Yes } else { Verdict::No }
            }
            Question::Isa { class, ancestor } => {
                if class_isa(class, ancestor, facts.parents(), facts.index()) { Verdict::Yes } else { Verdict::No }
            }
            Question::IndirectCall(site) => site.decide(facts.index()),
            Question::ReadsAsMethod(said) => said.verdict(),
        }
    }

    /// The verdict a reader with no facts at all gets: an ancestry nothing
    /// shows does not hold, and an indirect site reads as the file alone
    /// reads it.
    pub fn undecided(&self) -> Verdict {
        match self {
            Question::ClassIsaPrefix { .. } | Question::Isa { .. } => Verdict::No,
            Question::IndirectCall(site) => site.undecided(),
            Question::ReadsAsMethod(said) => said.verdict(),
        }
    }
}
