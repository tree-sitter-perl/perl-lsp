//! The checks this program ships: every finding it can report, by name.
//!
//! A name is what a person sees beside a warning, what `--check` prints in
//! brackets and what an `ignore(...)` comment names, so it is spelled here and
//! nowhere else. A plugin's own checks are the names its `checks()` lists
//! (`FrameworkPlugin::checks`).

macro_rules! checks {
    ($($variant:ident = $name:literal,)*) => {
        /// One check. A finding is made from one of these
        /// (`lsp::symbols::Finding`), so none is reported under a name that
        /// is missing here.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Check {
            $($variant,)*
        }

        impl Check {
            pub const ALL: &'static [Check] = &[$(Check::$variant,)*];

            pub fn name(self) -> &'static str {
                match self {
                    $(Check::$variant => $name,)*
                }
            }

            pub fn named(name: &str) -> Option<Check> {
                match name {
                    $($name => Some(Check::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

checks! {
    UnresolvedFunction = "unresolved-function",
    UnresolvedMethod = "unresolved-method",
    UndefDeref = "undef-deref",
    OptionalDeref = "optional-deref",
    DerefShapeMismatch = "deref-shape-mismatch",
    DerefMayDie = "deref-may-die",
    NeverRuns = "never-runs",
    RedundantGuard = "redundant-guard",
    ContradictoryGuard = "contradictory-guard",
    MisspelledClass = "misspelled-class",
    RoleRequiresUnfulfilled = "role-requires-unfulfilled",
    ImportHidesMethod = "import-hides-method",
    HelperNotLoaded = "helper-not-loaded",
    UnresolvedDispatch = "unresolved-dispatch",
    UnknownHashKey = "unknown-hash-key",
    MissingDeclaration = "missing-declaration",
    SubDefinedAgain = "sub-defined-again",
    ModuleNotInstalled = "module-not-installed",
    ResolvedByWidening = "resolved-by-widening",
    UnresolvedClass = "unresolved-class",
    ReadonlyWrite = "readonly-write",
    ListInPairs = "list-in-pairs",
    UncheckedIndex = "unchecked-index",
    UncheckedKey = "unchecked-key",
    OverrideBreaksParent = "override-breaks-parent",
    ArgumentBreaksSub = "argument-breaks-sub",
    ArgumentMayBreakSub = "argument-may-break-sub",
    MemberAccessOperator = "member-access-operator",
    MemberAccessPeel = "member-access-peel",
    UseAfterMove = "use-after-move",
    CstTooDeep = "cst-too-deep",
    BadIgnore = "bad-ignore",
    UnusedIgnore = "unused-ignore",
}
