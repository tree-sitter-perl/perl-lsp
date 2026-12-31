; Python language pack — same capture vocabulary, same driver, same
; engine. ~40 lines for outline + lexical typing through the
; production witness bag.

; A class is filed under its home — the class whose scope it is written
; in (`pkg.mod.Outer.Inner`), else its module; its body's members file
; under the class's identity. `@scope.direct` is Python's class-scope rule:
; the body's names, nested classes included, are in force for the code
; written directly in it, so a method of the class, or a class nested in
; it, looks a bare name up past the class.
(class_definition
  name: (identifier) @def.class.name @context.class) @def.class @scope.direct

; A def's header runs where the def is written: a class's base list, a
; function's parameter annotations and defaults and its `-> T` are code of
; the scope around the def, so a method's `x: Inner = Inner()` names the
; class body's `Inner`. The parameter names still bind in the function.
(class_definition superclasses: (argument_list) @scope.header)
(function_definition parameters: (parameters) @scope.header)
(function_definition return_type: (type) @scope.header)

; inheritance: `class Dog(Animal):` → Dog parent Animal (one @parent per
; base; member completion + method resolution walk the ancestors). The
; written spelling resolves through the file's imports to the parent's
; identity, and is a class reference — a dotted one by its whole spelling,
; rewriting only its last name. A generic base (`CallbackDict[str, Any]`)
; is the class it subscripts.
(class_definition
  name: (identifier) @def.class.name
  superclasses: (argument_list
    [(identifier) @parent @ref.type
     (attribute attribute: (identifier) @ref.type) @parent @ref.spelled
     (subscript
       value: [(identifier) @parent @ref.type
               (attribute attribute: (identifier) @ref.type) @parent @ref.spelled])]))

; `-> NoReturn` / `-> Never` (bare or through `typing.`) says a call
; never comes back; how it leaves is the body's business.
(function_definition
  name: (identifier) @ends.never
  return_type: (type [(identifier) @_never (attribute attribute: (identifier) @_never)])
  (#any-of? @_never "NoReturn" "Never"))

; A def's `-> T` is its declared return; without one, what it returns is.
(function_definition
  name: (identifier) @def.sub.name
  return_type: (type)? @rettype) @def.sub

; A leading underscore says a name is its module's or class's own business;
; double underscores on both sides name what the runtime calls (`__eq__`).
((function_definition name: (identifier) @mark.internal)
 (#match? @mark.internal "^_")
 (#not-match? @mark.internal "^__.*__$"))
((class_definition
  body: (block
    (expression_statement
      (assignment left: (identifier) @mark.internal))))
 (#match? @mark.internal "^_")
 (#not-match? @mark.internal "^__.*__$"))
((function_definition name: (identifier) @mark.hook)
 (#match? @mark.hook "^__.+__$"))

; The method calling the class runs; its name belongs to the language.
((class_definition
  body: (block
    [(function_definition name: (identifier) @mark.constructor)
     (decorated_definition
       definition: (function_definition name: (identifier) @mark.constructor))]))
 (#eq? @mark.constructor "__init__"))

; A class the standard library builds from its annotated fields has the
; constructor it writes: `@dataclass` an `__init__`, a `NamedTuple` base a
; `__new__`, a `TypedDict` base the dict's `__init__`. Each takes the
; fields as its keys (below), so `A(timeout=1)` passes the field.
; The constructor is declared at the class's name, which writes it.
; TODO(dataclass-framework-family): attrs (`@attr.s`, `@define`) and
; pydantic (`BaseModel`) build the same constructor; they are frameworks,
; so their vocabulary is a plugin's data document once pack plugins land.
((decorated_definition
   (decorator [(identifier) @_gen
               (attribute attribute: (identifier) @_gen)
               (call function: [(identifier) @_gen (attribute attribute: (identifier) @_gen)])])) @tag.dataclass
 (#eq? @_gen "dataclass"))
((decorated_definition
   definition: (class_definition
     name: (identifier) @def.method @def.method.anchor @mark.constructor)) @_decorated
 (#tagged? @_decorated "dataclass")
 (#set! def.name "__init__"))
((class_definition
   name: (identifier) @def.method @def.method.anchor @mark.constructor
   superclasses: (argument_list [(identifier) @_gen (attribute attribute: (identifier) @_gen)]))
 (#eq? @_gen "NamedTuple")
 (#set! def.name "__new__"))
((class_definition
   name: (identifier) @def.method @def.method.anchor @mark.constructor
   superclasses: (argument_list [(identifier) @_gen (attribute attribute: (identifier) @_gen)]))
 (#eq? @_gen "TypedDict")
 (#set! def.name "__init__"))

; Such a class's annotated field is a key its constructor takes, declared
; with the field by the one token; a `ClassVar` is the class's own, no
; field.
; TODO(dataclass-inherited-fields): a dataclass subclass's `__init__` also
; takes each dataclass ancestor's fields, ancestors first; a construction's
; owners should include every ancestor's generated constructor input.
((decorated_definition
   definition: (class_definition
     body: (block
       (expression_statement
         (assignment left: (identifier) @def.input.name type: (type) @_ty) @def.input @def.pair)))) @_decorated
 (#tagged? @_decorated "dataclass")
 (#not-match? @_ty "^(typing[.])?ClassVar"))
((class_definition
   superclasses: (argument_list [(identifier) @_gen (attribute attribute: (identifier) @_gen)])
   body: (block
     (expression_statement
       (assignment left: (identifier) @def.input.name type: (type) @_ty) @def.input @def.pair)))
 (#any-of? @_gen "NamedTuple" "TypedDict")
 (#not-match? @_ty "^(typing[.])?ClassVar"))

; `@scope.sub`: params/locals are sub-body content — shielded from the
; outline and the class-content lane (a method local carries the sticky
; class package; the Sub boundary is what marks it a local, not a member).
(function_definition) @scope.sub
; A lambda is a callable too: what it yields is its own.
(lambda) @scope.sub
; …and a value: the value is the callable.
(lambda) @def.anon
; A comprehension runs in a function of its own: its loop variables are its
; locals, in force from its first token (the element is written before the
; `for` that binds it), and never the names of the code around it.
[(list_comprehension) (set_comprehension) (dictionary_comprehension) (generator_expression)] @scope.sub
(for_in_clause
  left: (identifier) @flow.rebind
  right: (_) @flow.element_or_key)
(for_in_clause
  left: [(pattern_list) (tuple_pattern) (list_pattern)] @flow.unpack
  right: (_) @flow.element_or_key)
(for_in_clause
  left: (identifier) @def.assigned.name @def.assigned)

; `nonlocal x` makes the function's `x` the variable of the function
; around it; `global x` makes it the module's.
(nonlocal_statement (identifier) @closure.capture.ref)
(global_statement (identifier) @closure.capture.global)

; A name a class body binds — `count = 0`, `a: int`, `b: int = 5` — is two
; things from one token: a data member of the class (`Counter.count`) and a
; name in the class scope (code written directly in the body reads it
; bare). The match declares the two as one (`@def.pair`), so a rename of
; either rewrites both. Its value is the assignment's flow target below,
; typed by an annotation where there is one.
(class_definition
  body: (block
    (expression_statement
      (assignment
        left: (identifier) @def.field.name @def.var.name @def.pair) @def.field @def.var)))

; A class-body binding with a value is the class's own attribute, read
; through the class itself; a bare annotation declares an instance's.
(class_definition
  body: (block
    (expression_statement
      (assignment left: (identifier) @mark.static right: (_)))))

; `self.attr = ...` → an instance slot of the class the receiver is typed
; as (`self`, or an annotated `other: Counter`), declared by a write only
; when neither the class nor an ancestor declares the name already. THE
; dominant Python member idiom — without it `obj.` offers no data
; attributes. It is no bare name anywhere; a later write, or one through an
; untyped receiver, is a use of it.
(assignment
  left: (attribute
    object: (identifier) @def.slot.receiver
    attribute: (identifier) @def.slot.name) @def.slot)
[(pattern_list (attribute object: (identifier) @def.slot.receiver attribute: (identifier) @def.slot.name) @def.slot)
 (tuple_pattern (attribute object: (identifier) @def.slot.receiver attribute: (identifier) @def.slot.name) @def.slot)
 (list_pattern (attribute object: (identifier) @def.slot.receiver attribute: (identifier) @def.slot.name) @def.slot)]

; An assignment writes the place its left side denotes, whatever that is; a
; compound one writes it too, with a value it does not name.
(assignment
  left: (_) @flow.place
  right: (_) @flow.source) @flow.assign
(augmented_assignment left: (_) @flow.place)

; An augmented assignment and a `del` leave what they name without the
; value a guard proved, whatever it is: a name rebinds to the operator's
; result, or a `del` unbinds it; a member is written, and an element taken
; out of its container.
(augmented_assignment
  left: [(identifier) @flow.rebind (attribute) @flow.place (subscript) @flow.place])
(delete_statement [(identifier) @flow.unbind (attribute) @flow.place (subscript) @flow.place @flow.remove])
(delete_statement
  (expression_list [(identifier) @flow.unbind (attribute) @flow.place (subscript) @flow.place @flow.remove]))

; `except E as e` binds an instance of what it catches, and unbinds the
; name once its handler ends.
; TODO(except-tuple-binds): `except (E, F) as e` binds an `E | F`; today
; the name is bound to nothing typed.
(except_clause
  value: (as_pattern . [(identifier) (attribute)] @type.annot
    alias: (as_pattern_target (identifier) @flow.target)))
(except_clause
  value: (as_pattern alias: (as_pattern_target (identifier) @flow.unbind))) @flow.lasts

(parameters
  (identifier) @def.var.name @def.var)
(parameters
  [(list_splat_pattern (identifier) @def.var.name)
   (dictionary_splat_pattern (identifier) @def.var.name)] @def.var)
(lambda_parameters
  (identifier) @def.var.name @def.var)
(lambda_parameters
  [(list_splat_pattern (identifier) @def.var.name)
   (dictionary_splat_pattern (identifier) @def.var.name)] @def.var)
(typed_parameter . (identifier) @def.var.name @def.var)
(default_parameter name: (identifier) @def.var.name @def.var)
(typed_default_parameter name: (identifier) @def.var.name @def.var)
; A `def`'s parameter is also the key a call may pass it by (`f(a=1)`):
; the one token declares the name and the key, a lambda's too, which a
; call reaches through the value that holds it; `*args` and `**kw` collect
; what no key names. (A positional-only parameter, before a `/`, mints a
; key no call can write.)
(function_definition
  parameters: (parameters (identifier) @def.input @def.var @def.pair))
(function_definition
  parameters: (parameters
    [(typed_parameter . (identifier) @def.input.name @def.var.name)
     (default_parameter name: (identifier) @def.input.name @def.var.name)
     (typed_default_parameter name: (identifier) @def.input.name @def.var.name)] @def.input @def.var @def.pair))

; A `def`'s parameter list, in order: a plain parameter is reached by
; place or by name, required unless it has a default; `*args` collects the
; places left and `**kw` the names. A bare `*` (or `*args`) makes the
; parameters after it named only, a `/` the ones before it placed only.
(function_definition parameters: (parameters) @arity.sig)
(parameters [(identifier) (typed_parameter . (identifier))] @arity.required @arity.either)
(parameters
  [(default_parameter value: (_) @arity.default)
   (typed_default_parameter value: (_) @arity.default)] @arity.optional @arity.either)
(parameters [(list_splat_pattern) (typed_parameter (list_splat_pattern))] @arity.variadic @arity.rest_places)
(parameters [(dictionary_splat_pattern) (typed_parameter (dictionary_splat_pattern))] @arity.variadic @arity.rest_names)
(list_splat_pattern "*" @arity.mark)
(dictionary_splat_pattern "**" @arity.mark)
(parameters [(keyword_separator) (list_splat_pattern) (typed_parameter (list_splat_pattern))] @arity.by_name)
(parameters (positional_separator) @arity.by_place)

; A lambda's parameter list is a `def`'s, written without parentheses.
(lambda
  parameters: (lambda_parameters (identifier) @def.input @def.var @def.pair))
(lambda
  parameters: (lambda_parameters
    [(typed_parameter . (identifier) @def.input.name @def.var.name)
     (default_parameter name: (identifier) @def.input.name @def.var.name)
     (typed_default_parameter name: (identifier) @def.input.name @def.var.name)] @def.input @def.var @def.pair))

(lambda parameters: (lambda_parameters) @arity.sig)
(lambda_parameters [(identifier) (typed_parameter . (identifier))] @arity.required @arity.either)
(lambda_parameters
  [(default_parameter value: (_) @arity.default)
   (typed_default_parameter value: (_) @arity.default)] @arity.optional @arity.either)
(lambda_parameters [(list_splat_pattern) (typed_parameter (list_splat_pattern))] @arity.variadic @arity.rest_places)
(lambda_parameters [(dictionary_splat_pattern) (typed_parameter (dictionary_splat_pattern))] @arity.variadic @arity.rest_names)
(lambda_parameters [(keyword_separator) (list_splat_pattern) (typed_parameter (list_splat_pattern))] @arity.by_name)
(lambda_parameters (positional_separator) @arity.by_place)

; An annotated parameter holds a value of its annotation, as an annotated
; assignment's target does.
(typed_parameter . (identifier) @flow.target type: (type) @type.annot)
(typed_default_parameter name: (identifier) @flow.target type: (type) @type.annot)
; One whose default is `None` takes `None`, whatever its annotation says.
(typed_default_parameter type: (type) @type.nullable value: (none))
; A starred parameter's annotation is each value it collects: `*args: int`
; holds a list of them, `**kw: int` a map from their keys.
(typed_parameter . (list_splat_pattern (identifier) @flow.target) type: (type) @type.annot.places)
(typed_parameter . (dictionary_splat_pattern (identifier) @flow.target) type: (type) @type.annot.names)

; An annotation names a class: a dotted one by its whole spelling,
; rewriting only its last name.
(type (identifier) @ref.type)
(type (attribute attribute: (identifier) @ref.type) @ref.spelled)

; A method's receiver is its first parameter, whatever it is called: the
; object (the class, for a classmethod), not a member of the class. A method
; is a `def` written directly in a class body; a `@staticmethod` has none.
(class_definition
  body: (block
    (function_definition
      parameters: (parameters
        . [(identifier) @receiver (typed_parameter . (identifier) @receiver)]))))
((decorated_definition (decorator) @_decorator) @tag.no_receiver
 (#eq? @_decorator "@staticmethod"))
((class_definition
  body: (block
    (decorated_definition
      definition: (function_definition
        parameters: (parameters
          . [(identifier) @receiver (typed_parameter . (identifier) @receiver)]))) @_decorated))
 (#not-tagged? @_decorated "no_receiver"))

; ---- imports: the module a statement loads, and the names it binds ----
(import_statement
  name: [(dotted_name) @import.module
         (aliased_import name: (dotted_name) @import.module)]) @import
(import_from_statement
  module_name: (dotted_name) @import.module) @import
; `import a.b` binds its head `a`; `import a.b as c` binds `c` to `a.b`.
(import_statement
  name: (dotted_name . (identifier) @import.name))
(import_statement
  name: (aliased_import
    name: (dotted_name) @import.name
    alias: (identifier) @import.alias))
; `from m import C [as D]`: each name hangs off the module, a relative one
; (`from .m`, `from ..`) climbing from the file's package by its dots.
(import_from_statement
  module_name: [(dotted_name) @import.prefix
                (relative_import
                  (import_prefix) @import.relative
                  (dotted_name)? @import.prefix)]
  name: (dotted_name) @import.name)
(import_from_statement
  module_name: [(dotted_name) @import.prefix
                (relative_import
                  (import_prefix) @import.relative
                  (dotted_name)? @import.prefix)]
  name: (aliased_import
    name: (dotted_name) @import.name
    alias: (identifier) @import.alias))
; `from m import *`: every name of `m` is one of this module's.
(import_from_statement
  module_name: [(dotted_name) @import.prefix
                (relative_import
                  (import_prefix) @import.relative
                  (dotted_name)? @import.prefix)]
  (wildcard_import) @import.all)

; Imported names are references to the remote def — this single
; pattern is what makes cross-file RENAME rewrite the import line too.
(import_from_statement
  name: (dotted_name (identifier) @ref.import))

; A variable belongs to the function it is assigned in: the first write
; declares it, and every later write and every read in the body is that
; one variable. A write lands once the assignment has read what it reads.
(assignment
  left: (identifier) @def.assigned.name @flow.target
  right: (_) @flow.source) @def.assigned @flow.assign

; A tuple or list that is written takes its value apart: each element takes
; the slot its place names, a `*rest` a list of them, one nested in it
; takes its slot apart in turn, and all of them are written where the whole
; is.
(assignment
  left: [(pattern_list) (tuple_pattern) (list_pattern)] @flow.unpack
  right: (_) @flow.source) @flow.assign
([(pattern_list [(tuple_pattern) (list_pattern)] @flow.unpack)
  (tuple_pattern [(tuple_pattern) (list_pattern) (pattern_list)] @flow.unpack)
  (list_pattern [(tuple_pattern) (list_pattern) (pattern_list)] @flow.unpack)] @flow.slots)
([(pattern_list [(identifier) @flow.rebind @def.assigned.name @def.assigned (list_splat_pattern (identifier) @flow.rebind @def.assigned.name @def.assigned)])
  (tuple_pattern [(identifier) @flow.rebind @def.assigned.name @def.assigned (list_splat_pattern (identifier) @flow.rebind @def.assigned.name @def.assigned)])
  (list_pattern [(identifier) @flow.rebind @def.assigned.name @def.assigned (list_splat_pattern (identifier) @flow.rebind @def.assigned.name @def.assigned)])] @flow.slots)
[(pattern_list [(attribute) (subscript)] @flow.place)
 (tuple_pattern [(attribute) (subscript)] @flow.place)
 (list_pattern [(attribute) (subscript)] @flow.place)] @flow.slots
[(pattern_list "," @flow.slot_next) (tuple_pattern "," @flow.slot_next) (list_pattern "," @flow.slot_next)] @flow.slots
[(pattern_list (list_splat_pattern) @flow.slot_rest) (tuple_pattern (list_splat_pattern) @flow.slot_rest) (list_pattern (list_splat_pattern) @flow.slot_rest)] @flow.slots

; Annotated assignment: `x: int = ...` — ring 3 is partly IN the tree
; here; the annotation emits a direct type witness via the pack's
; annot_type predicate. With a value it is a write, landing once the value
; is read; a bare `x: int` writes nothing, so its declared type holds from
; its token and no write replaces it.
(assignment
  left: (identifier) @flow.target
  type: (type) @type.annot
  right: (_)) @flow.assign
(assignment
  left: (identifier) @flow.target
  type: (type) @type.annot
  !right)

; `for x in items:` — the loop var rebinds per element: each pass replaces
; what it held with an element of `items` (a key, where `items` is a dict),
; so the narrowing cutoff ends a region at the loop and nothing a pass wrote
; reaches the next.
(for_statement
  left: (identifier) @flow.rebind @flow.assign
  right: (_) @flow.element_or_key)
; `for k, v in pairs:` takes the element apart.
(for_statement
  left: [(pattern_list) (tuple_pattern) (list_pattern)] @flow.assign @flow.unpack
  right: (_) @flow.element_or_key)

; ---- calls: a call's value is an Invoke of its callee on its arguments. The
; argument list rides the callee's match, its arguments are the @arity.arg
; tags in it, and a starred argument spreads. A
; generator argument (`f(x for x in xs)`) is one value, not a list. ----
(call
  function: (identifier) @ref.call
  arguments: [(argument_list) @arity.args (generator_expression)]) @expr.call
; Any other callee is a value the call runs (`handlers['a'](x)`, `make()(x)`).
(call
  function: [(call) (subscript) (parenthesized_expression)] @expr.callee
  arguments: [(argument_list) @arity.args (generator_expression)]) @expr.call
; every argument of every list, the list tagged too so a list nested in an
; argument holds its own
(argument_list (_) @arity.arg) @arity.args
(argument_list (list_splat) @arity.spread)
(argument_list (dictionary_splat) @arity.spread_names)
; A starred argument and one passed by name hold the value written in them.
(argument_list [(list_splat (_) @expr.wrapper.inner) (dictionary_splat (_) @expr.wrapper.inner)] @expr.wrapper)
(argument_list (keyword_argument value: (_) @expr.wrapper.inner) @expr.wrapper)
(call
  function: (attribute attribute: (identifier) @ref.method))

; ---- member access (`recv.attr`, and `recv.m(...)`): the receiver subtree is
; the invocant, typed at query time through expr_type_at_span — the same
; MethodCall ref core resolves for Perl `$obj->m`. The document states the
; kind: an attribute that is a call's callee is a member call, any other is a
; value read. The read's value is the receiver's slot (@expr.member); the
; call's is an Invoke of the member on the receiver (@expr.call). A receiver
; written as a bare name is @member.recv.name (it may spell a class); any
; other is an expression, @member.recv. ----
((attribute
  object: (identifier) @member.recv.name
  attribute: (identifier) @ref.member.value) @expr.member
 (#not-has-parent? @expr.member call))
((attribute
  object: (_) @member.recv
  attribute: (identifier) @ref.member.value) @expr.member
 (#not-has-parent? @expr.member call)
 (#not-is-kind? @member.recv identifier))
(call
  function: (attribute
    object: (identifier) @member.recv.name
    attribute: (identifier) @ref.member.call)
  arguments: [(argument_list) @arity.args (generator_expression)]) @expr.call
((call
  function: (attribute
    object: (_) @member.recv
    attribute: (identifier) @ref.member.call)
  arguments: [(argument_list) @arity.args (generator_expression)]) @expr.call
 (#not-is-kind? @member.recv identifier))
; A bare name read. An attribute's name (`count` in `o.count`) is the member
; read above, never a bare name; its receiver is.
((identifier) @expr.read.var
 (#not-has-parent? @expr.read.var attribute keyword_argument))
(keyword_argument value: (identifier) @expr.read.var)
; A keyword argument's name is a key the callee takes, written `a=`.
((keyword_argument name: (identifier) @arity.label) (#set! label.written "="))
(attribute object: (identifier) @expr.read.var)

; Parentheses hold the value they wrap.
((parenthesized_expression (_) @expr.wrapper.inner) @expr.wrapper
 (#not-is-kind? @expr.wrapper.inner comment))
; `a = b = f()` gives every target the one value, and `(m := f())` is the
; value it binds.
((assignment right: (_) @expr.wrapper.inner) @expr.wrapper
 (#not-has-parent? @expr.wrapper expression_statement))
(named_expression value: (_) @expr.wrapper.inner) @expr.wrapper
; A choice gives one of its parts; `a or b` gives `a` where that is true.
(conditional_expression (_) @expr.choice.arm . "if") @expr.choice
(conditional_expression "else" . (_) @expr.choice.arm) @expr.choice
(boolean_operator left: (_) @expr.choice.set operator: "or") @expr.choice
(boolean_operator operator: "or" right: (_) @expr.choice.floor) @expr.choice
(string) @expr.lit.string
(integer) @expr.lit.number
(float) @expr.lit.number
(none) @expr.lit.null

; ---- container literals: one match per entry (`@expr.shape.*`) ----
; A list or tuple's entries are positions; `*xs` splices its values in.
; `a, b` is the tuple it is with parens around it.
[(list) (tuple) (expression_list)] @expr.shape.list
([(list (_) @shape.element) (tuple (_) @shape.element) (expression_list (_) @shape.element)] @expr.shape.list
 (#not-is-kind? @shape.element list_splat comment))
[(list (list_splat (_) @shape.value) @shape.spread) (tuple (list_splat (_) @shape.value) @shape.spread)
  (expression_list (list_splat (_) @shape.value) @shape.spread)] @expr.shape.list
; A dict's string keys are its keys; any other key is computed, and `**d`
; merges keys the literal can't name.
(dictionary) @expr.shape.map
(dictionary
  (pair
    key: (string . (string_start) . (string_content) @shape.key . (string_end) .)
    value: (_) @shape.value)) @expr.shape.map
(dictionary (pair value: (_) @shape.value)) @expr.shape.map
(dictionary (dictionary_splat (_) @shape.value) @shape.merge) @expr.shape.map
; A comprehension makes any number of entries, each like its body.
(list_comprehension body: (_) @shape.each) @expr.shape.list
(dictionary_comprehension body: (pair key: (_) @shape.each_key value: (_) @shape.each)) @expr.shape.map

; ---- subscript reads: a literal key or index drills ----
(subscript
  value: (_) @drill.base
  subscript: (string . (string_start) . (string_content) @drill.key . (string_end) .)) @expr.drill
(subscript
  value: (_) @drill.base
  subscript: [(integer) @drill.index (unary_operator operator: "-" argument: (integer)) @drill.index]) @expr.drill
; Any other key or index reads by its value; written, it may be any
; entry. A slice is no entry.
((subscript value: (_) @drill.base subscript: (_) @drill.computed) @expr.drill
 (#not-is-kind? @drill.computed string integer unary_operator slice))

; ---- list edits at an end: `xs.append(v)`, `xs.pop()`, `xs.pop(0)` ----
((call
   function: (attribute object: (_) @edit.list attribute: (identifier) @_m)
   arguments: (argument_list . (_) @edit.value .)) @edit.append
 (#eq? @_m "append"))
((call
   function: (attribute object: (_) @edit.list attribute: (identifier) @_m)
   arguments: (argument_list) @_args) @edit.pop
 (#eq? @_m "pop")
 (#eq? @_args "()"))
((call
   function: (attribute object: (_) @edit.list attribute: (identifier) @_m)
   arguments: (argument_list . (integer) @_i .)) @edit.shift
 (#eq? @_m "pop")
 (#eq? @_i "0"))
; `extend` adds a list's values at the end, `insert` a value at a position
; it computes, a `pop` at any other index takes one out there; `clear`
; empties a list or a dict, `update` merges a dict's keys, `setdefault` gives
; a key a value where it has none, `sort` and `reverse` reorder. A `pop` of a
; literal key takes it out, as `del` does.
((call
   function: (attribute object: (_) @edit.list attribute: (identifier) @_m)
   arguments: (argument_list . (_) @edit.value .)) @edit.extend
 (#eq? @_m "extend"))
((call
   function: (attribute object: (_) @edit.list attribute: (identifier) @_m)
   arguments: (argument_list . (_) @edit.at . (_) @edit.value .)) @edit.insert
 (#eq? @_m "insert"))
((call
   function: (attribute object: (_) @edit.list attribute: (identifier) @_m)
   arguments: (argument_list . (integer) @edit.at .)) @edit.insert
 (#eq? @_m "pop")
 (#not-eq? @edit.at "0"))
((call
   function: (attribute object: (_) @edit.list attribute: (identifier) @_m)
   arguments: (argument_list) @_args) @edit.clear
 (#eq? @_m "clear")
 (#eq? @_args "()"))
((call
   function: (attribute object: (_) @edit.list attribute: (identifier) @_m)
   arguments: (argument_list . (_) @edit.value .)) @edit.merge
 (#eq? @_m "update"))
((call
   function: (attribute object: (_) @edit.list attribute: (identifier) @_m)
   arguments: (argument_list . (string . (string_start) . (string_content) @edit.key . (string_end) .) . (_) @edit.value .)) @edit.default
 (#eq? @_m "setdefault"))
((call
   function: (attribute object: (_) @edit.list attribute: (identifier) @_m)
   arguments: (argument_list . (string . (string_start) . (string_content) @edit.key . (string_end) .) .)) @edit.remove
 (#eq? @_m "pop"))
((call
   function: (attribute object: (_) @edit.list attribute: (identifier) @_m)
   arguments: (argument_list . (string . (string_start) . (string_content) @edit.key . (string_end) .) . (_) .)) @edit.remove
 (#eq? @_m "pop"))
((call
   function: (attribute object: (_) @edit.list attribute: (identifier) @_m)
   arguments: (argument_list)) @edit.reorder
 (#any-of? @_m "sort" "reverse"))

; ---- escapes: a value is handed on by reference wherever it is passed,
; aliased, stored or returned. A returned local is moved (its frame ends,
; nothing is left to write it), but a returned global or closure name is a
; copy: TODO(pack-returned-moves), the escape stays until the extractor can
; tell the two apart. TODO(python-container-escape): a name written in a list,
; tuple or set is shared too, but an escape opens the value at the name, so
; `return (n, 2)` would hand back an open `n`. ----
(argument_list (identifier) @flow.escape)
(keyword_argument value: (identifier) @flow.escape)
(assignment right: (identifier) @flow.escape)
(return_statement (identifier) @flow.escape)
(yield (identifier) @flow.escape)
(pair value: (identifier) @flow.escape)

; Guard narrowing. An atom states what a test proves of its subject, a
; name or a member (`self.x`): `isinstance(x, Foo)` that it is the class
; named (a tuple of classes names no single one), `x is not None` that it
; holds a value, `x is None` that it holds none. The narrowing attaches in
; the guard's scope (an `if` body is no scope in Python).
((call
   function: (identifier) @_fn
   arguments: (argument_list . [(identifier) (attribute)] @narrow.var . (identifier) @narrow.type .)) @narrow.is
 (#eq? @_fn "isinstance"))
(comparison_operator . [(identifier) (attribute)] @narrow.var operators: "is not" . (none) .) @narrow.set
(comparison_operator . (none) operators: "is not" . [(identifier) (attribute)] @narrow.var .) @narrow.set
(comparison_operator . [(identifier) (attribute)] @narrow.var operators: "is" . (none) .) @narrow.unset
(comparison_operator . (none) operators: "is" . [(identifier) (attribute)] @narrow.var .) @narrow.unset
; A subject tested for its own truth holds a value where it is true: None
; is false whatever `__bool__` a class defines. A false one may be any
; value, so the test proves nothing where it fails.
(if_statement condition: [(identifier) (attribute)] @narrow.var @narrow.truthy)
(elif_clause condition: [(identifier) (attribute)] @narrow.var @narrow.truthy)
(while_statement condition: [(identifier) (attribute)] @narrow.var @narrow.truthy)
(conditional_expression . (_) . [(identifier) (attribute)] @narrow.var @narrow.truthy . (_) .)
(not_operator argument: [(identifier) (attribute)] @narrow.var @narrow.truthy)
(boolean_operator left: [(identifier) (attribute)] @narrow.var @narrow.truthy)
(boolean_operator right: [(identifier) (attribute)] @narrow.var @narrow.truthy)
(parenthesized_expression [(identifier) (attribute)] @narrow.var @narrow.truthy)
; A condition built of atoms decides them through its connectives.
(not_operator) @narrow.not
(boolean_operator operator: "and") @narrow.and
(boolean_operator operator: "or") @narrow.or
(parenthesized_expression) @narrow.group
; Where a condition decides what runs: an `if` or `elif` body runs where it
; holds, the rest of its chain where it fails (each later clause is captured
; alone, as `@ctl.branch.later`); a conditional
; expression yields its first value or its last; the right of `and` runs
; where the left holds, of `or` where it fails. An `else` arm is its body;
; the `else` of a `try` is no arm of a condition.
(if_statement condition: (_) @ctl.cond consequence: (_) @ctl.then) @ctl.branch
(elif_clause condition: (_) @ctl.cond consequence: (_) @ctl.then) @ctl.branch.later
(if_statement (else_clause body: (_) @ctl.else) @ctl.branch.later)
; A `match` runs the first case that fits: a chain, `case _:` its `else`.
(match_statement body: (block . (case_clause) @tag.first_case))
(match_statement body: (block . (case_clause . (case_pattern) @ctl.cond consequence: (_) @ctl.then)) @ctl.branch)
((match_statement body: (block (case_clause . (case_pattern) @ctl.cond consequence: (_) @ctl.then) @ctl.branch.later))
 (#not-tagged? @ctl.branch.later "first_case")
 (#not-eq? @ctl.cond "_"))
((match_statement body: (block (case_clause . (case_pattern) @_fits consequence: (_) @ctl.else) @ctl.branch.later))
 (#not-tagged? @ctl.branch.later "first_case")
 (#eq? @_fits "_"))
; TODO(walrus-evaluation-order): `c` runs before `a` in `a if c else b`;
; once `:=` is a write, a read in `c` must skip `a` (`EvaluatedBefore`).
(conditional_expression
  (_) @ctl.then
  .
  "if"
  .
  (_) @ctl.cond
  .
  "else"
  .
  (_) @ctl.else) @ctl.branch
(boolean_operator left: (_) @ctl.cond operator: "and" right: (_) @ctl.then) @ctl.branch
(boolean_operator left: (_) @ctl.cond operator: "or" right: (_) @ctl.else) @ctl.branch
; A loop runs its body while its test holds (a `for` while items remain),
; and its `else` where the test fails, never after a `break`.
(while_statement condition: (_) @ctl.cond body: (_) @ctl.loop.body) @ctl.loop
(for_statement body: (_) @ctl.loop.body) @ctl.loop
; A `for` tests for a next item as it binds it.
(for_statement left: (_) @ctl.cond) @ctl.loop
(for_statement right: (_) @ctl.loop.list) @ctl.loop
(while_statement alternative: (else_clause body: (_) @ctl.else)) @ctl.loop
(for_statement alternative: (else_clause body: (_) @ctl.else)) @ctl.loop
; A comprehension runs its element once per item, past what its first `for`
; iterates; no jump is written in one.
[(list_comprehension body: (_) @ctl.loop.body)
 (set_comprehension body: (_) @ctl.loop.body)
 (dictionary_comprehension body: (_) @ctl.loop.body)
 (generator_expression body: (_) @ctl.loop.body)] @ctl.loop.through
[(list_comprehension body: (_) . (for_in_clause right: (_) @ctl.loop.list))
 (set_comprehension body: (_) . (for_in_clause right: (_) @ctl.loop.list))
 (dictionary_comprehension body: (_) . (for_in_clause right: (_) @ctl.loop.list))
 (generator_expression body: (_) . (for_in_clause right: (_) @ctl.loop.list))] @ctl.loop.through
; A try runs its body; where the body unwinds, an except; where it
; completes, its else; past them all, its finally.
(try_statement body: (_) @ctl.try.body) @ctl.try
(try_statement (except_clause) @ctl.try.catch) @ctl.try
(try_statement (else_clause body: (_) @ctl.try.else)) @ctl.try
(try_statement (finally_clause (block) @ctl.try.finally)) @ctl.try
; Where a tried body may unwind: almost any operation raises in Python, so
; each statement may, and so may a call inside one. A write nothing here
; follows in the body reaches no handler.
(block (_) @ctl.raise)
(call) @ctl.raise
; `assert G` raises where G fails.
(assert_statement . (_) @ctl.cond) @ctl.branch @ctl.else.throws

; A statement that leaves its block: nothing after it there runs, and
; whether a chain of arms falls through follows from its arms' statements
; (`query_extract/extract/narrowing.rs`).
; TODO(noreturn-callee): `sys.exit()` leaves too: an effect on the callee,
; minted from the pack's runtime-function document once one exists.
(return_statement) @ctl.leave.return
(raise_statement) @ctl.leave.throw
(continue_statement) @ctl.leave.continue
(break_statement) @ctl.leave.break

; How a call to a def ends is how its body does; a call a statement runs
; (the statement itself, or the value an assignment stores) lets control
; past it only if it comes back (`docs/adr/cfg-tier.md` §Effects). A def's or a lambda's body runs later,
; so it reads the variables around it as they stand when it runs.
(function_definition body: (block) @ctl.body)
(lambda body: (_) @ctl.body)
(expression_statement (call) @ctl.gate)
(assignment right: (call) @ctl.gate)
(parenthesized_expression (call) @ctl.gate)
; The `gate` walk, rooted at `@ctl.gate`: each node links to the one a
; level out that runs it whenever it runs, so `a = (b = f())` gates at any
; depth. The walk's end is the statement.
(expression_statement (_) @link.from.gate) @link.outer
(assignment right: (_) @link.from.gate) @link.outer
((parenthesized_expression (_) @link.from.gate) @link.outer
 (#not-is-kind? @link.from.gate comment))

; `return EXPR` — the returned expression carries its own witness; this marks
; the site, an arm of the enclosing def's return when the def declares none.
(return_statement (_) @expr.return.value)
; A lambda returns its body.
(lambda body: (_) @expr.return.value)
; A def that yields returns a generator, whatever its `return` says.
((yield) @expr.return.class
 (#set! return.class "typing.Generator"))

; ---- half-typed code: the expression brackets the cursor reparse may close
; when the user has not typed the closer yet (`f(a, |`). A token fact, stated
; once for the document. Never a block brace: an unclosed `{` is the normal
; state while writing a body, and closing it would buy a retry per request
; for nothing a cursor arm reads. ----
((ERROR) (#recover-pair! "(" ")") (#recover-pair! "[" "]") (#recover-pair! "{" "}"))
