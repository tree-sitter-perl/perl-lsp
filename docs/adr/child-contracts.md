# Child contracts: a parent's own use is what its children owe

`$self->render->{html}` in `Base::show` relies on every `render` that can run
there. A child whose `render` returns a list reference breaks code it never
sees. `override-breaks-parent` (opt-in: `--override-breaks-parent`,
`overrideBreaksParent`) says so where the mistake is: on the child's `return`.

## What the contract is

What the parent's own methods do with the result of a method they call on
their own object, and nothing else.

- **Not what the parent's version returns.** A parent's version is often a
  stub (`return;`, `return []`, a `die`), so its type says little of what the
  family promises. Measured on four codebases, taking it as the contract
  flagged 485 children and none was a mistake.
- **Not a use from outside.** A caller holding some object of the family picks
  the object as well as the use; only `$self->m` in the parent binds every
  child by construction. A call at that site still reads as the union of what
  can run (`versions_below`), so nothing here changes a type.

## How it is asked

The needs are never extracted. For each class of the open file and each class
above it, `own_uses` lists what the parent's code does to a value that came
from `$self->m`, and each use is asked twice through the ordinary registry
query: once with the child as the receiver, once with the parent
(`ReducerQuery::with_receiver`). The use breaks when the child's value dies on
it and the parent's own does not.

Reading the parent's body again, rather than a list of needs, is what makes
guards work: `ref $out eq 'ARRAY' ? … : …`, `return unless $out`, a rebind, an
early exit and the lexical hints of the parent's file all apply
to the child's value because they are the same witnesses.

- A use as a reference dies on the arms `InferredType::admitted` turns away;
  an open value claims nothing. Every arm: *returns*; some: *may return*.
- A method call dies on a reference nothing blessed and on a plain number
  (`FileAnalysis::method_verdict`, `docs/adr/argument-needs.md`).
- A method call or a code call dies on undef. An undef finding is a hint,
  since a bare `return` is also how Perl says "no"; the rest are warnings.
- A parent that calls a method it does not define keeps its own
  `unresolved-method` warning; the check says nothing about it.

## Who owes it

- A child that replaces the calling method runs none of its uses.
- Roles are parents (`with 'R'`).
- A class that defines neither side but inherits the caller from one parent
  and the provider from another (a diamond, two roles) is where the two meet,
  so the finding is on that class's name. The pairing follows the order method
  resolution walks parents in, depth first. A class whose parent already pairs them says nothing: it is
  the parent's finding.

## Cost

The check runs per open file, over the classes it declares. It keeps nothing
between runs. Each method name a parent calls is resolved once from the class and
once from the parent, and only the names the two answer differently are read
further, so the cost follows the overrides, not the size of the parents.
A warm `--check` with the option on takes Conch from 2.3 s to 2.5 s and leaves
Bugzilla's 6.7 s where it was, for up to 60 MB more at the peak (2026-12-23,
three runs each).
The two asks per use go through the answer memo like any hover.

## What it finds

Conch, Bugzilla and Znuny (2026-12-23): 8,501 uses in parents, 211 of them
answered by a child's own version, no finding. 2,500 CPAN modules: 10,548 uses,
359 asked, three findings, none a mistake: the asked-first and empty-list limits below. So
in released code it is quiet; it is for the class being written.

## Not covered

- PHP and Python. Their diagnostics carry none of the value lints this one
  belongs with, and what dies differs (PHP reads an index off a number with a
  warning, and stops at a method call on null). Their `$this` / `self` states
  itself as the receiver rather than as a variable, so `own_object` finds none.
- A use the parent makes only after asking the object something else
  (`$self->_has_parent && $self->parent->go`), where the child answers no: it is
  flagged though it never runs. Which conditions a use runs under is not a
  stored fact (`TODO(own-question-guards)`, `dies_on`).
- A passed `if (@$list)` does not yet say the list has something in it, so a
  child that returns `[]` is told `$list->[-1]` is undef there.
- A class that asks for C3 (`use mro 'c3'`): the whole engine resolves methods
  depth first, so its pairings can differ from what runs.

- A result rebuilt before its use (`my $r = $self->m || {}`) and one handed on
  as an argument.
- A caller reached through `SUPER::`.
- A value that is no object but not undef (`$self->m->go` where `m` returns a
  number or an unblessed reference).
