//! What this program knows it gets wrong or leaves out, one row each.
//!
//! Code that stops short names its row (`Limit::…`, or `TODO(tag)` beside the
//! rule that would close it), so a limit with no row fails the build or the
//! tests. A row says who closes it and what a person loses, by an example that
//! runs in gold as a known failure. `perl-lsp --limits` prints the table, and
//! `--limits --unanswered` fails while Veesh has not been asked about one: CI
//! runs that on the way to `main` (`docs/adr/limits.md`).

/// One known limit.
#[derive(Debug, Clone, Copy)]
pub struct Row {
    pub limit: Limit,
    /// Its `TODO(tag)`.
    pub tag: &'static str,
    pub owner: Owner,
    pub seen: Seen,
}

/// Who closes a limit: a piece of work, never a person.
#[derive(Debug, Clone, Copy)]
pub enum Owner {
    Taken(Work),
    /// Nobody has taken it. This is the work it would fit.
    Fits(Work),
    Waits(&'static str),
}

/// An epic (`docs/epics/`), or a line of `docs/ROADMAP.md` §"Work with no epic
/// file".
#[derive(Debug, Clone, Copy)]
pub enum Work {
    WholeProgram,
    Callables,
    Php,
    Solver,
    CppMacros,
    TypeGaps,
    FalseWarnings,
    PackLanguages,
    ControlFlow,
    QueryPaths,
    Small,
}

/// What a person using the program sees of a limit.
#[derive(Debug, Clone, Copy)]
pub enum Seen {
    /// Nothing, and why.
    Inside(&'static str),
    /// On `main` before this table, and nobody has said yet what it loses.
    /// Never for a new row: `layering_tests` holds the count, which only falls.
    ShippedUnread,
    Loses { example: Example, loses: &'static str, veesh: Veesh },
}

#[derive(Debug, Clone, Copy)]
pub enum Example {
    /// The id of an xfail row in `gold-corpus/fixtures`.
    Gold(&'static str),
    /// None yet, and what one would take.
    NotMade(&'static str),
}

/// Whether Veesh has seen the example and said the limit may ship.
#[derive(Debug, Clone, Copy)]
pub enum Veesh {
    NotAsked,
    /// On `main` before this table. The count only falls.
    ShippedFirst,
    /// Where the answer is written: a link.
    Accepted(&'static str),
}

impl std::fmt::Display for Veesh {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Veesh::NotAsked => f.write_str("not asked"),
            Veesh::ShippedFirst => f.write_str("on main before this table"),
            Veesh::Accepted(link) => write!(f, "answered: {link}"),
        }
    }
}

/// The card in the project chat an answer was given on.
macro_rules! card {
    ($id:literal) => {
        concat!("https://claude.ai/code/project/chan_01WEHwB3HeRRGSuYYjuwAQou#", $id)
    };
}

macro_rules! limits {
    ($($variant:ident = $tag:literal, $owner:expr, $seen:expr;)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum Limit {
            $($variant,)*
        }

        /// Every limit, by tag.
        pub const ALL: &[Row] = {
            use {Example::*, Owner::*, Seen::*, Veesh::*, Work::*};
            &[$(Row { limit: Limit::$variant, tag: $tag, owner: $owner, seen: $seen },)*]
        };
    };
}

limits! {
    AccessorResultWrites = "accessor-result-writes", Taken(WholeProgram), ShippedUnread;
    AlikeByItsOwnAnswer = "alike-by-its-own-answer", Taken(Solver), Inside("no file is known to show it");
    ArgKeyFlowsToSlot = "arg-key-flows-to-slot", Taken(WholeProgram), ShippedUnread;
    AssignedUnify = "assigned-unify", Fits(WholeProgram), ShippedUnread;
    AssumedAcrossFiles = "assumed-across-files", Taken(Solver), Loses { example: NotMade("needs a recursion across files that reads another call's arguments"), loses: "a type read from another file may hold what other calls passed", veesh: NotAsked };
    BeginOrder = "begin-order", Taken(Solver), ShippedUnread;
    BitwiseFeature = "bitwise-feature", Fits(FalseWarnings), ShippedUnread;
    BlessedInItsOwnSystem = "blessed-in-its-own-system", Taken(Solver), ShippedUnread;
    BrandJoin = "brand-join", Fits(Solver), ShippedUnread;
    ByReferencePlaces = "by-reference-places", Taken(Php), Loses { example: Gold("limit-php-by-reference-place"), loses: "a call that fills `$this->dog` by reference leaves it `Maybe<Dog>`", veesh: NotAsked };
    CallableClasses = "callable-classes", Taken(Callables), ShippedUnread;
    CallableValues = "callable-values", Taken(Callables), ShippedUnread;
    CallbackParametersInRows = "callback-parameters-in-rows", Taken(Callables), Loses { example: NotMade("needs a plugin whose class is declared in a third file"), loses: "hover on a sub's parameter misses what a framework callback in another file passes on to it", veesh: NotAsked };
    CapForgetsClasses = "cap-forgets-classes", Taken(Solver), ShippedUnread;
    CatalystAttributeWords = "catalyst-attribute-words", Fits(Small), ShippedUnread;
    ChainDepthCap = "chain-depth-cap", Taken(Solver), ShippedUnread;
    ChangedAttributes = "changed-attributes", Taken(TypeGaps), ShippedUnread;
    ClassStringReturns = "class-string-returns", Taken(Php), Loses { example: Gold("limit-php-class-string-return"), loses: "`$c::make()` has no type where `$c` is a class name a conditional return chose", veesh: NotAsked };
    ClassTestsByArgument = "class-tests-by-argument", Taken(WholeProgram), Loses { example: Gold("limit-php-class-test"), loses: "`pick(new Cat)` also reads the branch behind `instanceof Dog`", veesh: Accepted(card!("cmsg_01WEHwB3HeRRGSuYYjuwAQouNCumGbFxCknQ35UN2jBn9G")) };
    ClosedStoredReads = "closed-stored-reads", Taken(WholeProgram), ShippedUnread;
    ClosureBindScope = "closure-bind-scope", Taken(Php), ShippedUnread;
    ClosureCallWrites = "closure-call-writes", Taken(WholeProgram), ShippedUnread;
    ConstructionNavigation = "construction-navigation", Fits(PackLanguages), ShippedUnread;
    ConstructionUnionRetrieval = "construction-union-retrieval", Fits(PackLanguages), ShippedUnread;
    CppByReference = "cpp-by-reference", Fits(PackLanguages), Inside("a C++ variable declares its type, and no answer was found that changes");
    CppCharPointerString = "cpp-char-pointer-string", Fits(PackLanguages), ShippedUnread;
    CppOutOfLineStatic = "cpp-out-of-line-static", Fits(PackLanguages), ShippedUnread;
    CppWrapperDeref = "cpp-wrapper-deref", Fits(PackLanguages), ShippedUnread;
    CursorPathFromTree = "cursor-path-from-tree", Waits("`docs/ROADMAP.md` §\"Not in an epic\""), ShippedUnread;
    CutAnswerOrder = "cut-answer-order", Taken(Solver), ShippedUnread;
    CutConsultsOnOwnLane = "cut-consults-on-own-lane", Fits(Solver), ShippedUnread;
    CycleCharge = "cycle-charge", Taken(Solver), ShippedUnread;
    CycleCloseBinders = "cycle-close-binders", Taken(Solver), ShippedUnread;
    DataclassFrameworkFamily = "dataclass-framework-family", Taken(PackLanguages), ShippedUnread;
    DataclassInheritedFields = "dataclass-inherited-fields", Taken(PackLanguages), ShippedUnread;
    DbicRowDeref = "dbic-row-deref", Fits(FalseWarnings), ShippedUnread;
    DeadFallbackLint = "dead-fallback-lint", Fits(FalseWarnings), ShippedUnread;
    DefUse = "def-use", Fits(Solver), ShippedUnread;
    DependencyCustomLane = "dependency-custom-lane", Waits("the first package manager no lane describes"), ShippedUnread;
    DependencyLaneId = "dependency-lane-id", Waits("the first reader that must tell lanes apart"), ShippedUnread;
    DispatchedArgWrites = "dispatched-arg-writes", Taken(Solver), ShippedUnread;
    DoLoopNode = "do-loop-node", Fits(Small), ShippedUnread;
    EffectByArgument = "effect-by-argument", Taken(WholeProgram), ShippedUnread;
    EffectVisibility = "effect-visibility", Fits(WholeProgram), ShippedUnread;
    EffectWrappers = "effect-wrappers", Taken(WholeProgram), ShippedUnread;
    ElementReceiverLints = "element-receiver-lints", Taken(FalseWarnings), ShippedUnread;
    ElementTypedArray = "element-typed-array", Fits(Solver), ShippedUnread;
    EnabledFeatures = "enabled-features", Taken(FalseWarnings), ShippedUnread;
    EscapeOwnRead = "escape-own-read", Taken(Solver), ShippedUnread;
    EvaluationOrderLaterWrites = "evaluation-order-later-writes", Fits(Solver), ShippedUnread;
    ExceptTupleBinds = "except-tuple-binds", Taken(PackLanguages), ShippedUnread;
    FalsyPart = "falsy-part", Fits(Solver), ShippedUnread;
    FinallyLoopPaths = "finally-loop-paths", Taken(ControlFlow), ShippedUnread;
    GeneratorElements = "generator-elements", Fits(PackLanguages), ShippedUnread;
    GetVisibilityDiagnostic = "get-visibility-diagnostic", Taken(Php), ShippedUnread;
    GlobPrototypeComputedName = "glob-prototype-computed-name", Taken(FalseWarnings), ShippedUnread;
    HeldKeyAsksNoClass = "held-key-asks-no-class", Taken(Solver), ShippedUnread;
    HeldListSplice = "held-list-splice", Taken(Solver), ShippedUnread;
    ImplicitReceiverNav = "implicit-receiver-nav", Fits(PackLanguages), ShippedUnread;
    ImportedVariableBinding = "imported-variable-binding", Taken(WholeProgram), ShippedUnread;
    IndirectListUnnamedClass = "indirect-list-unnamed-class", Taken(FalseWarnings), ShippedUnread;
    KeptArguments = "kept-arguments", Fits(WholeProgram), ShippedUnread;
    KeptKeyAfterDeath = "kept-key-after-death", Fits(Solver), ShippedUnread;
    KeptTagPattern = "kept-tag-pattern", Taken(FalseWarnings), ShippedUnread;
    KindTests = "kind-tests", Taken(PackLanguages), Loses { example: Gold("limit-php-is-countable"), loses: "`if (is_countable($h))` says nothing of `$h`", veesh: Accepted(card!("cmsg_01WEHwB3HeRRGSuYYjuwAQou1MK95cATHXcKzg6a4aYrfF")) };
    KeptSubCallers = "kept-sub-callers", Fits(Callables), Loses { example: Gold("limit-perl-callers-kept"), loses: "a sub kept in an object is lost to a call that names its slot by a variable (`$self->{$name}->($bug)`), or that finds it under the name another file's `new` gave it", veesh: NotAsked };
    ListAnyPositions = "list-any-positions", Taken(Solver), ShippedUnread;
    ListOfTop = "list-of-top", Taken(Solver), ShippedUnread;
    LoadAfterLast = "load-after-last", Fits(FalseWarnings), Loses { example: Gold("limit-perl-load-after-last"), loses: "`{ last if $bare; do './more.pl' }` counts as always loading `more.pl`", veesh: NotAsked };
    MacroControlSpans = "macro-control-spans", Taken(CppMacros), ShippedUnread;
    MagicIncrement = "magic-increment", Taken(Solver), Loses { example: Gold("limit-perl-magic-increment"), loses: "`$id++` on `'aa'` shows a number; Perl makes `'ab'`", veesh: ShippedFirst };
    MandatorySpaceTags = "mandatory-space-tags", Fits(PackLanguages), ShippedUnread;
    MaybeFileTypes = "maybe-file-types", Fits(FalseWarnings), Loses { example: Gold("limit-perl-maybe-file-type"), loses: "a loop over an empty list, or a deref of undef, that only a file which may not be loaded gives has no hint", veesh: NotAsked };
    MemberBoundAcrossFiles = "member-bound-across-files", Fits(WholeProgram), ShippedUnread;
    MemberWriteDeclaredElsewhere = "member-write-declared-elsewhere", Fits(WholeProgram), ShippedUnread;
    MemberWriteValues = "member-write-values", Taken(PackLanguages), Loses { example: Gold("limit-php-member-write"), loses: "`if (!$this->dog) { $this->dog = new Dog; }` leaves `Maybe<Dog>` below", veesh: Accepted(card!("cmsg_01WEHwB3HeRRGSuYYjuwAQouXHd6sPwsYuGasoc9rzFjoh")) };
    MemoSpelling = "memo-spelling", Taken(Solver), ShippedUnread;
    MethodTokenModifiers = "method-token-modifiers", Fits(Small), ShippedUnread;
    ModuleValues = "module-values", Fits(PackLanguages), Loses { example: Gold("limit-python-module-value"), loses: "a variable imported from another module has no type", veesh: Accepted(card!("cmsg_01WEHwB3HeRRGSuYYjuwAQou5fMAkSGipebyAAJqnCyK8W")) };
    MooOptionCallers = "moo-option-callers", Fits(Callables), Loses { example: Gold("limit-perl-callers-moo-option"), loses: "hover on `$raw` in `coerce => sub { my ($raw) = @_ … }` shows nothing, nor in `trigger`, `isa` and `BUILD`", veesh: NotAsked };
    NamedArgBinding = "named-arg-binding", Taken(WholeProgram), ShippedUnread;
    NamedParameterDefault = "named-parameter-default", Taken(WholeProgram), ShippedUnread;
    NamesClassPredicate = "names-class-predicate", Waits("a cleanup with no change in answers; the coverage map in `docs/epics/README.md` has the row"), ShippedUnread;
    NeedsThroughValues = "needs-through-values", Taken(Callables), Loses { example: Gold("limit-perl-needs-through-values"), loses: "`my $f = \\&first_of; $f->({})` is not held to what `first_of` needs, as `first_of({})` is", veesh: NotAsked };
    NestedModifierSkips = "nested-modifier-skips", Fits(Solver), ShippedUnread;
    NextMethodSiblings = "next-method-siblings", Fits(WholeProgram), ShippedUnread;
    NoArityCaseTerms = "no-arity-case-terms", Taken(Solver), ShippedUnread;
    NoreturnCallee = "noreturn-callee", Fits(FalseWarnings), ShippedUnread;
    OneRestPerMap = "one-rest-per-map", Taken(Solver), ShippedUnread;
    OpenIntoBinder = "open-into-binder", Taken(Solver), ShippedUnread;
    OpenStoredRest = "open-stored-rest", Taken(Solver), ShippedUnread;
    OperatorCallers = "operator-callers", Fits(Callables), Loses { example: Gold("limit-perl-callers-operator"), loses: "hover on `$other` in the sub `use overload '+'` names shows nothing `$sum + $bug` passes", veesh: NotAsked };
    OverloadEnds = "overload-ends", Fits(Solver), Loses { example: Gold("limit-perl-overload-ends"), loses: "code after `$stop + 1` still counts as run where the class's `+` always dies", veesh: NotAsked };
    OverloadsLeftOut = "overloads-left-out", Taken(TypeGaps), Loses { example: Gold("limit-perl-overloaded-string"), loses: "`\"$rope/x\"` is a string even where `$rope` overloads `.` to give a rope; `<$it>`, `-e $file` and `@$set` read past an overload too", veesh: NotAsked };
    OwnQuestionGuards = "own-question-guards", Taken(FalseWarnings), ShippedUnread;
    PackCollectedKeys = "pack-collected-keys", Taken(PackLanguages), ShippedUnread;
    PackInitializerKind = "pack-initializer-kind", Taken(PackLanguages), ShippedUnread;
    PackPrune = "pack-prune", Fits(QueryPaths), ShippedUnread;
    PackPureCalls = "pack-pure-calls", Fits(PackLanguages), ShippedUnread;
    PackReceiverSymbol = "pack-receiver-symbol", Taken(Php), ShippedUnread;
    PackReturnedMoves = "pack-returned-moves", Fits(PackLanguages), ShippedUnread;
    PassedOnCallers = "passed-on-callers", Fits(Callables), Loses { example: Gold("limit-perl-callers-passed-on"), loses: "an argument that is itself an untyped parameter of the caller adds nothing", veesh: NotAsked };
    PerlKindTests = "perl-kind-tests", Taken(WholeProgram), Loses { example: Gold("limit-perl-defined-test"), loses: "`pick(undef)` also reads the `return` that only a defined argument reaches", veesh: Accepted(card!("cmsg_01WEHwB3HeRRGSuYYjuwAQouVx1FMckGWPoTCXPKBFKJ5U")) };
    PerlScannedScope = "perl-scanned-scope", Fits(QueryPaths), ShippedUnread;
    PerlWatcherCap = "perl-watcher-cap", Fits(QueryPaths), ShippedUnread;
    PhpArrayPlus = "php-array-plus", Taken(Php), Loses { example: Gold("limit-php-array-plus"), loses: "`['a' => 1] + ['b' => 'x']` has no type", veesh: Accepted(card!("cmsg_01WEHwB3HeRRGSuYYjuwAQouAif45VHP5XAYvpfDmnhbBH")) };
    PostfixOldValue = "postfix-old-value", Fits(TypeGaps), Loses { example: Gold("limit-perl-postfix-old-value"), loses: "`my $was = $id++` has the type `$id` holds after, not before", veesh: NotAsked };
    PythonContainerEscape = "python-container-escape", Fits(PackLanguages), ShippedUnread;
    PythonStdlibRoots = "python-stdlib-roots", Fits(PackLanguages), ShippedUnread;
    ReadonlyClosureWrites = "readonly-closure-writes", Taken(WholeProgram), ShippedUnread;
    ReadonlyConstructionCalls = "readonly-construction-calls", Taken(WholeProgram), ShippedUnread;
    RecursionNormalForm = "recursion-normal-form", Taken(Solver), ShippedUnread;
    RefOfAnExactClass = "ref-of-an-exact-class", Fits(Solver), ShippedUnread;
    RefSiteLinks = "ref-site-links", Waits("held by Veesh: the ref-index tables move onto `CallSite` as one piece of work"), ShippedUnread;
    ReferenceGate = "reference-gate", Taken(Solver), ShippedUnread;
    ReplacedElsewhere = "replaced-elsewhere", Fits(WholeProgram), ShippedUnread;
    ReplacedMethods = "replaced-methods", Fits(WholeProgram), ShippedUnread;
    ReturnedArgument = "returned-argument", Taken(Solver), ShippedUnread;
    ReturnedContainers = "returned-containers", Fits(Solver), Loses { example: Gold("limit-perl-returned-container"), loses: "`titled(found())` says nothing where `found` returns an array and `titled` calls a method on it", veesh: NotAsked };
    ScalarEntryOneValue = "scalar-entry-one-value", Taken(Solver), ShippedUnread;
    ScalarReferences = "scalar-references", Fits(TypeGaps), Loses { example: Gold("limit-perl-scalar-reference"), loses: "`\\1` has no type, so `authored(\\1)` says nothing where `authored` calls a method on it", veesh: NotAsked };
    ScriptFolder = "script-folder", Fits(FalseWarnings), Loses { example: Gold("limit-perl-script-folder"), loses: "`require \"$FindBin::Bin/hooks.pl\"; need('ten')` gives a hint where the file is surely loaded and a warning is due", veesh: NotAsked };
    SharedPrint = "shared-print", Taken(Solver), ShippedUnread;
    SingleRegistrationTarget = "single-registration-target", Waits("`docs/prompt-unify-language-paths.md`, parked"), ShippedUnread;
    SlicedReferenceArgument = "sliced-reference-argument", Taken(FalseWarnings), ShippedUnread;
    SlotOwnerDeferred = "slot-owner-deferred", Fits(WholeProgram), ShippedUnread;
    SlurpyParameter = "slurpy-parameter", Taken(Solver), Loses { example: Gold("limit-perl-slurpy"), loses: "`$rest[0]` has no type inside `sub f ($first, @rest)`", veesh: ShippedFirst };
    SolverCycleNone = "solver-cycle-none", Fits(Solver), ShippedUnread;
    TestsKeepNothing = "tests-keep-nothing", Taken(Solver), Loses { example: Gold("limit-perl-typo-past-defined"), loses: "the typo hint on `$r->{nmae}` is gone inside `if (defined $r)`", veesh: ShippedFirst };
    TiedVariables = "tied-variables", Taken(FalseWarnings), Loses { example: Gold("limit-perl-tied"), loses: "`tie $v, …; $v = undef; $v->hi` warns, though the tied class answers the read", veesh: ShippedFirst };
    TraitInsteadof = "trait-insteadof", Taken(Php), Loses { example: Gold("limit-php-insteadof"), loses: "`T::m insteadof U` still answers with `U`'s `m`", veesh: Accepted(card!("cmsg_01WEHwB3HeRRGSuYYjuwAQouMJTEWbq5NW7cUep4891DSa")) };
    UngatedDispatchCallers = "ungated-dispatch-callers", Fits(Callables), Loses { example: Gold("limit-perl-callers-ungated-dispatch"), loses: "a job queued in a file with no `use Minion` or Mojolicious class says nothing to its task", veesh: NotAsked };
    UnknownConstants = "unknown-constants", Fits(PackLanguages), Loses { example: Gold("limit-php-unknown-constant"), loses: "a constant nothing declares gets no warning", veesh: NotAsked };
    UnseenMemberWrites = "unseen-member-writes", Taken(Php), ShippedUnread;
    WaitedCallee = "waited-callee", Taken(Solver), ShippedUnread;
    WaitedConcat = "waited-concat", Taken(Solver), ShippedUnread;
    WaitedMarks = "waited-marks", Taken(Solver), ShippedUnread;
    WalrusEvaluationOrder = "walrus-evaluation-order", Fits(PackLanguages), ShippedUnread;
    WasmStorePersistence = "wasm-store-persistence", Waits("the browser build's forward work (`docs/adr/wasm-target.md`)"), ShippedUnread;
    WhichObjectComesBack = "which-object-comes-back", Waits("a cheaper way to read a circle of methods; until then the big-numbers plugin stays"), Inside("the big-numbers plugin says it, and its answers stay open");
    WrappedEnds = "wrapped-ends", Taken(Callables), ShippedUnread;
    WrapperOrder = "wrapper-order", Taken(Callables), ShippedUnread;
    WriteCaptureDeclarations = "write-capture-declarations", Fits(PackLanguages), ShippedUnread;
    WriteSpelling = "write-spelling", Taken(Solver), ShippedUnread;
}

impl Row {
    /// Whether this row may not reach `main` yet.
    pub fn is_unanswered(&self) -> bool {
        matches!(self.seen, Seen::Loses { veesh: Veesh::NotAsked, .. })
    }
}

#[cfg(test)]
#[path = "limits_tests.rs"]
mod tests;
