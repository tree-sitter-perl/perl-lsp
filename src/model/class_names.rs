//! The places whose words name classes: `use parent 'Foo'`, `$x->isa('Foo')`,
//! Moo's `with 'Foo'`. One row declares each, the language's own and a
//! plugin's alike, and three readers share it: the build, for the class
//! references and the parent edges, a query, for the call whose receiver says
//! whose method it runs, and the cursor, for what to complete.

use std::borrow::Cow;

use serde::{Deserialize, Serialize};

use crate::model::arg_slot::{ArgSlot, OverrideTarget};
use crate::model::conventions::PERL_UNIVERSAL;
use crate::model::file_analysis::{SlotPlace, WrittenReceiver};

/// A place whose words name classes, by where it is written and never by how a
/// word in it looks. The one declaration the build makes its references and
/// parent edges from, and the cursor its slot. The language writes its own
/// (`LanguageConventions::class_names`), a plugin its framework's (the
/// `class_names()` manifest).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClassNames {
    pub at: ClassPlace,
    /// What the class becomes to the package it is written in.
    pub inherits: Inherits,
}

/// What a class named at a place is to the package that names it there.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Inherits {
    /// Nothing: the class is only named (`$x->isa('Foo')`).
    No,
    /// One more parent, after those it has (`use parent 'Foo'`).
    Adds,
    /// Its parents from here on: those it had are gone, as `extends` assigns
    /// `@ISA`. The roles it composed stay.
    Replaces,
    /// A role put into the package itself (`with 'Foo'`), which no later
    /// change of its parents takes out.
    Composes,
}

impl Inherits {
    /// Whether the package answers with the class's methods.
    pub fn at_all(self) -> bool {
        self != Inherits::No
    }
}

/// Where the words are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClassPlace {
    /// Every word a `use` of `module` is handed, flags (`-norequire`) aside.
    ImportList {
        module: Cow<'static, str>,
        /// The first word after which the module loads no file, so that a
        /// class may be a package some file at hand declares. Left out where
        /// the module finds such a package by itself.
        #[serde(default)]
        loads_nothing: Option<Cow<'static, str>>,
    },
    /// An argument of a call.
    Call(ArgSlot),
}

impl ClassNames {
    pub const fn import_list(module: &'static str, loads_nothing: Option<&'static str>) -> Self {
        let loads_nothing = match loads_nothing {
            Some(flag) => Some(Cow::Borrowed(flag)),
            None => None,
        };
        Self { at: ClassPlace::ImportList { module: Cow::Borrowed(module), loads_nothing }, inherits: Inherits::Adds }
    }

    /// `$x->NAME('Foo')`, which every class answers.
    pub const fn universal_method(name: &'static str) -> Self {
        let target = OverrideTarget::Method { class: Cow::Borrowed(PERL_UNIVERSAL), name: Cow::Borrowed(name) };
        Self { at: ClassPlace::Call(ArgSlot { target, place: SlotPlace::FromStart(0) }), inherits: Inherits::No }
    }

    /// `UNIVERSAL::NAME($x, 'Foo')`, the same called as a function.
    pub const fn universal_sub(name: &'static str) -> Self {
        let target = OverrideTarget::Sub { package: Some(Cow::Borrowed(PERL_UNIVERSAL)), name: Cow::Borrowed(name) };
        Self { at: ClassPlace::Call(ArgSlot { target, place: SlotPlace::FromStart(1) }), inherits: Inherits::No }
    }

    /// The flag that keeps an import list from loading files.
    pub fn flag(&self) -> Option<&str> {
        match &self.at {
            ClassPlace::ImportList { loads_nothing, .. } => loads_nothing.as_deref(),
            ClassPlace::Call(_) => None,
        }
    }

    /// Whether `word` of an import list names a class: a flag is none.
    pub fn names_class(&self, word: &str) -> bool {
        !word.starts_with('-')
    }

    /// Whether a class of an import list that starts with `first` may be a
    /// package no file is loaded for.
    pub fn finds_declared(&self, first: Option<&str>) -> bool {
        self.flag().is_none_or(|flag| first == Some(flag))
    }

    /// A row that could never hold, or whose half nothing could read.
    pub(crate) fn check(&self) -> Result<(), String> {
        let ClassPlace::Call(slot) = &self.at else { return Ok(()) };
        slot.check()?;
        match (&slot.target, slot.place) {
            (_, SlotPlace::NamesAfter(_)) => Err(format!("`names_after` counts a callable's names, and no name is a class: {:?}", slot.target)),
            (OverrideTarget::Sub { package: None, .. }, _) => Err(format!("the target needs its `package`: {:?}", slot.target)),
            (OverrideTarget::Method { .. }, _) if self.inherits.at_all() => Err(format!(
                "a `Method` row takes `inherits: \"no\"`, the others are for an import list or a `Sub`: whose method a call runs is known once every file is read, \
                 and a package's parents before that, not {:?}",
                slot.target
            )),
            _ => Ok(()),
        }
    }
}

/// The places whose words name classes, one table for what the language
/// declares and what the plugins do.
#[derive(Debug, Default)]
pub struct ClassTable {
    /// By the module whose import list it is.
    imports: std::collections::HashMap<String, ClassNames>,
    /// By the name of the callable, its package or class left out.
    calls: std::collections::HashMap<String, Vec<(ArgSlot, Inherits)>>,
    /// By a module that brings a framework's keywords, the framework: a row
    /// for Moo's `with` holds of the one Moo::Role installs.
    frameworks: std::collections::HashMap<String, String>,
}

impl ClassTable {
    pub fn of<'a>(rows: impl Iterator<Item = &'a ClassNames>, frameworks: impl Iterator<Item = (String, String)>) -> Self {
        let mut table = Self { frameworks: frameworks.collect(), ..Self::default() };
        for row in rows {
            match &row.at {
                ClassPlace::ImportList { module, .. } => {
                    table.imports.entry(module.to_string()).or_insert_with(|| row.clone());
                }
                ClassPlace::Call(slot) => {
                    let rows = table.calls.entry(slot.target.name().to_string()).or_default();
                    let said = (slot.clone(), row.inherits);
                    // A plugin may repeat a row another one has.
                    if !rows.contains(&said) {
                        rows.push(said);
                    }
                }
            }
        }
        table
    }

    /// What `module`'s import list is, where its words name classes.
    pub fn import_list(&self, module: &str) -> Option<&ClassNames> {
        self.imports.get(module)
    }

    /// The arguments of the sub `name` of `package` that take a class, each
    /// with what the class becomes to the calling package.
    pub fn of_sub<'a>(&'a self, package: &'a str, name: &str) -> impl Iterator<Item = (SlotPlace, Inherits)> + 'a {
        let framework = self.frameworks.get(package).map(String::as_str);
        self.calls.get(name).into_iter().flatten().filter_map(move |(slot, inherits)| match &slot.target {
            OverrideTarget::Sub { package: Some(p), .. } if p == package || Some(&**p) == framework => Some((slot.place, *inherits)),
            _ => None,
        })
    }

    /// The arguments of a method called `name` that take a class, each with
    /// the class whose method it is.
    pub fn of_method<'a>(&'a self, name: &str) -> impl Iterator<Item = (SlotPlace, &'a str)> + 'a {
        self.calls.get(name).into_iter().flatten().filter_map(|(slot, _)| Some((slot.place, slot.method()?.0)))
    }
}

/// What a call being written calls, as far as its text says.
#[derive(Debug, Clone, PartialEq)]
pub enum Called {
    /// A sub, under the name written, its package included.
    Sub(String),
    Method { name: String, receiver: WrittenReceiver },
}
