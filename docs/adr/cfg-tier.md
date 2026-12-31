# ADR: The CFG tier — joins on the bag, control in the document, effects on the callee

Status: accepted. `docs/prompt-cfg-tier.md` is the background brief (the
options weighed, the path-symbolic payloads P1/P2); this page is the contract
the tier is built to.

## The two constraints

- **Spans are the only program-point currency.** No `BlockId` is ever a
  consumer key; an arm names a point, never a block.
- **The bag is monotone.** Nothing is killed: a write is a `Reset` marker at
  its site and a read takes the latest marker at or before it (`LiveWindow`).

## Joins are edges in the bag

A body's control is a tree of constructs plus statements that leave. Two
histories of a place meet only at: the end of a branching construct, the top
of a loop body, the end of a loop, and the start of a body that runs later.
At each such point, for each place whose value can differ between the
histories, the build mints a **join**:

- on the place: the existing `Reset` at the join point plus
  `Edge(Join{place, of, role})`;
- on the `Join` collector: one witness per arm that reaches the point, sited
  where the value leaves the arm (rule #14). An arm is `Edge(Place)` (the
  place as it stands there), or, for a bodiless arm, the value its condition
  proves. Each arm records its condition as `(Span, bool)` and may carry
  **gates**: calls a statement runs (the statement itself, or the value an
  assignment or declaration stores) that control must return from to reach it.

`JoinFold` folds the surviving arms with `types::join`. Nothing is concluded
at build time; types reach arms through edges at query time, so a join sees
across files like every other edge. Joins are minted once, after
`resolve_variable_refs` (Perl) or after variable binding (packs), and are not
re-emitted by the fold. They are sparse: none is minted where no arm can
change the place. Where a construct ends with one inside it (`$f or do {
… }`, an `if` closing a Python suite) both joins land on one point, and only
the outer one is laid there (`Landings`): its paths hold the inner one's.
Nor is a join laid where an assignment of the place, whose value holds the
construct, stores as the construct ends (`$x = do { $x = 5; Foo->new }`).

A path that runs no arm, and an arm that starts over from the value entering
its construct, read the place where control left the **test**, one arm per
way out of it (`JoinPlan::value_paths`). `A && B` that failed left by the end
of `B` or past `A` without running `B`; that it held means `B` ran to its
end. Read at the test's end alone, the place would hold what `A` proves over
`B` on the path where `A` failed: `if ($o->isa('P') && $x) { … } else { $o->m }`
would take `$o` for a `P`. A write that lands past the branch
(`if ($x = ($p && $q))`) comes after every way out of it, so there the test
is left at its own end. The rule for `&&`, `||` and `?:`, nested, is proved in
formalisms `Solver/Tests.lean`; under any other operator the branch is read as
having gone either way.

A place its test writes starts each arm from the test as well
(`JoinPlan::tested_joins`): the ways out of it that send control to that arm.
In `if ($h && ($x = Leaf->new)) { … }` the block runs only once the write did,
so `$x` is a `Leaf` there and the either-way join past the `&&` is not what it
reads. `until` turns the way round (`@ctl.loop.until`). An arm written ahead of
its test (`STMT if A && B`) holds that join as a region over itself, so the
test, further down the page, never reads its own answer.

An arm control never comes out of is no arm of the join: one holding a
leaving statement with no arm between them, or a branch with both ways
covered whose every arm leaves (`JoinPlan`, from the control view's
leaves). That is asked of the arm before the branch that closes it: the
ternary in `return $x ? 1 : 2` runs ahead of the leaving, and none of its
paths comes out. A jump out of a block (`last` in a bare block) leaves the arms
inside the block and comes out past it. A test changes nothing its subject holds, so a join a test
makes, rather than a write, lands as a region from past the construct to
the end of the scope around it instead of a `Reset`: where it answers
nothing, the value coming in stands. It is minted only where some path is
gone and every path out carries a proof, and each branch around it takes
one on the same terms, so a narrowing leaves a block one construct at a
time. A place with steps has no writes to order a `Reset` against, so its
joins are regions too, cut at its first disturbance.

## Later-running bodies

A callable's body (`ControlView::bodies`: a sub, a def, a lambda, a php
closure) runs when it is called, not where it is written (`body_joins`). A
Perl named sub, a php or C++ function or method exists before the code
around it runs (`CallableBody::hoisted`, `@ctl.body.hoisted`), so it can run
anywhere its variables are bound. All of them that write a variable share the
joins that say so: each asking on its own where it stands would cost the
square of how many there are.

- *Reads.* A variable bound outside the body and read inside it can have
  been written between the two: at any write from the body's making on,
  inside the body or past it (any write at all, for a hoisted body). Where
  such a write exists, the body opens on an `Entry` join, landed as a region
  over the callable from just inside the body (`CallableBody::opens`, past
  its brace, so never where the body is made), whose arms are the variable where
  the body was made and after each of those writes. A guard around the
  making is then one arm among several inside the body, and still holds
  outside it. Where none exists, nothing can change the variable before the
  body runs: nothing is minted, and the read sees it as made, narrowing
  included. A read of an element (`$q[0]`) is a read of its variable here.
  A write to a part made inside a later-running body (`push @q, $x` in a
  callback) is no arm: nothing says when that body runs relative to this
  one, and its arm would read the place inside it, through its own entry,
  so every body reading and writing one place would wait on every other.
  It opens the join instead (`EntryOpen`): the place reads open in the
  body, as past an escape (a list's length a lower bound, a hash's keys
  some of its keys, a class as it was).
- *Writes.* A write inside the body stays a region fact there (from its
  site to the body's end; one the body ends on holds nowhere in it,
  `confined_writes`), and reaches the variable wherever the body is called:
  the variable gets one `MayBe(Join{.., Writes})` past the body's making (at
  its binding, for a hoisted body), whose arms are the value each of the
  body's writes stores (the variable after the write, for one that stores
  no whole value). An edit in place (`$x =~ s///`, `chomp $x`), a call
  handed the variable or a comment typing a `global` leaves what it held or
  what the site writes (`Extraction::HeldOr`); made in a body, it gives the
  second alone (`Leaves::HeldOr`, `WitnessPayload::added`): what it held is
  another arm already, and reading it back through the body's entry would
  make every body that does so to one variable wait on every other. A `MayBe` is not windowed: every read past its site, outside the
  body, joins the value standing there with it, so a later write never
  retires it, and an untyped write leaves the read open (`X|…`). That is the
  sound reading without knowing which calls run the body
  (`TODO(closure-call-writes)`: the write reaches the variable only where
  the body is called, owned by the whole-program epic).
  A body made at a point (a closure, not a hoisted sub) that writes a
  part of the variable (`$self->{k} = …` in a callback) joins no arm for
  that write: the join is `WritesOpen`, whose arm is the variable where the
  body was made, read open (a class kept, its slots some of its slots).
  Read back through the body's own entry, every later read of the place
  would wait on every callback that writes it (§Safe cuts).

**Captures.** A body says which names it takes from outside it
(`Scope::captures`: a `Capture { name, from, by }`, stated by the
document's `@closure.capture[.ref|.global]`). By value (php's `use ($x)`)
the body holds the variable as it stood at its making: a closed body ends
the walk past it for every other name, writes none of it back, and mints
neither join; a write to the copy binds a local. By reference (php's
`use (&$x)`, python's `nonlocal`) the body's name IS the variable around
it: no local is declared, the read and write chains continue past the body
(`variable_lookup_chain`, `write_lookup_chain`), and the two rules above
apply as to any variable the body reaches. From the module (php's and
python's `global`) the chains go on past every callable around the body to
the file's top level. A by-reference capture of a name nothing around it
declares yet declares it where the write chain ends: `use (&$x)` in the
function around the closure, `global` at the file's top level.

A python comprehension (list, set and dict, and a generator expression) is
a callable scope of its own whose loop variables are its locals, declared
for the whole comprehension (the element is written ahead of the `for`
that binds it). An assignment expression inside one (`:=`) binds in the
function around it, which is not modelled.

## Write-once members

A write-once member (php `readonly`) its own class writes through a
method's receiver has a state as the class's methods run
(`FileAnalysis::member_states`). It is unset (`Undef`) where the
constructor starts, unless a promoted parameter of the constructor is the
member, which sets it as the call begins. Every other method starts it on
an `Entry` join of the ways the constructor ends: its body's end and each
`return` of its own (a throw builds no object to run a method on). A
method marked `@mark.unconstructed` (php `__clone`, `__wakeup`,
`__unserialize`) runs on an object no constructor built and starts it on
nothing. Each write is a reset and an edge to the value written, and joins
the member past the branches and loops around it as a variable's write
does. A write in a closure the method makes sets the member only if the
closure runs, so past where the closure is made the member says nothing
(`TODO(readonly-closure-writes)`).

`misplaced_member_writes` asks the state where a write lands. Unset is a
lazy initialisation; a value that is known and cannot be unset is
`AlreadySet`, a write that fails at runtime. A value nothing typed says
neither, so it is no finding. The state is the constructor's in this file
only: a member a parent declares, or a class whose constructor another file
declares, has none. A method the constructor calls starts as the
constructor's end leaves the member, though it runs before that end
(`TODO(readonly-construction-calls)`).

## Loops

A loop holding a write mints three joins for the place. Its `Head` lands
where each test runs (the condition, or the body when there is none or it
follows the body), fed by the value entering the loop and by each pass's
end: past the step when there is one, else the body's end and each
`continue`. A step's entry (`ArmStart`) is fed by the body's end and each
`continue`, and holds over the step alone: a C-style `for` spells the step
ahead of the body, which runs from the test. Its `Exit` lands just past the loop, fed by where the test fails
(read just past the test, so a test that writes the place feeds what it
wrote; past the loop's `else`, which runs there) and by each `break`. An arm
whose end a branch or loop closes takes that construct's paths out.

A `foreach` tests for a next item as it binds its variable, so the binding
is its condition and its head lands there; the binding replaces what the
variable held (`@flow.assign` on the target), so nothing a pass wrote
reaches the next. A variable bound at or past the head and ahead of the
body (`while (my $x = ...)`, `for my $x`) is bound afresh each pass, and
the loop joins none for it (`JoinPlan::binds_each_pass`). A use where the
head lands (the test's first read) reads the joined value: an untyped or
open join, like an untyped write, yields to a use at or after it.

A `break` or `continue` leaves the innermost construct it can leave, the one
carrying its name (`last OUTER`), or the n-th (`break 2`). A `switch` takes
a `break` (`@ctl.block`), and Perl's bare block and php's `switch` take a
`continue` too (`@ctl.block.next`). Past one stands what each jump out of it
left, and its body's end where control reaches that. A leave inside such a
block still leaves the arm around it unless a jump out of the block comes
before it: a jump at or past the leave runs only once control is there, and
the leave takes it elsewhere first.

A `switch` runs from the case its value picks, on through the ones below
until something leaves it. So each case is a branch of its own that runs or is
passed over (`@ctl.then.rest`, as no node holds its statements), one after the
other: the next starts from the value the `switch` was entered with or from
the end of the one above. (A case that runs on into the next runs it for
certain; the join past the next also holds what it would have left had that
been passed over: wider than the source, never narrower.) Past the last, nothing ran. A `default` rules that
out wherever it stands, so in a `switch` with one the last case is plain code
of the body, with no way around it. A `match` that runs one arm and falls
through to none (python's) is a chain, as `if … elif … else` is. A
narrowing never joins out past a loop: what the place holds
there is the loop's exit, which no test inside decides.

A loop's recurrence shows up at query time as a cycle through a join. The
cycle answers the join's name, so an arm that reads the join says what a pass
round the loop adds in terms of the join, whatever the join comes to: each arm
is chased once, and the join of the arms is the head's equation, solved for
its least value (`close_recurring`, `solve_loop_head`): `$n = $n->next` round
three classes holds all three. An arm that answers nothing (`$p = $p->{up}`)
leaves the join open (`X|…`, `docs/adr/union-types.md` §Open unions), as any
untyped arm does. An arm that comes back as the join itself and nothing else
is one of them too: a path round the loop that writes nothing, or a write under
a branch that found nothing standing yet. A
read inside the loop asked first closes the cycle at its own frame instead:
the arm drops out of the chase, and the
whole frame is an equation of the loop's group (§How a loop's join is
solved), so which read of the loop is asked first never decides what either
holds. A union widens past
its arm cap, and the cycle is answered by the frame's name
(`InferredType::Pending`): a body that wraps what it read (`$n = { prev =>
$n }`, a parser's node holding the node below it) holds the name, and the
frame's answer closes over it as a recursive type
(`docs/adr/structural-shapes.md`). So the lattice the solver climbs is finite
and the solver's least fixed point is reached. Completion reads the same
joins: a local first written further down a loop's body is offered at its
top, where a later pass carries it (`FileAnalysis::in_completion_view`).

### Everything that comes round again

A write reaches code above it wherever control, or the value, comes back
there. Each way back feeds a join where it arrives, and the solver above takes
the cycle; there is no other mechanism.

| What comes back | Where it lands | Declared by |
|---|---|---|
| a loop's next pass, a `continue` block, a `for`'s step | the loop's `Head` | `@ctl.loop*`, `@ctl.loop.step` |
| `redo` | the head of the loop or block | `@ctl.leave.redo` |
| a callback run per element, a comprehension's element, an `s///e` | the head of a loop no jump leaves | `@ctl.loop.through` |
| `goto` | the statement it names | `@ctl.landing` |
| a jump or `return` out of a `try` with a `finally` | in the `finally`, then where the jump goes, as the `finally` left it | `@ctl.try.finally` |
| a local kept between runs (`state`, a function's `static`) | past its declaration | `SymbolFlags::STATIC` |
| a variable bound outside a sub, a closure or a recursion that writes it | the body's `Entry` | `@ctl.body[.hoisted]` |

**Jumps to a label.** A `goto` lands on a statement of its own callable,
ahead or behind, across any construct, so a label is no construct: each one a
jump may land on joins every place the callable writes
(`JoinPlan::landing_joins`), fed by control running into it and by one join
of every jump to a label of that callable. The jumps are joined once so that
L labels and J jumps cost a place L + J and not L × J, and a label also reads
what jumps to its neighbours carry: wider than the source, never narrower. A
`goto` that computes its name is one more such jump. A label whose code says
nothing of a place before the next label joins nothing for it. Code past a
leave is reached again from a label below it, so a leave ahead of one does not
end the arm or the body around both. A label the callable does not hold
(Perl looks for one in the callers too) is not followed. `goto &f` is a
`return`.

**A jump through a `finally`.** `break`, `continue`, `redo` and `goto` run the
`finally` of every `try` they leave, innermost first (`Crossed`). The jump is a
path into the first, each one's end is a path into the next, and the jump
arrives as the last one left the place. A `return` runs them too and arrives
nowhere, so what it wrote is read in the `finally` and not past it.

**Locals that keep their value.** The declaration's own write is made by the
first run alone. Past it the local holds that value or what another run left
(`kept_joins`): the value at the end of the code around the declaration, at
each statement that leaves it, and ahead of each assignment that replaces the
whole value, for a run that died before it. The arms are ends of the run, not
its writes: an arm per write is a system of every write against every key. One
whose variable the file hands on by reference starts each run open, and a PHP
`static` a call follows reads open past the call.

### How a loop's join is solved

A loop head's recurring arms, and a frame that recurs, are chased once with
every open name held; the chase's answer is the equation, and the
order-free solver (`docs/adr/order-free-solver.md` §The switch) takes the
group whole when its outermost frame closes. There are no rounds. A group
the solver cannot take answers its body with its own name read as the top
(`registry::bailed`), the same whichever question reached it first.

### A guard on another carried variable

`my ($k, $v); for (...) { if (defined $k) { $v->{name} } $k = ...; $v = {...} }`
reads `$v` only on passes after one that set `$k`, so its entry (undef)
never reaches the guard. Where a guard proves a variable the loop carries
defined (`defined $k`, a truth test), and neither it nor another carried
`$v` is written in the pass before the guard, `$v` inside the guarded
region reads a second view of its head (`JoinRole::HeadDefined`): the same
arms, each a `KeyedArm` that stands only where the key, read at the arm's
own point, is not surely undef. This is trace partitioning on the key's
definedness (formalisms `Solver/Partition.lean`). A `$v` written inside
the region keeps the whole head: its partitioned and plain halves would be
one system round the loop, which a per-place head does not take.

### Safe cuts

Three rules skip rounds whose answer is known without running them, or
give up wider than the rounds would end.

- **Splat.** What a call passes to a parameter counts only at a call whose
  argument holds the callable (`received`). That is a question about the
  argument where the call is made, so it is asked as an identity question
  in an opaque frame of its own, never under the parameter reader's
  receiver, arguments or point: asked under them, each reader keyed its own
  copy, and a reader inside a loop re-asked it every round. Answers are
  unchanged.
- **Callbacks.** A closure writing a part of a captured variable opens the
  variable past the closure (`WritesOpen`, §Later-running bodies) instead
  of adding an arm that reads back through the closure's entry. Answers
  widen where such a write stored a known value: the place reads open.
- **Append.** A push, extend or unshift onto a loop head runs once per
  pass, so the head holds what entered followed by any number of what is
  added: the least solution of `x = e | x ++ v` is `e ++ v*` (`v* ++ e` for
  an unshift). The write is a term on the head's name, and the solver
  answers that solution.

Joins answer ordinary type queries (hover, completion, narrowing), not only
diagnostics. A diagnostic that reports on a narrowed type asks
`FileAnalysis::place_type_whole` and stays silent where the answer is open
(`X|…`).

## A step names the step before it

A program is a chain of steps on a place, and a construct's ways out hold the
ways out of what stands in its test. Spelled out, link N of
`A && B && C && …` lists the N - 1 ways to fail before it, and a file of N
links holds N² arms. So a construct never copies another's arms: it names
them as one arm, a join of their own.

- `JoinRole::Shared`: the ways past a construct that sits in another.
- `JoinRole::Unrun`: the ways on which none of a construct's arms run. The
  chain that fails at `C` names how `A && B` fails.
- An `elsif` is a construct in the `else` of the one before it, and its ways
  out are named to that one the same way (`Ways::Past`): a ladder of N rungs
  is N joins of a few arms, not one of N at each rung.

Such a join (`JoinRole::names_ways`) is part of the joins that name it and is
read by nothing else. It answers uncapped, so nesting never changes where a
union widens, and `Never` where no path comes out of it, which silences the
arm. A way out that proves nothing is not one never taken: the first is
`mute` and says so to whoever names it (`WitnessBag::silencing_gates`).
Lean: formalisms `Steps.lean`.

`JoinArm::from` holds a `Ways`, never a list, so a chain has no other way to
say it.

## Ways out

N variables, each set in its own rung of one long `elsif`, meet N constructs
each. A join per variable and rung is N² joins that all say the same: nothing
here touches the variable. So a place never lists the ways out that do not
touch it. `ways.rs` owns this:

- **`Mentions`** is where the file says something of each place: its refs, its
  facts, its writes, the tests that prove something of it. `Mentions::of` hands
  a write its place's `Touches`, and `Writes` carries them, so what mints a
  join has them in hand. Between two touches the place reads the same.
- **`WayTree`** holds every construct's ways out once per file, each inside
  the ways that name it. `WayTree::through` takes a place to the innermost
  ways that hold all its touches, in logarithmic steps. Everything beside the
  way there is one arm that reads one value.
- **`WitnessAttachment::ComesOut(WayPart)`** says whether control comes out by
  some way of a part, past the calls on it. It names no place, so it is laid
  once however many places are gated by it, and its parts are halves of
  halves: N ways are N parts, and any run of them is a few.
- An arm that makes several calls is one part as well (`WayPart::Past`): M
  calls and N variables in one `if` are M + N gates.

A run stops where one value stops being true: at a test whose arms read what
it left (`Found::uneven`, and between `Past` and `Unrun` of one construct).

The same rule bounds what a write carries out. It is joined at a construct
only where the construct touches its place somewhere else or something reads
past it (`arms_joining`, `starts_over`, `passed_over`, `deciding_tests`):
each climbs by a doubling table, never link by link.

A loop's `next`s are the same story on one construct: N of them and N
variables are N² arms. A join names all the jumps of a kind to a place as one
path (`JoinArm::jumps`), and `Laid` tells apart only those a change of the
place stands between, once every join is laid: a landing or a guard's region
is such a change, so nothing earlier could know. `Laid` is the one door from a
join to its facts, so no join can lay a jump per variable.

A new kind of join asks `JoinPlan::named` for its paths. It takes the touches
and hands back runs, so it cannot list a construct's ways by accident.

## An arm starts from how its test ended

A test that writes a place leaves it differently on each way it can end:
`A && B` holds only where `B` ran, so an arm it opens reads what `B` left
(`JoinPlan::tested_joins`). The landing is at the start of the arm, on the
`Place` the join is of, never on a name: an inner variable may share it.

- **One landing per arm.** A write already covered by a landing of the same
  construct adds none, so a chain of N writes costs N landings, not N per
  outer term.
- **An arm spelled before its test** (`STMT if TEST`, a `for (;;)` step)
  runs after it. Its landing is a region over the arm alone
  (`JoinRole::Tested`), and what the arm writes to a part of the place is
  met only inside it (`WitnessBag::part_writes`): read by position, the
  test would start from the arm that starts from the test, and a system
  that feeds only itself holds nothing. What comes after the construct
  reads the arm through its end.
- **A C-style `for` body** starts from its test, not the loop's head, where
  the test writes.
- **`else` after side-by-side `elseif` clauses** (PHP) starts from the last
  test that writes.

## Try

A `try` is a construct of four arm roles: the tried body, its handlers
(`catch`, `except`), the body that runs when the tried one ends (Python's
`else`) and `finally`. Perl's `eval BLOCK` is a quiet `try`: no handler,
but it swallows what its body throws (`@ctl.try.quiet`), and a block a
`return` leaves (`@ctl.block.return`): its value is one of the eval's, and
control goes on past the eval, not out of the sub.

- **A handler starts** from any point the tried body could have stopped
  at: the value entering the `try`, or past a write in the body that a
  *raise* follows. Each language's control document names its raises
  (`@ctl.raise`, any depth): Perl and PHP a call, a construction, a
  `require`/include, a throw and a division (both die on a zero divisor);
  Python, where almost every operation raises, each statement and each
  call. A raise follows a write when it ends past the write's site (a
  call in the write's own right side ends before it) or sits in a loop
  around the write inside the arm, which runs again. A runtime error the
  document does not name (Perl's strict-refs deref of a string, PHP's
  `TypeError` from an operator) is outside the rule.
- **Past the `try`** comes the tried body's end (or its `else` end), each
  handler's end, and for a quiet `try` the points its body could have
  stopped at. A `finally` runs on every one of those paths and on the
  unwinding ones, and starts from all of them; only the completing ones go
  on past it. Each path out of the `finally` is read where a `finally`
  write stands on every way to it; where none stands on any, it carries
  the completing paths; between the two, it is taken back through the
  latest construct before it that writes, each of whose paths is read the
  same way. A path inside a loop of the `finally` with no write of its own
  level before it is read where it stands, which joins the unwinding entries
  too (`TODO(finally-loop-paths)`).
- A `try` with no path out leaves the arm holding it.
- A throw in the tried body of a `try` that catches is no leave of the
  callable; a throw in a handler or a `finally` leaves as anywhere else.
- The tried body and every handler are arms, so an observation inside
  them is bounded to them.

## Unbinding

A write can leave a name bound to nothing: Python's `del x`, and the `as`
name of an `except` once its handler ends. The document says so with
`@flow.unbind` on the name, landing at its token or at the end of the
match's `@flow.lasts` node. The write mints its `Reset` and then an
`Unbind` marker at the same site. A read whose latest write is one raises,
so the registry answers `Never` for it, and every join it reaches drops
that path: past `if c: del x` the read holds what the other paths leave.
A read straight after `del x` answers `Never` too.

An `except` clause is its handler arm whole, so the name it binds
(an instance of what it catches) is a write inside the arm. A tuple of
classes (`except (E, F) as e`) binds nothing typed yet
(`TODO(except-tuple-binds)`).

## Control structure is declared by each language's query document

One `@ctl.*` vocabulary (branch / cond / then / else, loop and its body,
step, else and once, try / body / handler / finally, and `leave.*` for
return, throw, break, continue and jump) replaces `@ctl.cond/then/else/exit`,
`@arm` and the branch and loop kinds of `@guard.region`. Perl declares its
own in `queries/perl/ctl.scm`, so Perl's exit keywords stop being a Rust
table. The narrowing atoms (`@narrow.is/set/unset/...`) describe
conditions and stay. The join builder reads the constructs through a
tree-free `ControlView`; nothing about them persists. The walk asks the
same document what runs conditionally: `control::arm_around` climbs from a
node and tries each ancestor as a match's root (an observation's extent, a
shift that may not run), and `control::branch_chain` reads
an `if` chain's arms in order. Rooting each match at one node keeps the
cost the climb's: the document read over a whole file costs what the walk's
own patterns do.
A body that runs later is already a callable scope (`ScopeKind::is_callable`).

## Effects: how a call ends

An effect is what running a callable does besides yielding a value. v1 has
one family, a set:

```rust
bitflags! { pub struct Ends: u8 { const COMPLETES = 1; const UNWINDS = 2; const EXITS = 4; } }
```

- It lives on its own key: `SymbolEffects(sid)` in the file and
  `Member{.., aspect: Effects}` across files, mirrored by the writeback that
  mirrors return types. `EffectFold` joins the arms that survive their gates.
- **Bottom and top are different values.** The empty set is the cycle
  assumption; the full set is "no evidence". An unknown callee, an open
  dispatch set, a chase the budget cut and an unsettled fixpoint all answer the top, so
  they fall through.
- Producers mint it where they know it: syntax, a column in the builtin table
  (`die` unwinds, `exit` exits), the pack's runtime-function data document,
  declarations (`never`, `NoReturn`, `[[noreturn]]`), a plugin override field,
  and inference from a body whose end and returns are unreachable.
- A call's effect is the callee's effect, read through the call's existing
  `Invoke` on the `Effects` aspect, memoized per callee. How an expression
  ends follows its call's ref and nothing else: value flow (an assignment's
  edge to its right side) is not how it ends, so whoever asks names the call
  — a gate, a guard's exit. Dispatch joins the
  candidates, including overrides in indexed subclasses.
- **Gates.** A call a statement runs — the statement itself, or the value
  an assignment or declaration stores (`my $r = f();`, `x = f()`,
  `int x = f();`) — is a gate on every
  path past it (`ControlView::gates`): a join arm, or an arm of how the
  caller ends, is `Gated` by the calls on its path, and the registry drops
  it where one of them does not come back. In a test's region a path past
  a gate that comes back speaks for nothing, so there the region answers
  nothing and the value coming in stands. A builtin is a gate only where
  the builtin table says it may not come back (`die`, `exit`); Perl's
  `croak` and `confess` are Carp's subs, read through the index like any
  other callee another file defines.
- **Inference.** A callable mints how it ends from its body: each leave
  in it, any `return` anywhere in it, and its end where control reaches
  it, gated by the calls it makes there. Perl's `goto &f` leaves with what
  `f` hands back (`cst::handed_back`), and a `goto LABEL` stays in the code
  around it. What sits in a body nested inside
  it is the nested callable's. A body the parser could not read states
  nothing. A pack document names the bodies (`@ctl.body[.hoisted]`) and the calls
  its statements run (`@ctl.gate`, each led out to its statement by the
  `gate` link walk, one level of store or parens per link), and every
  body it names mints;
  Perl mints the bodies its gates reach. An arm whose path runs into a call
  that does not come back ends the way that call does, so a wrapper round
  `die` unwinds. A throw or a call inside the body of a `try` that catches
  (it has a handler, or it is an `eval`) leaves nothing: the try's own
  paths out carry it (§Try).
- **Cycles.** A callable already on the path is assumed to have no way of
  ending; since "comes back" is inductive, the frame that asked first gets
  the exact least fixed point. A cut says whether its reader went on from
  the assumption (`CutRead::assumed`) or holds the frame's name, which the
  frame closes. An answer under an assumption is forgotten when the assumed
  frame closes (`forget_assumed`) and enters no memo that outlives the
  query, so no later question reads it. An expression met again along its
  own walk adds nothing to the join; met again through a callee, it is
  walked there, and the callable on the path is where the cycle is cut.
- It rides the Surface (`MethodSurface.ends`, what the file alone can tell:
  `None` where a path runs through a callee elsewhere), so a callee edit
  that changes how it ends dirties its consumers and nothing else.
- **Across files**, a gate on a function another file defines never chases
  that file's bag: the index keeps, per callable name, the modules whose
  local answer never comes back (`ModuleEdgeIndexes::ends`, fed with
  `names` and purged with the module), joined over every module declaring
  the name; any declarer without a row is the top. A name with no row
  passes unresolved, which is the pre-filter. Two approximations ride it:
  every declaring module is a candidate, not only those the caller sees
  (`TODO(effect-visibility)`), and a callee whose own end runs through a
  callee elsewhere is the top until the whole-program engine carries it
  (`TODO(effect-wrappers)`). A file's row for a name joins every
  callable of it the file defines, in any package.
- **Dispatch.** A method call gates too. Its receiver may be any class an
  arm names or any descendant of one, so each of those resolves the name
  up its MRO and all of them join: a class this file defines answers from
  its member, one another file defines from the index (`member_ends`: the
  files providing the class that declare the name, each by its row). A
  receiver arm naming no class, a class nothing holds, parents set at run
  time, or a name no class defines is the top. A name no callable known
  may fail to come back from passes without resolving the receiver.
  In a file's own bag those names are worked out once, for all of them,
  from the calls its bodies state (`comes_back.rs`): the least set where a
  callable comes back by one way out all of whose calls do, and a name does
  when every callable of it does. Asked one at a time, a name met inside its
  own recursion was still open and its receivers were typed: 33 of 15,187
  asks were most of what loading Math::BigInt cost. A name the set leaves
  out may still come back, and is asked as before. The bag keeps the set
  (`comes_back::Kept`), one read without an index and one under the last
  index asked, so every run over the bag has it: one that works out a stored
  row, and one that reads the file in the middle of another file's question,
  may share no answers, and without the set they guessed. A call whose object
  is still open then ran on a guess, and every answer made on it was dropped
  and made again: a circle of methods calling each other's names on objects
  of the parent class took 10 times the work for twice the methods (stress
  family `same-name-circle`).
- Later variants (`OnParam` writes, moves, kills) go on the same lane with
  their own join; set union is the join of `Ends`, not of the lane.

`InferredType::Never` is the value-level projection of a non-completing
effect: the registry answers it for an expression that states it leaves
and for a call whose callee cannot come back, and nothing stores it
(`layering_tests::never_is_made_only_by_the_registry`; the bag refuses it
in debug builds). Only an evaluation answers it: a callable whose every
arm leaves, or a slot written only by expressions that leave, answers
nothing. The one slot read that answers it is a read of a name a write
left unbound (§Unbinding): that read itself raises. Being the identity of `join`, it drops a non-completing arm from
every value fold (`//`, ternaries, `or return`, return arms) without any
fold asking the effect lane. A short-circuit whose fallback can only
leave (`$x // die`, `shift or croak`) peels to its left side the same way.

## Runtime functions that never return

A pack's runtime functions that never return (`sys.exit`, `std::abort`) wait
on the pack runtime-function document (`TODO(noreturn-callee)`); PHP's `die`
and `exit` are reserved words, so its document spells them.

## Not in this tier yet

R's `<<-` (`TODO(write-capture-declarations)`: a write capture
nothing states yet, so the write binds a local), a comprehension's `:=`, effects through a wrapper in
another file (waits on the whole-program engine's `EffectsOf` key), and the
diagnostics that wait on the tier (must/may use-after-move, the cpp D-codes, D9:
`docs/epics/16-cfg-tier.md` Phase D).

## What the joins look things up in

A join asks two things of a place's writes: which land in a region, and
whether one is made in some code. `WrittenAt` holds them in both orders and
has no list to walk, because a chain of N `elsif` arms that each set the
place asks once per arm. Which later arms a write in one arm never reaches
is `Paths`: a proof about a place stands again at the next arm after one
that wrote it, unless a loop or another call can run the branch again. The
Perl walk and every pack read it through `proved_region`.
