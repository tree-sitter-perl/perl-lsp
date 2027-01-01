# ADR: Flow-sensitive narrowing

A guard (`$x->isa('Foo')`, `ref($x) eq 'HASH'`, `return unless defined
$x`) refines a subject's type over the region it dominates, then the
type widens back at the region's exit. Lives in its own file,
`src/builder/narrowing.rs` — a child module of `builder` so its
`impl Builder` methods keep private-field access while staying the single
tree-sitter consumer (rule #1: `build()` drives it).

## It's an emission feature, not a query change

The query path already does flow-sensitive lookup: on a `Variable`
attachment with a point, `ReducerRegistry` returns the **narrowest-span
`InferredType` witness containing the point**, skips witnesses whose span
*starts after* the point (temporal), and **excludes** witnesses whose
span doesn't contain it. That exclusion *is* the un-narrowing — a
witness scoped to the guarded region stops containing points past the
region, so the wide (zero-extent) witness wins again. Monotone bag, no
retraction. What the guards around the narrowest region stated holds with it
(`docs/adr/both-classes.md`). So narrowing only had to **emit** span-extent witnesses;
"widen at block exit" is span arithmetic, not a deletion.

The one trap: narrowing does **not** route through `push_type_constraint`
(which zero-extents the witness, `span.start..span.start`). A narrowing
witness must carry the **full region span** so narrowest-span-wins picks
it inside and scoped-exclusion drops it outside. Source tag
`Builder("narrowing")`, emitted in the live walk so it survives
enrichment truncation.

## Soundness: truncate at the first disturbance

A span-extent witness would shadow a *later* reassignment's temporal
witness, so the region is truncated at the first op that could disturb
the subject. Both cutoffs are lookups in an index built once per file,
never a search per fact — every use observes, so a per-fact scan is a
scan per use (Znuny `PDF.t`: a whole-block CST scan per place use took
one file's build to 100 s). A variable's cutoff is its first rebind, a
write of its whole place in the same index (`rebind_index`, from the
FlowEdges, shared with the pack narrowing and the pack observations). A
rebind cuts where control goes on past its write, as the control
document's evaluation order says (`control::runs_on_past`), not where it
is written: `$c = connect() unless $c->ping` writes after the head reads,
so a region over the head is not cut ahead of it. A
place's is its first disturbance (`PlaceDisturbanceIndex`, one pass over the
file's trees, `s///e` code included). Conservative by construction — it under-narrows, never lies. The bias is
load-bearing for the diagnostics built on top: they miss some real bugs
but never invent a false `Undef`/`Optional`.

## A write is a reset

Temporal ordering answers a read from the newest witness at or before it.
That is only right while every write leaves one. A rebind whose RHS nothing
can type (`$ct = f($_)` with `f` unresolved) would otherwise leave nothing,
and the read falls back on the newest belief it *can* see — the one the
write replaced. `my $ct = undef; … $ct = f(); defined $ct` read `Undef`
and every `defined` guard on it read as one that can never pass.

So every write mints a **reset marker** — `WitnessPayload::Reset`, a
zero-width witness at the write's site — a declaration and a plain
assignment alike; there is no second kind of write. Perl's walk mints it in
the assignment visit, before anything downstream is typed; the flow lane
mints the same site again post-walk (idempotent), so the two lanes agree on
every write by construction, and its edge is the RHS's value, a plain
`Edge` that simply drops out when nothing types it. The marker is a
PAYLOAD, never a source tag a reducer inspects (CLAUDE.md rule #14).

A reassignment's site is the END of the assignment expression, because
every read inside it happens before the write: the RHS of `$n = $n->parent`
and the implicit read of `$x ||= …` both see the value being replaced, and a
guard's region runs up to the write. A declaration writes at its binding
token instead, since its RHS cannot name the variable it declares. One
speller, `Builder::assignment_write_point`, serves the walk, the flow lane
and chain typing.
The name on the left is another matter: it stands before the write in the
source, but a person pointing at it asks what it is being given. So a write
keeps the token it names its variable by (`FlowEdge::target_token`), and
hover and `--type-at` read a written token where its write lands
(`FileAnalysis::denoted_at`). Every other reader keeps the read point.
A pack's document says which of its assignments are writes of this kind
by anchoring the pattern on `@flow.assign` (php's `$x = …`, python's, R's
and cpp's assignments): every target of the match is written at the
assignment node's end, with its marker there, so `$node = $node->parent`
reads the old `$node` on the right. An annotated write (`x: int = 5`) is
anchored too, so its declared type lands at the write it is declared with.
A target with no anchor binds at its token and mints no marker: a
declaration (`T x = …`), whose RHS cannot name it. A declared type is no
value the marker retires: it is a bound the registry caps the variable's
value by, and its own extent says whether a write ends it
(`docs/adr/declared-bounds.md`).
`FrameworkAwareTypeFold` reads it three ways:

- **It is a cutoff.** At the query point, every witness strictly before
  the latest reset is dead, on every axis — the class assertion, the rep
  observations, the first-param constraint. Companions minted at the site
  itself survive. This is the only retirement there is: `my $x = Foo->new;
  $x = {}` reads `HashRef` because the marker killed `Foo`, not because a
  hash fails to subsume a class. A subsumption test cannot do that job —
  a deref's `HashRef` and an assignment's are the same value, and only the
  marker tells a write from an observation. Identity-over-rep still holds
  for the deref, which mints no marker.
- **Its `Unknown` has supremacy over its past only.** The marker is a value
  when nothing typed stands at or after its site; a typed RHS at the site
  and any later write displace it, and rep or scalar-context evidence
  landing after it revives the variable through those axes
  (`$r = f(); $r->{k}` reads the hash).
- **A first binding resets nothing.** A marker with no value-binding
  witness before it (`WitnessPayload::binds_value`) is not a value: the
  write is the declaration — `my $x = f()`, or a pack's first `$x = f()`
  — and its untypable RHS stays absent. Absence keeps the evidence door
  open; a reset closes it on what came before.

Because a declaration is a write, every fact about a variable that must
survive its declaration is anchored AT the binding token, never before it:
the first-param assertion (`my ($self) = @_` — the `$self` token), a
plugin's parameter claim (`binding_site_of`), a pack's declared type. A
fact anchored at a sub's start would be retired by the declaration's own
marker, and the only alternative — exempting declarations — would make a
language without declaration syntax a special case.

`Unknown` is a real answer where it stands, and each half of that matters:
the scope walk stops on it (a shadowed inner `$x` with its belief gone
never answers with the outer's), and consumers ask the value
(`InferredType::is_known()`) rather than matching the variant.

A rebind that may not run leaves its variable old-or-new where the paths
rejoin, and a join says exactly that: past a branch whose arm writes it, the
variable holds the join of what every path left it (`docs/adr/cfg-tier.md`).
Every language mints the joins once, from its control document and its
bound writes: the Perl builder (`Builder::assemble_joins`, over
`queries/perl/ctl.scm`) and a pack's assembled analysis
(`FileAnalysis::assemble_joins`, over the `@ctl` captures of its skeleton
document, after its facts are bound). Both read one plan of the document
(`JoinPlan`), so a branch means the same in every language:

- **Past the construct**, a `Reset` and an `Edge(Join)` on the variable, held
  to the scope the construct sits in. Each arm that falls through is one
  `Edge(Place)` read where the arm leaves; a construct with no arm for one
  side of its test adds the bypass, read where the construct is entered. An
  `elsif` chain is one construct, and so is a branch that closes an arm (the
  last statement of a python block). `JoinFold` joins the arms, and one arm
  the chase cannot type leaves the join untyped (`Unknown`).
- **Each arm begins from the value entering its construct**
  (`JoinRole::ArmStart`): read past the test, or at the construct's start when
  the test runs after what it guards (`$x = f() unless $x`, whose test sees
  the entering value too). The first arm to run needs no entry, since the
  test leaves the variable as it entered; an entry is a reset, and a reset
  to an untyped value outranks a later use's evidence. So a sibling arm never sees a write, whether or
  not the language makes an arm a scope (Python's and PHP's do not, nor does
  any language's ternary or short circuit).
- A path on which the variable is not yet bound (a python name first
  assigned in one arm) reaches no read of it: it adds no bypass and no entry.
- Inside an arm the arm has run, so `if (…) { $x = Foo->new; $x->m }` still
  types the call.

A loop joins its entry and each pass at its head, and past it where its
test fails and each `break` (`docs/adr/cfg-tier.md` §Loops). Two cases
still stand in a reset marker (an untyped join) where their joins are not
built yet: a block no construct runs conditionally (a bare block, `eval`, a
`map` callback). A write inside a callable to a variable outside it
reaches the variable past the callable's making as a `MayBe`
(`docs/adr/cfg-tier.md` §Later-running bodies).

A **use** is the other half of the same question: a use of a variable or
place that reveals what it holds — any deref (`@$x`, `$$x{k}`, `$x->[0]`,
`&$x`), a numeric, string or regex operator, a builtin's argument. It is no
write, so it mints no marker and resets nothing; it says what the subject
holds on the paths that reach it. Every use reaches the bag as one witness,
`WitnessPayload::Used { needs: Use, .. }` on the subject's `Uses`
attachment: `Use::Ref` for a deref (what the container must admit),
`Use::Scalar` for an operator (`ScalarUse::{String, Numeric, Regexp}`). Its
region is the narrowing rule's: from the use to the end of the
conditionally-run arm around it (`control::arm_around`, the arms
`queries/perl/ctl.scm` declares: the statement a postfix modifier guards,
a ternary branch, a short-circuit RHS), else to the end of its block, cut
at the subject's next rebind (`RegionFact::Use`, sharing `PendingNarrow`'s
cutoffs, place subjects included). Past an arm a use says nothing: unlike a
write, it mints no join.

A use is a step on the value, never a vote beside it. A temporal read meets
the uses in force at its point after the fold and the bound
(`registry::meet_uses`): each `Use::Ref`, then the greatest `Use::Scalar`.
A scalar use names only the untyped part — `Unknown` reads `String|…`, an
open value gains the arm, a known value stands — so evidence never
outranks a value or a class identity, and is never a proof. A value the
solver still holds meets as the same step (`ProjectionStep::Admits(Use)`),
so the read answers the same whichever entry asked first.

Declarations do not mint a marker, and that is placement rather than
principle: a declaration's companions may legitimately sit before it (a
plugin's parameter assertion is minted at the sub's start, ahead of the
`my $c = shift` it describes), and a cutoff there would erase them. Once
every binding witness sits at or after its binding site, declarations can
mark too and the rule needs no syntax at all.

## Subjects: variables and places

A guard subject is a variable (`$x`) or a **place**: a part of a
variable's value, named by what its root binds and the steps from it
(`model/file_analysis/place.rs`, cfg-tier §3.3). `cst::read_place` reads
the steps off the spelling — `Deref`, `Hash(slots)`, `Array(slots)` — and
the builder binds the root and every key variable where they are written
(`binding_key_here`), so the spelling never keys a fact:

- `$self->{a}{b}`, `$self->{a}->{b}`, `$$self{a}{b}` and `${$self}{a}{b}`
  are one place; `{'a'}`, `{"a"}` and `{a}` are one key.
- `our %h; $h{a}` in package `P` and `$P::h{a}` are one place; an inner
  `my $self` is another place from the outer one.
- A subject's every subscript names its slot: a constant, or a plain
  scalar (`{$k}`). A computed subscript is no subject, and as a
  disturbance it reaches every slot.

Place facts attach to `WitnessAttachment::Place`, temporal like
`Variable` but with no scope walk: the place is its own identity, and
the region decides where a fact holds. A member access carries its
receiver's place on its invocant (`Invocant::Place`), and a deref with no
ref of its own carries it on its `ArrowDerefSite`, so the receiver query
and the deref diagnostics read it without re-reading the spelling. Plain
variables are `Variable { name, scope }` keyed to their binding (below).

A pack builds the same places from its captures at skeleton assembly
(`query_extract/places.rs`): a member read whose receivers lead down to a
resolved variable read is that variable's declaration plus a `Member` step
per read. A guard whose subject is a member read (`isinstance(self.x, T)`,
`dynamic_cast<D*>(o.b)`) narrows that place, cut by the same index: a
member write is a write of its place, and a variable or member read that no
further member read reads through is an opaque use. A bare member name in
a member function is rooted at the body's elided receiver
(`Binding::Receiver`), and so is a spelled receiver (`@receiver`, C++'s
`this`) in that body, so `this->x` and a bare `x` are one place. A guard
on a bare name records both a variable and a place narrowing; assembly
keeps the place only when the name roots at the receiver. A receiver carries its place (`Invocant::Place`) only
where a narrowing gives that place a value; elsewhere the place would
answer nothing, so the ref keeps its plain receiver.

A pack's test is stated once over the operands still tried and once over
each arm the whole condition decides, however long the chain: the grammars
nest `a && b && c` as `(a && b) && c`, and `Conditions`
(`query_extract/extract/narrowing.rs`) answers what a node decides from what
its parent does, so a chain is climbed once for all its tests. Regions of
one chain end together, so the later test's is the narrower and speaks. Where
both state a type (`$x instanceof A && $x instanceof B`) the later region
also carries an edge to the value its own test read, and the subject answers
to both.

Truncation is `Place::disturbed_by`: a **write** disturbs the place and
everything under it — the place itself, a proper prefix, or an
overlapping slice (a slice may write every slot it names, so it is a
write wherever it appears; `delete`, `undef` and `local` on a slot are
writes too, since each leaves it without the guarded value); an **opaque use** (a call, an argument, a
whole-container op) disturbs only what lies strictly under it, so a
method call on the slot's value leaves the slot narrowed. A read that
steps further in is not an access. Two steps overlap when they can reach
one slot: distinct constants never do, a key variable may hold anything.
Rebinding a key variable moves the place, so its narrowing ends there
(at a rebind of the key variable's binding).

A call that only asks about a value (`Builder::only_asks`: a type check, a
ref-tag function, `isa`/`DOES`/`can` in any spelling) writes nothing, so it
cuts no region, the one its own answer opens included.

Accessor places (`$self->name`) are out: an accessor isn't a stable slot
(it can return a different object per call, with side effects), so
soundness needs a stricter no-call-between-guard-and-use model.

## Variables are bindings

Every fact about a variable attaches to the place its name binds to where
the fact is made, `Place{root, []}`: a lexical is its declaration
(`Binding::Lexical`), a package variable its package and name
(`Binding::Package`), and `@_` the arguments of the callable it is read in
(`Binding::Arguments`), never a symbol, since `@_` cannot be declared. A
token that declares two symbols in one scope (python's class-body binding,
`Symbol::declared_with`) binds one value. The builder binds the walk's
facts once the walk is done, since a fact can precede the declaration it is
about (`bind_walk_witnesses`), and every later push as it goes
(`Builder::push_witness`); a pack binds the assembled analysis once, before
the seal (`FileAnalysis::bind_variable_witnesses`); enrichment binds its own
pushes. One rule serves all three (`bind_variable_witness`), over the two
binders `Builder::binding_of` and `FileAnalysis::variable_binding_of`.

A read is then name resolution, never a merge: the reader binds the name
where it reads it and queries that one place. A shadowing declaration is its
own binding, so an inner `my $x` never sees the outer one's facts, and a
redeclaration in the same scope is a fresh binding too: a read after it sees
only the new variable's value. On the assembled analysis, a fact made in the
scope declaring the name belongs to that declaration wherever it sits in the
scope (a member's declared type spans its class). An edge that reaches a
variable from a read takes the read's point; one with no read position (a
member's declared type) asks at the end of the scope the binding lives in.

A rebind cuts a fact about the variable it binds, not every variable of the
name: each FlowEdge target is a write of the whole variable in the place
disturbance index (`rebind_index`), so a write to a shadowing `$x` leaves
the outer `$x`'s narrowing standing. A pack's variable regions are cut
the same way once its analysis is assembled and bound
(`FileAnalysis::bind_variable_regions`), since the extractor has no
bindings to key them by.

**A fact made in a nested block is a region.** It holds from where it is made
to the end of the block it was made in, so past the block only a join (or a
reset marker, where none is built yet) speaks for it.

A key write (`$h->{k} = …`) in a nested block extends the shape on the
binding with no end: it opens the shape instead (`mutation_extension`), which
already says the write may not have run.

## Polarity and the negative lattice

`GuardFact { subject, op, asserts_when_true, read }`; `op` is
`NarrowOp::To(T)` (`isa`/`ref-eq`), `Defined { read }` (`defined`) or
`ImpliesDefined { read }` (a test only a defined subject passes, though a
defined one may fail it: the subject as its own condition, `if ($x)`, `die
unless $x`, and `blessed($x)`). The region a
guard dominates either asserts the guard TRUE or FALSE;
`op_for_region(holds)` returns the fact's op when polarity matches, else
`op.negated()`. `To(_).negated()` is `None` ("not Foo" has no positive
lookup target → emit nothing, stay wide); `Defined.negated()` is
`To(Undef)`. `undef` is false whatever an
overload says, so a true subject is defined (the same strip as `defined`),
but a false one may be `0` or `''`, so a failed truth test says nothing of
definedness, and D3/D4 never judge one.

A test of a string's text (`$m eq 'read'`, `$m eq 'r' || $m eq 'w'`) states
`Compared { read, texts }` on both sides: the value as the test read it, less
what can't be one of the texts let through (`ProjectionStep::Compared`,
`Core::compared`). Each arm is judged alone. A string is the texts of the test
it may be, and so is what nothing types, which is taken to be a string: an
untyped `$m` is exactly `'read'` where the test held. That is a choice, not a
proof, since an untyped value may be an object that overloads `eq`. A typed
object may too, so it stands, as does a number; `undef` stands only where `''`
is let through. Where the test fails, only a string known to be one of the
texts goes. Proved in Lean (`Solver/TextTest.lean`): sound for typed arms and
monotone; a value past its cap must stay the top. The rule there keeps a `ref
$x` string as it is; here it becomes the text, as `String` does, so that a
value growing from one to the other only gains.

A body of N lines `return … if $m eq 'k'` states N regions, each inside the one
before. Each guard read `$m` under those before it and answers all it read, so a
read takes the last one's facts alone (`Witness::restates_from`,
`LiveWindow::is_dead`): N lines cost N. A guard that states a type of its own, or
may answer nothing, leaves its neighbours speaking.

A `grep` used as a count speaks for every value of the list it counted
(`every_value_facts`): where it counted none, each value failed its test, and
where it counted as many as the list holds, each passed. The subject is the
list (`@l`), or the variable holding it (`@$r`), and the fact is `Every {
read, passed }`: the list as the test read it, each slot read through what its
value passed (`ProjectionStep::Every`), so its length and which value stands
where are kept. A test of the values' type states a list of that type. Only a
callback that is its test alone counts, since a longer block may change what
it tests. Proved in Lean (`Solver/Each.lean`): sound, monotone, and a
repeated part none of whose values could pass runs no times.

A variable that holds a test's outcome proves what the test did where the
variable is read (`my $ok = defined $x; … if ($ok)`, `my @bad = grep …; …
unless (@bad)`; `Proven::held`). The constant table names the test, but takes
the latest write in the source and sees no branches, so `held_test` asks for
more: the assignment is a statement of its own in a block around the read, in
the same body, so it always ran. From it to the read (and to the end of a loop
that comes back to the read) nothing may write the variable or the subject,
and for a `grep`, no value of the list (`held_stands`). The subject is read
again where the outcome is, so what was learnt of it or written into it since
the test stands. A test kept in a variable and kept again in another is not
followed further. Neither is one kept in a hash element or returned by a sub.
This rule is tested, not proved: the proof of each test is the one it has
where it is written, and that nothing wrote either side is what the write
indexes say.

A test of the reference itself has a complement, `Refuses { read, test }`: a
meet that drops the arms the test always passes (`Use::Failed(RefTest)`,
`RefTest` being the set of kinds it passes). `ref $x eq 'ARRAY'` failed drops
the array references, `ref $x` and a false `$x` every unblessed reference. So
`$o = f() if $o; return $o` gives back what `f` returns, or a value that was
false, never the reference `$o` held.
Undef and absence stay, since no reference test passes them. What is untyped
stays untyped, except past a failed test that every reference passes
(`ref $x`, `reftype $x`, `defined $x`: `RefTest::EVERY`). What is left there is
a plain scalar, so an unknown value is `Maybe<Numeric|String>` and no longer
open. A false `$x` says less (`RefTest::ANY`): an object can overload its truth.
It never drops a class: the type `Foo`
holds an object of `Foo` and the name `'Foo'` alike (`my $class = ref($self) ||
$self`), so a failed `ref` or `blessed` may have seen the name. `ne`
is `eq` at the other polarity. Of tests that ran one after another, in one
condition (`return if A || B`) or down an `elsif` chain, the last to name a
subject speaks for it (`last_speaks`): it read what the ones before it left;
where only one of two is known to have failed (`A && B` false) it refuses what
both pass, so `ref $x && ref $x eq 'HASH'` failed still means no hash, and so
does `$x && ref $x eq 'HASH'` (`refusals`). A tag kept in a variable (`my $r = ref $x; … if $r eq
'HASH'`) narrows only where it matches; its failure says nothing yet.

 So the `defined`-family negatives (`else` of `if (defined
$x)`, `return if defined $x`, `unless (defined $x)`) narrow to the bottom
`Undef`, lighting up the early-exit rows **for free** through the
existing polarity plumbing. `narrow_block_guard` walks the whole
`if`/`elsif`*/`else` chain: each arm narrows by its own condition plus the
cumulative negation of every preceding condition, so an elsif-chain `else`
(and the intervening elsif blocks, and the conditions between them) light up
the `defined`-family and `ref` negatives too — non-representable negations (`isa`) contribute nothing, making the
cross-condition intersection automatic. General negation stays parked
(see `optional-types.md`).

A condition is read through its connectives before any atom is
(`facts_for_region(cond, holds)`, the one reader every arm, fall-through
and chain calls). `!X` / `not X` read X at the flipped polarity. `A && B`
(or `and`) proves both sides only where it holds, and `A || B` (or `or`)
proves both sides false only where it fails; the other outcome of each
proves of a subject only what both sides would, so `return if (defined($x) && $y)`
leaves `$x` as it was rather than `Undef`. D3/D4 judge each guard literal
(an atom with the negations applied directly to it) at its own span and
polarity, since a verdict on one conjunct is not a verdict on the
condition.

A test may write its subject and test it again (`if (!$x || !($x = nx()))`).
The later test is what holds past the construct: a proof made before the
write ends at it. An assignment is its target as a subject (`if ($x = f())`,
`defined($x = f())`, PHP's `($x = f()) !== null`), judged once it has
written.

A statement modifier is a one-arm region: `STMT if G` narrows STMT by G
TRUE, `STMT unless G` by G FALSE, exit or not. A ternary's branches and a
logical operator's right side are arms the same way: `G ? A : B` narrows A
by G TRUE and B by G FALSE, `G && R` / `G and R` narrow R by G TRUE, and
`G || R` / `G or R` by G FALSE (`narrow_arm`, the one spelling).
A loop tests its condition before every run of its body, so the body is
an arm too: `while (G)`, `STMT while G` and a C-style `for (…; G; …)`
narrow by G TRUE, `until` by G FALSE. `do BLOCK while G` is the one
exception — perlsyn runs the block once before the first test. Nothing
narrows after a loop, since `last` leaves with G unchanged.

What a test proves reaches past its construct through the construct's
join (`docs/adr/cfg-tier.md`), never through a region of its own. An arm
control never comes out of is no way into the join: one holding a
statement that leaves with no arm between them (`@ctl.leave.*`, or a call
the effect lane says does not come back), or one holding a chain with an
`else` whose every arm leaves. The path on which no arm runs (the implicit `else`, the
statement a modifier skips, the right side a short-circuit skips) carries
what the test proves there, sited where the test leaves control: the
first arm where its block is entered, an `elsif` where its own guard
holds and every earlier arm was not entered, the implicit `else` where no
arm was. So `return unless $x->isa('Foo')`, `if ($x->isa('Foo')) { … }
else { die }` and `$x = Foo->new unless defined $x` all leave `$x` a
`Foo`. A test writes nothing, so its join holds as a region from past the
construct to the end of the scope around it, cut at the subject's next
rebind or disturbance, and where it answers nothing the value coming in
still stands. It is minted only where some path is gone and every path
out carries a proof (an arm the test narrows, a proved untaken path, or an
arm holding a construct already joined for the place), so each branch
around it carries the narrowing on out where every way out of that branch
does too, and the top level of a file narrows like any block. Only an
exit guard records a `GuardSite` for a statement modifier or a bare
logical, so the D3/D4 redundancy diagnostics see each statement-level
guard once.

A pack's document states its guards in three parts, and the extractor
(`query_extract/extract/narrowing.rs`) joins them by containment, the
polarity rule above ported over captures. An **atom** is a match naming
its subject (`@narrow.var`) and what it proves on the atom's node:
`@narrow.is` (the class `@narrow.type` names where it holds, nothing where
it fails), `@narrow.set` (a value where it holds, the null value where it
fails), `@narrow.unset` (the swap) or `@narrow.truthy` (the subject's own
truth: a value where it holds, nothing where it fails, since the null value
is false in Python and PHP alike), or `@narrow.kind` (the kinds of value the
pattern sets: `narrow.passes` are all it holds of, `narrow.surely` those it
holds of every value of). A **connective** is a node marked
`@narrow.not`, `@narrow.and`, `@narrow.or` or `@narrow.group` (a
parenthesis). A **position** match marks a condition `@ctl.cond` and
what it decides: `@ctl.then` runs where it holds, `@ctl.else` where
it fails. An `else` arm is the statement it holds, so a later clause of
the chain (`elseif`, `elif`, C++'s `else if`) is the else arm of the
condition before it. A loop (`@ctl.loop`, its `@ctl.loop.body` and
`@ctl.loop.step`) decides no position: what follows it is its exit join's
(`docs/adr/cfg-tier.md` §Loops). Apart from
guards, each document marks every statement that leaves its block
unconditionally `@ctl.leave.<kind>` (return, throw or raise, `break`,
`continue`, C++'s `co_return`, PHP's `die` and `exit`, which the language
reserves, so their spelling names them). A leave counts only where it is
an arm or one of the statements an arm runs in sequence (its named
children outside every field: a loop's body is a part of the loop, not a
statement of the arm, and so is an `except` clause), and the join plan
the Perl rule above uses decides from there which arms leave. Each test
records, per construct it decides, the arms it narrows and what it proves
on a path no arm runs; assembly roots the subject as a place (a member
through `PackPlaces`, a variable through its binding at the test) and
mints the same region joins as Perl (`GuardTest::joins`), each held
no further than the end of the node the construct runs in, so a test in
a loop's body or a `try` says nothing past it. A comment is no statement, so where it sits does not matter. A
call that never returns by its callee's nature (`sys.exit()`,
`std::abort()`, `[[noreturn]]`) is an effect on the callee, to mark once
the pack's runtime-function document exists (`TODO(noreturn-callee)`). An
atom climbs to each condition above it through connectives alone (an
atom inside a call argument is no part of the condition), and the
connectives on the way decide its value in each of the condition's
regions, or that the region says nothing about it. The refinement
attaches in the atom's scope over the region, cut at the subject's next
rebind (a variable) or disturbance (a place). A failed `is` proves
nothing. A value proved set is what it held coming in without its null,
which only the query knows, so the region carries an edge rather than a
type: `Projected { base: Expr(the subject's read in the test), step:
Defined }`. The query materializes the base and keeps each arm it may be
once set (`?Foo` → `Foo`, `A|B|null` → `A|B`; a value never nullable is
itself). The test and the regions it decides are disjoint, so the base
never reads its own narrowing. Where the subject token is a name inside
its read (php's `w` in `$w`), the base is the read the token names.

An operand that decides a connective without being the only one that could
(`A || B` holding) proves alone nothing. Where every operand proves a type of
one subject, the connective proves it is one of them, as an atom standing
where the connective does (`Conditions::either`): `$x instanceof A || $x
instanceof B` is an `A|B`, whatever is nested or negated around it. A write
past the first of the tests ends it.

A test of the kind of value (`is_string($x)`, `is_array($x)`) carries the same
edge with its own step (`Admits(Use::Kind(KindTest))`), on both sides: where
it held, each arm that may have passed stays; where it failed, each arm goes
that surely would have. The two differ for `is_int` (this engine has one
number type, and a float fails it) and `is_numeric` (some strings pass). Null
fails them all. A class type is its objects and its name alike (`Foo::class`),
so `is_string` keeps it and `is_object` failing does not drop it. A value
nothing types becomes the one kind the test holds of, or stays untyped where
the test holds of several.

PHP's document declares its atoms (`is_string` and its kin, `instanceof`, `is_a`, `$x::class ===`,
`get_class($x) ===`; a single-argument
`isset`, `!== null`; `=== null`, `is_null`), its connectives and its
positions; a property of `$this` is a place of the method's object
(`Binding::Receiver`), so a guard on it narrows the property's receiver,
and a property of a local is a place of that local. A variable read roots
its places at its value (`$x`, the node a member read names as its
receiver), while its reference stays on the name token (`x`). `self`,
`static` and `parent` on the right of `instanceof` are read as a written
type is (`RelativeClass`), so the atom names the class around the guard or the one it extends; `static` names the
class around it, since the class the call is made on lies beneath it.
A write ends a place's narrowing where it lands, as it ends a variable's
(an assignment's end, after every read it makes), so the written access
reads the place as it held coming in. A member value access carries its
own place where a narrowing gives that place a value
(`Ref::access_place`), and the `readonly-write` rule asks it: a write to
a member a guard proves unset (`!isset($this->x)`, `$this->x === null`)
is a lazy init, as `??=` is.

A read of a part of a variable, a Perl slot (`$h->{x}`) or a pack's member,
holds two facts on its `Expr`: the container's part, and after it, where the
file says anything of its place, the place as it stands at the read
(`WitnessBag::read_parts_as_places`). The last to answer speaks, so a read no
guard holds over is the container's part. What a use shows (`@{ $h->{x} }`)
meets whichever spoke, at the read (`meet_uses`): the place never answers from
its uses alone, which would put a bare list over one whose elements are known.
A test that only rules values out of the part (`ref $h->{x} eq 'HASH'`, in the
branch or past an early return) is such a use too (`Witness::tested`): held as
the value the test read, it would hide what the container learns of the part
later (`$h->{x}{k}`).
That is what a tested slot or property stored or passed on gives
(`if ($h->{x}->isa('Foo')) { f($h->{x}) }`,
`if ($this->dog !== null) { f($this->dog); }`). `TODO(member-write-values)`: a
write says nothing of the place past it (`if (!$this->dog) { $this->dog = new
Dog; }`), as it does of a variable: the rule is a write's value over the arm it
is in, joined past the construct as a variable's is.

No loop joins a part of a variable, so a proof about one ends where a loop
starts that writes it (`proved_region`).

A proof an undef passes (`!$h->{x}`, `!defined $h->{x}`, a failed `ref`) ends
at the first use that makes a container of that undef (`Access::Filled`:
`$h->{x}{k} = 5`): the container holds what the use made, and no test read it.
Of a variable it stands, and the use meets it: no container says more.

A diagnostic asks a part by its place and a point. Where no fact stands on the
place there and only its uses hold, the answer is the read's own
(`WitnessBag::read_of_part`), so a branch the slot's test rules out reads as
`Never` to the lint as it does to the code. A deref site is kept for the lints
only where a fact or a test speaks of its place (`Witness::place_told`).

The object a method runs on stands in for `$_[0]`, a guess. A test it passes
leaves it; one that refuses it tested a value nothing typed, and says alone
what that is, as for the variable it is unpacked into.

Python's document declares `isinstance` and C++'s `dynamic_cast` as
`@narrow.is` atoms naming their `@narrow.type`, read through the
language's type spelling first (`isinstance(x, str)` is a string, not a
class named `str`); `x is not None` is a `set` atom and `x is None` an
`unset` one. C++'s `std::optional` engagement (the subject's own
truth, or `has_value()`) names no type: its class is what the pack's
`narrow_guard` peels off the subject's declared type. So `if not
isinstance(x, T): return`, `if x is None: return` and `if (!opt) return;`
narrow the rest of their block. The peel is a stand-in: an optional is a
class whose `->` and `*` reach its value, and `.` its own members
(`TODO(cpp-wrapper-deref)`).

## A tag is a value: `ref` names its subject

`ref $x`, `reftype $x` and `blessed $x` return a string that says what
`$x` held — so their `Expr` witness is `RefTagOf { subject, site, via }`,
a `String` to every consumer (`is_string()`, `String` on the Surface and
on the wire) that also names the variable it was asked of. It flows like
any value: `my $ref = ref $x` reaches `$ref` by its ordinary flow edge,
with no fold table and no name lookup. Its sites are places in the file
that asked, and the string can reach another file, so each carries that
file's mark (`HeldSite`) and only that file's bag opens it
(`WitnessBag::here`): elsewhere it is a string that guards nothing.

`ref` is a builtin and core knows it; `reftype` and `blessed` are
Scalar::Util's, declared by `frameworks/scalar-util.rhai`'s
`ref_tag_functions()` and recognised only where the file imported the
name from that module or called it fully qualified. A file's own
`sub blessed` is just a sub. The same gate decides the `blessed $x`
strip below.

So `ref($x) eq 'HASH'` and `$ref eq 'HASH'` are one guard, read two ways:
an inline call is its own tag; a variable is whatever tag its value is.
The variable form is decided at the read, since which tag `$ref` holds
is a query: `emit_tag_narrowing_witnesses` pairs the guard with every
tag the sub computes before it and files a `TagGuard` on each tag's
subject, and the registry keeps the one whose site `$ref` holds as the guard
read it (past the guard `$ref` is the text it was found equal to). A tag guards its subject only while it is still
true:

- **Same sub.** A tag returned from another sub names that sub's
  variable; the caller's namesake is a different binding.
- **No rebind since the tag.** A write to the subject between the `ref`
  and the guard voids it; the region also truncates at the next write,
  as every narrowing does.

`via` says what the literal can prove: `ref` a reftype token or a class,
`reftype` only a token, `blessed` only a class. A string-context use of
the tag (`$ref eq 'HASH'`) is an observation, which the tag — a value —
outranks. Two tags that disagree join to
plain `String`. Under unions the same rule holds arm-wise: a guard reads
a subject only when every arm of `$ref`'s value names the same one.

## A number test

`looks_like_number($x)` holding is `Projected { base: Expr(read), step:
Admits(Use::Number { plain }) }`: each arm of the value as the number it may
read as. A string becomes `Numeric`, undef and a plain reference go, and an
unknown value is `Numeric|…`. An object stays as it is, since it passes where
it overloads its number. `plain` is a failed `ref $x` beside the test
(`NarrowOp::after`): no object is left, so

```perl
croak "not a number" if ref $n || !looks_like_number($n);
```

leaves `$n` a `Numeric` with nothing open, in either order. As two statements
that holds with `ref` first. With the number test first, the second statement
reads `Numeric|…`, which doesn't say its open part is an object, so `ref`
leaves `Maybe<Numeric|String>`: true, but wider than it could be. A failed
number test says nothing. The function names are a plugin's (`number_tests()`),
gated on the import as the ref-tag functions are. Like them, such a call only
asks, so it writes nothing to its argument (`only_asks`).

## `defined`/`blessed` strip as an edge to the guard's read

A `defined`/`blessed`/truth guard's region holds `Projected { base: Expr(read),
step: Defined }` on the subject's place, minted at walk time like any other
region fact and cut at the same rebinds and disturbances. `read` is the
subject as the guard reads it; the walker types that read
(`emit_expr_witness`), so the strip resolves when asked, through whatever
the read holds then: a sub return the fold converges, an import only the
index types. Nothing re-derives it per fold round. The read sits in the
guard, outside every region the guard decides, so the projection never
reads its own narrowing. The pack tier states the same strip the same way.

`Defined` answers only over a base known to be possibly undef (`Optional`,
`Undef`). Over anything else, a class or an `Unknown`, it is no evidence,
so the region never outranks what the read already knows: a deref's rep
inside `if (defined $c)` still reads. Where less
else speaks for the place the step says so (`Unstripped`): a join's arm is all
there is and answers the base itself, and a test that ran after another of its
subject answers a base something types. In `if (!defined $n) {…} elsif (!$n)
{…} else { $n }` the second test reads an `$n` the first proved set, and
would otherwise leave the `else` with the `$n` from before the chain. Two
tests that each state a type (`$x->isa('A') && $x->isa('B')`) both stand:
neither read the other, and the value is both (`docs/adr/both-classes.md`).

## Evaluation order: a modifier runs before its statement

A read asks at its own site, so it sees every fact made before it in the
source. A statement modifier inverts that: `STMT if G` (`unless`, `while`,
`until`) evaluates `G` before `STMT`, and `STMT for LIST` evaluates `LIST`
before it, though both are written after it.

The order is read off the core syntax tree (`docs/adr/core-syntax-tree.md`),
never a table beside it: a read climbs its node's ancestors
(`SyntaxForest::climb_in_file`, which runs on from `s///e` code through the
node it replaces). The first callable it meets (`cst::is_callable_boundary`)
runs the read when called, so it is evaluated before nothing; the first
node that is a modifier's head (`cst::modifier_runs_head_first` on its
parent) names the statement it runs before. A site that holds only a span
(a plugin's emission, a word of a string list) climbs from the smallest node
holding it (`SyntaxForest::covering`). Every builder reader asks the same
climb (`Builder::runs_before`), so a read is ordered the same whichever
pass reads it — the walk at the node, the narrowing at the modifier, the
constant fold, a post-walk pass over the refs. The fact lands in two homes,
one per role (rule #14):

- **On the bag**, for what it types: a variable read inside a head carries
  `EvaluatedBefore(stmt)` on its `Expr` beside its value edge, so the
  registry's own chase through that `Expr` reads in order.
- **On the ref**, for what it resolves: every ref and deref site minted
  inside a head carries `evaluated_before`, and `Ref::read_point()` is the
  read point a consumer asks. The query entries that type a value at a
  point (`variable_type_whole`, `place_type_whole` and their `_top` forms)
  take a `ReadPoint`, never a bare `Point`: a consumer with a ref passes
  its read point, and one with only a position (a cursor, a scope's end, a
  declaration) says so with `ReadPoint::position`. So the undef/Optional
  deref diagnostics, the closed-shape key lint, the invocant ladder, hover,
  the hash-key owner pass, the type hierarchy and `--type-at` all read in
  order without knowing the fact exists.

A `ReadPoint { at, skips }` admits every fact at or before `at` except
those made inside `skips`. So in `$x = f($x) if defined $x` the strip reads
the value `defined` tested, not the one the assignment leaves, and `$o =
Bar->new if $o->alive` calls `alive` on the old `$o`. This holds for every
read in the head, `defined` or not. The skip is a span, not an earlier
point: a condition's own writes and narrowings still reach the reads after
them (`last unless defined($n = $n->{parent}) and ref $n`; `... if defined
$x && $x->ok`). A binding is lexical, not flow (a `my` is in view from its
statement's end), so the binding a read names is still asked at `at`.

`do BLOCK while G` runs its block first, so its `G` reads where it is
written and carries no order fact. A `while`/`until` modifier's condition
skips the statement as a prefix loop's condition skips its body: no loop
join yet (`docs/prompt-cfg-tier.md`).

**A store lands past everything its statement evaluates.** `$h->{v} = EXPR`,
`push @a, LIST` and `%$r = LIST` change the place last, so their deltas stand
at the end of the assignment or call (`extract::past_node`), and a read inside
EXPR stands at its own place, before them. A construct in EXPR joins what its
arms did at its own end when each arm ends before it does (`do { … }`, `if
{ … }`), and past its span when an arm's last token is its own (`$c ? A : B`,
`A && B`) (`control::landing`). Where a join and a store share a site the join
is first. A reference handed on as the value stored is read past the store
(`EvaluatedAfter`), because whoever follows it finds the store done: `$n->{t}
= $n` holds itself. What a sub is passed is not the value stored: it runs
before the store, so in `$q->{id} = f($q)` it finds `$q` without `id`.
TODO(returned-argument): where `f` gives its argument back, the slot holds the
hash as `f` found it, and `$q->{id}{id}` reads unknown. Rule: a reference is
told by the place it names, so what is read through it is read where the read
stands. Left out: a store whose value ends in a `?:` or `&&` with
a part write of the same place in an arm (`$h->{v} = $c && push @{$h->{v}},
1`); the join past it hides the store.

What the shape cannot say:

- **Nested heads.** A read in a head nested in another's head (`$o =
  Bar->new if do { 1 if $o->alive }`) runs before both statements; a
  `ReadPoint` skips one, the innermost (`TODO(nested-modifier-skips)`).
- **Later writes.** A skip can only remove facts that precede the read.
  The statement's reads of a write its condition makes (`push @out, $l
  while defined($l = <$fh>)`), a C-style `for`'s step reading its body's
  writes, and a Python comprehension's element (`f(x)` in `[f(x) for x in
  xs]` reads the binding its `for` clause makes after it) need a fact made
  after the read to reach it. That is a program-order position, which
  replaces `EvaluatedBefore(Span)` and `ReadPoint::skips` rather than
  extending them (`TODO(evaluation-order-later-writes)`). In the pack tier
  no expression that precedes a condition in the source writes today:
  Python's `a if c else b` would need the fact once `:=` is a write
  (`TODO(walrus-evaluation-order)`).

Cursor-time completion on text with no recorded read asks at the cursor.

## Reaching writes

A read of `Variable@point` finds the value it sees by folding the witnesses
on the variable that are not past the point or behind the latest write —
`LiveWindow` in `FrameworkAwareTypeFold`, which the registry's edge chase
also asks so it never chases an edge the fold will discard. That is
reaching definitions computed at query time, once per read.

A variable with many witnesses keeps them in source order
(`WitnessBag::live_at`), so a read takes only its window: the latest write
marker that holds at the point, one earlier marker that says something was
bound before it, and what stands between. A write made in a block nested in
the variable's own is a region to the block's end, so the latest marker is
the latest one that still holds there (`Reaching`, the same back-chain a
repeated use reads). Every `if` that writes a variable joins it after the
block, and the join's untaken arm reads the variable where the `if` starts:
N guarded writes are N such reads, and a read that folded every write of the
variable would make the chain quadratic. A read that lays a place's part
writes over its value drops the facts the latest write retired and those
made past the read before lowering the rest (`LiveFloor::retires`): a write
before it was already folded into the value the write stands for. So does a
read inside a loop being solved: every path to the read, the back edge
included, crosses the latest write after the ones it retires (Lean
`cone_exact`), and a loop head's equation is the program's, never the sum of
the questions reads happen to ask. A join in
the window that answers nothing hands its point back to the write before it,
which the window dropped, so that read is read whole
(`QueryState::silenced`). A frame is charged the window it reads, not the
variable's whole life (`frame_window`), so the read after N guarded writes,
hash or scalar, costs linear work (`stress/shapes` `guarded-hash`,
`guarded-scalar`).

N statements in one block all write to the same end. A read in that block is
told of the latest and of none before it, and a read past the block is told
once that it ended: the window keeps one region for each end that lies
between the write it stands on and the read, never one for each write
(`WitnessBag::floor_window`, `stress/shapes` `loop-keys`).

**A read of one key takes the steps that touch it.** `$h{k}` past N writes of
other keys, guarded or not, would otherwise walk N writes and N joins, and N
such reads N². `PartOrder` files a place's writes by the keys they go down
(on the bag, so `metadata`, `merge` and enrichment keep it as they keep the
span order), and `part_window` hands the read its own steps: the writes to
its key, to a key nothing names, and to the whole place, and the joins of
the constructs one of those is in. A join it passes over is stood for by what
stood before it. In a loop, a write further down the page reaches the read
round the loop, and so does one in an arm the read is not in. The answer is
the whole read's with the other keys left out, never a different rule: a
join that holds a write to the key is read as it always was.

An index names an element the same way, for what hands the element on
(`g($l->[0])`), until something moves the list's elements (a `shift`, a
`splice`). A write by index that lays a value may make the list longer, so it
says something of every element and a read by index takes it. A key whose
first write comes after all a read can meet is none to that read
(`WitnessBag::part_met`): it is asked as any key no write names, so N such
reads are one question from there back.

**A read continues from the read before it.** The writes a read laid over a
place's value are kept with the value (the registry's write folds) under the
place, the part asked for and the last write laid, so the next read lays only
the writes since. A fold is kept at doubling distances back as well as at the
last write, so a read in any order finds one close beneath it, under a
branch's join too; only an open loop head keeps none, since what it lays reads
the head's passes. The uses a read may rest on (`$h->{k}` says `$h` is a hash)
hold under the writes past its last reset and not before it, so a fold laid
under uses is taken up only by a read that may use them for the same writes
(`WriteFold::bare`). Past four unknowns an answer becomes one unknown
(`named_past_few`): a value that lists every unknown behind it is a copy of
the chain, whatever its type is.

A chain of self-reads (`$x = $x->next` × N) still costs a fold per write:
the value at write N depends on write N-1's, and the chase's memo dies with
each top-level query.

The fix is to mint the facts at the producer (rule #11). The flow lane
records, per read, the set of writes that reach it, with refinement nodes
where a guard narrows the variable (SSA's π), and a read edges to its
reaching writes' value attachments instead of to `Variable@point`. Each
write's value is then computed once per fold iteration, and the chase
needs no temporal rule at all. A loop makes the reaching set plural, which
is the one join (`docs/adr/union-types.md`). Until then, `TODO(def-use)` marks
the query-time window.

## Forward work

The remaining residuals — accessor places and the general
`Not`/`Difference` negation tier — live in
`docs/prompt-flow-narrowing.md` (which also records the dynamic-key
soundness knob, Option A vs B). Diagnostics the lattice enables:
`docs/adr/narrowing-diagnostics.md`.
