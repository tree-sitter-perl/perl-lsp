# ADR: Brands — plugin-owned marks that ride a value

A plugin sometimes knows a fact about a VALUE that has to follow it
wherever the value goes. Mojolicious routes are the motivating case:
children inherit their parent's `->to(...)` defaults, and most `->to`
calls in a real app (crm) are partial:

```perl
my $alerts_r = $r->any('/alerts')->to('alerts#');  # controller default = 'alerts'
$alerts_r->get('/')->to('#list');                  # action='list', controller INHERITED
my $crud = $alerts_r->under('/:type')->to('#get_alert');
$crud->get('/settings')->to('#read_settings');     # controller still 'alerts'
```

The missing half of a partial target is set by an ancestor route and
inherited down a graph of route values linked by method chains,
assignments and `under` nesting. Core knows nothing about routes; the
mechanism is general, and routes are its first consumer.

## Decision: marks ride the type

```rust
InferredType::Branded { base: Box<InferredType>, marks: Vec<Mark> }
pub struct Mark { ns: String, key: String, value: String }
```

- `base` is what the value IS. `class_name()` and every display / dispatch
  projection read through it, so a brand never changes where a method
  dispatches.
- `marks` are opaque to core. `ns` is the owning plugin's id, so two
  plugins never collide. `InferredType::branded` is the one constructor:
  marks stay sorted, a branded base merges, and no marks is the plain base.
- Because the type already rides every edge in the bag (assignment,
  `Invoke` receivers, implicit returns), the marks ride them too. There is
  no side table and no brand id to keep cache-stable: the marks ARE the
  value, content-addressed.

## Producing marks

A plugin emits `EmitAction::Brand { at, on_class, set, drop }` for the
expression spanning `at`: a method call, a sub call, a constructor. The
builder records it as a `BrandOverlay` witness on that `Expr(at)`, the
attachment every reader of the expression's value enters at. The registry
applies overlays after reduction (`apply_brand_overlays`): whatever the
attachment answers, with `set` laid over the plugin's marks and `drop`
removed. An overlay applies only when the value is an `on_class` instance,
because the plugin matched the expression by its shape alone.

The overlay is a producer fact: the plugin parsed the call's literals at
walk time and needs no inherited state.

## Carrying marks

A method passes its receiver's marks on by returning its receiver. Plugin
overrides can declare a `ReturnExpr` for that (`OverrideReturn::Expr`):
mojo-routes declares every Route verb `ReceiverOr(ClassName(Route))`, so
`$branded->get(...)` comes out carrying the same marks, and the
receiver-less lite `under(...)` still types as a Route. A method that
returns something else drops the marks, which is right: it is a different
value.

The router (`Mojolicious::Routes`) is the unbranded root, so its verbs keep
returning a plain Route.

## Reading marks

Marks are read at query time, never while building: a value's marks may
ride in from another file, so only a query with the index in hand sees
them. Two reads exist, both naming a VALUE rather than its content:

- `MethodCallRef.receiver: Mark { at, key }`: the call's receiver is the
  plugin's `key` mark on the value at `at`, resolved like a bridged token
  once read (`Invocant::Marked`). mojo-routes names each route's action
  this way, reading `controller_class` off the route's own `->to(...)`
  value.
- `Handler.qualifier { at, key, sep }`: the handler's name is qualified by
  the mark (`HandlerQualifier`). A route's Handler is named by its action
  and qualified by the `controller` mark, so `url_for('users#list')`
  (a `DispatchCall` with qualifier `users`) reaches it only when that
  value reads `users`. Every handler lookup asks
  `FileAnalysis::handler_answers` with a `HandlerKey`.

A mark can also be inherited without a call: a `MarksFrom { ns, on_class,
from }` witness lays the marks the value at `from` carries over this
attachment's value. The lite topic DSL is the one producer: each verb call
inherits the base value a `SetRouteBase` named, in document order, a base
set inside a `group { … }` restored when the group closes
(`Builder::link_topic_route_bases`).

## Joins and the fold

- Subsumption: a branded value subsumes a narrowing whose marks it carries,
  so a re-derivation with fewer marks never clobbers an accumulated brand.
- `FrameworkAwareTypeFold` lets a branded instance dominate a bare
  `ClassName` of the same class.
- The fold's snapshot compares unbranded values: marks are a value's, not a
  sub's return contract.
- Joins compare whole types, so two arms whose marks disagree do not agree
  at all (`BranchArmFold` answers nothing), exactly as two different classes
  don't. With two branding plugins that is too strict: arms that agree on
  one plugin's marks lose them when another's disagree. The refinement
  (`TODO(brand-join)` in `BranchArmFold`) agrees on the base and keeps the
  marks the arms share, per namespace.

## Limits

- **Values in types.** Marks are literal strings riding a type. When the
  value lane lands they should become value edges; the carrier stays.
- **Cost.** The receiver key in both memos is the full type, so each
  distinct brand on a receiver is a distinct callee question. Route apps
  have a handful of controllers; a plugin branding with per-site values
  would multiply callee evaluations.
- **The param boundary stays dark.** crm roots its routes from
  `my $r = $conf->{root}`, an untyped hash element of a parameter, so the
  chain never starts there. That is the general untyped-param boundary
  (`docs/open-problems.md`), not a brand problem.
- **One global namespace.** A resolved partial route is keyed per declaring
  package, not per app instance, like the helper app surface. Per-object
  scoping is the parked instance-brand work (`docs/prompt-graph-walking.md`),
  which is birth-site provenance, not marks.
