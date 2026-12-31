//! The capture vocabulary: every capture name a pack's query document — and
//! Perl's `@flow` document — may use, as a closed enum. `Capture::parse` is the one place a capture name
//! is read as text; a pack query is checked against it when it compiles, so
//! a name nobody handles fails the load instead of extracting nothing.
//! `docs/adr/capture-vocabulary.md`.

use std::fmt;
use crate::model::file_analysis::{CaptureBy, CaptureFrom};
use crate::model::witnesses::{StatedReturn, StatedType};

/// Every word of a vocabulary, for a test that checks the whole of it.
#[cfg(test)]
pub trait Words: Sized + 'static {
    const ALL: &'static [Self];
}

/// A closed enum whose variants each carry their query spelling: `parse`
/// and `spelling` are generated from the one table, so they cannot drift.
macro_rules! spelled {
    ($(#[$m:meta])* pub enum $name:ident { $($(#[$vm:meta])* $var:ident = $s:literal),* $(,)? }) => {
        $(#[$m])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name { $($(#[$vm])* $var),* }
        impl $name {
            pub fn spelling(self) -> &'static str {
                match self { $($name::$var => $s),* }
            }
            fn parse(s: &str) -> Option<Self> {
                match s { $($s => Some($name::$var),)* _ => None }
            }
        }
        #[cfg(test)]
        impl Words for $name {
            const ALL: &'static [Self] = &[$($name::$var),*];
        }
        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.spelling())
            }
        }
    };
}

spelled! {
    /// What a `@def.<kind>` declares. The symbol model it projects to is
    /// `sym_kind`; the structural marker it carries is `marker`.
    pub enum DefCap {
        Sub = "sub",
        Method = "method",
        /// `(anon)`-named callable (Perl `sub { ... }`).
        Anon = "anon",
        Class = "class",
        Package = "package",
        Var = "var",
        /// A parameter or block local.
        Local = "local",
        /// A variable declared by being written (php's `$x = …`, python's
        /// and R's `x = …`): the first such def of a name in its callable is
        /// the declaration, unless a declaration the write reaches is
        /// already in force; every other one is a write of that declaration.
        Assigned = "assigned",
        /// A variable passed to a call that may set it (php's
        /// `preg_match($re, $s, $m)`): declared there where nothing else its
        /// callable sees declares it.
        Passed = "passed",
        /// A struct/class data member.
        Field = "field",
        /// An instance slot: a key of the per-instance store a write through
        /// a receiver creates (python's `self.x = …`). A class-owned
        /// `HashKeyDef`, Perl's `$self->{x}` slot.
        Slot = "slot",
        /// A key a call may pass a parameter by: the parameter's name, a
        /// key of its callable's named input (`HashKeyOwner::Input`),
        /// declared with the parameter's local from one token (`@def.pair`).
        Input = "input",
        Constant = "constant",
        Enumerator = "enumerator",
        Label = "label",
        /// A function-like `#define`.
        Macro = "macro",
        /// `using Base::m;` in a class body.
        Reexport = "reexport",
        /// A named union type.
        Union = "union",
        /// An anonymous inline union's member container.
        UnionField = "unionfield",
    }
}

spelled! {
    /// What one pattern says of a node for another to ask with
    /// `#tagged?` / `#not-tagged?`. A fact written among a node's repeated
    /// children (which decorators a `def` has) is said once per child by a
    /// pattern of its own; a pattern that pairs the repeated child with a
    /// later one instead is matched once per child and pays for them all
    /// each time.
    pub enum TagCap {
        /// A class whose constructor is built from its annotated fields.
        Dataclass = "dataclass",
        /// A method that takes no receiver.
        NoReceiver = "no_receiver",
        /// The key an element of a `@flow.slots` target is named by: read,
        /// never written.
        SlotKey = "slot_key",
        /// The cases of a `switch` that runs one of them whatever its value.
        Defaulted = "defaulted",
        /// The case a `match` tries first.
        FirstCase = "first_case",
        /// A clause of a `match` that runs where its own condition holds
        /// (php's `match (true)`), or where no other's does.
        TestedClause = "tested_clause",
    }
}

spelled! {
    /// What a `@mark.<flag>` states about the declaration whose NAME token
    /// it captures. The document says it in a pattern of its own, so a
    /// modifier in any order, a keyword stated somewhere else (a `readonly
    /// class` makes each property readonly) and a fact about a class read
    /// off its body all reach the symbol as the flag `flag` names.
    pub enum MarkCap {
        Static = "static",
        Abstract = "abstract",
        /// Where a member may be named from (php `private` / `protected`).
        Private = "private",
        Protected = "protected",
        Constructor = "constructor",
        /// A name its spelling marks as internal (`SymbolFlags::INTERNAL`).
        Internal = "internal",
        /// A name its language keeps for the runtime to call
        /// (`SymbolFlags::HOOK`).
        Hook = "hook",
        /// A method run on an object no constructor built.
        Unconstructed = "unconstructed",
        Contract = "contract",
        DynamicMembers = "dynamic_members",
        /// A preprocessor macro the document mints under another def kind
        /// (an object-like `#define` is a constant, so a `Variable`).
        Macro = "macro",
        /// A storage slot its class makes write-once (a property of a php
        /// `readonly class`).
        Readonly = "readonly",
        /// Where a storage slot may be written from, stated apart from
        /// where it may be read (php `public(set)` / `protected(set)` /
        /// `private(set)`).
        SetPublic = "set_public",
        SetProtected = "set_protected",
        SetPrivate = "set_private",
        /// A free constant (php's namespace `const X`, `define('X', …)`):
        /// it binds in its language's constant table, never as a variable.
        Constant = "constant",
    }
}

spelled! {
    /// What a `@ref.<kind>` refers through.
    pub enum RefCap {
        Call = "call",
        /// A name an import binds (python's `from m import Foo`): a
        /// reference to the def it names, as a call's is, that calls nothing.
        Import = "import",
        Method = "method",
        /// A member token READ as a value (`recv.field` / `recv->field`);
        /// joins `@member.recv` by match.
        MemberValue = "member.value",
        /// A member token CALLED (`recv.f(…)`).
        MemberCall = "member.call",
        /// A type-position name.
        Type = "type",
        Var = "var",
        Key = "key",
        /// `goto LABEL`.
        Label = "label",
        /// A token naming the object the enclosing method runs on (php's
        /// `$this`): a read of that receiver, bound to the method.
        Receiver = "receiver",
        /// A name read as a free constant (php's `LIMIT`, `\Lib\LIMIT`,
        /// a `use const` row's leaf): a reference to the constant the
        /// language's constant table names there, as a call's is to the
        /// function its function table names.
        Constant = "constant",
    }
}

spelled! {
    pub enum ScopeCap {
        /// A plain lexical block.
        Block = "",
        /// Sub-body content (function bodies, prototype signatures).
        Sub = "sub",
        /// A sub body whose bare names may elide the member receiver.
        SubImplicitReceiver = "sub.implicit_receiver",
        /// A sub body that sees no variable of the scopes around it but the
        /// ones it captures (`@closure.capture`): php's functions, methods
        /// and closures.
        SubClosed = "sub.closed",
        /// A scope whose names are in force only for code written
        /// DIRECTLY in it: a callable nested inside looks a name up in the
        /// scopes around the scope, never in it. Python's class body says
        /// it of its class scope; a document that says nothing keeps the
        /// plain chain. It names what the scope does, not which language
        /// declared it, so `Scope::direct` and the one lookup walk over it
        /// (`lookup_chain`) serve any language that states the same rule.
        Direct = "direct",
        /// A def's header: the code its node holds outside its body
        /// (Python's parameter annotations and defaults, its `-> T`, a
        /// class's base list), which runs in the scope the def is declared
        /// in though the def's own scope covers it. Minted as a scope whose
        /// parent is that declaring scope, so every use written in it, and
        /// every lookup at a point in it, starts outside the def; a name
        /// the header declares (a parameter) still binds in the def's own
        /// scope.
        Header = "header",
    }
}

spelled! {
    /// A sticky container context. A `Namespace` is also the namespace a
    /// class declared inside it joins when spellings resolve through a
    /// use-map; otherwise the kinds are handled alike.
    pub enum ContextKind { Class = "class", Namespace = "namespace", Package = "package" }
}

spelled! {
    pub enum ImportCap {
        /// The whole import statement (pattern anchor).
        Statement = "",
        Name = "name",
        /// An import token that is a source PATH, not a name: C/C++
        /// `#include` splices a file and binds no name.
        Path = "path",
        /// The expression a statement runs a file by (php's `require
        /// __DIR__ . '/x.php'`), read by the language's path document
        /// (`build::path_spelling`).
        File = "file",
        /// The module an import CALL names (R `library(pkg)`, CMake
        /// `include(f)`), as written.
        Arg = "arg",
        /// The module an import STATEMENT loads, as written, where the
        /// names it binds are rows of their own (python's `from a.b import
        /// C` loads `a.b`).
        Module = "module",
        /// The namespace a group import's names hang off (php's
        /// `use A\B\{C, D}`), joined to each name by match.
        Prefix = "prefix",
        /// A relative import's leading dots (python's `import_prefix` in
        /// `from ..x import C`), one level per separator it holds; what a
        /// level climbs is the language's `ImportPrefix`.
        Relative = "relative",
        /// The name an import binds in place of its own leaf
        /// (`use A\B as C`), joined to the import name by match.
        Alias = "alias",
        /// The statement binds every name its module has (python's `from m
        /// import *`), the module joined by match like an import name's.
        All = "all",
        /// The import name binds in the language's function table, apart
        /// from its classes (php's `use function`), joined by match.
        Function = "function",
        /// The import name binds in the language's constant table (php's
        /// `use const`), joined by match.
        Constant = "constant",
    }
}

spelled! {
    /// The two halves of a type alias (`typedef`/`using`, or an object-like
    /// `#define` under `@macro.alias.*`), joined by match.
    pub enum AliasPart { Name = "name", Of = "of" }
}

spelled! {
    pub enum TmplCap { Owner = "owner", Param = "param" }
}

spelled! {
    pub enum FlowCap {
        /// The assignment node of a write that replaces its target's value:
        /// every target of the match is written at the node's end, once the
        /// value has been read, and everything believed about it before
        /// dies there.
        Assign = "assign",
        /// A name the value binds. A def's own name token binds where the
        /// def does (a property's at its class body).
        Target = "target",
        Source = "source",
        /// A rebind with no direct inflowing value: a loop variable, which
        /// takes each element of the `Source` beside it in turn.
        Rebind = "rebind",
        /// The body a `Rebind` is bound through: each pass binds it where
        /// the body starts, so the list beside it reads the name around
        /// the loop (Perl's `for my $x (LIST) BLOCK`).
        Pass = "pass",
        /// The collection a loop iterates: its `Rebind` takes an element of
        /// it each pass (`foreach ($xs as $x)`, `for x in xs`).
        Element = "element",
        /// The same collection, whose `Rebind` takes its key each pass
        /// (`foreach ($m as $k => $v)`'s `$k`).
        Key = "key",
        /// The collection of a loop that iterates a map's keys and a list's
        /// elements (Python's `for k in d`).
        ElementOrKey = "element_or_key",
        /// A bind that resets the name with no value flowing in — an
        /// uninitialized declaration (Perl's `my $x;`, `local $x;`).
        Clear = "clear",
        /// The left side of a write: the place its own read projects
        /// takes the value (`obj.x` in `obj.x = v` is the member of the
        /// class `obj` is). A name's place is its binding, which `Target`
        /// writes and rebinds.
        Place = "place",
        /// A place its write fills only while it holds nothing (php `??=`):
        /// the write initialises it, never overwrites it. The place's own
        /// `Place` capture makes it a write.
        Init = "init",
        /// A place its write takes out of its container (php
        /// `unset($a['k'])`, python `del d['k']`): its own `Place` capture
        /// makes it a write, and this makes the write a `WriteKey::Remove`.
        Remove = "remove",
        /// A name a write leaves bound to nothing (Python's `del x`): a
        /// read past it raises. It unbinds at its own token, or at the end
        /// of its match's `Lasts` node.
        Unbind = "unbind",
        /// The node an `Unbind` name stays bound through (an `except`
        /// clause, for its `as` name).
        Lasts = "lasts",
        /// A statement whose statements run in sequence where it stands (a
        /// bare block): it leaves where one of them does.
        Block = "block",
        /// A name whose value a read hands on by reference (php's `&$a`,
        /// any python argument): whoever holds it may write any key.
        Escape = "escape",
        /// A target that takes the value flowing into it apart (`[$a, $b] =
        /// f()`, `for k, v in pairs`).
        Unpack = "unpack",
        /// An `Unpack` target whose places are keys of the value (php's `[$a,
        /// $b] = $x` is `$x[0]` and `$x[1]`), not the values it gives in turn.
        UnpackKeys = "unpack_keys",
        /// The `Unpack` target the match's own target is an element of,
        /// however wrapped: that target takes its slot of the value, and an
        /// `Unpack` one takes the slot apart in turn.
        Slots = "slots",
        /// What ends one position of the match's `Slots` and starts the next
        /// (the comma): an element's position is how many stand before it.
        SlotNext = "slot_next",
        /// An element of a `Slots` target that is named by a key, not by
        /// where it stands (`['id' => $id]`): the key is its match's
        /// `@drill.*`, read as a subscript's is.
        Slot = "slot",
        /// An element that takes a list of the values left (python's
        /// `*rest`).
        SlotRest = "slot_rest",
    }
}

spelled! {
    /// `@expr.lit.<kind>`: the engine's value lattice, not a pack's. A pack
    /// chooses which nodes carry each kind.
    pub enum LitKind {
        String = "string",
        /// A string whose own text the source fixes: a class, a function or
        /// a key named by it is read from the value (`LangPack::literal_text`).
        Text = "text",
        Number = "number",
        Bool = "bool",
        ArrayRef = "arrayref",
        HashRef = "hashref",
        /// The value that means "nothing here" (`null`, `None`, `nullptr`,
        /// `NULL`): a read of it holds no value, as Perl's `undef`.
        Null = "null",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExprCap {
    Call,
    /// The callee of an `@expr.call` that is an expression, not a name: the
    /// call runs the callable it holds.
    Callee,
    Lit(LitKind),
    ReadVar,
    /// The name token of a variable read whose node also spells a sigil
    /// (php's `x` in `$x`): the reference is the name, the value the node.
    ReadVarName,
    ReturnValue,
    /// A site that makes the nearest callable around it return the class
    /// its pattern's `#set! return.class` names, whatever its `return`
    /// sites say (php's and python's `yield`). A declared return still
    /// answers first.
    ReturnClass,
    /// A container literal (`[1, 'a' => 2]`, `{'k': v}`, `(a, b)`,
    /// `list(a = 1)`): its entries are the `@shape.*` captures of every
    /// match on the same node, one entry per match. With no entries it is
    /// the list (`@expr.shape.list`) or the map (`@expr.shape.map`) its
    /// kind makes.
    Shape(ShapeKind),
    /// A subscript read (`xs[0]`, `$a['k']`): its `@drill.*` captures
    /// share the match.
    Drill,
    /// A member value read (`recv.field`): its `@member.recv` and
    /// `@ref.member.value` share the match.
    Member,
    /// A construction (`new Foo(…)`): a call of the constructor of the
    /// class its `@member.recv` names, on the match's arguments, whose
    /// value is an instance of that class. The constructor is the member
    /// flagged `@mark.constructor` in that class's MRO, asked by role where
    /// the class is known; the site never names it.
    Construct,
    /// An expression whose value is the class its match's `@receiver.*`
    /// token names (php's `Foo::class`).
    Class,
    /// A node whose value is its one content's (`(x)`): its
    /// `@expr.wrapper.inner` shares the match.
    Wrapper,
    WrapperInner,
    /// A node whose value is one of several others' (`c ? a : b`): each
    /// match of it carries one `@expr.choice.*` part.
    Choice,
    ChoicePart(ChoicePart),
    /// An expression that throws and so gives no value (php's `throw`).
    Throw,
}

spelled! {
    /// What the value of an `@expr.choice` may be.
    pub enum ChoicePart {
        /// The part's own value.
        Arm = "arm",
        /// The part's own value where that holds one: the left of `a ?? b`.
        Set = "set",
        /// The part's own value, wherever the `set` one holds none.
        Floor = "floor",
    }
}

spelled! {
    pub enum ObsKind { Numeric = "numeric", String = "string" }
}

spelled! {
    /// A guard's parts. An atom is a match naming its subject (`var`) and
    /// what it proves (`is`, `set`, `unset`, on the atom's node);
    /// connectives and positions are matches of their own, joined to the
    /// atoms they hold by containment.
    pub enum NarrowCap {
        /// The subject the atom is about.
        Var = "var",
        /// The type an `is` atom names.
        Type = "type",
        /// What the atom tests, where that is more than the subject's name:
        /// what an assignment in it just wrote there (`f()` of `if ($x = f())`).
        Value = "value",
        /// The subject is the class `@narrow.type` names where the atom
        /// holds, or with none, what its declared type holds engaged (the
        /// pack's `narrow_guard`); its failure proves nothing. A test only
        /// values of some kinds pass sets them (`#set! narrow.passes`).
        Is = "is",
        /// The subject holds a value where the atom holds, the null value
        /// where it fails.
        Set = "set",
        /// `set` with the polarity swapped.
        Unset = "unset",
        /// The subject's value is of a kind the pattern sets
        /// (`#set! narrow.passes`) where the atom holds, and of no kind it
        /// surely holds of (`#set! narrow.surely`) where it fails.
        Kind = "kind",
        /// The subject's own truth: it holds a value where the atom holds
        /// (the null value is false in every language that marks it), and
        /// a false value may be one, so its failure proves nothing.
        Truthy = "truthy",
        /// A condition that holds where its operand fails.
        Not = "not",
        /// A condition that holds where each operand holds.
        And = "and",
        /// A condition that fails where each operand fails.
        Or = "or",
        /// A condition that holds where its one operand does (`(…)`).
        Group = "group",
    }
}

spelled! {
    /// Control structure, as the document declares it (`docs/adr/cfg-tier.md`).
    /// The narrowing atoms describe a condition; these say where it decides.
    pub enum CtlCap {
        /// A construct whose arms are alternatives (`if`, `switch`, `?:`).
        Branch = "branch",
        /// A clause a grammar puts beside the ones before it (`elif`,
        /// `else`), captured alone: it runs where every clause before it
        /// failed. A pattern never pairs two clauses, which would match
        /// each with every later one; the extractor nests the chain
        /// (`narrowing::Chains`).
        BranchLater = "branch.later",
        /// The condition a match's arms are taken on.
        Cond = "cond",
        /// What runs where the condition holds.
        Then = "then",
        /// All of the branch past its condition runs where it holds, or
        /// where control comes in from the code above (a `case`, whose
        /// statements no node of their own holds).
        ThenRest = "then.rest",
        /// What runs where the condition fails.
        Else = "else",
        ElseUnset = "else.unset",
        /// On a branch no code of which runs where the condition fails: it
        /// throws there (`assert`).
        ElseThrows = "else.throws",
        /// A position match's construct that tests its condition again
        /// after each run of its arm (a loop): a `@ctl.leave.break` or
        /// `@ctl.leave.continue` in the arm goes to the loop, so the arm leaves only where none is in it.
        Loop = "loop",
        /// A loop whose body runs once before its first test (`do … while`).
        LoopOnce = "loop.once",
        /// A loop no jump in it leaves: a `last` or `next` goes to the loop
        /// around (Perl's `map`/`grep`/`sort` callbacks).
        LoopThrough = "loop.through",
        /// What a loop runs each time its test holds.
        LoopBody = "loop.body",
        /// The word that makes a loop run its body while its test fails
        /// (Perl's `until`).
        LoopUntil = "loop.until",
        /// What a loop iterates (a `foreach` list): run once, ahead of its
        /// first test, wherever the loop spells it.
        LoopList = "loop.list",
        /// What a loop runs after each pass of its body, before the next
        /// test (a C-style `for`'s iterator, Perl's `continue` block).
        LoopStep = "loop.step",
        /// A part of an expression or statement that runs after the parts
        /// of it written after it: an assignment's target (after its right
        /// side), a modifier's statement (after its condition), a C-style
        /// `for`'s step (after its body). Everywhere else what is written
        /// first runs first.
        OrderLate = "order.late",
        /// A construct that tests nothing but that a `break` aimed at it
        /// leaves (a `switch`); `block.next` when a `continue` leaves it too
        /// (Perl's bare block, a loop that runs once; php's `switch`).
        Block = "block",
        BlockNext = "block.next",
        /// A block that runs once and that a `return` in it leaves, landing
        /// past it; no other jump does (Perl's `eval {}`).
        BlockReturn = "block.return",
        /// A block that runs once and that no jump leaves (Perl's `do {}`).
        BlockThrough = "block.through",
        /// A construct that runs its body and, where the body unwinds, a
        /// handler (`try`); `try.quiet` when an unwinding body lands past
        /// it with no handler (Perl's `eval`).
        Try = "try",
        TryQuiet = "try.quiet",
        /// What a try runs first.
        TryBody = "try.body",
        /// What a try runs where its body unwinds (`catch`, `except`).
        TryCatch = "try.catch",
        /// What a try runs where its body completes, before what follows
        /// it (python's `try … else`).
        TryElse = "try.else",
        /// What a try runs past it on every path (`finally`).
        TryFinally = "try.finally",
        /// The name a loop or block carries, and the one a jump aims at
        /// (`last OUTER`): a jump with a name leaves the nearest construct
        /// carrying it.
        Label = "label",
        /// A statement a `goto` lands on by the name it carries (`label`).
        Landing = "landing",
        /// How many enclosing constructs a jump leaves (php's `break 2`).
        Levels = "levels",
        /// The statement a position's chain is, where that is not the node
        /// holding the condition and its arms (the expression statement
        /// around `G || throw …`): the rest of its block runs where the arm
        /// that falls through does.
        Stmt = "stmt",
        /// A statement that leaves its block unconditionally, by what it
        /// leaves to: nothing after it in the block runs. Which arms of a
        /// condition fall through follows by containment.
        LeaveReturn = "leave.return",
        /// … to the nearest handler (`throw`, `raise`).
        LeaveThrow = "leave.throw",
        /// … out of the process (php's `exit` and `die`).
        LeaveExit = "leave.exit",
        /// … to what follows the loop around it.
        LeaveBreak = "leave.break",
        /// … to the next test of the loop around it.
        LeaveContinue = "leave.continue",
        /// … to the start of the body it is in, past any test (`redo`).
        LeaveRedo = "leave.redo",
        /// … to a target the statement names (`goto`).
        LeaveJump = "leave.jump",
        /// A callable's body: its statements run in sequence, and how it
        /// ends is how a call to the callable ends.
        Body = "body",
        /// … of one that exists before the code around it runs (php's
        /// functions and methods), so a call may run it anywhere its
        /// variables are bound (`CallableBody::hoisted`).
        BodyHoisted = "body.hoisted",
        /// A call a statement runs: control reaches what follows the
        /// statement only if the call comes back. The `gate` walk leads from
        /// the call out to that statement.
        Gate = "gate",
        /// Where code may unwind to a handler, at any depth: a call, or an
        /// operation the language's runtime raises from. A tried body stops
        /// only at one of these, so a write no raise follows reaches no
        /// handler.
        Raise = "raise",
    }
}

impl CtlCap {
    /// Whether the node is a callable's body.
    pub fn is_body(self) -> bool {
        matches!(self, CtlCap::Body | CtlCap::BodyHoisted)
    }

    /// Whether this captures an arm: code a construct runs as one of its
    /// paths.
    pub fn is_arm(self) -> bool {
        matches!(
            self,
            CtlCap::Then
                | CtlCap::ThenRest
                | CtlCap::Else
                | CtlCap::ElseUnset
                | CtlCap::LoopBody
                | CtlCap::LoopStep
                | CtlCap::TryBody
                | CtlCap::TryCatch
                | CtlCap::TryElse
                | CtlCap::TryFinally
        )
    }

    /// A statement that leaves its block, whatever it leaves to.
    pub fn is_leave(self) -> bool {
        matches!(
            self,
            CtlCap::LeaveReturn
                | CtlCap::LeaveThrow
                | CtlCap::LeaveExit
                | CtlCap::LeaveBreak
                | CtlCap::LeaveContinue
                | CtlCap::LeaveRedo
                | CtlCap::LeaveJump
        )
    }
}

spelled! {
    pub enum MoveCap { Scope = "scope", Name = "name", Var = "var", Call = "call" }
}

spelled! {
    pub enum MemberCap {
        /// A receiver written as an expression (`self.x`, `f()`, `(*p)`).
        Recv = "recv",
        /// A receiver written as a bare name (`w`, `Widget`): it may spell
        /// a class, and its operator can be checked by its name.
        RecvName = "recv.name",
        Op = "op",
        /// A call through this receiver runs on the calling method's own
        /// receiver: the token says only where the lookup starts (php's
        /// `self::m()` and `parent::m()`, which forward the called class).
        Forward = "forward",
        /// The member as written, sigil and all (php's `$x` in `Foo::$x`):
        /// what a completion there replaces.
        Spelled = "spelled",
    }
}

spelled! {
    /// What a `@space.<name>.<mark>` says of the namespace beside naming it.
    pub enum SpaceMark {
        /// On a member's name token: the site reaches the namespace only
        /// wrongly (php's `$obj->x` finding a static `$x`).
        Illegal = "illegal",
        /// On an operator: an instance member of the namespace is reached
        /// through it only on the object the site already runs on, from an
        /// instance method of the receiver's class or one it extends (php's
        /// `parent::m()`); elsewhere only a static one.
        Forward = "forward",
        /// On an operator: a member of the namespace is written after it as
        /// it is declared (php's `Foo::$x`).
        Spelled = "spelled",
    }
}

impl SpaceMark {
    /// What the mark is said of, so what the document puts it on: a member
    /// name's mark on the node that names the member, an operator's on the
    /// token the document spells.
    fn sits_on(self) -> crate::build::query_predicates::StepShape {
        use crate::build::query_predicates::StepShape;
        match self {
            SpaceMark::Illegal => StepShape::Node,
            SpaceMark::Forward | SpaceMark::Spelled => StepShape::Spelled,
        }
    }
}

/// Every `@space.<name>.<mark>` a document states sits on what its mark is
/// said of, as the document writes the step it captures (`SpaceMark::sits_on`),
/// so a mark in the wrong place fails the compile instead of being read
/// nowhere.
pub(super) fn check_space_marks(source: &str) -> Result<(), String> {
    for site in crate::build::query_predicates::capture_sites(source).unwrap_or_default() {
        let Some(mark) = site.name.strip_prefix("space.").and_then(|rest| SpaceMark::parse(rest.rsplit_once('.')?.1)) else {
            continue;
        };
        if let Some(&on) = site.on.iter().find(|&&on| on != mark.sits_on()) {
            let line = source[..site.at].matches('\n').count() + 1;
            return Err(format!(
                "line {line}: @{} is on {}, but a .{mark} mark goes on {}",
                site.name,
                on.described(),
                mark.sits_on().described()
            ));
        }
    }
    Ok(())
}

spelled! {
    /// Which member operator a token is; the suffix names the model's
    /// `MemberOp`, so a token no pattern names claims no operator.
    pub enum MemberOpCap { Arrow = "arrow", Dot = "dot" }
}

impl MemberOpCap {
    pub fn op(self) -> crate::model::file_analysis::MemberOp {
        match self {
            MemberOpCap::Arrow => crate::model::file_analysis::MemberOp::Arrow,
            MemberOpCap::Dot => crate::model::file_analysis::MemberOp::Dot,
        }
    }
}

spelled! {
    /// A `#set!` key: a word a pattern carries that no node of the match
    /// spells.
    pub enum SettingKey {
        /// A word written after the member operator the pattern captures
        /// that names no member (php's `Foo::class`).
        MemberWord = "member.word",
        /// The class an `@expr.return.class` site makes its callable
        /// return, by identity: the language's own class, never a
        /// spelling the file's imports resolve.
        ReturnClass = "return.class",
        /// The kinds of value a `@narrow.kind` test holds of, by a space
        /// between them.
        NarrowPasses = "narrow.passes",
        /// Those of them it holds of every value of, where that is not all.
        NarrowSurely = "narrow.surely",
        /// The class a `@parent.class` site gives the declaration for a
        /// parent, by identity: one the language adds and no code writes
        /// (php's `BackedEnum`).
        ParentClass = "parent.class",
        /// What follows a call argument's label as written (`: `, `=`), set
        /// on the `@arity.label` pattern: what label completion writes.
        LabelWritten = "label.written",
        /// The name of the def a pattern's `@def.<kind>.anchor` declares,
        /// where the language writes the def for the code (python's
        /// `@dataclass` writes an `__init__`); without it the pack's
        /// `default_name` names an anchored def.
        DefName = "def.name",
    }
}

/// The word the pattern sets under `key`.
pub(super) fn setting(query: &tree_sitter::Query, pattern: usize, key: SettingKey) -> Option<&str> {
    query.property_settings(pattern).iter().find(|s| *s.key == *key.spelling()).and_then(|s| s.value.as_deref())
}

/// Every `#set!` a document states uses a key of the vocabulary and gives
/// it a value, so a misspelt key fails the compile instead of setting
/// nothing.
pub(super) fn check_settings(query: &tree_sitter::Query) -> Result<(), String> {
    for p in 0..query.pattern_count() {
        for s in query.property_settings(p) {
            if SettingKey::parse(&s.key).is_none() || s.value.is_none() {
                let at = query.start_byte_for_pattern(p);
                return Err(format!("unknown setting #set! {} (pattern at byte {at})", s.key));
            }
        }
    }
    Ok(())
}

spelled! {
    /// A receiver token that names a class rather than holding a value the
    /// file types: the token's value is that class, and a call on it
    /// dispatches there.
    pub enum ReceiverCap {
        /// A class spelling (`Foo::m()`), resolved through the use-map.
        Class = "class",
        /// The class whose method the token is written in (`self::m()`,
        /// cpp's `this`).
        Enclosing = "enclosing",
        /// The class the call that runs the method is made on (php's
        /// `$this`, `static::m()`, `new static`): late-bound, like Perl's
        /// `$self`. Where no call supplies one, the class the method is
        /// written in.
        Called = "called",
        /// The class the enclosing class's `@parent.super` edge names (php's
        /// `parent`).
        Super = "super",
        /// The class the same token anchors the declaration of (php's
        /// `class` in `new class {…}`).
        Declared = "declared",
        /// Whichever of the enclosing class's mixins has the member named on
        /// it (php's `m` in `use T, U { m as go; }`, on the clause's list).
        Mixins = "mixins",
    }
}

impl ReceiverCap {
    /// The token's value, given the class it resolves to: that class
    /// itself, or, where the token is the `object` its method runs on, one
    /// that may be of a child.
    pub fn value(self, class: String, object: bool) -> crate::model::witnesses::WitnessPayload {
        match self.is_one_class() && !object {
            true => StatedType::exactly(class).into(),
            false => class_by_site(class, self == ReceiverCap::Called).value(),
        }
    }

    /// Whether the token names the same class whoever runs the code.
    pub fn is_one_class(self) -> bool {
        match self {
            ReceiverCap::Class | ReceiverCap::Enclosing | ReceiverCap::Super | ReceiverCap::Declared => true,
            ReceiverCap::Called | ReceiverCap::Mixins => false,
        }
    }
}

/// A class a written type names by where it is written, not by its
/// spelling. Resolved the way the same `@receiver.*` mark is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RelativeClass {
    /// The class it is written in (php's `self`).
    Enclosing,
    /// The class the call is made on, the class it is written in where no
    /// call supplies one (php's `static`): of a value, an object of it or of
    /// one below.
    Called,
    /// The object the call is made on (a docblock's `$this`).
    #[cfg(feature = "php")]
    Object,
    /// The class that class's `@parent.super` edge names (php's `parent`).
    Super,
}

/// A class code names by where it is written: that class, or, late-bound, the
/// receiver of the call that runs the code (`StatedReturn::Receiver`, as Perl's
/// `$self` and a receiver `bless` are), that class where no call supplies
/// one.
fn class_by_site(class: String, late_bound: bool) -> StatedReturn {
    let named = StatedType::class(class);
    match late_bound {
        true => StatedReturn::Receiver(named),
        false => StatedReturn::Type(named),
    }
}

spelled! {
    pub enum ArityCap {
        Args = "args",
        Arg = "arg",
        Sig = "sig",
        /// A call argument that unpacks a collection into places (python's
        /// `*xs`), into names (`**kw`), or, where a pattern states both,
        /// into whichever it holds (php's `...$xs`).
        Spread = "spread",
        SpreadNames = "spread_names",
        /// A call argument passed by name (`f(a: 1)`, `f(a=1)`): its name
        /// token, a key of the callee's named input.
        Label = "label",
        /// A declared parameter of the `@arity.sig` it sits in: a required
        /// one, one with a default, or one that takes any number of values.
        Required = "required",
        Optional = "optional",
        Variadic = "variadic",
        /// How a call reaches the parameter (`ParamPass`), stated on it: by
        /// place or by name (the default a language's parameters take), by
        /// name only, by place only. A separator narrows the default
        /// (python's bare `*` and `/`) and is captured for itself, never
        /// beside the parameters it governs: `ByName` says the parameters
        /// after it, `ByPlace` the ones before it.
        Either = "either",
        ByName = "by_name",
        ByPlace = "by_place",
        /// A variadic that collects only the places left (`*args`) or only
        /// the names left (`**kw`); a bare `@arity.variadic` collects both.
        // What is written before a parameter's name and says how it binds
        // (php's `&` and `...`, python's `*`): shown with the name.
        Mark = "mark",
        /// The parameter is the caller's own variable (php's `&$x`): what the
        /// body leaves in it, the caller has.
        ByRef = "by_ref",
        RestPlaces = "rest_places",
        RestNames = "rest_names",
        /// An optional parameter's default value, as written.
        Default = "default",
    }
}

spelled! {
    pub enum DomainCap { Slot = "slot", Value = "value" }
}

spelled! {
    /// One entry of a `@expr.shape` literal, one match each: a literal
    /// `key` with its `value` (a `value` alone has a computed key), a
    /// positional `element`, a `spread` (`*xs`, `...$xs`) whose `value`'s
    /// values splice in where it stands, or a `merge` (`**kw`) whose
    /// `value`'s keys join the literal's.
    pub enum ShapeCap { Key = "key", Value = "value", Element = "element", Spread = "spread", Merge = "merge", Each = "each", EachKey = "each_key", Concat = "concat" }
}

spelled! {
    /// What an empty container literal is.
    pub enum ShapeKind { List = "list", Map = "map" }
}

spelled! {
    /// A `@expr.drill`'s parts: the collection (`base`), and a literal
    /// `key`, a zero-based `index` (negative from the end) or a one-based
    /// `ordinal` (R's `x[[1]]`). A `computed` key or index (`xs[i]`)
    /// reads what its value names (`Composite::Lookup`); written, it may
    /// land on any entry. An
    /// `append` subscript names no entry (php's `$a[] = v`).
    pub enum DrillCap { Base = "base", Key = "key", Index = "index", Ordinal = "ordinal", Computed = "computed", Append = "append" }
}

spelled! {
    /// A call that edits a list or map in place, by what it does: the
    /// `list` it edits and each `value` it adds or merges in (one match per
    /// value), or the list whose `values` it adds. The call is the edit's capture: `append` / `prepend` a value
    /// at an end, `shift` / `pop` one off, `extend` by a list's values,
    /// `insert` past the front (with or without a value; `at` is the
    /// position it is written at), `clear`
    /// every entry, `merge` a map's keys, `reorder` the values, `default`
    /// the literal `key` to the value where the key is missing, `remove`
    /// the literal `key` (python's `d.pop('k')`).
    pub enum EditCap {
        Append = "append",
        Prepend = "prepend",
        Shift = "shift",
        Pop = "pop",
        Extend = "extend",
        Insert = "insert",
        Clear = "clear",
        Merge = "merge",
        Reorder = "reorder",
        Default = "default",
        Remove = "remove",
        List = "list",
        Value = "value",
        Values = "values",
        Key = "key",
        At = "at",
    }
}

spelled! {
    pub enum CmdCap {
        /// The command identifier.
        Name = "",
        Arg = "arg",
    }
}

spelled! {
    /// The walk a link belongs to, named by its `@link.from.<walk>` suffix.
    /// A walk starts at its root capture and follows only its own links, so
    /// two walks never read each other's edges.
    pub enum LinkWalk {
        /// An out-of-line definition's declarator, down to its qualified name.
        Ool = "ool",
        /// A `@qualifier` owner, to the base name a templated owner files under.
        Qualifier = "qualifier",
        /// A `@nested.target` declarator chain, level by level to its leaf.
        Deref = "deref",
        /// A `@ref.spelled` reference, down its spelling's levels to the
        /// token it rewrites.
        Spelled = "spelled",
        /// A `@ctl.gate` call, out to the statement that runs it.
        Gate = "gate",
    }
}

impl LinkWalk {
    /// The capture a walk starts from.
    pub fn root(self) -> Capture {
        match self {
            LinkWalk::Ool => Capture::OolDef,
            LinkWalk::Qualifier => Capture::Qualifier,
            LinkWalk::Deref => Capture::NestedTarget,
            LinkWalk::Spelled => Capture::RefSpelled,
            LinkWalk::Gate => Capture::Ctl(CtlCap::Gate),
        }
    }
}

spelled! {
    /// One level of structure the query states and the driver chains to any
    /// depth: the match's `@link.from.<walk>` is the node, each `@link.<rel>`
    /// the node it links to by that relation.
    pub enum LinkCap {
        /// A transparent wrapper's operand (`*p`, `&r`, `(d)` declarators).
        Inner = "inner",
        /// What a definition or function declarator declares.
        Declares = "declares",
        /// A qualified name's scope (`A` in `A::b`).
        Scope = "scope",
        /// A qualified name's name (`b` in `A::b`).
        Name = "name",
        /// A templated name's base name (`Buf` in `Buf<T>`).
        Base = "base",
        /// The node one level out that runs this one whenever it runs (the
        /// statement around an expression, the assignment storing a value).
        Outer = "outer",
    }
}

spelled! {
    /// What one level of a `deref` walk is: the document marks the level node
    /// (or, for a qualifier, its child), and the walk reads the marks.
    pub enum DerefCap {
        /// A pointer level (`*p`).
        Pointer = "pointer",
        /// A reference level (`&r`).
        Ref = "ref",
        /// A cv-qualifier on the level that is its parent (`* const`).
        Annot = "annot",
        /// A level the walk descends without a step of its own: grouping
        /// parens, a function pointer's function declarator.
        Pass = "pass",
    }
}

/// Whether a `@def.<kind>` capture is the def node, its name token, or
/// the whole written spelling around a name token that is only part of it
/// (php's `$x` around `x`): the label the declaration is listed by, or
/// the receiver a member def is written through.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DefPart {
    Node,
    Name,
    Spelled,
    /// The token that opens a def written with no name (php's `class` in
    /// `new class {…}`): the pack's `default_name` names the def from the
    /// token's position, and the match's context and parents read that name.
    Anchor,
    /// The receiver a slot def is written through (python's `self` in
    /// `self.x = …`): the slot belongs to the class the receiver is typed
    /// as at the write.
    Receiver,
    /// The member the def gives another name to (php's `m` in `use T { m as
    /// go; }`), and the class it is named on. Where the pattern names no
    /// class, it is a mixin's of the class the def is in.
    Of,
    OfClass,
}

/// What a declared type states of its target: its value, or each value a
/// variadic collects (`*args: int`, `int ...$xs` collect places, `**kw: int`
/// collects names), so the target holds a list or a map of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Collects {
    One,
    Places,
    Names,
}

/// One capture of a pack query document.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Capture {
    Def { kind: DefCap, part: DefPart },
    /// The one name token two defs of this match declare together (php's
    /// promoted constructor parameter: the property and the local; python's
    /// class-body binding: the class's member and the name the body reads).
    /// They are one declaration, linked each way as `Symbol::declared_with`.
    DefPair,
    /// The match's def is named from the global namespace, whatever
    /// namespace it is written in (php's `define('X', 1)` declares `\X`).
    DefGlobal,
    Ref(RefCap),
    /// The whole written spelling of the match's reference when its token
    /// is only the leaf (`Base\Model` around `Model`): the reference
    /// resolves by the spelling and rewrites only the leaf. Where the
    /// spelling nests (`a::b::f` is `a::(b::f)`), the `spelled` walk carries
    /// the reference from the node the document tagged down to that leaf.
    RefSpelled,
    /// A name asked for (php's `class_exists('Lib\Dog')`,
    /// `class_exists(Dog::class)`): a reference that nothing need declare.
    /// On a string literal it is the name the text spells whole.
    Asked(crate::model::file_analysis::NameTable),
    /// `@asked.method`: the same for a method, of the match's `@member.recv`.
    AskedMethod,
    Scope(ScopeCap),
    /// A variable the callable around it takes from outside
    /// (`Scope::captures`): `@closure.capture` from the code around it by
    /// value (php's `use ($x)`), `.ref` by reference (`use (&$x)`,
    /// python's `nonlocal`), `.global` from the module by reference
    /// (`global`).
    ClosureCapture(CaptureFrom, CaptureBy),
    Context(ContextKind),
    /// A base class, paired with the match's `@def.class.name`.
    Parent,
    /// The base class the language's own parent keyword names (php's
    /// `extends`): a `Parent` edge the class's `@receiver.super` and a
    /// type naming it (`RelativeClass::Super`) resolve through.
    ParentSuper,
    ParentMixin,
    /// The declaration has a parent no code writes: the class the pattern
    /// sets (`SettingKey::ParentClass`).
    ParentClass,
    Import(ImportCap),
    Alias(AliasPart),
    MacroAlias(AliasPart),
    Tmpl(TmplCap),
    Flow(FlowCap),
    Expr(ExprCap),
    Obs(ObsKind),
    Narrow(NarrowCap),
    Ctl(CtlCap),
    Move(MoveCap),
    /// An unevaluated operand (`sizeof(...)`, `decltype(...)`).
    Unevaluated,
    ParamRegion,
    Member(MemberCap),
    /// The operator token a member access wrote, by which operator it is.
    MemberOp(MemberOpCap),
    /// A node that names the receiver of the method around it — declared
    /// (python's `self` parameter) or not (C++ `this`): the object, never a
    /// member and never a class spelling.
    Receiver,
    /// A receiver token that names its class.
    NamedReceiver(ReceiverCap),
    /// A fact the document states about the declaration at this name token.
    Mark(MarkCap),
    /// A fact other patterns ask of this node (`TagCap`). Read while the
    /// document runs; no event carries it.
    Tag(TagCap),
    Arity(ArityCap),
    Domain(DomainCap),
    Shape(ShapeCap),
    Drill(DrillCap),
    Edit(EditCap),
    Cmd(CmdCap),
    /// A pointer/reference declarator chain, peeled to its leaf.
    NestedTarget,
    /// An out-of-line def's `Class::` owner.
    Qualifier,
    /// An out-of-line function definition.
    OolDef,
    /// A callable's declared return type, as written.
    RetType,
    /// Stated on a callable's name: its declaration says a call never
    /// comes back (php `: never`, python `-> NoReturn`, c++
    /// `[[noreturn]]`), but not how it leaves.
    EndsNever,
    /// A written type null is a value of beside what it spells: the type of
    /// a parameter whose default is null.
    TypeNullable,
    /// A declared type, bounding its target's value for as long as the
    /// extent says: `@type.annot` for the binding's life, `@type.annot.entry`
    /// on entry only (a parameter a write may retype).
    TypeAnnot(crate::model::witnesses::Extent, Collects),
    /// A token whose text rides onto the match's def symbol as an attribute.
    SymAttr,
    /// The primary a class specialization specializes.
    SpecPrimary,
    /// An inline namespace's name token.
    NsInline,
    /// A documentation comment (`@doc`), and the name token of the
    /// declaration it documents (`@doc.of`), in a match of their own: the
    /// declaration reads its doc off its name token, as a `@mark.<flag>`.
    Doc,
    DocOf,
    /// The name token of a parameter its callable's documentation may type
    /// (`@doc.param`, `@doc.param.places` for a variadic), and of a member
    /// its own may (`@doc.var`).
    DocParam(Collects),
    DocVar,
    /// The name token a statement writes, in a match with the comment over
    /// it (`@doc.written`): the comment types what it is written.
    DocWritten,
    /// A member namespace the declaration or member site at this token
    /// lives in or may land in, by the pack's own namespace names
    /// (`@space.<name>`, `@space.<name>.<mark>`). Resolved against the
    /// pack's `MemberSpaces` when its document compiles.
    Space { id: crate::model::file_analysis::NamespaceId, mark: Option<SpaceMark> },
    /// A field typed by an anonymous aggregate.
    AnonAggMember,
    /// The node a pattern's links start from, and the walk they belong to.
    LinkFrom(LinkWalk),
    /// One level of a declarator chain, as the `deref` walk reads it.
    Deref(DerefCap),
    /// A declarator chain's leaf; the suffix names the def the leaf mints.
    DerefLeaf(DefCap),
    Link(LinkCap),
}

/// A capture name outside the vocabulary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownCapture(pub String);

impl fmt::Display for UnknownCapture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown capture @{}", self.0)
    }
}

#[cfg(feature = "php")]
spelled! {
    /// A capture of `queries/php/composer-classmap.scm`, the classmap
    /// `composer dump-autoload` generates: read beside the extraction
    /// (`document_matches`), never part of a pack's skeleton.
    pub enum ClassmapCap {
        /// The class identity, a single-quoted string.
        Class = "classmap.class",
        /// The variable a path is anchored at; only the document's
        /// predicates read it.
        Anchor = "classmap.anchor",
        /// A path under `$vendorDir`.
        VendorPath = "classmap.path.vendor",
        /// A path under `$baseDir`.
        BasePath = "classmap.path.base",
        /// A path under neither, spelled whole.
        AbsolutePath = "classmap.path.absolute",
    }
}

#[cfg(feature = "php")]
impl super::DocumentVocab for ClassmapCap {
    fn from_capture(name: &str) -> Option<Self> {
        Self::parse(name)
    }
}

/// How a capture's token spells an identity a dependency map can place.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdentitySpelling {
    /// An import names its module or class outright.
    Import,
    /// A class reference names one only when written absolute: a relative
    /// spelling resolves against the file first.
    Reference,
}

impl Capture {
    /// Whether this capture's token spells a module or class identity, and
    /// how: what the cursor's module-path slot reads.
    pub fn identity_spelling(&self) -> Option<IdentitySpelling> {
        match self {
            Capture::Import(ImportCap::Name | ImportCap::Module | ImportCap::Prefix | ImportCap::Path | ImportCap::Arg) => {
                Some(IdentitySpelling::Import)
            }
            Capture::Ref(RefCap::Type) | Capture::NamedReceiver(ReceiverCap::Class) | Capture::Parent | Capture::ParentSuper | Capture::ParentMixin => {
                Some(IdentitySpelling::Reference)
            }
            _ => None,
        }
    }

    /// The table a name read through this capture's token is looked up in.
    pub fn name_table(&self) -> Option<crate::model::file_analysis::NameTable> {
        match self {
            Capture::Ref(RefCap::Call) => Some(crate::model::file_analysis::NameTable::Function),
            Capture::Ref(RefCap::Constant) => Some(crate::model::file_analysis::NameTable::Constant),
            _ => (self.identity_spelling() == Some(IdentitySpelling::Reference)).then_some(crate::model::file_analysis::NameTable::Class),
        }
    }

    pub fn parse(name: &str) -> Result<Capture, UnknownCapture> {
        Self::parse_segments(name).ok_or_else(|| UnknownCapture(name.to_string()))
    }

    fn parse_segments(name: &str) -> Option<Capture> {
        use Capture as C;
        let segs: Vec<&str> = name.split('.').collect();
        Some(match segs.as_slice() {
            ["def", "pair"] => C::DefPair,
            ["def", "global"] => C::DefGlobal,
            ["def", k] => C::Def { kind: DefCap::parse(k)?, part: DefPart::Node },
            ["def", k, "name"] => C::Def { kind: DefCap::parse(k)?, part: DefPart::Name },
            ["def", k, "spelled"] => C::Def { kind: DefCap::parse(k)?, part: DefPart::Spelled },
            ["def", k, "anchor"] => C::Def { kind: DefCap::parse(k)?, part: DefPart::Anchor },
            ["def", k, "of"] => C::Def { kind: DefCap::parse(k)?, part: DefPart::Of },
            ["def", k, "of", "class"] => C::Def { kind: DefCap::parse(k)?, part: DefPart::OfClass },
            ["def", k, "receiver"] => C::Def { kind: DefCap::parse(k)?, part: DefPart::Receiver },
            ["ref", "spelled"] => C::RefSpelled,
            ["asked", "class"] => C::Asked(crate::model::file_analysis::NameTable::Class),
            ["asked", "function"] => C::Asked(crate::model::file_analysis::NameTable::Function),
            ["asked", "constant"] => C::Asked(crate::model::file_analysis::NameTable::Constant),
            ["asked", "method"] => C::AskedMethod,
            ["ref", rest @ ..] => C::Ref(RefCap::parse(&rest.join("."))?),
            ["scope"] => C::Scope(ScopeCap::Block),
            ["scope", "sub", "implicit_receiver"] => C::Scope(ScopeCap::SubImplicitReceiver),
            ["scope", "sub", "closed"] => C::Scope(ScopeCap::SubClosed),
            ["closure", "capture"] => C::ClosureCapture(CaptureFrom::Enclosing, CaptureBy::Value),
            ["closure", "capture", "ref"] => C::ClosureCapture(CaptureFrom::Enclosing, CaptureBy::Reference),
            ["closure", "capture", "global"] => C::ClosureCapture(CaptureFrom::Module, CaptureBy::Reference),
            ["scope", k] if !k.is_empty() => C::Scope(ScopeCap::parse(k)?),
            ["context", k] => C::Context(ContextKind::parse(k)?),
            ["parent"] => C::Parent,
            ["parent", "super"] => C::ParentSuper,
            ["parent", "mixin"] => C::ParentMixin,
            ["parent", "class"] => C::ParentClass,
            ["import"] => C::Import(ImportCap::Statement),
            ["import", k] if !k.is_empty() => C::Import(ImportCap::parse(k)?),
            ["alias", k] => C::Alias(AliasPart::parse(k)?),
            ["macro", "alias", k] => C::MacroAlias(AliasPart::parse(k)?),
            ["tmpl", k] => C::Tmpl(TmplCap::parse(k)?),
            ["flow", rest @ ..] => C::Flow(FlowCap::parse(&rest.join("."))?),
            ["expr", "call"] => C::Expr(ExprCap::Call),
            ["expr", "callee"] => C::Expr(ExprCap::Callee),
            ["expr", "lit", k] => C::Expr(ExprCap::Lit(LitKind::parse(k)?)),
            ["expr", "read", "var"] => C::Expr(ExprCap::ReadVar),
            ["expr", "read", "var", "name"] => C::Expr(ExprCap::ReadVarName),
            ["expr", "return", "value"] => C::Expr(ExprCap::ReturnValue),
            ["expr", "return", "class"] => C::Expr(ExprCap::ReturnClass),
            ["expr", "shape", k] => C::Expr(ExprCap::Shape(ShapeKind::parse(k)?)),
            ["expr", "drill"] => C::Expr(ExprCap::Drill),
            ["expr", "member"] => C::Expr(ExprCap::Member),
            ["expr", "construct"] => C::Expr(ExprCap::Construct),
            ["expr", "class"] => C::Expr(ExprCap::Class),
            ["expr", "wrapper"] => C::Expr(ExprCap::Wrapper),
            ["expr", "wrapper", "inner"] => C::Expr(ExprCap::WrapperInner),
            ["expr", "throw"] => C::Expr(ExprCap::Throw),
            ["expr", "choice"] => C::Expr(ExprCap::Choice),
            ["expr", "choice", k] => C::Expr(ExprCap::ChoicePart(ChoicePart::parse(k)?)),
            ["obs", k] => C::Obs(ObsKind::parse(k)?),
            ["narrow", k] => C::Narrow(NarrowCap::parse(k)?),
            ["ctl", rest @ ..] => C::Ctl(CtlCap::parse(&rest.join("."))?),
            ["move", k] => C::Move(MoveCap::parse(k)?),
            ["unevaluated"] => C::Unevaluated,
            ["param", "region"] => C::ParamRegion,
            ["receiver"] => C::Receiver,
            ["mark", k] => C::Mark(MarkCap::parse(k)?),
            ["tag", k] => C::Tag(TagCap::parse(k)?),
            ["receiver", k] => C::NamedReceiver(ReceiverCap::parse(k)?),
            ["member", "op", k] => C::MemberOp(MemberOpCap::parse(k)?),
            ["member", rest @ ..] => C::Member(MemberCap::parse(&rest.join("."))?),
            ["arity", k] => C::Arity(ArityCap::parse(k)?),
            ["domain", k] => C::Domain(DomainCap::parse(k)?),
            ["shape", k] => C::Shape(ShapeCap::parse(k)?),
            ["drill", k] => C::Drill(DrillCap::parse(k)?),
            ["edit", k] => C::Edit(EditCap::parse(k)?),
            ["cmd"] => C::Cmd(CmdCap::Name),
            ["cmd", k] if !k.is_empty() => C::Cmd(CmdCap::parse(k)?),
            ["nested", "target"] => C::NestedTarget,
            ["qualifier"] => C::Qualifier,
            ["ool", "def"] => C::OolDef,
            ["rettype"] => C::RetType,
            ["ends", "never"] => C::EndsNever,
            ["type", "annot"] => C::TypeAnnot(crate::model::witnesses::Extent::Lifetime, Collects::One),
            ["type", "annot", "entry"] => C::TypeAnnot(crate::model::witnesses::Extent::Entry, Collects::One),
            ["type", "annot", "places"] => C::TypeAnnot(crate::model::witnesses::Extent::Entry, Collects::Places),
            ["type", "annot", "names"] => C::TypeAnnot(crate::model::witnesses::Extent::Entry, Collects::Names),
            ["type", "nullable"] => C::TypeNullable,
            ["sym", "attr"] => C::SymAttr,
            ["spec", "primary"] => C::SpecPrimary,
            ["ns", "inline"] => C::NsInline,
            ["doc"] => C::Doc,
            ["doc", "of"] => C::DocOf,
            ["doc", "param"] => C::DocParam(Collects::One),
            ["doc", "param", "places"] => C::DocParam(Collects::Places),
            ["doc", "var"] => C::DocVar,
            ["doc", "written"] => C::DocWritten,
            ["anonagg", "member"] => C::AnonAggMember,
            ["link", "from", w] => C::LinkFrom(LinkWalk::parse(w)?),
            ["deref", "leaf", k] => C::DerefLeaf(DefCap::parse(k)?),
            ["deref", k] => C::Deref(DerefCap::parse(k)?),
            ["link", k] => C::Link(LinkCap::parse(k)?),
            _ => return None,
        })
    }
}

impl fmt::Display for Capture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use Capture as C;
        // A family whose bare spelling is the family name itself.
        let family = |f: &mut fmt::Formatter<'_>, head: &str, tail: &str| {
            if tail.is_empty() { f.write_str(head) } else { write!(f, "{head}.{tail}") }
        };
        match *self {
            C::Def { kind, part: DefPart::Node } => write!(f, "def.{kind}"),
            C::Def { kind, part: DefPart::Name } => write!(f, "def.{kind}.name"),
            C::Def { kind, part: DefPart::Spelled } => write!(f, "def.{kind}.spelled"),
            C::Def { kind, part: DefPart::Anchor } => write!(f, "def.{kind}.anchor"),
            C::DefPair => f.write_str("def.pair"),
            C::DefGlobal => f.write_str("def.global"),
            C::ClosureCapture(CaptureFrom::Enclosing, CaptureBy::Value) => f.write_str("closure.capture"),
            C::ClosureCapture(CaptureFrom::Enclosing, CaptureBy::Reference) => f.write_str("closure.capture.ref"),
            C::ClosureCapture(CaptureFrom::Module, _) => f.write_str("closure.capture.global"),
            C::Def { kind, part: DefPart::Of } => write!(f, "def.{kind}.of"),
            C::Def { kind, part: DefPart::OfClass } => write!(f, "def.{kind}.of.class"),
            C::Def { kind, part: DefPart::Receiver } => write!(f, "def.{kind}.receiver"),
            C::Ref(k) => write!(f, "ref.{k}"),
            C::RefSpelled => f.write_str("ref.spelled"),
            C::Asked(crate::model::file_analysis::NameTable::Class) => f.write_str("asked.class"),
            C::Asked(crate::model::file_analysis::NameTable::Function) => f.write_str("asked.function"),
            C::Asked(crate::model::file_analysis::NameTable::Constant) => f.write_str("asked.constant"),
            C::AskedMethod => f.write_str("asked.method"),
            C::Scope(k) => family(f, "scope", k.spelling()),
            C::Context(k) => write!(f, "context.{k}"),
            C::Parent => f.write_str("parent"),
            C::ParentSuper => f.write_str("parent.super"),
            C::ParentMixin => f.write_str("parent.mixin"),
            C::ParentClass => f.write_str("parent.class"),
            C::Import(k) => family(f, "import", k.spelling()),
            C::Alias(k) => write!(f, "alias.{k}"),
            C::MacroAlias(k) => write!(f, "macro.alias.{k}"),
            C::Tmpl(k) => write!(f, "tmpl.{k}"),
            C::Flow(k) => write!(f, "flow.{k}"),
            C::Expr(ExprCap::Call) => f.write_str("expr.call"),
            C::Expr(ExprCap::Callee) => f.write_str("expr.callee"),
            C::Expr(ExprCap::Lit(k)) => write!(f, "expr.lit.{k}"),
            C::Expr(ExprCap::ReadVar) => f.write_str("expr.read.var"),
            C::Expr(ExprCap::ReadVarName) => f.write_str("expr.read.var.name"),
            C::Expr(ExprCap::ReturnValue) => f.write_str("expr.return.value"),
            C::Expr(ExprCap::ReturnClass) => f.write_str("expr.return.class"),
            C::Expr(ExprCap::Shape(k)) => write!(f, "expr.shape.{k}"),
            C::Expr(ExprCap::Drill) => f.write_str("expr.drill"),
            C::Expr(ExprCap::Member) => f.write_str("expr.member"),
            C::Expr(ExprCap::Construct) => f.write_str("expr.construct"),
            C::Expr(ExprCap::Class) => f.write_str("expr.class"),
            C::Expr(ExprCap::Wrapper) => f.write_str("expr.wrapper"),
            C::Expr(ExprCap::WrapperInner) => f.write_str("expr.wrapper.inner"),
            C::Expr(ExprCap::Throw) => f.write_str("expr.throw"),
            C::Expr(ExprCap::Choice) => f.write_str("expr.choice"),
            C::Expr(ExprCap::ChoicePart(k)) => write!(f, "expr.choice.{k}"),
            C::Obs(k) => write!(f, "obs.{k}"),
            C::Narrow(k) => write!(f, "narrow.{k}"),
            C::Ctl(k) => write!(f, "ctl.{k}"),
            C::Move(k) => write!(f, "move.{k}"),
            C::Unevaluated => f.write_str("unevaluated"),
            C::ParamRegion => f.write_str("param.region"),
            C::Member(k) => write!(f, "member.{k}"),
            C::MemberOp(k) => write!(f, "member.op.{k}"),
            C::Receiver => f.write_str("receiver"),
            C::Mark(k) => write!(f, "mark.{k}"),
            C::Tag(k) => write!(f, "tag.{k}"),
            C::NamedReceiver(k) => write!(f, "receiver.{k}"),
            C::Arity(k) => write!(f, "arity.{k}"),
            C::Domain(k) => write!(f, "domain.{k}"),
            C::Shape(k) => write!(f, "shape.{k}"),
            C::Drill(k) => write!(f, "drill.{k}"),
            C::Edit(k) => write!(f, "edit.{k}"),
            C::Cmd(k) => family(f, "cmd", k.spelling()),
            C::NestedTarget => f.write_str("nested.target"),
            C::Qualifier => f.write_str("qualifier"),
            C::OolDef => f.write_str("ool.def"),
            C::RetType => f.write_str("rettype"),
            C::EndsNever => f.write_str("ends.never"),
            C::TypeNullable => f.write_str("type.nullable"),
            C::TypeAnnot(_, Collects::Places) => f.write_str("type.annot.places"),
            C::TypeAnnot(_, Collects::Names) => f.write_str("type.annot.names"),
            C::TypeAnnot(crate::model::witnesses::Extent::Lifetime | crate::model::witnesses::Extent::Slot, Collects::One) => {
                f.write_str("type.annot")
            }
            C::TypeAnnot(crate::model::witnesses::Extent::Entry, Collects::One) => f.write_str("type.annot.entry"),
            C::SymAttr => f.write_str("sym.attr"),
            C::SpecPrimary => f.write_str("spec.primary"),
            C::NsInline => f.write_str("ns.inline"),
            C::Doc => f.write_str("doc"),
            C::DocOf => f.write_str("doc.of"),
            C::DocParam(Collects::One) => f.write_str("doc.param"),
            C::DocParam(Collects::Places) => f.write_str("doc.param.places"),
            C::DocParam(Collects::Names) => f.write_str("doc.param.names"),
            C::DocVar => f.write_str("doc.var"),
            C::DocWritten => f.write_str("doc.written"),
            C::Space { id, mark } => write!(f, "space#{}{}", id.0, mark.map(|m| format!(".{m}")).unwrap_or_default()),
            C::AnonAggMember => f.write_str("anonagg.member"),
            C::LinkFrom(w) => write!(f, "link.from.{w}"),
            C::Deref(k) => write!(f, "deref.{k}"),
            C::DerefLeaf(k) => write!(f, "deref.leaf.{k}"),
            C::Link(k) => write!(f, "link.{k}"),
        }
    }
}

/// A compiled query's capture table, indexed by capture id. `None` marks a
/// predicate-only capture: tree-sitter's `_` prefix (`@_const` under
/// `#eq?`) names a node a predicate reads, never one the extractor does.
pub(super) fn capture_table(
    names: &[&str],
    spaces: &crate::model::file_analysis::MemberSpaces,
) -> Result<Vec<Option<Capture>>, UnknownCapture> {
    names
        .iter()
        .map(|n| {
            if n.starts_with('_') {
                return Ok(None);
            }
            // A namespace is the pack's own word, so it resolves against
            // the pack's declared names, never the closed vocabulary.
            if let Some(rest) = n.strip_prefix("space.") {
                let (name, mark) = match rest.rsplit_once('.').and_then(|(name, m)| Some((name, SpaceMark::parse(m)?))) {
                    Some((name, mark)) => (name, Some(mark)),
                    None => (rest, None),
                };
                return spaces.id_of(name).map(|id| Some(Capture::Space { id, mark })).ok_or_else(|| UnknownCapture(n.to_string()));
            }
            Capture::parse(n).map(Some)
        })
        .collect()
}

/// Why a query document's links are malformed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum LinkError {
    /// A pattern with a `@link.<rel>` lacks exactly one `@link.from.<walk>`,
    /// or one with a `from` links nothing. Carries the pattern's start byte.
    Pattern(usize),
    /// The document links for a walk whose root capture it never uses, so
    /// nothing would read those links.
    Unrooted(LinkWalk),
}

/// A `@link.<rel>` names a node one level from its match's `@link.from.<walk>`,
/// so a pattern that links captures exactly one `from`, and a walk the
/// document links for must have its root in the document. Checked when the
/// query compiles.
pub(super) fn check_links(query: &tree_sitter::Query, captures: &[Option<Capture>]) -> Result<(), LinkError> {
    use tree_sitter::CaptureQuantifier as Q;
    for p in 0..query.pattern_count() {
        let present: Vec<(Capture, Q)> = captures
            .iter()
            .zip(query.capture_quantifiers(p))
            .filter_map(|(c, q)| c.filter(|_| *q != Q::Zero).map(|c| (c, *q)))
            .collect();
        let links = present.iter().any(|(c, _)| matches!(c, Capture::Link(_)));
        let froms: Vec<Q> =
            present.iter().filter(|(c, _)| matches!(c, Capture::LinkFrom(_))).map(|(_, q)| *q).collect();
        if (links && froms != [Q::One]) || (!links && !froms.is_empty()) {
            return Err(LinkError::Pattern(query.start_byte_for_pattern(p)));
        }
    }
    for walk in captures.iter().flatten().filter_map(|c| match c {
        Capture::LinkFrom(w) => Some(*w),
        _ => None,
    }) {
        if !captures.contains(&Some(walk.root())) {
            return Err(LinkError::Unrooted(walk));
        }
    }
    Ok(())
}

/// A pattern's questions about tags: the capture asked, the tag, and
/// whether the node must carry it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct TagAsk {
    capture: u32,
    tag: TagCap,
    wanted: bool,
}

/// `#tagged? @node "tag"` and `#not-tagged? @node "tag"`.
pub(super) const TAG_PREDICATES: [&str; 2] = ["tagged?", "not-tagged?"];

/// Each pattern's tag questions. Every tag asked must be one the document
/// states, and a pattern that asks may not say a tag, a link or a member
/// access: those are read while the document still runs, or one match at a
/// time at the cursor, before every tag is in.
pub(super) fn tag_asks(query: &tree_sitter::Query, captures: &[Option<Capture>]) -> Result<Vec<Vec<TagAsk>>, String> {
    use tree_sitter::{CaptureQuantifier as Q, QueryPredicateArg as Arg};
    let mut patterns = Vec::with_capacity(query.pattern_count());
    for p in 0..query.pattern_count() {
        let mut asks = Vec::new();
        for pred in query.general_predicates(p) {
            let Some(which) = TAG_PREDICATES.iter().position(|op| *op == &*pred.operator) else { continue };
            let [Arg::Capture(capture), Arg::String(word)] = &*pred.args else {
                return Err(format!("#{} takes one capture and one tag", pred.operator));
            };
            let tag = TagCap::parse(word).filter(|t| captures.contains(&Some(Capture::Tag(*t))));
            let tag = tag.ok_or_else(|| format!("#{}: the document states no @tag.{word}", pred.operator))?;
            asks.push(TagAsk { capture: *capture, tag, wanted: which == 0 });
        }
        let early = |c: &Capture| {
            matches!(
                c,
                Capture::Tag(_) | Capture::Link(_) | Capture::LinkFrom(_) | Capture::Deref(_) | Capture::DerefLeaf(_) | Capture::Member(_)
            )
        };
        let mut present = captures.iter().zip(query.capture_quantifiers(p)).filter(|(_, q)| **q != Q::Zero);
        if let Some(c) = present.find_map(|(c, _)| c.filter(|c| !asks.is_empty() && early(c))) {
            return Err(format!("a pattern that asks for a tag captures @{c}, which is read before every tag is in"));
        }
        patterns.push(asks);
    }
    Ok(patterns)
}

/// The tags a document has said of its tree's nodes, and the matches that
/// ask for one.
#[derive(Default)]
pub(super) struct Tags {
    said: std::collections::HashSet<(usize, TagCap)>,
    asked: Vec<(usize, usize, TagAsk)>,
}

impl Tags {
    pub(super) fn say(&mut self, node: tree_sitter::Node<'_>, tag: TagCap) {
        self.said.insert((node.id(), tag));
    }

    /// Match `match_id` stands only where `m`'s nodes answer `asks`.
    pub(super) fn ask(&mut self, match_id: usize, m: &tree_sitter::QueryMatch<'_, '_>, asks: &[TagAsk]) {
        for ask in asks {
            let of = m.captures.iter().filter(|c| c.index == ask.capture);
            self.asked.extend(of.map(|c| (match_id, c.node.id(), *ask)));
        }
    }

    /// The matches whose question the document answered the other way.
    pub(super) fn refused(self) -> std::collections::HashSet<usize> {
        let Tags { said, asked } = self;
        asked.into_iter().filter(|(_, node, ask)| said.contains(&(*node, ask.tag)) != ask.wanted).map(|(id, ..)| id).collect()
    }
}

impl DefCap {
    /// The symbol kind a def of this kind projects to. A `UnionField` stays
    /// a Variable: its `union` marker drives the outline nesting.
    pub fn sym_kind(self) -> crate::model::file_analysis::SymKind {
        use crate::model::file_analysis::SymKind;
        match self {
            DefCap::Package => SymKind::Package,
            DefCap::Class | DefCap::Union => SymKind::Class,
            // A function-like `#define` is a real callable everywhere; its
            // `macro` marker lets hover say so.
            DefCap::Sub | DefCap::Anon | DefCap::Constant | DefCap::Macro => SymKind::Sub,
            // `using Base::m;` is a Method on the class surface; its
            // `reexport` marker makes resolution see through it.
            DefCap::Method | DefCap::Reexport => SymKind::Method,
            DefCap::Field => SymKind::Field,
            DefCap::Slot | DefCap::Input => SymKind::HashKeyDef,
            DefCap::Enumerator => SymKind::Enumerator,
            DefCap::Var | DefCap::Local | DefCap::Assigned | DefCap::Passed | DefCap::Label | DefCap::UnionField => {
                SymKind::Variable
            }
        }
    }

    /// A def every assignment of a name mints (`@def.var`,
    /// `@def.assigned`): a more specific def at the same token (R's
    /// `f <- function…` is a sub) stands in for it.
    pub fn is_general(self) -> bool {
        matches!(self, DefCap::Var | DefCap::Assigned | DefCap::Passed)
    }

    /// The structural marker a def of this kind carries onto
    /// `Symbol.attributes` (and its `SymbolFlags` twin), so consumers ask
    /// the symbol rather than its kind.
    pub fn marker(self) -> Option<&'static str> {
        match self {
            DefCap::Union | DefCap::UnionField => Some("union"),
            DefCap::Reexport => Some("reexport"),
            DefCap::Macro => Some("macro"),
            _ => None,
        }
    }
}

impl MarkCap {
    pub fn flag(self) -> crate::model::file_analysis::SymbolFlags {
        use crate::model::file_analysis::SymbolFlags as F;
        match self {
            MarkCap::Static => F::STATIC,
            MarkCap::Abstract => F::ABSTRACT,
            MarkCap::Private => F::PRIVATE,
            MarkCap::Protected => F::PROTECTED,
            MarkCap::Constructor => F::CONSTRUCTOR,
            MarkCap::Internal => F::INTERNAL,
            MarkCap::Hook => F::HOOK,
            MarkCap::Unconstructed => F::UNCONSTRUCTED,
            MarkCap::Contract => F::CONTRACT,
            MarkCap::DynamicMembers => F::DYNAMIC_MEMBERS,
            MarkCap::Macro => F::MACRO,
            MarkCap::Readonly => F::READONLY,
            MarkCap::SetPublic => F::SET_PUBLIC,
            MarkCap::SetProtected => F::SET_PROTECTED,
            MarkCap::SetPrivate => F::SET_PRIVATE,
            MarkCap::Constant => F::CONSTANT,
        }
    }
}

impl LitKind {
    /// The value `literal` is, its text read by the language's `literal_text`.
    pub fn value_type(self, literal: &str, literal_text: fn(&str) -> Option<String>) -> StatedType {
        match self {
            LitKind::String => StatedType::string(),
            LitKind::Text => literal_text(literal).map_or_else(StatedType::string, StatedType::text),
            LitKind::Number => StatedType::number(),
            LitKind::Bool => StatedType::boolean(),
            LitKind::ArrayRef => StatedType::any_list(),
            LitKind::HashRef => StatedType::any_map(),
            LitKind::Null => StatedType::null(),
        }
    }
}

impl ObsKind {
    pub fn observation(self) -> crate::model::witnesses::ScalarUse {
        use crate::model::witnesses::ScalarUse;
        match self {
            ObsKind::Numeric => ScalarUse::Numeric,
            ObsKind::String => ScalarUse::String,
        }
    }
}

#[cfg(test)]
#[path = "vocab_tests.rs"]
mod tests;
