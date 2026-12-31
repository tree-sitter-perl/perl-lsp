//! What the values in a file are where something is done with them.

use super::*;
use crate::index::sub_needs::{broken_needs, BrokenNeed};
use crate::model::file_analysis::{
    ClassTest, DerefSite, DerefVerdict, GuardPredicate, GuardRedundancy, KeyTypoSite, MisreadPairs, MisspelledClass, UndefAtDeref,
    UntypedDispatch, UseVerdict,
};

/// Each deref of a scalar the lattice has something to say about: its value
/// is or may be undef there, or the deref dies on it or is never reached.
pub(in super::super) struct Derefs<'a> {
    analysis: &'a FileAnalysis,
    sites: Vec<(DerefSite, DerefVerdict)>,
}

pub(in super::super) struct Deref<'d> {
    analysis: &'d FileAnalysis,
    pub(in super::super) span: Span,
    /// As the code writes it.
    pub(in super::super) receiver: &'d str,
    /// `a method call`, `a `->{...}` hash deref`, …
    pub(in super::super) access: &'static str,
    pub(in super::super) undef: Option<UndefAtDeref>,
    pub(in super::super) takes: &'d UseVerdict,
}

impl<'a> Derefs<'a> {
    pub(super) fn work_out(file: &'a File<'a>) -> Self {
        let File { analysis, module_index, .. } = *file;
        let sites = analysis
            .deref_receiver_sites(Some(module_index))
            .into_iter()
            .map(|site| {
                let verdict = analysis.deref_verdict(&site, Some(module_index));
                (site, verdict)
            })
            .filter(|(_, v)| v.undef.is_some() || v.takes != UseVerdict::Takes)
            .collect();
        Derefs { analysis, sites }
    }

    pub(in super::super) fn iter(&self) -> impl Iterator<Item = Deref<'_>> {
        self.sites.iter().map(|(site, verdict)| Deref {
            analysis: self.analysis,
            span: site.span,
            receiver: &site.receiver,
            access: site.form.access_phrase(),
            undef: verdict.undef,
            takes: &verdict.takes,
        })
    }
}

impl Deref<'_> {
    /// The arms the deref dies on, as a message names them; nothing where it
    /// dies on none.
    pub(in super::super) fn dies_on(&self) -> String {
        let _part = timings::check_part(Derefs::NAME);
        match self.takes {
            UseVerdict::Dies(arms) | UseVerdict::MayDie(arms) => render_arms(self.analysis, arms),
            UseVerdict::Takes | UseVerdict::NeverRuns => String::new(),
        }
    }
}

/// Each guard whose outcome the types already fix.
pub(in super::super) struct Guards<'a> {
    analysis: &'a FileAnalysis,
    settled: Vec<GuardRedundancy>,
}

impl<'a> Guards<'a> {
    pub(super) fn work_out(file: &'a File<'a>) -> Self {
        Guards { analysis: file.analysis, settled: file.analysis.guard_redundancies(Some(file.module_index)) }
    }

    /// The guards that come out as `verdict`: where, and what settles each.
    pub(in super::super) fn that_are(&self, verdict: GuardVerdict) -> impl Iterator<Item = (Span, String)> + '_ {
        self.settled.iter().filter(move |g| g.verdict == verdict).map(|g| (g.span, self.fact(g)))
    }

    fn fact(&self, g: &GuardRedundancy) -> String {
        let _part = timings::check_part(Self::NAME);
        let subject = &g.subject;
        match (g.satisfied, &g.predicate) {
            (true, GuardPredicate::Defined) => format!("'{subject}' is always defined here"),
            (false, GuardPredicate::Defined) => format!("'{subject}' is undef here"),
            (true, GuardPredicate::IsType(t, _)) => format!("'{subject}' is already {}", self.analysis.render_type(t)),
            (false, GuardPredicate::IsType(t, ClassTest::InstanceOf)) => format!("'{subject}' is not {} here", self.analysis.render_type(t)),
            (false, GuardPredicate::IsType(t, ClassTest::Exactly)) => format!("'{subject}' is never exactly {} here", self.analysis.render_type(t)),
        }
    }
}

/// Each class test (`$x->isa('Foo')`) that names a class nothing declares,
/// with the declared names close to it.
pub(in super::super) struct ClassTests(pub(in super::super) Vec<MisspelledClass>);

impl ClassTests {
    pub(super) fn work_out(file: &File) -> Self {
        ClassTests(file.analysis.misspelled_class_tests(Some(file.module_index)))
    }
}

/// Each read of a key that a hash whose keys are all known does not have.
pub(in super::super) struct KeyReads(pub(in super::super) Vec<KeyTypoSite>);

impl KeyReads {
    pub(super) fn work_out(file: &File) -> Self {
        let index = Some(file.module_index as _);
        let mut reads = file.analysis.closed_shape_key_typos(index);
        reads.extend(file.analysis.projected_key_typos(index));
        KeyReads(reads)
    }
}

/// Each call among a call's `key => value` arguments that gives other than
/// one value.
pub(in super::super) struct PairLists(pub(in super::super) Vec<MisreadPairs>);

impl PairLists {
    pub(super) fn work_out(file: &File) -> Self {
        PairLists(file.analysis.misread_pairs(Some(file.module_index)))
    }
}

/// Each call of a known dispatch verb on a receiver that has no type.
pub(in super::super) struct Dispatches(pub(in super::super) Vec<UntypedDispatch>);

impl Dispatches {
    pub(super) fn work_out(file: &File) -> Self {
        Dispatches(file.analysis.untyped_dispatches(Some(file.module_index)))
    }
}

/// Each argument the sub it is passed to dies on.
pub(in super::super) struct BrokenArguments<'a> {
    pub(in super::super) broken: Vec<BrokenNeed>,
    analysis: &'a FileAnalysis,
}

impl<'a> BrokenArguments<'a> {
    pub(super) fn work_out(file: &'a File<'a>) -> Self {
        let (broken, read) = broken_needs(file.analysis, file.module_index, &file.scoped);
        file.module_index.note_needs_read(file.analysis, read);
        BrokenArguments { broken, analysis: file.analysis }
    }

    /// What the argument is, as a message says it.
    pub(in super::super) fn is(&self, b: &BrokenNeed) -> String {
        let _part = timings::check_part(Self::NAME);
        b.is.as_ref().map_or_else(|| "nothing it can use".to_string(), |t| self.analysis.render_type(t))
    }

    /// The type the parameter is declared of.
    pub(in super::super) fn takes(&self, b: &BrokenNeed) -> String {
        let _part = timings::check_part(Self::NAME);
        b.takes.as_ref().map_or_else(|| "another type".to_string(), |t| self.analysis.render_type(t))
    }
}
