# ADR: A call leaves something in a by-reference argument

```php
function pick(array $from, &$found) { $found = new Dog; return true; }

pick($all, $dog);
$dog->bark();          // $dog is a Dog
```

A parameter taken by reference (`&$found`) is the caller's variable under
another name. What the callee leaves in it is what the caller's variable
holds from the end of the call on.

## A callable of its own

What a function returns is already asked and answered across files, by class
and by namespace, with the call's arguments and through parents. What it
leaves in a parameter is the same kind of question, so it is asked the same
way: beside each callable, the extractor declares one hidden callable per
by-reference parameter, whose return is what the parameter holds when the
callable is done (`conventions::left_name`, `SkeletonAnalysis::declare_left`).
A parameter that can be passed by place and by name has one for each. No code
can write such a name (`UNSPELLED`), and nothing lists it.

What the hidden callable returns, first one that applies:

1. `@param-out Dog $found`. A docblock that says `mixed`, or no type, says it
   may be anything.
2. The body, where there is one: the join of the parameter at each `return`
   and at the end (`JoinRole::Left`). The parameters are bound under the
   hidden callable too, so a body that leaves an argument, or a method of
   one, gives this call's.
3. Neither (an interface's method): anything.

The mark that a parameter is by reference is the query document's
(`@arity.by_ref`). PHP's is the only one that has it.
TODO(cpp-by-reference): C++ `T&`.

## The call

A variable passed to a call is written at the call's end, with two answers on
that write: the argument as passed, then the hidden callable's return. The
last answer stands, and where nothing answers the one before it does
(`ExprReturn`). So a by-value parameter leaves the variable as it was, and
the build never has to know which it is. Where the variable is shared
between bodies (a `global`), the other bodies read the hidden callable's
answer alone (`Extraction::HeldOr`, `docs/adr/cfg-tier.md` §Later-running
bodies).

Two calls that pass a variable write nothing to it:

- `$x = f($x)`: the store lands where the call ends, so nothing reads what the
  call left. Two writes at one point would let the first show through while
  the second is not known yet.
- `fn() => f($x)` and `function () use ($x) { f($x); }`: the body took a copy
  (`write_lookup_chain`).

A variable nothing else in its function declares is declared by the first call
it is passed to (`@def.passed`, `defs::unify_assigned`): `$m` in
`preg_match($re, $s, $m)` is that function's own, with a place to jump to.

Every call that passes a variable asks, and nearly none passes one by
reference. The index files the hidden names like any name
(`FileAnalysis::is_filed_by_name`), so a call whose hidden name no file has
is answered before its receiver or arguments are typed (`Callee::beside`,
`nobodys` in `model/witnesses/registry.rs`). A row stored for other files
can't know what they declare, and keeps the question.

## PHP's own functions

The vendored declarations have no bodies. `scripts/vendor-php-builtins.php`
writes `@phpstan-param-out` for each by-reference parameter from its declared
type, without its null (`str_replace` leaves a number in its count), and
`scripts/php-builtin-docs.php` says it where the declaration is too broad
(`natsort` leaves the array it was passed).

## What is not followed

- A property or an element as the argument (`sort($this->list)`), a spread
  (`f(...$all)`), and a by-reference `&...$rest` (`sscanf`).
  TODO(by-reference-places).
- A callable in a variable (`$f($x)`).
- A receiver nothing types: `$x` stays as it was.
