//! What the checks read. An input asks the model its questions; a check only
//! sees the answers, so the cost of a question is an input's, by name.

mod classes;
mod names;
mod packs;
mod values;

use super::*;
use crate::model::file_analysis::ScopedLookup;
use crate::util::canonical_path::CanonicalPath;
use std::cell::OnceCell;

pub(super) use classes::*;
pub(super) use names::*;
pub(super) use packs::*;
pub(super) use values::*;

/// What marks an input's name among the timings and counters.
pub(super) const PREFIX: &str = "input.";

/// The file being checked, and the project around it.
pub(super) struct File<'a> {
    pub(super) analysis: &'a FileAnalysis,
    pub(super) module_index: &'a ModuleIndex,
    /// The file's own view of the index: which other files share its `main`
    /// is a question only its own scope answers.
    scoped: ScopedLookup<'a>,
}

impl<'a> File<'a> {
    pub(super) fn new(analysis: &'a FileAnalysis, module_index: &'a ModuleIndex) -> Self {
        let path = analysis.origin().map(CanonicalPath::resolve);
        let scoped = crate::index::resolve::origin_scope(module_index, analysis, path.as_ref());
        File { analysis, module_index, scoped }
    }
}

/// One of `inputs!` below.
pub(super) trait Input<'a>: Sized {
    const NAME: &'static str;
    fn work_out(file: &'a File<'a>) -> Self;
    fn slot<'i>(inputs: &'i Inputs<'a>) -> &'i OnceCell<Self>;
}

macro_rules! inputs {
    ($($field:ident: $input:ident $(<$a:lifetime>)? = $name:literal;)*) => {
        /// The inputs of one file, each empty until a check reads it.
        pub(super) struct Inputs<'a> {
            file: &'a File<'a>,
            $($field: OnceCell<$input $(<$a>)?>,)*
        }

        impl<'a> Inputs<'a> {
            #[cfg(test)]
            pub(super) const NAMES: &'static [&'static str] = &[$(concat!("input.", $name)),*];

            pub(super) fn of(file: &'a File<'a>) -> Self {
                Inputs { file, $($field: OnceCell::new(),)* }
            }
        }

        $(impl<'a> Input<'a> for $input $(<$a>)? {
            const NAME: &'static str = concat!("input.", $name);

            fn work_out(file: &'a File<'a>) -> Self {
                $input::work_out(file)
            }

            fn slot<'i>(inputs: &'i Inputs<'a>) -> &'i OnceCell<Self> {
                &inputs.$field
            }
        })*
    };
}

inputs! {
    calls: Calls<'a> = "calls";
    undeclared: Undeclared<'a> = "undeclared";
    missing_modules: MissingModules<'a> = "missing-modules";
    redefined: Redefined<'a> = "redefined";
    method_calls: MethodCalls<'a> = "method-calls";
    derefs: Derefs<'a> = "derefs";
    parent_uses: ParentUses<'a> = "parent-uses";
    broken_arguments: BrokenArguments<'a> = "broken-arguments";
    class_tests: ClassTests = "class-tests";
    guards: Guards<'a> = "guards";
    hiding_imports: HidingImports = "hiding-imports";
    role_needs: RoleNeeds = "role-needs";
    dispatches: Dispatches = "dispatches";
    key_reads: KeyReads = "key-reads";
    pair_lists: PairLists = "pair-lists";
    arrow_uses: ArrowUses = "arrow-uses";
    undeclared_names: UndeclaredNames = "undeclared-names";
    member_writes: MemberWrites = "member-writes";
    moved_reads: MovedReads = "moved-reads";
}

impl<'a> Inputs<'a> {
    pub(super) fn read<I: Input<'a>>(&self) -> &I {
        I::slot(self).get_or_init(|| {
            let _part = timings::check_part(I::NAME);
            I::work_out(self.file)
        })
    }
}
