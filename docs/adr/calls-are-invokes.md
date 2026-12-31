# A call's value is an `Invoke`

## Context

A call's value is what its callee returns for its receiver and arguments.
The bag states that as one payload, `WitnessPayload::Invoke { callee,
receiver, args }`, on the call's own attachment. Every operand is an
attachment the registry materializes under the query that holds the index,
so the callee is chosen at query time, never fixed when the file was built.

## Decision: one call shape, four callees

`Callee` names what is called:

- `Method { name, lookup, constructs }`: a named method, looked up on the
  receiver's class, the writer's parents (`SUPER::`), or a named class.
  `->next::method` and `->maybe::next::method` are the method the enclosing
  named sub is, looked up on the class after the writer. The object's class
  decides which that is: a diamond below may put a sibling first. Its type is
  read from the writer's parents, as the rest of method resolution is depth
  first, and how it ends is left unsaid. `TODO(next-method-siblings)`: once a
  class's method order is C3 where it asks for it, join every class a known
  object of a class below puts next. `next::can` and `Class->can('m')` give a
  code reference nothing types yet.
- `Value(att)`: whatever callable `att` holds (`$cb->(…)`).
- `Construct { lookup }`: a construction, an instance of the class `lookup`
  names. It runs that class's constructor, which the site never spells.
- `Function { name, local, member_of }`: a free name. `local` is the
  in-file definition the producer resolved the name to, a class named as a
  callable included (a functional cast or constructor). `None` sends the
  lookup across files. `member_of` is the class whose body the call is
  written in, where the language elides the receiver: a member of that
  class, its own or inherited and in any file, answers first, with the
  class as the receiver. A method is never `local`; it is reached only
  through `member_of`.

The producer resolves the local half because it holds the symbol table, and
a cross-file chase into a file whose symbols are evicted still finds the
edge in that file's bag (rule #11). The cross-file half is one ladder,
`ReducerRegistry::free_name_cross_file`: a module exporting the name,
then a pack's linkage-visible definitions gated by include-closure
reachability. `query_sub_return_type` walks the same ladder for a bare
name, so a call and a name probe cannot disagree. The ladder shares the
query's `QueryState`, so a call chain that crosses back into a file already
on the path stops at the cycle guard, and one that reaches the same name's
fan-out again from another file stops at the bag-free fan-out node
(`docs/adr/resolution-session.md`).

A bake has no index, so an unresolved `Function` is an exit no conclusion
key can name. The bake records it and poisons, and the file's answer for
that chase is decoded at query time.

## Decision: arguments are operands, and arity is read from them

`args` lists `CallArg::One(att)` per written argument and `CallArg::Spread`
for one that flattens to any number of values. The registry materializes
each `One` into the positional types `ReturnExpr::Arg(n)` substitutes, and
the call's arity is exact only when no argument spreads. `args: None` means
the arguments were not walked, so there is no arity and there are no
argument types.

A pack's document says what an argument list holds. `@arity.args` is the
list, captured in the same match as the callee, and `@arity.arg` each argument,
its own pattern: `(argument_list (_) @arity.arg) @arity.args`. A callable's
parameter list is `@arity.sig`, and each parameter in it is `@arity.required`,
`@arity.optional` (it has a default) or `@arity.variadic` (it takes any number
of values, and counts none). A list's items are the tags in its subtree, less
those of a list of the same tag nested in it (a call in an argument, a
callback's parameters); the argument pattern tags every list so a nested one
always holds its own. `@arity.spread` marks the children that spread (`*xs`,
`**kw`, `args...`).

Items are separate patterns, not a quantified group in the list's match: a
group's repetitions must be adjacent siblings, so every separator and comment
between two items would have to be listed to keep it going. A wildcard item
still matches the grammar's extras; the extractor drops any capture on an
extra, whatever the pattern.

Perl states every call that runs a sub this way, wherever it is written
(`state_every_call`): `save($row);` as a statement of its own as much as
`my $ok = save($row);`. A check on what a call passes would otherwise see only
the calls whose answer something reads. A builtin's call runs no sub and is
left out.

A `use` line that lists a builtin's name (`use File::stat 'stat'`, `use
overload 'int' => …`) may have put a sub in its place, and only the module
says. Such a call states the module's sub with the builtin's name beside it
(`Callee::Package { over }`). A read asks the index (`module_has_callable`):
the sub answers where the module has one, Perl's own function where the module
is held and has none, and nothing where no file of it is held.

## Current state

- Pack free calls (`@ref.call` beside `@expr.call`) mint `Function`. A
  qualified pack call (`@ref.call` named by its `@ref.spelled`) mints
  no call value yet outside a use-map.
- Under a use-map a free function is its namespace's identity
  (`docs/adr/class-identity.md`, "A free name is its identity too"): a
  qualified spelling (`@ref.call` under `@ref.spelled`, php's `\Lib\f()`)
  resolves like a class spelling, a `use function` row binds its leaf,
  and a bare name walks `UseMap::free_name_ladder` — the namespace in
  force's function, then the global one. The call's ref is pinned to the
  first rung the file declares and `local` is that declaration; across
  files each rung is looked up by its identity, and a call whose identity
  nothing declares widens to its leaf out loud. A free constant
  (`@ref.constant`) walks the same ladder in its own table; a read of one
  the file does not declare is a `FreeValue` the registry looks up across
  files on that ladder, asking the declaration what it holds
  (`FreeAsk::Holds`) where a call asks what it returns.
- A body elides its receiver where the document marks its scope
  `@scope.sub.implicit_receiver` and the body belongs to a method. There a
  bare call carries `member_of`, and a bare read the file can't resolve to
  a local projects the class's slot (`ValueHop` on `TypeName(class)`),
  pushed after the read's own `Variable` edge so a name no member answers
  keeps that edge's value. A body that runs on no object (a `static`
  member function's) reads no bare INSTANCE member this file declares; its
  static members and sibling calls still answer. Navigation still binds
  only members this file declares (`TODO(implicit-receiver-nav)`).
- A pack call whose callee is an expression (`@expr.callee` beside
  `@expr.call`: php's `$f()` and `($o->cb)()`, python's `h['a']()`) mints
  `Value` on that expression, as Perl's `$cb->()` does. Where one name
  table holds functions and variables (python, C++), a bare callee token is
  a variable read too, and the call runs what the variable holds, unless
  the variable is the file's own and the file declares a function of that
  name. A named function read as a value (python's `g = mk`) holds no
  callable yet, nor does a C++ lambda (`TODO(callable-values)`).
- A value that is an object is called through the method its language names
  (`NameSpellings::called_object`: php's `__invoke`, python's `__call__`),
  dispatched on the object like any member call. Perl names no one method:
  `use overload '&{}'` says the sub class by class, which is not read.
- A value that names a callable is called as what it names
  (`registry/named_callable.rs`), in a language where names are callable
  (`NameSpellings::called_name`, php): `'App\mk'` the function,
  `'Dog::make'` the static method, `[$dog, 'bark']` and `[Dog::class,
  'make']` the method on the first. The text is the value's own
  (`Value::Text`), so a name passed as an argument is looked up where it
  is known. `$o->$m()` and `A::$m()` are `Held`, as Perl's `$o->$m` is.
- A call taken as a callable (php's `f(...)`, `$o->m(...)`, `A::m(...)`) is
  the closure `fn(...$args) => f(...$args)`: `@def.anon` on the call's own
  node makes the node's value the closure, the `Invoke` is the arm that
  closure returns, and the `...` holds every argument it is called with.
- A pack member call (`@ref.member.call` beside `@expr.call`) mints
  `Method` with `Lookup::Receiver` on the receiver's own `Expr`, so a chain
  (`w.get().spin()`) hops through each receiver's value. The dispatch
  class is the receiver's `class_name()`, which is a template's BASE: an
  explicit specialization (`Box<bool>`) answers the primary's return here.
  `expr_type_whole`'s member-chain arm still asks first, and it walks
  the specializations, so a cursor on the chain sees the specialization;
  a variable the chain flows into sees the primary.
- A receiver token that names a class has that class as its value
  (`Expr(token) → ClassName`), and a call on it dispatches there with
  `Lookup::Named`. The document says which tokens: `@receiver.class` on a
  class spelling (php's `Foo::m()`), resolved through the use-map at the
  site, and `@receiver.enclosing` on a token naming the class whose method
  it is written in (php's `self::`): the class of the nearest named
  callable around the token, so a closure in a method reads the method's
  class and a free function's body names none. `@receiver.called` is the
  late-bound token (php's `$this`, `static::`, `new static`): the class
  the call running the method is made on, the same class where no call
  says. Its value is `ReturnExpr::ReceiverOr(class)`, Perl's `$self`
  shape, and the registry threads each call's receiver into the callee's
  body (`ReturnExprReducer`), so an inherited `static::m()` dispatches on
  the subclass and `return new static` is an instance of it. `new $c` on a value of
  several classes makes one of each, as a method call on it runs each (`dispatch_on_each`).
  `@receiver.super` names the parent the writing class's `@parent.super`
  edge marks (php's `parent`, its `extends`: never an interface or a
  trait), and `@receiver.declared` the class the same token anchors (php's
  anonymous `class`). A call whose receiver token the document marks
  `@member.forward` (php's `self::m()` and `parent::m()`) forwards: it is
  `Method { lookup: Named(class) }`, the class the token names, with the
  calling method's own receiver place (`Binding::Receiver`) as its
  receiver, the shape of Perl's `$self->Base::m()`. That place holds
  `ReceiverOr` of its method's class, stated at the method once a call
  forwards it, so a `static` in `m` is still the class the outer call was
  made on (`Kid::viaParent()` → `parent::make()` → `new static` is a
  `Kid`), and the writing class where no call says. The token keeps its
  own value and its navigation: `self::X`, `parent::$x` and goto-def on
  `parent::m` still read the class it names. An operand that is a storage
  location, like that place, is read at the call that reads it, not at the
  point an outer query asks from.
- A construction (`@expr.construct`, php's `new Foo(…)`) is
  `Construct { lookup }` on its `@member.recv`: its value is an instance
  of the class the lookup names, whatever the constructor declares. A
  receiver token that names a class (`Foo`, `self`, `parent`) is a
  `Named` lookup; `new $cls` dispatches on the variable's value, so
  `$cls = Foo::class; new $cls` is a `Foo`. The constructor it runs is the
  member flagged `CONSTRUCTOR` (`@mark.constructor`) in that class's MRO,
  local or cross-file (`resolve_constructor_in_ancestors`), asked by role
  (`MemberKey::Constructor`), never by a name. The site's reference is a
  `MethodCall` with `constructs: true` on the receiver token. The stamp
  that freezes the class it dispatches on (`stamp_method_call_targets`)
  also keys it by that class, so the key is decided where the receiver's
  value settles: `new $cls` keys by the class `$cls` holds, and a class
  token by the identity it spells, the same key as the class's own
  `PackageRef` there, so it adds no ref row. The language states that its constructions key
  by class (`LanguageConventions::construction`, `ConstructionKey::Class`), so a
  constructor's references retrieve under its class and every class
  inheriting it (`TargetRef::retrieval_keys`, from the in-memory class
  graph) and match a site whose class's constructor walk reaches it; Perl
  calls `new` by name and retrieves under the name alone. The companion is a cursor companion, so the token
  navigates to the class, and never rewritable, since it spells the
  class, so a rename of the constructor refuses. A receiver that settles
  to several classes, or to one only the index knows, keeps the token's
  spelling as its key, so no constructor retrieves it
  (`TODO(construction-union-retrieval)`). Python's `Foo()` and C++'s
  `Foo(x)` are a `Function` whose `constructs` names the class: a class
  that answers the call answers with an instance of itself. Python also
  keys its constructions by class, but mints no companion: whether a call
  names a class is known only at query time (the class may live in another
  file), so the matcher admits, for a constructor target, a call whose
  name resolves to a class
  (`class_named_by_call`) whose constructor walk reaches it. Such a site
  is never rewritable either. An imported name (`@ref.import`, python's
  `from m import Foo`) is a `FunctionCall` reference to the def it names,
  pinned like a call, that the extractor marks `Ref::import_name`: it
  calls nothing, so it constructs nothing. C++ keys by constructor until a constructor
  walk stops at the declaring class (`TODO(construction-navigation)`).
- A class literal (`@expr.class`, php's `Foo::class`) is an edge to its
  `@receiver.*` token's value, the class.
- A pack callable's declared return (`@rettype`) is its `Symbol`'s value,
  so every `Invoke` that resolves to it carries that type and a chain types
  hop by hop. The spelling is read like a parameter's declared type (the
  pack's `annot_type`, then the use-map at the return's site). A
  `WrittenType` may name a class by where it is written, alone or as an arm
  (`?static`, `static|false`, `self&Countable`), and `RelativeClass` says
  which: the class it is written in (php's `self`), the class the call is
  made on (`static`: a callable declaring it returns
  `ReceiverOr(that class)`), or the class the `@parent.super` edge names
  (`parent`). A callable that declares no return returns what
  its body returns (`@expr.return.value`), each site an arm of the nearest
  callable around it, so a closure's `return` is the closure's. A site
  marked `@expr.return.class` (a `yield`) makes that same nearest callable
  return the class its pattern's `#set! return.class` names (php's
  `Generator`, python's `typing.Generator`), whatever its `return` says:
  it lands as the callable's value before the arms are read, so the arms
  type nothing, and a declared return that types the callable still
  answers first. A lambda is a callable of its own, so its `yield` never
  makes the def around it a generator.
  TODO(generator-elements): the generator is the bare class; what it
  yields (`foreach` over it) is not yet its element type.
- A receiver is typed by the value at its exact span. Every call states
  one at its whole span (Perl's builder and the packs' `@expr.call` alike),
  so under `f()->a->b` the receiver of `b` is `f()->a`, never `f`, the
  innermost call at its start. That value (`expr_type_whole`) is the one a
  variable the receiver was stored in edges to, so `f($x)->m` and
  `my $y = f($x); $y->m` are one question; no reader looks a call up by its
  name instead, which would lose its arguments.
- Perl's free calls mint `Function` too. The walk resolves a callee defined
  above the call; `resolve_forward_expr_witnesses` resolves one defined
  below it, and only a name still unresolved after that goes to the
  exporters. A qualified call that names another package (`Other::f()`)
  and a builtin mint no call value: the exporter lookup asks by bare name,
  and a builtin is not a sub.
- A keyword argument (python's `f(x=1)`, php's `f(x: 1)`) is a positional
  `One` in its written place; nothing yet binds it by name.
- A function-like macro whose return is its n-th argument keeps its
  call-site edge to that argument's own `Expr` (`docs/adr/macro-handling.md`),
  which carries more than the argument's type.
- `Ref::arg_count` stays the navigation lanes' arity source and counts every
  argument, spreads included.

## A callable known by its type alone

`@param Closure(int): Dog $make` names a callable with no body to read.
`CodeRef::return_edge` says where a callable's return is read: `Returns::At` its
body, or `Returns::Stated` a `Signature`, which lists what the type says it
takes and returns. A call of the second gives the stated return.

A type that names a class (`Closure(int): Dog`) is an object of it
(`CallableForm::on`), so a member access looks there; `callable(int): Dog` may be
a function's name in a string and is of no class. Beside a native `Closure` or
`callable` the comment is the more exact of the two and stands
(`docs/adr/declared-bounds.md`).

Left open:

- A closure written as a value (`fn() => 1`) is of no class, so `->bindTo()` on
  one finds nothing (`TODO(callable-classes)`).
- C++'s `std::function<Dog(int)>` is read as a class with type arguments.

## A method something else runs in the place of

`around make => sub { my ($orig, $self) = @_; … }` makes a call of `make` run
the sub, which is handed `make` as it was. A class may wrap a method it
declares, one it inherits, or one a role it composes wraps, and a role's
wrapper runs for every class composing it. So what a call runs is a fact about
a class and a name, asked at the read:

- **What the file says.** The plugin that knows the keyword emits
  `WrapMethod`. Each wrapper is a callable of the package it is written in,
  under a name no code can call (`conventions::wrapper_name`), so the symbol
  tables, the index, the stored rows and the Surface carry it as they carry
  any sub. Nothing parses that name: a reader builds it and looks it up.
- **What a class runs.** `registry::wrappers_of(class, name)` lists the
  callables from the outermost in: the class's own, last written first, then
  its roles', then its parents', down to the class that declares the method.
- **What a call answers.** `Member { Returns }` stays the method as declared.
  `Member { Beneath(n) }` is what calling it yields with `n` wrappers off, and
  a call of a wrapped method asks `Beneath(0)`. `$orig` is a code reference to `Beneath(n + 1)`
  of the class asked, so its answer differs per class with no copy of the
  role, and holds in any file.

- **Who has to remember it: nobody.** The lookup is a type, `Called`
  (`model/witnesses/called.rs`). A question carries a call's arguments or
  their count only when it is built from one (`ReducerQuery::of_call`,
  `ReducerQuery::calling`), so a new call shape that skips the wrappers does
  not compile. A reader of what one body gives says so, `Called::unwrapped`.
  How a call ends is asked of a `Called` too, which says nothing for a wrapped
  one.
- **Imports.** A class has an imported sub as its module installed it, so the
  import hop of the class ladder is a lookup of its own: `\&made` and
  `User->made` run the wrapped sub.

A name nobody wraps costs one lookup in the file's symbols and one in the
index.

Left open:

- `TODO(wrapper-order)`: a class that writes its own `around` above its `with`
  is read as if the `with` came first.
- `TODO(wrapped-ends)`: how a call of a wrapped method ends is unsaid, so a
  wrapper that always dies raises no `never-runs`.
- The wrappers one package gives one name in several files: the first file's
  are read.
