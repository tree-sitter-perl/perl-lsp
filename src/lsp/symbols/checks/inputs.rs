//! What the checks read. An input asks the model its questions; a check only
//! sees the answers, so the cost of a question is an input's, by name.

use super::*;
use crate::model::file_analysis::{DerefSite, DerefVerdict, UndefAtDeref, UseVerdict};
use std::cell::OnceCell;

/// What marks an input's name among the timings and counters.
pub(super) const PREFIX: &str = "input.";

/// The file being checked, and the project around it.
pub(super) struct File<'a> {
    analysis: &'a FileAnalysis,
    module_index: &'a ModuleIndex,
}

pub(super) trait Input<'a>: Sized {
    const NAME: &'static str;
    fn work_out(file: &File<'a>) -> Self;
    fn slot<'i>(inputs: &'i Inputs<'a>) -> &'i OnceCell<Self>;
}

macro_rules! inputs {
    ($($field:ident: $input:ident = $name:literal;)*) => {
        /// The inputs of one file, each empty until a check reads it.
        pub(super) struct Inputs<'a> {
            file: File<'a>,
            $($field: OnceCell<$input<'a>>,)*
        }

        impl<'a> Inputs<'a> {
            #[cfg(test)]
            pub(super) const NAMES: &'static [&'static str] = &[$(concat!("input.", $name)),*];

            pub(super) fn of(analysis: &'a FileAnalysis, module_index: &'a ModuleIndex) -> Self {
                Inputs { file: File { analysis, module_index }, $($field: OnceCell::new(),)* }
            }
        }

        $(impl<'a> Input<'a> for $input<'a> {
            const NAME: &'static str = concat!("input.", $name);

            fn work_out(file: &File<'a>) -> Self {
                $input::work_out(file)
            }

            fn slot<'i>(inputs: &'i Inputs<'a>) -> &'i OnceCell<Self> {
                &inputs.$field
            }
        })*
    };
}

inputs! {
    derefs: Derefs = "derefs";
}

impl<'a> Inputs<'a> {
    pub(super) fn read<I: Input<'a>>(&self) -> &I {
        I::slot(self).get_or_init(|| {
            let _part = timings::check_part(I::NAME);
            I::work_out(&self.file)
        })
    }
}

/// Each deref of a scalar the lattice has something to say about: its value
/// is or may be undef there, or the deref dies on it or is never reached.
pub(super) struct Derefs<'a> {
    analysis: &'a FileAnalysis,
    sites: Vec<(DerefSite, DerefVerdict)>,
}

pub(super) struct Deref<'d> {
    analysis: &'d FileAnalysis,
    pub(super) span: Span,
    /// As the code writes it.
    pub(super) receiver: &'d str,
    /// `a method call`, `a `->{...}` hash deref`, …
    pub(super) access: &'static str,
    pub(super) undef: Option<UndefAtDeref>,
    pub(super) takes: &'d UseVerdict,
}

impl<'a> Derefs<'a> {
    fn work_out(file: &File<'a>) -> Self {
        let File { analysis, module_index } = *file;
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

    pub(super) fn iter(&self) -> impl Iterator<Item = Deref<'_>> {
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
    pub(super) fn dies_on(&self) -> String {
        let _part = timings::check_part(Derefs::NAME);
        match self.takes {
            UseVerdict::Dies(arms) | UseVerdict::MayDie(arms) => render_arms(self.analysis, arms),
            UseVerdict::Takes | UseVerdict::NeverRuns => String::new(),
        }
    }
}
