//! The classes a file names where a place takes one (`class_names()`, Perl's
//! own rows and the plugins'): the references their words are, and the parents
//! of a package that inherits from what it names there.

use super::*;
use crate::cst::LiteralShape;
use crate::model::class_names::{ClassNames, ClassTable, Inherits};
use crate::model::conventions::{is_universal_class, PERL_SPELLINGS};
use crate::model::file_analysis::{ArgPlace, SlotPlace};

impl<'a> Builder<'a> {
    /// The classes of an import list, `words` of it. A `use` a plugin states
    /// has no `node`, and its words no place in the source.
    pub(super) fn name_imported_classes(&mut self, row: &ClassNames, node: Option<Node<'a>>, words: &[String]) {
        for (class, span) in node.map(|node| self.argument_words(node)).unwrap_or_default() {
            if row.names_class(&class) && words.iter().any(|word| **word == *class) {
                self.add_ref(RefKind::PackageRef, span, class.into(), AccessKind::Read);
            }
        }
        let classes: Vec<String> = words.iter().filter(|word| row.names_class(word)).cloned().collect();
        if let Some(pkg) = self.current_package.clone().filter(|_| row.inherits.at_all()) {
            self.inherit(pkg, classes, row.inherits);
        }
    }

    /// The classes `call` is handed where what it calls takes one. A free call
    /// is one of a row's sub by the `use`s before it; whose method a member
    /// call runs is asked with the index (`RefKind::ClassArg`).
    pub(super) fn name_call_classes(&mut self, call: Node<'a>) {
        let Some(args) = call.field(Field::Arguments) else { return };
        let plugins = self.plugins.clone();
        let table = plugins.class_table();
        match crate::cst::MethodCall::cast(call) {
            Some(member) => self.name_method_classes(call, member, args, table),
            None => self.name_sub_classes(call, args, table),
        }
    }

    fn name_method_classes(&mut self, call: Node<'a>, member: crate::cst::MethodCall<'a>, args: Node<'a>, table: &ClassTable) {
        let Some(method) = member.method().and_then(|m| m.utf8_text(self.source).ok()) else { return };
        let mut places: Vec<(SlotPlace, Vec<String>)> = Vec::new();
        for (place, class) in table.of_method(split_qualified(method, &PERL_SPELLINGS).1) {
            match places.iter_mut().find(|(p, _)| *p == place) {
                Some((_, of)) => of.push(class.to_string()),
                None => places.push((place, vec![class.to_string()])),
            }
        }
        for (place, of) in places {
            // Every object answers `UNIVERSAL`'s, so no receiver is asked.
            let binding = match of.iter().any(|class| is_universal_class(class)) {
                true => None,
                false => {
                    let Some(&idx) = self.call_refs.get(&call.id()).and_then(|refs| refs.last()) else { continue };
                    Some(RefBinding::ClassArg { call: RefIdx(idx as u32), of: of.into() })
                }
            };
            self.add_class_refs(call, args, place, binding);
        }
    }

    fn name_sub_classes(&mut self, call: Node<'a>, args: Node<'a>, table: &ClassTable) {
        let Some(called) = self.called_sub_name(call) else { return };
        let at = call.start_position();
        let callees = self.imports.callees(self.import_scope_at(at), &called, &PERL_SPELLINGS);
        let rows: Vec<(SlotPlace, Inherits)> = callees.into_iter().flat_map(|(package, name)| table.of_sub(package, name)).collect();
        // The package's own sub of the name is what a bare one calls.
        if rows.is_empty() || qualifier_of(&called).is_none() && self.find_callee_symbol(&called, at).is_some() {
            return;
        }
        for (place, inherits) in rows {
            match self.current_package.clone().filter(|_| inherits.at_all()) {
                Some(pkg) => self.inherit_from_arguments(pkg, args, place, inherits),
                None => self.add_class_refs(call, args, place, None),
            }
        }
    }

    /// `pkg` inherits from the classes at `place` of a call's `args`.
    fn inherit_from_arguments(&mut self, pkg: String, args: Node<'a>, place: SlotPlace, how: Inherits) {
        let mut parents: Vec<String> = Vec::new();
        for (argument, counted) in arguments_at(args, place) {
            let (named, residue) = crate::cst::string_list_with_residue(argument, self.source, &mut |n| self.fold_list_item(n));
            // A parent we couldn't fold (`with ReportProxy(type => ...)` —
            // a runtime-generated role) makes this package's ancestry
            // incomplete: record the fact so `class_has_unresolved_ancestor`
            // keeps inheritance-dependent consumers honest-silent.
            if residue {
                self.package_parents.mark_dynamic(pkg.clone());
            }
            let named = words_at(place, counted, named);
            for (class, span) in self.import_words(argument) {
                if named.iter().any(|(n, _)| **n == *class) {
                    self.add_ref(RefKind::PackageRef, span, class.into(), AccessKind::Read);
                }
            }
            parents.extend(named.into_iter().map(|(class, _)| String::from(class)));
        }
        self.inherit(pkg, parents, how);
    }

    /// `classes` become what a row says to `pkg`.
    fn inherit(&mut self, pkg: String, mut classes: Vec<String>, how: Inherits) {
        // Even where no class could be read, the framework's own base is gone.
        if how == Inherits::Replaces {
            self.extended_packages.insert(pkg.clone());
        }
        if classes.is_empty() {
            return;
        }
        match how {
            Inherits::No => {}
            Inherits::Adds => self.package_parents.extend(pkg, classes),
            Inherits::Composes => {
                self.composed_roles.entry(pkg.clone()).or_default().extend(classes.iter().cloned());
                self.package_parents.extend(pkg, classes);
            }
            Inherits::Replaces => {
                classes.extend(self.composed_roles.get(&pkg).into_iter().flatten().cloned());
                self.package_parents.replace(pkg, classes);
            }
        }
    }

    /// References to the classes spelled out at `place` of a call's `args`: a
    /// variable there is a variable. A call that only asks about a value
    /// tests the class.
    fn add_class_refs(&mut self, call: Node<'a>, args: Node<'a>, place: SlotPlace, binding: Option<RefBinding>) {
        let access = if self.only_asks(call) { AccessKind::Test } else { AccessKind::Read };
        for (argument, counted) in arguments_at(args, place) {
            let mut spelled = Vec::new();
            spelled_words(argument, self.source, &mut spelled);
            for (class, span) in words_at(place, counted, spelled) {
                if super::narrowing::spells_a_class(&class) {
                    let kind = if binding.is_some() { RefKind::ClassArg } else { RefKind::PackageRef };
                    self.add_bound_ref(kind, span, class.into(), access, binding.clone());
                }
            }
        }
    }
}

/// The arguments that hold what is at `place`: the whole list where each is
/// there. A `qw` passes a value per word, so it comes with the place of its
/// first and [`words_at`] picks among them.
fn arguments_at(args: Node<'_>, place: SlotPlace) -> Vec<(Node<'_>, Option<ArgPlace>)> {
    if let SlotPlace::Any(_) = place {
        return vec![(args, None)];
    }
    let elements = crate::cst::list_elements_or_self(args);
    let places = crate::cst::value_places(&elements);
    let at_place = elements.into_iter().zip(places).filter_map(|(argument, at)| match crate::cst::literal_shape(argument) {
        Some(LiteralShape::Qw) => Some((argument, Some(at))),
        // A list or a hash among the arguments is no class's name.
        Some(LiteralShape::ArrayRef | LiteralShape::HashRef) => None,
        _ => place.admits(&at).then_some((argument, None)),
    });
    at_place.collect()
}

/// Those of an argument's `words` that are at `place`.
fn words_at(place: SlotPlace, first: Option<ArgPlace>, words: Vec<(KnownText, Span)>) -> Vec<(KnownText, Span)> {
    let Some(first) = first else { return words };
    let count = words.len() as u32;
    words.into_iter().zip(0..).filter(|(_, nth)| place.admits(&first.of_value(*nth, count))).map(|(word, _)| word).collect()
}

/// The words `node` spells out: its strings and its bare words, those of a
/// reference in it aside.
fn spelled_words(node: Node, src: &[u8], out: &mut Vec<(KnownText, Span)>) {
    match crate::cst::literal_shape(node) {
        Some(LiteralShape::Qw) => crate::cst::qw_word_spans(node, src, out),
        Some(LiteralShape::Str) => out.extend(crate::cst::string_value(node, src)),
        Some(LiteralShape::List) => node.elements().for_each(|n| spelled_words(n, src, out)),
        None if node.is(Kind::Bareword) => out.extend(KnownText::word(node, src).map(|word| (word, node_to_span(node)))),
        Some(LiteralShape::ArrayRef | LiteralShape::HashRef) | None => {}
    }
}
