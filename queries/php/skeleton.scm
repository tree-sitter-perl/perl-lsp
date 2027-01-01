; PHP language pack. Grammar: tree-sitter-php's `php` flavor, which keeps
; the `<?php` tag and any interleaved HTML as inert nodes.

; ---- namespaces ----
; `namespace A\B;` holds until the next one; the braced form holds for its
; body. Classes declared under either join it to mint their identity, and
; either is the section its `use` rows bind in.
(namespace_definition
  name: (namespace_name) @def.package.name @context.namespace
  !body) @def.package
(namespace_definition
  name: (namespace_name) @def.package.name @context.namespace
  body: (compound_statement) @scope) @def.package
; The global namespace's braced form opens a scope too, so the rows it
; imports bind in its body alone.
(namespace_definition
  !name
  body: (compound_statement) @scope)

; ---- classes, interfaces, traits ----
; One model kind; the body's members file under the class's identity. The
; keyword or modifier that says which flavour of class it is rides
; @sym.attr, whose spelling is the flag it mints. `@scope.direct` is PHP's
; class-body rule: a member is only ever named through a receiver
; (`$this->x`, `self::$x`, `static::f()`), never bare, so the body's names
; are not in force inside its methods — a method's bare `$x` or `f()` looks
; past the class.
(class_declaration
  (abstract_modifier)? @sym.attr
  name: (name) @def.class.name @context.class) @def.class @scope.direct
(interface_declaration
  "interface" @sym.attr
  name: (name) @def.class.name @context.class) @def.class @scope.direct
(trait_declaration
  "trait" @sym.attr
  name: (name) @def.class.name @context.class) @def.class @scope.direct
; An enum is a class whose cases are its instances: its methods are
; members like any class's.
(enum_declaration
  name: (name) @def.class.name @context.class) @def.class @scope.direct

; ---- written types ----
; The type of a parameter whose default is null takes null beside what it
; spells: PHP reads `string $m = null` as `?string`.
(simple_parameter type: (type) @type.nullable default_value: (null))
(simple_parameter !type name: (variable_name (name) @type.nullable) default_value: (null))

; ---- callables ----
; A declared return is the callable's value at every call; without one,
; what its body returns is. A closure's `return` is the closure's own.
(function_definition name: (name) @def.sub.name return_type: (type)? @rettype) @def.sub
(method_declaration name: (name) @def.method.name return_type: (type)? @rettype) @def.method
(return_statement (_) @expr.return.value)
; An arrow function returns its body.
(arrow_function body: (_) @expr.return.value)
; A callable that yields returns a generator, whatever its `return` says.
((yield_expression) @expr.return.class
 (#set! return.class "Generator"))
; Parameters and locals are body content, not members. A closure's
; parameters are its own. A function, a method or a closure sees no
; variable of the code around it but the ones its `use` clause names; an
; arrow function sees every one.
(function_definition) @scope.sub.closed
(method_declaration) @scope.sub.closed
(anonymous_function) @scope.sub.closed
(arrow_function) @scope.sub
; A closure is a callable written as a value: the value is the callable.
(anonymous_function return_type: (type)? @rettype) @def.anon
(arrow_function return_type: (type)? @rettype) @def.anon

; ---- parameters ----
; A parameter is a local of its callable, named like every variable by
; the token after its `$`: a read of `$x` references `x` and leaves the
; `$` alone. The `$x` it is written as is the spelling it is listed by.
; Its declared type bounds it on entry: PHP checks it when the call binds
; the argument, and a later write may retype the local. A variadic's
; declared type is its elements', so the local holds a list of them.
; A parameter is also the key a call may pass it by (`f(a: 1)`): the one
; token declares the local and the key. A closure's keys are its own, and
; a call reaches them through the value that holds it (`$g(a: 1)`).
(formal_parameters
  (simple_parameter
    type: (type)? @type.annot.entry
    name: (variable_name (name) @def.local.name @def.input.name @flow.target) @def.local.spelled) @def.local @def.input @def.pair)
(variadic_parameter
  type: (type)? @type.annot.places
  name: (variable_name (name) @def.local.name @flow.target) @def.local.spelled) @def.local

; A parameter list, in order: a parameter is reached by place or by name,
; required unless it has a default, and a variadic takes whatever is left
; of both.
(formal_parameters) @arity.sig
(formal_parameters
  [(simple_parameter !default_value) (property_promotion_parameter !default_value)] @arity.required @arity.either)
(formal_parameters
  [(simple_parameter default_value: (_) @arity.default)
   (property_promotion_parameter default_value: (_) @arity.default)] @arity.optional @arity.either)
(formal_parameters (variadic_parameter) @arity.variadic)
(variadic_parameter "..." @arity.mark)
(reference_modifier) @arity.mark @arity.by_ref

; ---- properties ----
; A property is a data member of its class, named without the `$` it is
; declared with: `$obj->x` reads the member `x`. The `$x` it is written as
; is the spelling it is listed by. A declared type is the member's value,
; a union the join of its arms. `readonly` is the attribute that makes the
; member write-once.
(property_declaration
  (readonly_modifier)? @sym.attr
  type: (type)? @type.annot
  (property_element
    name: (variable_name (name) @def.field.name @flow.target) @def.field.spelled
    default_value: (_)? @flow.source) @def.field)
; A static property lives apart from the instance ones: `$obj->x` and
; `Foo::$x` land in different namespaces.
(property_declaration
  (static_modifier)
  (property_element name: (variable_name (name) @space.static_property)))
; A class constant is a member of its own namespace: `const X` beside a
; property `$X` and a method `X()` is a third member. It never changes, so
; its value is the one it is declared with.
(declaration_list
  (const_declaration
    (const_element (name) @def.field.name @space.constant @flow.target . (_) @flow.source) @def.field))
(enum_declaration_list
  (const_declaration
    (const_element (name) @def.field.name @space.constant @flow.target . (_) @flow.source) @def.field))

; An enum case is a constant of its enum: named and reached as one, and
; holding the one instance of the enum it declares.
(enum_declaration_list
  (enum_case
    name: (name) @def.field.name @space.constant @flow.target) @def.field @flow.source @receiver.enclosing)

; ---- the files it runs ----
; `require` and `include` run a file, whose functions, constants and
; global variables are this program's from there on.
[(require_expression (_) @import.file)
 (require_once_expression (_) @import.file)
 (include_expression (_) @import.file)
 (include_once_expression (_) @import.file)]

; ---- free constants ----
; A constant declared outside a class is a free name of its namespace, in
; the language's constant table: `const LIMIT` under `namespace App` is
; `App\LIMIT`, apart from any function or variable of that name. Its value
; is the one it is declared with.
((const_declaration
   (const_element (name) @def.var.name @mark.constant @flow.target . (_) @flow.source) @def.var) @_free
 (#not-has-parent? @_free declaration_list enum_declaration_list))
; `define('LIMIT', 3)` declares the global `\LIMIT`, whatever namespace it
; is called in, and holds the value it is passed. Only a plain name is read
; as one; a namespaced string (`define('App\LIMIT', …)`) is not.
((function_call_expression
   function: [(name) @_fn (qualified_name . (name) @_fn)]
   arguments: (arguments
     . (argument [(string . (string_content) @def.var.name @mark.constant @flow.target .)
                  (encapsed_string . (string_content) @def.var.name @mark.constant @flow.target .)])
     . (argument (_) @flow.source))) @def.var @def.global
 (#eq? @_fn "define")
 (#match? @def.var.name "^[A-Za-z_][A-Za-z0-9_]*$"))
; A constructor parameter with a visibility or `readonly` is also a
; property of the class (PHP 8 promotion); the member belongs to the class
; body, not to the constructor whose parameter list declares it.
; The same token is the constructor's local too, so the match declares
; the two as one (`@def.pair`): a rename of either rewrites both, and the
; declared type bounds each: the local on entry, as any parameter, and the
; property for its life, as any member. (A node holds at most three
; captures; tree-sitter drops the rest silently.)
(property_promotion_parameter
  readonly: (readonly_modifier)? @sym.attr
  type: (type)? @type.annot.entry
  name: [
    (variable_name (name) @def.field.name @def.local.name @flow.target) @def.field.spelled @def.local.spelled
    (by_ref
      (variable_name (name) @def.field.name @def.local.name @flow.target) @def.field.spelled @def.local.spelled)
  ]) @def.field @def.local @def.pair
; It is also the key a call passes the constructor (`new P(x: 1)`), a
; third declaration at the same token: a pattern of its own, since the
; name already holds three captures, and `@def.pair` joins the defs one
; token declares whichever match states them.
(property_promotion_parameter
  name: [
    (variable_name (name) @def.input.name)
    (by_ref (variable_name (name) @def.input.name))
  ]) @def.input @def.pair

; ---- documentation ----
; A docblock (`/** … */`) written directly before a declaration documents
; it: a class, a callable, a property, a class constant. Any other comment
; documents nothing.
((comment) @doc (#match? @doc "^/\\*\\*"))
([(program (comment) @doc . [(class_declaration name: (name) @doc.of)
     (interface_declaration name: (name) @doc.of)
     (trait_declaration name: (name) @doc.of)
     (enum_declaration name: (name) @doc.of)
     (function_definition name: (name) @doc.of)
     (const_declaration (const_element (name) @doc.of))])
  (compound_statement (comment) @doc . [(class_declaration name: (name) @doc.of)
     (interface_declaration name: (name) @doc.of)
     (trait_declaration name: (name) @doc.of)
     (enum_declaration name: (name) @doc.of)
     (function_definition name: (name) @doc.of)
     (const_declaration (const_element (name) @doc.of))])
  (colon_block (comment) @doc . [(class_declaration name: (name) @doc.of)
     (interface_declaration name: (name) @doc.of)
     (trait_declaration name: (name) @doc.of)
     (enum_declaration name: (name) @doc.of)
     (function_definition name: (name) @doc.of)
     (const_declaration (const_element (name) @doc.of))])
  (declare_statement (comment) @doc . [(class_declaration name: (name) @doc.of)
     (interface_declaration name: (name) @doc.of)
     (trait_declaration name: (name) @doc.of)
     (enum_declaration name: (name) @doc.of)
     (function_definition name: (name) @doc.of)
     (const_declaration (const_element (name) @doc.of))])
  (case_statement (comment) @doc . [(class_declaration name: (name) @doc.of)
     (interface_declaration name: (name) @doc.of)
     (trait_declaration name: (name) @doc.of)
     (enum_declaration name: (name) @doc.of)
     (function_definition name: (name) @doc.of)
     (const_declaration (const_element (name) @doc.of))])
  (default_statement (comment) @doc . [(class_declaration name: (name) @doc.of)
     (interface_declaration name: (name) @doc.of)
     (trait_declaration name: (name) @doc.of)
     (enum_declaration name: (name) @doc.of)
     (function_definition name: (name) @doc.of)
     (const_declaration (const_element (name) @doc.of))])
  (declaration_list (comment) @doc . [(method_declaration name: (name) @doc.of)
     (property_declaration (property_element name: (variable_name (name) @doc.of)))
     (const_declaration (const_element (name) @doc.of))])
  (enum_declaration_list (comment) @doc . [(method_declaration name: (name) @doc.of)
     (property_declaration (property_element name: (variable_name (name) @doc.of)))
     (const_declaration (const_element (name) @doc.of))
     (enum_case name: (name) @doc.of)])]
 (#match? @doc "^/\\*\\*"))

; A comment over a statement types what the statement writes (`@var T $x`).
([(program (comment) @doc . [(expression_statement (assignment_expression left: (variable_name (name) @doc.written)))
     (expression_statement (reference_assignment_expression left: (variable_name (name) @doc.written)))
     (expression_statement (assignment_expression left: (list_literal (variable_name (name) @doc.written))))
     (foreach_statement . (_) . [(variable_name (name) @doc.written) (by_ref (variable_name (name) @doc.written))])
     (foreach_statement . (_) . (pair . (variable_name (name) @doc.written)))
     (foreach_statement . (_) . (pair (_) . [(variable_name (name) @doc.written) (by_ref (variable_name (name) @doc.written))] .))
     (global_declaration (variable_name (name) @doc.written))
     (function_static_declaration (static_variable_declaration name: (variable_name (name) @doc.written)))])
  (compound_statement (comment) @doc . [(expression_statement (assignment_expression left: (variable_name (name) @doc.written)))
     (expression_statement (reference_assignment_expression left: (variable_name (name) @doc.written)))
     (expression_statement (assignment_expression left: (list_literal (variable_name (name) @doc.written))))
     (foreach_statement . (_) . [(variable_name (name) @doc.written) (by_ref (variable_name (name) @doc.written))])
     (foreach_statement . (_) . (pair . (variable_name (name) @doc.written)))
     (foreach_statement . (_) . (pair (_) . [(variable_name (name) @doc.written) (by_ref (variable_name (name) @doc.written))] .))
     (global_declaration (variable_name (name) @doc.written))
     (function_static_declaration (static_variable_declaration name: (variable_name (name) @doc.written)))])
  (colon_block (comment) @doc . [(expression_statement (assignment_expression left: (variable_name (name) @doc.written)))
     (expression_statement (reference_assignment_expression left: (variable_name (name) @doc.written)))
     (expression_statement (assignment_expression left: (list_literal (variable_name (name) @doc.written))))
     (foreach_statement . (_) . [(variable_name (name) @doc.written) (by_ref (variable_name (name) @doc.written))])
     (foreach_statement . (_) . (pair . (variable_name (name) @doc.written)))
     (foreach_statement . (_) . (pair (_) . [(variable_name (name) @doc.written) (by_ref (variable_name (name) @doc.written))] .))
     (global_declaration (variable_name (name) @doc.written))
     (function_static_declaration (static_variable_declaration name: (variable_name (name) @doc.written)))])
  (declare_statement (comment) @doc . [(expression_statement (assignment_expression left: (variable_name (name) @doc.written)))
     (expression_statement (reference_assignment_expression left: (variable_name (name) @doc.written)))
     (expression_statement (assignment_expression left: (list_literal (variable_name (name) @doc.written))))
     (foreach_statement . (_) . [(variable_name (name) @doc.written) (by_ref (variable_name (name) @doc.written))])
     (foreach_statement . (_) . (pair . (variable_name (name) @doc.written)))
     (foreach_statement . (_) . (pair (_) . [(variable_name (name) @doc.written) (by_ref (variable_name (name) @doc.written))] .))
     (global_declaration (variable_name (name) @doc.written))
     (function_static_declaration (static_variable_declaration name: (variable_name (name) @doc.written)))])
  (case_statement (comment) @doc . [(expression_statement (assignment_expression left: (variable_name (name) @doc.written)))
     (expression_statement (reference_assignment_expression left: (variable_name (name) @doc.written)))
     (expression_statement (assignment_expression left: (list_literal (variable_name (name) @doc.written))))
     (foreach_statement . (_) . [(variable_name (name) @doc.written) (by_ref (variable_name (name) @doc.written))])
     (foreach_statement . (_) . (pair . (variable_name (name) @doc.written)))
     (foreach_statement . (_) . (pair (_) . [(variable_name (name) @doc.written) (by_ref (variable_name (name) @doc.written))] .))
     (global_declaration (variable_name (name) @doc.written))
     (function_static_declaration (static_variable_declaration name: (variable_name (name) @doc.written)))])
  (default_statement (comment) @doc . [(expression_statement (assignment_expression left: (variable_name (name) @doc.written)))
     (expression_statement (reference_assignment_expression left: (variable_name (name) @doc.written)))
     (expression_statement (assignment_expression left: (list_literal (variable_name (name) @doc.written))))
     (foreach_statement . (_) . [(variable_name (name) @doc.written) (by_ref (variable_name (name) @doc.written))])
     (foreach_statement . (_) . (pair . (variable_name (name) @doc.written)))
     (foreach_statement . (_) . (pair (_) . [(variable_name (name) @doc.written) (by_ref (variable_name (name) @doc.written))] .))
     (global_declaration (variable_name (name) @doc.written))
     (function_static_declaration (static_variable_declaration name: (variable_name (name) @doc.written)))])]
 (#match? @doc "^/\\*\\*"))

; A promoted parameter's own docblock is its property's.
((formal_parameters
   (comment) @doc . (property_promotion_parameter
     name: [(variable_name (name) @doc.of) (by_ref (variable_name (name) @doc.of))]))
 (#match? @doc "^/\\*\\*"))
; What a docblock types: a parameter from its callable's (`@param`), a
; property from its own (`@var`), and a promoted parameter from either.
(formal_parameters
  [(simple_parameter name: (variable_name (name) @doc.param))
   (variadic_parameter name: (variable_name (name) @doc.param.places))
   (property_promotion_parameter
     name: [(variable_name (name) @doc.param) (by_ref (variable_name (name) @doc.param))])])
(property_declaration (property_element name: (variable_name (name) @doc.var)))

; ---- what a declaration is, stated on its name ----
; Modifiers come in any order, so each fact is a pattern of its own.
; Where a member may be named from: `private` its class alone, `protected`
; its class and the classes extending it.
(method_declaration
  (visibility_modifier) @_visibility
  name: (name) @mark.private
  (#eq? @_visibility "private"))
(property_declaration
  (visibility_modifier) @_visibility
  (property_element name: (variable_name (name) @mark.private))
  (#eq? @_visibility "private"))
(property_promotion_parameter
  visibility: (visibility_modifier) @_visibility
  name: [
    (variable_name (name) @mark.private)
    (by_ref (variable_name (name) @mark.private))
  ]
  (#eq? @_visibility "private"))
(const_declaration
  (visibility_modifier) @_visibility
  (const_element (name) @mark.private)
  (#eq? @_visibility "private"))
(method_declaration
  (visibility_modifier) @_visibility
  name: (name) @mark.protected
  (#eq? @_visibility "protected"))
(property_declaration
  (visibility_modifier) @_visibility
  (property_element name: (variable_name (name) @mark.protected))
  (#eq? @_visibility "protected"))
(property_promotion_parameter
  visibility: (visibility_modifier) @_visibility
  name: [
    (variable_name (name) @mark.protected)
    (by_ref (variable_name (name) @mark.protected))
  ]
  (#eq? @_visibility "protected"))
(const_declaration
  (visibility_modifier) @_visibility
  (const_element (name) @mark.protected)
  (#eq? @_visibility "protected"))
; A `(set)` visibility says where the member may be written from, apart
; from where it may be read. A readonly member stating none is set by its
; class and the classes extending it.
((property_declaration
  (visibility_modifier "public" (operation) @_set)
  (property_element name: (variable_name (name) @mark.set_public)))
 (#eq? @_set "set"))
((property_declaration
  (visibility_modifier "protected" (operation) @_set)
  (property_element name: (variable_name (name) @mark.set_protected)))
 (#eq? @_set "set"))
((property_declaration
  (visibility_modifier "private" (operation) @_set)
  (property_element name: (variable_name (name) @mark.set_private)))
 (#eq? @_set "set"))
((property_promotion_parameter
  visibility: (visibility_modifier "public" (operation) @_set)
  name: [
    (variable_name (name) @mark.set_public)
    (by_ref (variable_name (name) @mark.set_public))
  ])
 (#eq? @_set "set"))
((property_promotion_parameter
  visibility: (visibility_modifier "protected" (operation) @_set)
  name: [
    (variable_name (name) @mark.set_protected)
    (by_ref (variable_name (name) @mark.set_protected))
  ])
 (#eq? @_set "set"))
((property_promotion_parameter
  visibility: (visibility_modifier "private" (operation) @_set)
  name: [
    (variable_name (name) @mark.set_private)
    (by_ref (variable_name (name) @mark.set_private))
  ])
 (#eq? @_set "set"))
(method_declaration (static_modifier) name: (name) @mark.static)
(property_declaration
  (static_modifier)
  (property_element name: (variable_name (name) @mark.static)))
; A function's `static $x` keeps its value from one call to the next.
(static_variable_declaration name: (variable_name (name) @mark.static))
(method_declaration (abstract_modifier) name: (name) @mark.abstract)
; Every property a `readonly class` declares is readonly, promoted ones too.
(class_declaration
  (readonly_modifier)
  body: (declaration_list
    (property_declaration
      (property_element name: (variable_name (name) @mark.readonly)))))
(class_declaration
  (readonly_modifier)
  body: (declaration_list
    (method_declaration
      parameters: (formal_parameters
        (property_promotion_parameter
          name: [
            (variable_name (name) @mark.readonly)
            (by_ref (variable_name (name) @mark.readonly))
          ])))))
; A method declared without a body (an interface's, an abstract one) is
; a contract the composing class must provide.
(method_declaration name: (name) @mark.contract !body)
; The one method `new Foo(...)` invokes; its name belongs to the language.
((method_declaration name: (name) @mark.constructor)
 (#eq? @mark.constructor "__construct"))
; A double-underscore method name is the language's: the runtime calls it
; (`__get`, `__toString`, `__invoke`), code rarely does.
((method_declaration name: (name) @mark.hook)
 (#match? @mark.hook "^__"))
; The methods that run on an object no constructor built: a clone's copy
; (which may set a readonly member again) and an unserialized one.
((method_declaration name: (name) @mark.unconstructed)
 (#any-of? @mark.unconstructed "__clone" "__wakeup" "__unserialize"))
; A class declaring one of these answers ANY member name at runtime, so it
; has no closed member surface to check a name against.
((class_declaration
  name: (name) @mark.dynamic_members
  body: (declaration_list (method_declaration name: (name) @_catch_all)))
 (#any-of? @_catch_all "__call" "__callStatic" "__get"))
((enum_declaration
  name: (name) @mark.dynamic_members
  body: (enum_declaration_list (method_declaration name: (name) @_catch_all)))
 (#any-of? @_catch_all "__call" "__callStatic"))
((trait_declaration
  name: (name) @mark.dynamic_members
  body: (declaration_list (method_declaration name: (name) @_catch_all)))
 (#any-of? @_catch_all "__call" "__callStatic" "__get"))

; ---- parents ----
; `extends`, `implements` and a trait `use` are all parents for member
; lookup; a class's `extends` is the one `parent` names, and a trait's
; members stand in place of what the class inherits. The whole written
; spelling is the capture: it resolves through the file's use-map to the
; parent's identity. The same name is a class reference — goto-def,
; references and rename reach it — and a qualified spelling references by
; the whole spelling while rewriting only its leaf.
(class_declaration
  name: (name) @def.class.name
  (base_clause
    [(name) @parent.super @ref.type
     (qualified_name (name) @ref.type) @parent.super @ref.spelled]))
(class_declaration
  name: (name) @def.class.name
  (class_interface_clause
    [(name) @parent @ref.type
     (qualified_name (name) @ref.type) @parent @ref.spelled]))
(interface_declaration
  name: (name) @def.class.name
  (base_clause
    [(name) @parent @ref.type
     (qualified_name (name) @ref.type) @parent @ref.spelled]))
; Every enum is a `UnitEnum`, and one that says what its cases are stored
; as a `BackedEnum`, whether or not a clause says so: that is where
; `cases()`, `from()` and `->name` are declared.
((enum_declaration
  name: (name) @def.class.name @parent.class)
 (#set! parent.class "UnitEnum"))
((enum_declaration
  name: (name) @def.class.name @parent.class
  (primitive_type))
 (#set! parent.class "BackedEnum"))
; A class with a `__toString` is `Stringable` the same way.
(([(class_declaration
     name: (name) @def.class.name @parent.class
     body: (declaration_list (method_declaration name: (name) @_method)))
   (interface_declaration
     name: (name) @def.class.name @parent.class
     body: (declaration_list (method_declaration name: (name) @_method)))])
 (#match? @_method "^(?i:__toString)$")
 (#set! parent.class "Stringable"))
; A backed enum's `->value` is of the type the enum is stored as, declared
; where the enum says it.
((enum_declaration
  (primitive_type) @def.field @def.field.anchor @type.annot)
 (#set! def.name "value"))
(enum_declaration
  name: (name) @def.class.name
  (class_interface_clause
    [(name) @parent @ref.type
     (qualified_name (name) @ref.type) @parent @ref.spelled]))
(enum_declaration
  name: (name) @def.class.name
  body: (enum_declaration_list
    (use_declaration
      [(name) @parent.mixin @ref.type
       (qualified_name (name) @ref.type) @parent.mixin @ref.spelled])))
(class_declaration
  name: (name) @def.class.name
  body: (declaration_list
    (use_declaration
      [(name) @parent.mixin @ref.type
       (qualified_name (name) @ref.type) @parent.mixin @ref.spelled])))
(trait_declaration
  name: (name) @def.class.name
  body: (declaration_list
    (use_declaration
      [(name) @parent.mixin @ref.type
       (qualified_name (name) @ref.type) @parent.mixin @ref.spelled])))

; `use T { m as go; }` gives T's `m` another name in the class: `go` is a
; method of it that runs `T::m`, and `m` still names T's. Where the clause
; names no trait (`m as go`), it is whichever of the class's traits has it.
; TODO(trait-insteadof): `T::m insteadof U` leaves U's `m` out of the class;
; its names are references, and the first trait listed answers `m`.
(use_as_clause
  . (name) @def.method.of
  (name) @def.method.name .) @def.method
(use_as_clause
  . (class_constant_access_expression
      . [(name) (qualified_name)] @def.method.of.class
      (name) @def.method.of)
  (name) @def.method.name .) @def.method
((use_as_clause (visibility_modifier) @_visibility . (name) @mark.private)
 (#eq? @_visibility "private"))
((use_as_clause (visibility_modifier) @_visibility . (name) @mark.protected)
 (#eq? @_visibility "protected"))
(use_list
  (use_as_clause . (name) @ref.member.value @space.method)) @member.recv @receiver.mixins
([(use_as_clause . (class_constant_access_expression
    . [(name) (qualified_name)] @member.recv @receiver.class
    . (name) @ref.member.value @space.method))
  (use_instead_of_clause . (class_constant_access_expression
    . [(name) (qualified_name)] @member.recv @receiver.class
    . (name) @ref.member.value @space.method))])
(use_instead_of_clause (name) @ref.type)

; ---- type positions ----
; Every class a type names is a class reference, wherever the type is
; written (a parameter, a property, a return) and inside a nullable or a
; union: rename of the class rewrites it. `self`, `parent` and `static`
; name the class by where they are written, not by spelling.
((named_type (name) @ref.type)
 (#not-any-of? @ref.type "self" "parent" "static"))
(named_type (qualified_name (name) @ref.type) @ref.spelled)

; ---- variables ----
; A variable read is the whole `$x`'s value and a reference to the name
; `x`. A static property's `Foo::$x` is a member, not a variable, but the
; `$o` of `$o::$x` is read; a called variable is its call's (below).
((variable_name (name) @expr.read.var.name) @expr.read.var
 (#not-has-parent? @expr.read.var scoped_property_access_expression function_call_expression)
 (#not-eq? @expr.read.var "$this"))
((scoped_property_access_expression
  scope: (variable_name (name) @expr.read.var.name) @expr.read.var)
 (#not-eq? @expr.read.var "$this"))
; `$this` is no local: it is the object the enclosing method runs on, an
; instance of the class the call is made on, and its name token refers to
; that object.
((variable_name (name) @ref.receiver) @receiver.called
 (#eq? @receiver.called "$this"))

; A literal is a value of its own kind, stated only where that value flows
; on: into a write, a return, an argument, a declared initializer, a
; parameter's default or an operator. A literal nothing reads that way (an
; array element or key, a `case` label) would cost a fact no query asks for.
([(integer) (float)] @expr.lit.number
 (#has-parent? @expr.lit.number assignment_expression augmented_assignment_expression
   return_statement argument const_element property_element
   static_variable_declaration binary_expression unary_op_expression
   simple_parameter property_promotion_parameter conditional_expression
   match_conditional_expression match_default_expression))
([(string) (encapsed_string)] @expr.lit.text
 (#has-parent? @expr.lit.text assignment_expression augmented_assignment_expression
   return_statement argument const_element property_element
   static_variable_declaration binary_expression unary_op_expression
   simple_parameter property_promotion_parameter conditional_expression
   match_conditional_expression match_default_expression))
((boolean) @expr.lit.bool
 (#has-parent? @expr.lit.bool assignment_expression augmented_assignment_expression
   return_statement argument const_element property_element
   static_variable_declaration binary_expression unary_op_expression
   simple_parameter property_promotion_parameter conditional_expression
   match_conditional_expression match_default_expression))
((null) @expr.lit.null
 (#has-parent? @expr.lit.null assignment_expression augmented_assignment_expression
   return_statement argument const_element property_element
   static_variable_declaration binary_expression unary_op_expression
   simple_parameter property_promotion_parameter conditional_expression
   match_conditional_expression match_default_expression))
; An array entry's value is read by the literal's shape; its key is text.
(array_element_initializer [(integer) (float)] @expr.lit.number .)
(array_element_initializer [(string) (encapsed_string)] @expr.lit.text .)
(array_element_initializer (boolean) @expr.lit.bool .)
(array_element_initializer (null) @expr.lit.null .)

; ---- container literals: one match per entry (`@expr.shape.*`) ----
; An entry with one child is positional, keyed by the next index; a string
; or integer key keys its value, any other key is computed; `...$xs`
; splices its values in.
(array_creation_expression) @expr.shape.map
((array_creation_expression
  (array_element_initializer . (_) @shape.element .)) @expr.shape.map
 (#not-is-kind? @shape.element variadic_unpacking))
(array_creation_expression
  (array_element_initializer
    .
    [(string . (string_content) @shape.key .) (encapsed_string . (string_content) @shape.key .) (integer) @shape.key]
    .
    (_) @shape.value .)) @expr.shape.map
(array_creation_expression
  (array_element_initializer . (_) . (_) @shape.value .)) @expr.shape.map
(array_creation_expression
  (array_element_initializer (variadic_unpacking (_) @shape.value) @shape.spread)) @expr.shape.map

; ---- subscript reads: a literal key drills (an integer is a key too) ----
(subscript_expression
  .
  (_) @drill.base
  .
  [(string . (string_content) @drill.key .) (encapsed_string . (string_content) @drill.key .) (integer) @drill.key]
  .) @expr.drill
; Any other key reads by its value; written, it may be any entry.
; `$a[]` names no entry: written, it appends.
((subscript_expression . (_) @drill.base . (_) @drill.computed .) @expr.drill
 (#not-is-kind? @drill.computed string encapsed_string integer))
((subscript_expression . (_) @drill.base .) @expr.drill @drill.append)

; ---- list edits at an end: `array_push($a, v, w)` appends each value ----
((function_call_expression
   function: (name) @_f
   arguments: (arguments . (argument (_) @edit.list) (argument (_) @edit.value))) @edit.append
 (#eq? @_f "array_push"))
((function_call_expression
   function: (name) @_f
   arguments: (arguments . (argument (_) @edit.list) .)) @edit.shift
 (#eq? @_f "array_shift"))
((function_call_expression
   function: (name) @_f
   arguments: (arguments . (argument (_) @edit.list) .)) @edit.pop
 (#eq? @_f "array_pop"))
; `array_unshift` puts each value in front, `array_splice` adds its
; replacement's values at a position it computes (or takes entries out), the
; sorts and `shuffle` reorder the values. Several values to `array_unshift`
; land one by one, so they stand in front in reverse order: their types are
; the right ones, their positions among themselves are not.
((function_call_expression
   function: (name) @_f
   arguments: (arguments . (argument (_) @edit.list) (argument (_) @edit.value))) @edit.prepend
 (#eq? @_f "array_unshift"))
((function_call_expression
   function: (name) @_f
   arguments: (arguments . (argument (_) @edit.list) . (argument (_) @edit.at) . (argument) . (argument (_) @edit.values))) @edit.insert
 (#eq? @_f "array_splice"))
((function_call_expression
   function: (name) @_f
   arguments: (arguments . (argument (_) @edit.list) . (argument (_) @edit.at) .)) @edit.insert
 (#eq? @_f "array_splice"))
((function_call_expression
   function: (name) @_f
   arguments: (arguments . (argument (_) @edit.list) . (argument (_) @edit.at) . (argument) .)) @edit.insert
 (#eq? @_f "array_splice"))
((function_call_expression
   function: (name) @_f
   arguments: (arguments . (argument (_) @edit.list))) @edit.reorder
 (#any-of? @_f "sort" "rsort" "usort" "asort" "arsort" "uasort" "ksort" "krsort" "uksort" "shuffle"))

; ---- escapes: an array is copied on pass and assignment; only a
; by-reference position hands the variable itself on ----
(reference_assignment_expression right: (variable_name (name) @flow.escape))
(foreach_statement . (variable_name (name) @flow.escape) (by_ref))
(foreach_statement . (variable_name (name) @flow.escape) (pair (by_ref)))
(anonymous_function_use_clause (by_ref (variable_name (name) @flow.escape)))
(array_element_initializer (by_ref (variable_name (name) @flow.escape)))

; Parentheses hold the value they wrap.
((parenthesized_expression (_) @expr.wrapper.inner) @expr.wrapper
 (#not-is-kind? @expr.wrapper.inner comment))
; An assignment written where a value is read gives the value it assigns
; (`$this->db = $db = new Db`).
([(assignment_expression right: (_) @expr.wrapper.inner)
  (reference_assignment_expression right: (_) @expr.wrapper.inner)] @expr.wrapper
 (#not-has-parent? @expr.wrapper expression_statement))

; A copy is of its operand's class, and `@f()` gives what `f()` does.
[(clone_expression (_) @expr.wrapper.inner) (error_suppression_expression (_) @expr.wrapper.inner)] @expr.wrapper
; A choice gives one of its parts. The left of `?:` and `??` is the value
; where it holds one. An arm that throws gives nothing, and so does a
; `match` with no arm for its subject.
(conditional_expression body: (_) @expr.choice.arm) @expr.choice
(conditional_expression body: (_) alternative: (_) @expr.choice.arm) @expr.choice
(conditional_expression condition: (_) @expr.choice.set !body) @expr.choice
(conditional_expression !body alternative: (_) @expr.choice.floor) @expr.choice
(binary_expression left: (_) @expr.choice.set operator: "??") @expr.choice
(binary_expression operator: "??" right: (_) @expr.choice.floor) @expr.choice
(match_expression (match_block [
  (match_conditional_expression return_expression: (_) @expr.choice.arm)
  (match_default_expression return_expression: (_) @expr.choice.arm)])) @expr.choice
(throw_expression) @expr.throw

; What most operators and casts give, their name says, stated as a literal's
; kind is, only where the value flows on.
; TODO(php-array-plus): `+` and `+=` add numbers or merge arrays, and which
; is the operands' to say; until a value says it, `+` states nothing and `+=`
; keeps what the variable held. `&`, `|` and `^` work on two strings too.
([(binary_expression operator: ".") (cast_expression type: (cast_type) @_to)] @expr.lit.string
 (#any-of? @_to "string" "binary")
 (#has-parent? @expr.lit.string assignment_expression augmented_assignment_expression
   return_statement argument const_element property_element static_variable_declaration
   parenthesized_expression array_element_initializer arrow_function conditional_expression
   match_conditional_expression match_default_expression))
([(binary_expression operator: ["-" "*" "/" "%" "**" "<<" ">>" "<=>"])
  (unary_op_expression ["-" "+"])
  (cast_expression type: (cast_type) @_to)] @expr.lit.number
 (#any-of? @_to "int" "integer" "float" "double" "real")
 (#has-parent? @expr.lit.number assignment_expression augmented_assignment_expression
   return_statement argument const_element property_element static_variable_declaration
   parenthesized_expression array_element_initializer arrow_function conditional_expression
   match_conditional_expression match_default_expression))
([(binary_expression operator: ["==" "!=" "<>" "===" "!==" "<" ">" "<=" ">=" "&&" "||" "and" "or" "xor" "instanceof"])
  (unary_op_expression "!")
  (cast_expression type: (cast_type) @_to)
  (function_call_expression function: (name) @_test)] @expr.lit.bool
 (#any-of? @_to "bool" "boolean")
 (#match? @_test "^(?i:isset|empty)$")
 (#has-parent? @expr.lit.bool assignment_expression augmented_assignment_expression
   return_statement argument const_element property_element static_variable_declaration
   parenthesized_expression array_element_initializer arrow_function conditional_expression
   match_conditional_expression match_default_expression))
; A compound write gives what it stores, and `$x++` a number either way.
; `??=` gives what the place held, or the right side where that was nothing.
(augmented_assignment_expression operator: ".=") @expr.lit.string
(augmented_assignment_expression operator: ["-=" "*=" "/=" "%=" "**=" "<<=" ">>="]) @expr.lit.number
(update_expression) @expr.lit.number
(augmented_assignment_expression left: (_) @expr.choice.set operator: "??=") @expr.choice
(augmented_assignment_expression operator: "??=" right: (_) @expr.choice.floor) @expr.choice

; ---- writes ----
; A variable belongs to its function: the first write declares it, and
; every later write and every read in the body is that one variable. It
; is listed by the `$x` it is written as. A write lands once the
; assignment has read what it reads, and replaces what the variable held.
(assignment_expression
  left: (variable_name (name) @def.assigned.name @flow.target) @def.assigned @def.assigned.spelled
  right: (_) @flow.source) @flow.assign
(reference_assignment_expression
  left: (variable_name (name) @def.assigned.name @flow.target) @def.assigned @def.assigned.spelled
  right: (_) @flow.source) @flow.assign
; A compound write stores what it gives.
(augmented_assignment_expression
  left: (variable_name (name) @def.assigned.name @flow.target) @def.assigned @def.assigned.spelled
  operator: [".=" "-=" "*=" "/=" "%=" "**=" "<<=" ">>=" "??="]) @flow.source @flow.assign
(augmented_assignment_expression
  left: (variable_name (name) @def.assigned.name @flow.rebind) @def.assigned @def.assigned.spelled
  operator: ["+=" "&=" "|=" "^="])
(update_expression
  argument: (variable_name (name) @def.assigned.name @flow.target) @def.assigned @def.assigned.spelled) @flow.source @flow.assign
; A `list(...)` or `[...]` that is written takes its value apart: each
; element takes the slot its place or its key names, one nested in it takes
; its slot apart in turn, and all of them are written where the whole is.
(assignment_expression left: (list_literal) @flow.unpack_keys right: (_) @flow.source) @flow.assign
(foreach_statement . (_) @flow.element . (list_literal) @flow.unpack_keys @flow.assign)
(foreach_statement . (_) @flow.element . (pair (_) . (list_literal) @flow.unpack_keys .) @flow.assign)
(list_literal (list_literal) @flow.unpack_keys) @flow.slots
((list_literal (variable_name (name) @def.assigned.name @flow.rebind) @def.assigned @def.assigned.spelled) @flow.slots
 (#not-tagged? @def.assigned "slot_key"))
(list_literal (by_ref (variable_name (name) @def.assigned.name @flow.rebind) @def.assigned @def.assigned.spelled)) @flow.slots
((list_literal [(member_access_expression) (nullsafe_member_access_expression) (scoped_property_access_expression) (subscript_expression)] @flow.place) @flow.slots
 (#not-tagged? @flow.place "slot_key"))
(list_literal (by_ref [(member_access_expression) (nullsafe_member_access_expression) (scoped_property_access_expression) (subscript_expression)] @flow.place)) @flow.slots
(list_literal (_) @tag.slot_key . "=>")
(list_literal "," @flow.slot_next) @flow.slots
(list_literal "=>" . (_) @flow.slot)
(list_literal
  [(string . (string_content) @drill.key .) (encapsed_string . (string_content) @drill.key .) (integer) @drill.key]
  . "=>" . (_) @flow.slot)
((list_literal (_) @drill.computed . "=>" . (_) @flow.slot)
 (#not-is-kind? @drill.computed string encapsed_string integer))
; Each pass replaces what the loop variable held: the value with an
; element of what the loop iterates, the key with its key.
(foreach_statement . (_) @flow.element . [
  (variable_name (name) @def.assigned.name @flow.rebind) @def.assigned @def.assigned.spelled
  (by_ref (variable_name (name) @def.assigned.name @flow.rebind) @def.assigned @def.assigned.spelled)
] @flow.assign)
(foreach_statement . (_) @flow.key .
  (pair . (variable_name (name) @def.assigned.name @flow.rebind) @def.assigned @def.assigned.spelled) @flow.assign)
(foreach_statement . (_) @flow.element .
  (pair (_) . [
    (variable_name (name) @def.assigned.name @flow.rebind) @def.assigned @def.assigned.spelled
    (by_ref (variable_name (name) @def.assigned.name @flow.rebind) @def.assigned @def.assigned.spelled)
  ] .) @flow.assign)
; A caught exception is an instance of the class the clause names, on
; entry to the clause: a write in it may retype the variable. A clause
; naming several (`A | B`) names no single type.
(catch_clause
  type: (type_list . (named_type) @type.annot.entry .)
  name: (variable_name (name) @def.assigned.name @flow.target) @def.assigned @def.assigned.spelled)
; `global $x` makes the function's `$x` the file's: declared there when
; nothing there declares it yet.
(global_declaration (variable_name (name) @closure.capture.global @def.assigned.name) @def.assigned @def.assigned.spelled)
(static_variable_declaration
  name: (variable_name (name) @def.assigned.name @flow.target) @def.assigned @def.assigned.spelled
  value: (_)? @flow.source)
; A call may set the variable it is passed (`preg_match($re, $s, $m)`). The
; language's own variables are declared nowhere.
((argument (variable_name (name) @def.passed.name) @def.passed @def.passed.spelled)
 (#not-any-of? @def.passed.name "this" "GLOBALS" "_SERVER" "_GET" "_POST" "_FILES" "_COOKIE" "_SESSION" "_REQUEST" "_ENV"))
; An assignment writes the place its left side denotes, whatever that is
; (`$x->p = v` writes the property); a compound one writes it too.
(assignment_expression left: (_) @flow.place right: (_) @flow.source) @flow.assign
(reference_assignment_expression left: (_) @flow.place right: (_) @flow.source) @flow.assign
(augmented_assignment_expression
  left: (_) @flow.place
  operator: [".=" "-=" "*=" "/=" "%=" "**=" "<<=" ">>=" "??="]) @flow.source @flow.assign
(augmented_assignment_expression left: (_) @flow.place operator: ["+=" "&=" "|=" "^="])
; `??=` writes only while the place holds nothing: it initialises it.
(augmented_assignment_expression left: (_) @flow.init operator: "??=")
; An increment writes the place it reads, and an unset takes an element out
; of its container.
(update_expression argument: (_) @flow.place) @flow.source @flow.assign
(unset_statement (subscript_expression) @flow.place @flow.remove)
(unset_statement [(variable_name) (dynamic_variable_name) (member_access_expression) (nullsafe_member_access_expression) (scoped_property_access_expression)] @flow.place)

; ---- closures ----
; `use ($x)` holds the variable of the code around the closure as it
; stood at the closure's making. `use (&$x)` is that variable: the
; closure reads it as it stands when it runs and writes it back, and the
; clause declares it there when nothing there does yet.
(anonymous_function_use_clause (variable_name (name) @closure.capture))
(anonymous_function_use_clause
  (by_ref (variable_name (name) @closure.capture.ref @def.assigned.name) @def.assigned.spelled) @def.assigned)

; ---- guards ----
; An atom states what a test proves of its subject, a local `$x` or a
; property `$this->x`: `instanceof` that it is the class named, `isset`
; and `!== null` that it holds a value, `=== null` and `is_null` that it
; holds none. A multi-argument `isset` is a conjunction, so only a single
; argument is an atom. A function named from the global namespace
; (`\is_null`) is the same function; one named from any other namespace is
; not. Loose `==` / `!=` prove nothing: `0 == null` holds.
; `instanceof static` proves the class the guard is written in: the class
; the call is made on is that class or one beneath it.
((binary_expression
   left: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]
   operator: "instanceof"
   right: [(name) (qualified_name)] @narrow.type) @narrow.is
 (#set! narrow.passes "object")
 (#not-eq? @narrow.var "this"))
((function_call_expression
   function: [(name) @_fn (qualified_name . (name) @_fn)]
   arguments: (arguments . (argument [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]) .)) @narrow.set
 (#eq? @_fn "isset")
 (#not-eq? @narrow.var "this"))
((binary_expression
   left: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]
   operator: "!=="
   right: (null)) @narrow.set
 (#not-eq? @narrow.var "this"))
((binary_expression
   left: (null)
   operator: "!=="
   right: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]) @narrow.set
 (#not-eq? @narrow.var "this"))
((binary_expression
   left: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]
   operator: "==="
   right: (null)) @narrow.unset
 (#not-eq? @narrow.var "this"))
((binary_expression
   left: (null)
   operator: "==="
   right: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]) @narrow.unset
 (#not-eq? @narrow.var "this"))
((function_call_expression
   function: [(name) @_fn (qualified_name . (name) @_fn)]
   arguments: (arguments . (argument [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]) .)) @narrow.unset
 (#eq? @_fn "is_null")
 (#not-eq? @narrow.var "this"))
; A test of the kind of value it is. A failed one says what it is not where
; the test holds of every value of the kind: `is_int` holds of some numbers,
; and `is_numeric` of some strings. TODO(kind-tests): `is_resource`, and the
; class `is_countable` and `is_iterable` prove of an object.
((function_call_expression
   function: [(name) @_fn (qualified_name . (name) @_fn)]
   arguments: (arguments . (argument [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]) .)) @narrow.kind
 (#eq? @_fn "is_string")
 (#set! narrow.passes "string")
 (#not-eq? @narrow.var "this"))
((function_call_expression
   function: [(name) @_fn (qualified_name . (name) @_fn)]
   arguments: (arguments . (argument [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]) .)) @narrow.kind
 (#eq? @_fn "is_array")
 (#set! narrow.passes "array")
 (#not-eq? @narrow.var "this"))
((function_call_expression
   function: [(name) @_fn (qualified_name . (name) @_fn)]
   arguments: (arguments . (argument [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]) .)) @narrow.kind
 (#eq? @_fn "is_bool")
 (#set! narrow.passes "bool")
 (#not-eq? @narrow.var "this"))
((function_call_expression
   function: [(name) @_fn (qualified_name . (name) @_fn)]
   arguments: (arguments . (argument [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]) .)) @narrow.kind
 (#eq? @_fn "is_object")
 (#set! narrow.passes "object")
 (#not-eq? @narrow.var "this"))
((function_call_expression
   function: [(name) @_fn (qualified_name . (name) @_fn)]
   arguments: (arguments . (argument [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]) .)) @narrow.kind
 (#any-of? @_fn "is_int" "is_integer" "is_long" "is_float" "is_double")
 (#set! narrow.passes "number")
 (#set! narrow.surely "")
 (#not-eq? @narrow.var "this"))
((function_call_expression
   function: [(name) @_fn (qualified_name . (name) @_fn)]
   arguments: (arguments . (argument [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]) .)) @narrow.kind
 (#eq? @_fn "is_numeric")
 (#set! narrow.passes "number string")
 (#set! narrow.surely "number")
 (#not-eq? @narrow.var "this"))
((function_call_expression
   function: [(name) @_fn (qualified_name . (name) @_fn)]
   arguments: (arguments . (argument [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]) .)) @narrow.kind
 (#eq? @_fn "is_scalar")
 (#set! narrow.passes "string number bool")
 (#not-eq? @narrow.var "this"))
((function_call_expression
   function: [(name) @_fn (qualified_name . (name) @_fn)]
   arguments: (arguments . (argument [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]) .)) @narrow.kind
 (#any-of? @_fn "is_iterable" "is_countable")
 (#set! narrow.passes "array object")
 (#set! narrow.surely "array")
 (#not-eq? @narrow.var "this"))
((function_call_expression
   function: [(name) @_fn (qualified_name . (name) @_fn)]
   arguments: (arguments . (argument [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]) .)) @narrow.kind
 (#eq? @_fn "is_callable")
 (#set! narrow.passes "string array object")
 (#set! narrow.surely "")
 (#not-eq? @narrow.var "this"))
; The same test of the class an object is of, by its name.
((function_call_expression
   function: [(name) @_fn (qualified_name . (name) @_fn)]
   arguments: (arguments . (argument [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]) . (argument (class_constant_access_expression . [(name) (qualified_name)] @narrow.type . (name) @_class)) .)) @narrow.is
 (#set! narrow.passes "object")
 (#eq? @_fn "is_a")
 (#eq? @_class "class")
 (#not-eq? @narrow.var "this"))
((binary_expression
   left: (class_constant_access_expression . [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var] . (name) @_of)
   operator: ["===" "=="]
   right: (class_constant_access_expression . [(name) (qualified_name)] @narrow.type . (name) @_class)) @narrow.is
 (#set! narrow.passes "object")
 (#eq? @_of "class")
 (#eq? @_class "class")
 (#not-eq? @narrow.var "this"))
((binary_expression
   left: (class_constant_access_expression . [(name) (qualified_name)] @narrow.type . (name) @_class)
   operator: ["===" "=="]
   right: (class_constant_access_expression . [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var] . (name) @_of)) @narrow.is
 (#set! narrow.passes "object")
 (#eq? @_of "class")
 (#eq? @_class "class")
 (#not-eq? @narrow.var "this"))
((binary_expression
   left: (function_call_expression
     function: [(name) @_fn (qualified_name . (name) @_fn)]
     arguments: (arguments . (argument [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]) .))
   operator: ["===" "=="]
   right: (class_constant_access_expression . [(name) (qualified_name)] @narrow.type . (name) @_class)) @narrow.is
 (#set! narrow.passes "object")
 (#eq? @_fn "get_class")
 (#eq? @_class "class")
 (#not-eq? @narrow.var "this"))
((binary_expression
   left: (class_constant_access_expression . [(name) (qualified_name)] @narrow.type . (name) @_class)
   operator: ["===" "=="]
   right: (function_call_expression
     function: [(name) @_fn (qualified_name . (name) @_fn)]
     arguments: (arguments . (argument [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]) .))) @narrow.is
 (#set! narrow.passes "object")
 (#eq? @_fn "get_class")
 (#eq? @_class "class")
 (#not-eq? @narrow.var "this"))
; A subject tested for its own truth holds a value where it is true: null
; is false. A false one may be any value (`0`, `''`, `[]`), so the test
; proves nothing where it fails.
((parenthesized_expression [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var] @narrow.truthy)
 (#not-eq? @narrow.var "this"))
((unary_op_expression operator: "!" argument: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var] @narrow.truthy)
 (#not-eq? @narrow.var "this"))
((binary_expression left: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var] @narrow.truthy operator: ["&&" "and" "||" "or"])
 (#not-eq? @narrow.var "this"))
((binary_expression operator: ["&&" "and" "||" "or"] right: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var] @narrow.truthy)
 (#not-eq? @narrow.var "this"))
((conditional_expression condition: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var] @narrow.truthy)
 (#not-eq? @narrow.var "this"))
; `if ($x = f())`, `($x = f()) !== null`: a test of what an assignment
; stored is a test of what it wrote, read as the value written.
((binary_expression
   left: (parenthesized_expression (assignment_expression
     left: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]
     right: (_) @narrow.value))
   operator: "instanceof"
   right: [(name) (qualified_name)] @narrow.type) @narrow.is
 (#set! narrow.passes "object")
 (#not-eq? @narrow.var "this"))
((binary_expression
   left: (parenthesized_expression (assignment_expression
     left: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]
     right: (_) @narrow.value))
   operator: "!=="
   right: (null)) @narrow.set
 (#not-eq? @narrow.var "this"))
((binary_expression
   left: (null)
   operator: "!=="
   right: (parenthesized_expression (assignment_expression
     left: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]
     right: (_) @narrow.value))) @narrow.set
 (#not-eq? @narrow.var "this"))
((binary_expression
   left: (parenthesized_expression (assignment_expression
     left: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]
     right: (_) @narrow.value))
   operator: "==="
   right: (null)) @narrow.unset
 (#not-eq? @narrow.var "this"))
((binary_expression
   left: (null)
   operator: "==="
   right: (parenthesized_expression (assignment_expression
     left: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]
     right: (_) @narrow.value))) @narrow.unset
 (#not-eq? @narrow.var "this"))
((function_call_expression
   function: [(name) @_fn (qualified_name . (name) @_fn)]
   arguments: (arguments . (argument (assignment_expression
     left: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]
     right: (_) @narrow.value)) .)) @narrow.unset
 (#eq? @_fn "is_null")
 (#not-eq? @narrow.var "this"))
((parenthesized_expression (assignment_expression
     left: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]
     right: (_) @narrow.value) @narrow.truthy)
 (#not-eq? @narrow.var "this"))
((unary_op_expression
   operator: "!"
   argument: (assignment_expression
     left: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]
     right: (_) @narrow.value) @narrow.truthy)
 (#not-eq? @narrow.var "this"))
((binary_expression
   operator: ["&&" "and" "||" "or"]
   right: (assignment_expression
     left: [(variable_name (name) @narrow.var) (member_access_expression) @narrow.var]
     right: (_) @narrow.value) @narrow.truthy)
 (#not-eq? @narrow.var "this"))
; A condition built of atoms decides them through its connectives.
(unary_op_expression "!") @narrow.not
(binary_expression operator: ["&&" "and"]) @narrow.and
(binary_expression operator: ["||" "or"]) @narrow.or
(match_condition_list . (_) . (_)) @narrow.or
(parenthesized_expression) @narrow.group
; Where a condition decides what runs: an `if` or `elseif` body and a
; loop body run where it holds, the rest of its chain where it fails (each
; later clause is captured alone, as `@ctl.branch.later`); a ternary yields its body or its alternative; the right of `&&`
; runs where the left holds, of `||` where it fails. An `else` arm is its
; body. A short-circuit written as a statement (`G || throw …`,
; `G or die`) is a chain of its own, so the rest of the block runs where
; its right side does not leave.
(if_statement condition: (_) @ctl.cond body: (_) @ctl.then) @ctl.branch
(else_if_clause condition: (_) @ctl.cond body: (_) @ctl.then) @ctl.branch.later
(if_statement (else_clause body: (_) @ctl.else) @ctl.branch.later)
(conditional_expression condition: (_) @ctl.cond body: (_) @ctl.then) @ctl.branch
(conditional_expression condition: (_) @ctl.cond alternative: (_) @ctl.else) @ctl.branch
(binary_expression left: (_) @ctl.cond operator: ["&&" "and"] right: (_) @ctl.then) @ctl.branch
(binary_expression left: (_) @ctl.cond operator: ["||" "or"] right: (_) @ctl.else) @ctl.branch
; The right of `??` and of `??=` runs where the left is null or unset.
(binary_expression left: (_) @ctl.cond operator: "??" right: (_) @ctl.else.unset) @ctl.branch
(augmented_assignment_expression left: (_) @ctl.cond operator: "??=" right: (_) @ctl.else.unset) @ctl.branch
; `assert(G)` throws where G fails.
((expression_statement (function_call_expression
   function: [(name) @_assert (qualified_name . (name) @_assert)]
   arguments: (arguments . (argument (_) @ctl.cond))))
 @ctl.branch @ctl.else.throws
 (#eq? @_assert "assert"))
; A `match` runs the first arm that fits, as an `if` chain does, or throws
; where none does. Under `match (true)` an arm fits where one of its
; conditions holds, so those decide what the code in it knows. Any other
; subject is compared, which says nothing of a condition written as a test.
((match_expression
   condition: (parenthesized_expression (boolean) @_true)
   body: (match_block (_) @tag.tested_clause))
 (#any-of? @_true "true" "TRUE" "True"))
(match_block . (_) @tag.first_case)
((match_block . (match_conditional_expression conditional_expressions: (_) @ctl.cond return_expression: (_) @ctl.then) @_arm) @ctl.branch
 (#tagged? @_arm "tested_clause"))
((match_conditional_expression conditional_expressions: (_) @ctl.cond return_expression: (_) @ctl.then) @ctl.branch.later
 (#tagged? @ctl.branch.later "tested_clause")
 (#not-tagged? @ctl.branch.later "first_case"))
((match_block (match_conditional_expression) @ctl.branch.later . ","? . "}" @ctl.else.throws)
 (#tagged? @ctl.branch.later "tested_clause")
 (#not-tagged? @ctl.branch.later "first_case"))
((match_block . (match_conditional_expression) @_arm . ","? . "}" @ctl.else.throws) @ctl.branch
 (#tagged? @_arm "tested_clause"))
((match_block . (match_conditional_expression "=>" @ctl.cond return_expression: (_) @ctl.then) @_arm . (_)) @ctl.branch
 (#not-tagged? @_arm "tested_clause"))
((match_block (match_conditional_expression "=>" @ctl.cond return_expression: (_) @ctl.then) @ctl.branch.later . (_))
 (#not-tagged? @ctl.branch.later "tested_clause")
 (#not-tagged? @ctl.branch.later "first_case"))
; Past a `match` one arm ran, so the last is what runs where no other did.
((match_block (match_conditional_expression return_expression: (_) @ctl.else) @ctl.branch.later .)
 (#not-tagged? @ctl.branch.later "tested_clause")
 (#not-tagged? @ctl.branch.later "first_case"))
((match_block (match_default_expression return_expression: (_) @ctl.else) @ctl.branch.later .)
 (#not-tagged? @ctl.branch.later "first_case"))
; A `default` ahead of other arms is one more that may run.
((match_block (match_default_expression "default" @ctl.cond return_expression: (_) @ctl.then) @ctl.branch.later . (_))
 (#not-tagged? @ctl.branch.later "first_case"))
(match_block . (match_default_expression "default" @ctl.cond return_expression: (_) @ctl.then) . (_)) @ctl.branch
; A loop runs its body while its test holds (a `foreach` while items
; remain), a `for`'s update after each pass. `break` and `continue` leave a
; `switch` as they leave a loop, and `break 2` the second around them.
(while_statement condition: (_) @ctl.cond body: (_) @ctl.loop.body) @ctl.loop
(for_statement body: (_) @ctl.loop.body) @ctl.loop
(for_statement condition: (_) @ctl.cond) @ctl.loop
(for_statement update: (_) @ctl.loop.step) @ctl.loop
(foreach_statement body: (_) @ctl.loop.body) @ctl.loop
; A `foreach` tests for a next item as it binds it.
(foreach_statement (_) @ctl.cond . body: (_)) @ctl.loop
(do_statement body: (_) @ctl.loop.body condition: (_) @ctl.cond) @ctl.loop.once
(switch_statement body: (_) @ctl.loop.body @ctl.block.next)
; A `switch` runs from the case its value picks, on through the ones below
; until something leaves: a case runs or is passed over, and the next starts
; from either. Past the last one nothing ran, which a `default` rules out
; wherever it stands, so there the last case has no way around it.
(switch_block (default_statement)) @tag.defaulted
(switch_block (case_statement value: (_) @ctl.cond) @ctl.branch @ctl.then.rest . (_))
(switch_block (default_statement "default" @ctl.cond) @ctl.branch @ctl.then.rest . (_))
((switch_block (case_statement value: (_) @ctl.cond) @ctl.branch @ctl.then.rest .) @_cases
 (#not-tagged? @_cases "defaulted"))
; A try runs its body; where the body unwinds, a catch; past both, its
; finally.
(try_statement body: (_) @ctl.try.body) @ctl.try
(try_statement (catch_clause) @ctl.try.catch) @ctl.try
(try_statement (finally_clause body: (_) @ctl.try.finally)) @ctl.try
; Where a tried body may unwind: a call or a construction, an include, a
; throw, or a division, which throws on a zero divisor. A write nothing here
; follows in the body reaches no catch.
[(function_call_expression) (member_call_expression) (nullsafe_member_call_expression)
 (scoped_call_expression) (object_creation_expression) (include_expression)
 (include_once_expression) (require_expression) (require_once_expression)
 (throw_expression)] @ctl.raise
(binary_expression operator: ["/" "%"]) @ctl.raise
(expression_statement (binary_expression left: (_) @ctl.cond operator: ["&&" "and" "||" "or"])) @ctl.stmt

; A statement that leaves its block: nothing after it there runs, and
; whether a chain of arms falls through follows from its arms' statements
; (`query_extract/extract/narrowing.rs`). `die` and a called `exit` are
; calls by the grammar's reading (`die;` a bare name), and the language
; reserves both words, so their spelling names them, from the global
; namespace too (`\exit(1)`).
(return_statement) @ctl.leave.return
(continue_statement (integer)? @ctl.levels) @ctl.leave.continue
(break_statement (integer)? @ctl.levels) @ctl.leave.break
; A `goto` lands on the statement of its function that its name labels.
(goto_statement (name) @ctl.label) @ctl.leave.jump
(named_label_statement (name) @ctl.label) @ctl.landing
(exit_statement) @ctl.leave.exit
(expression_statement (throw_expression)) @ctl.leave.throw
((expression_statement
   [(function_call_expression function: [(name) @_exit (qualified_name . (name) @_exit)]) (name) @_exit]) @ctl.leave.exit
 (#any-of? @_exit "die" "exit"))
; The right side of a short-circuit leaves the same way (`G || throw …`).
(binary_expression operator: ["&&" "and" "||" "or" "??"] right: (throw_expression) @ctl.leave.throw)
; So does an arm that is a throw.
(conditional_expression body: (throw_expression) @ctl.leave.throw)
(conditional_expression alternative: (throw_expression) @ctl.leave.throw)
(match_conditional_expression return_expression: (throw_expression) @ctl.leave.throw)
(match_default_expression return_expression: (throw_expression) @ctl.leave.throw)
((binary_expression
   operator: ["&&" "and" "||" "or"]
   right: [(function_call_expression function: [(name) @_exit (qualified_name . (name) @_exit)]) (name) @_exit] @ctl.leave.exit)
 (#any-of? @_exit "die" "exit"))
; A bare block's statements run where it stands.
[(compound_statement) (case_statement) (default_statement)] @flow.block

; How a call to a function ends is how its body does; a call a statement
; runs (the statement itself, or the value an assignment stores) lets
; control past it only if it comes back (`docs/adr/cfg-tier.md` §Effects).
(function_definition body: (compound_statement) @ctl.body.hoisted)
(method_declaration body: (compound_statement) @ctl.body.hoisted)
(anonymous_function body: (compound_statement) @ctl.body)
(expression_statement [(function_call_expression) (member_call_expression) (nullsafe_member_call_expression) (scoped_call_expression)] @ctl.gate)
(assignment_expression right: [(function_call_expression) (member_call_expression) (nullsafe_member_call_expression) (scoped_call_expression)] @ctl.gate)
(parenthesized_expression [(function_call_expression) (member_call_expression) (nullsafe_member_call_expression) (scoped_call_expression)] @ctl.gate)
; The `gate` walk, rooted at `@ctl.gate`: each node links to the one a
; level out that runs it whenever it runs, so `a = (b = f())` gates at any
; depth. The walk's end is the statement.
(expression_statement (_) @link.from.gate) @link.outer
(assignment_expression right: (_) @link.from.gate) @link.outer
((parenthesized_expression (_) @link.from.gate) @link.outer
 (#not-is-kind? @link.from.gate comment))

; ---- how a call ends ----
; A `never` return says a call never comes back; how it leaves is the
; body's business.
(function_definition name: (name) @ends.never return_type: (bottom_type))
(method_declaration name: (name) @ends.never return_type: (bottom_type))

; ---- calls ----
; A call's value is an Invoke of its callee on its arguments, and the
; argument list rides the callee's match. `...$xs` passes any number of
; values. A named argument (`f(a: 1)`) is one more argument in its written
; place, and its name is a key the callee takes, written `a: `.
; The words the language reserves are none, though the grammar reads them as
; calls: `isset` and `empty` test what they are given, and no function has
; the name of one.
((function_call_expression
   function: (name) @ref.call
   arguments: (arguments ((_) @arity.arg ","?)*) @arity.args) @expr.call
 (#not-match? @ref.call "^(?i:isset|empty|eval|die|exit)$"))
; A qualified function is named by its whole spelling and rewritten at its
; leaf.
((function_call_expression
   function: (qualified_name (name) @ref.call) @ref.spelled
   arguments: (arguments ((_) @arity.arg ","?)*) @arity.args) @expr.call
 (#not-match? @ref.call "^(?i:die|exit)$"))
; A question whether a name is declared refers to it, declared or not: a
; string spells it whole, and `Dog::class` as the file does.
((function_call_expression
   function: [(name) @_asks (qualified_name . (name) @_asks)]
   arguments: (arguments . (argument [(string) (encapsed_string)] @asked.class)))
 (#match? @_asks "^(?i:class_exists|interface_exists|trait_exists|enum_exists)$"))
((function_call_expression
   function: [(name) @_asks (qualified_name . (name) @_asks)]
   arguments: (arguments . (argument (class_constant_access_expression
     . [(name) @asked.class (qualified_name (name) @asked.class)]
       (name) @_class .))))
 (#match? @_asks "^(?i:class_exists|interface_exists|trait_exists|enum_exists)$")
 (#eq? @_class "class"))
((function_call_expression
   function: [(name) @_asks (qualified_name . (name) @_asks)]
   arguments: (arguments . (argument [(string) (encapsed_string)] @asked.function)))
 (#match? @_asks "^(?i:function_exists|is_callable)$"))
((function_call_expression
   function: [(name) @_asks (qualified_name . (name) @_asks)]
   arguments: (arguments . (argument [(string) (encapsed_string)] @asked.constant)))
 (#match? @_asks "^(?i:defined)$"))
((function_call_expression
   function: [(name) @_asks (qualified_name . (name) @_asks)]
   arguments: (arguments . (argument (_) @member.recv) . (argument [(string) (encapsed_string)] @asked.method)))
 (#match? @_asks "^(?i:method_exists)$"))
((function_call_expression
   function: [(name) @_asks (qualified_name . (name) @_asks)]
   arguments: (arguments . (argument (array_creation_expression
     . (array_element_initializer (_) @member.recv .) . (array_element_initializer [(string) (encapsed_string)] @asked.method .) .))))
 (#match? @_asks "^(?i:is_callable)$"))
; A variable called (`$g(a: 1)`) is a read of the value it holds, and the
; call reaches the callable that value is: its named arguments are that
; callable's keys.
(function_call_expression
  function: (variable_name (name) @expr.read.var.name) @expr.read.var @expr.callee
  arguments: (arguments ((_) @arity.arg ","?)*) @arity.args) @expr.call
(function_call_expression
  function: [(parenthesized_expression) (function_call_expression) (member_call_expression)
             (scoped_call_expression) (nullsafe_member_call_expression) (subscript_expression)
             (string) (encapsed_string) (array_creation_expression)] @expr.callee
  arguments: (arguments ((_) @arity.arg ","?)*) @arity.args) @expr.call
; `f(...)`, `$o->m(...)` and `A::m(...)` call nothing: each is the closure
; `fn(...$args) => f(...$args)`, and the `...` is what it is called with.
([(function_call_expression arguments: (arguments (variadic_placeholder)))
  (member_call_expression arguments: (arguments (variadic_placeholder)))
  (scoped_call_expression arguments: (arguments (variadic_placeholder)))] @def.anon)
(arguments (variadic_placeholder) @arity.spread @arity.spread_names)
; An unpacked array gives its entries, by name where they have one, and an
; argument passed by name or unpacked holds the value written in it.
(arguments (argument (variadic_unpacking)) @arity.spread @arity.spread_names)
(argument (variadic_unpacking (_) @expr.wrapper.inner) @expr.wrapper)
((argument name: (name) (_) @expr.wrapper.inner .) @expr.wrapper
 (#not-is-kind? @expr.wrapper.inner comment))
((argument name: (name) @arity.label) (#set! label.written ": "))

; ---- constants ----
; A name, bare or qualified, where a value is read is a constant: it
; references the constant its spelling names, looked up like a function's
; (the namespace in force, then the global one). A name anywhere else is a
; function, a class, a member, a label, a named argument or a declaration,
; each its own pattern's; `instanceof` names a class. `true`, `false` and
; `null` are literals of their own, and `die` and `exit` the language's.
(([(name) @ref.constant
   (qualified_name (name) @ref.constant) @ref.spelled] @_value)
 (#has-parent? @_value
   echo_statement expression_statement return_statement print_intrinsic
   throw_expression yield_expression exit_statement
   assignment_expression augmented_assignment_expression reference_assignment_expression
   parenthesized_expression conditional_expression unary_op_expression cast_expression
   clone_expression error_suppression_expression sequence_expression
   array_element_initializer variadic_unpacking dynamic_variable_name arrow_function
   case_statement match_condition_list match_conditional_expression match_default_expression
   for_statement foreach_statement
   include_expression include_once_expression require_expression require_once_expression
   simple_parameter property_element property_promotion_parameter static_variable_declaration)
 (#not-any-of? @_value "die" "exit"))
; A key in a string is a constant's name between braces (`"{$a[ID]}"`) and
; its own text without them (`"$a[ID]"`).
((subscript_expression
   . (_) [(name) @ref.constant
          (qualified_name (name) @ref.constant) @ref.spelled]) @_read
 (#not-has-parent? @_read encapsed_string heredoc_body shell_command_expression))
[(encapsed_string "{" . (subscript_expression . (_) (name) @ref.constant))
 (heredoc_body "{" . (subscript_expression . (_) (name) @ref.constant))
 (shell_command_expression "{" . (subscript_expression . (_) (name) @ref.constant))]
(argument
  !name
  [(name) @ref.constant
   (qualified_name (name) @ref.constant) @ref.spelled])
(argument
  name: (_)
  [(name) @ref.constant
   (qualified_name (name) @ref.constant) @ref.spelled])
(const_element
  (name)
  .
  [(name) @ref.constant
   (qualified_name (name) @ref.constant) @ref.spelled])
(enum_case
  value: [(name) @ref.constant
          (qualified_name (name) @ref.constant) @ref.spelled])
(binary_expression
  left: [(name) @ref.constant
         (qualified_name (name) @ref.constant) @ref.spelled])
((binary_expression
   operator: _ @_op
   right: [(name) @ref.constant
           (qualified_name (name) @ref.constant) @ref.spelled])
 (#not-eq? @_op "instanceof"))

; ---- members ----
; `$x->m()` calls the method `m` of the receiver's class and `$x->p` reads
; its property `p`, named without the `$` it is declared with; the nullsafe
; `?->` reaches the same members. What `$x->$m` names is a value's
; to say.
(member_call_expression
  object: (_) @member.recv
  "->" @member.op
  name: (name) @ref.member.call
  arguments: (arguments ((_) @arity.arg ","?)*) @arity.args) @expr.call
(nullsafe_member_call_expression
  object: (_) @member.recv
  "?->" @member.op
  name: (name) @ref.member.call
  arguments: (arguments ((_) @arity.arg ","?)*) @arity.args) @expr.call
(member_access_expression
  object: (_) @member.recv
  "->" @member.op
  name: (name) @ref.member.value) @expr.member
(nullsafe_member_access_expression
  object: (_) @member.recv
  "?->" @member.op
  name: (name) @ref.member.value) @expr.member
; `->` reads an instance property; finding a static one there is PHP's
; error, so it is looked for only when no instance property answers.
(member_access_expression name: (name) @space.property @space.static_property.illegal)
(nullsafe_member_access_expression name: (name) @space.property @space.static_property.illegal)
; `Foo::$x` reads a static property of the class `Foo` names (`self::`
; the class the code is written in, `static::` the class the call is made
; on, `parent::` the one it extends, any other expression the class of the
; object it gives), named without its `$`; finding an instance property
; there is PHP's error.
(scoped_property_access_expression
  scope: [(name) (qualified_name)] @member.recv @receiver.class
  "::" @member.op
  name: (variable_name (name) @ref.member.value)) @expr.member
((scoped_property_access_expression
  scope: (relative_scope) @member.recv @receiver.enclosing
  "::" @member.op
  name: (variable_name (name) @ref.member.value)) @expr.member
 (#eq? @receiver.enclosing "self"))
((scoped_property_access_expression
  scope: (relative_scope) @member.recv @receiver.called
  "::" @member.op
  name: (variable_name (name) @ref.member.value)) @expr.member
 (#eq? @receiver.called "static"))
((scoped_property_access_expression
  scope: (relative_scope) @member.recv @receiver.super
  "::" @member.op
  name: (variable_name (name) @ref.member.value)) @expr.member
 (#eq? @receiver.super "parent"))
((scoped_property_access_expression
  scope: (_) @member.recv
  "::" @member.op
  name: (variable_name (name) @ref.member.value)) @expr.member
 (#not-is-kind? @member.recv name qualified_name relative_scope))
(scoped_property_access_expression
  name: (variable_name (name) @space.static_property @space.property.illegal))
; `Foo::X` reads a class constant, through the same receivers.
((class_constant_access_expression
   . [(name) (qualified_name)] @member.recv @receiver.class
   "::" @member.op
   . (name) @ref.member.value @space.constant) @expr.member
 (#not-has-parent? @expr.member use_as_clause use_instead_of_clause)
 (#not-eq? @ref.member.value "class"))
((class_constant_access_expression
   . (relative_scope) @member.recv @receiver.enclosing
   "::" @member.op
   . (name) @ref.member.value @space.constant) @expr.member
 (#eq? @receiver.enclosing "self")
 (#not-eq? @ref.member.value "class"))
((class_constant_access_expression
   . (relative_scope) @member.recv @receiver.called
   "::" @member.op
   . (name) @ref.member.value @space.constant) @expr.member
 (#eq? @receiver.called "static")
 (#not-eq? @ref.member.value "class"))
((class_constant_access_expression
   . (relative_scope) @member.recv @receiver.super
   "::" @member.op
   . (name) @ref.member.value @space.constant) @expr.member
 (#eq? @receiver.super "parent")
 (#not-eq? @ref.member.value "class"))
((class_constant_access_expression
   . (_) @member.recv
   "::" @member.op
   . (name) @ref.member.value @space.constant) @expr.member
 (#not-is-kind? @member.recv name qualified_name relative_scope)
 (#not-eq? @ref.member.value "class"))
; `Foo::m()` calls the method of the class `Foo` names; `self::` names the
; class whose method the call is written in, `static::` the class the call
; running that method is made on, `parent::` the class it extends. A call
; through `self::` or `parent::` forwards: it runs on the calling method's
; own object, so a `static` in the method it reaches is still the class
; the outer call was made on.
(scoped_call_expression
  scope: [(name) (qualified_name)] @member.recv @receiver.class
  "::" @member.op
  name: (name) @ref.member.call
  arguments: (arguments ((_) @arity.arg ","?)*) @arity.args) @expr.call
((scoped_call_expression
  scope: (relative_scope) @member.recv @member.forward @receiver.enclosing
  "::" @member.op
  name: (name) @ref.member.call
  arguments: (arguments ((_) @arity.arg ","?)*) @arity.args) @expr.call
 (#eq? @receiver.enclosing "self"))
((scoped_call_expression
  scope: (relative_scope) @member.recv @receiver.called
  "::" @member.op
  name: (name) @ref.member.call
  arguments: (arguments ((_) @arity.arg ","?)*) @arity.args) @expr.call
 (#eq? @receiver.called "static"))
((scoped_call_expression
  scope: (relative_scope) @member.recv @member.forward @receiver.super
  "::" @member.op
  name: (name) @ref.member.call
  arguments: (arguments ((_) @arity.arg ","?)*) @arity.args) @expr.call
 (#eq? @receiver.super "parent"))
; `$cls::m()` and `f()::m()` call the method of the class the expression
; gives.
((scoped_call_expression
  scope: (_) @member.recv
  "::" @member.op
  name: (name) @ref.member.call
  arguments: (arguments ((_) @arity.arg ","?)*) @arity.args) @expr.call
 (#not-is-kind? @member.recv name qualified_name relative_scope))
; `$o->$m()` and `A::$m()` call the method `$m` holds the name of.
(member_call_expression
  object: (_) @member.recv
  name: (variable_name) @expr.callee
  arguments: (arguments ((_) @arity.arg ","?)*) @arity.args) @expr.call
(nullsafe_member_call_expression
  object: (_) @member.recv
  name: (variable_name) @expr.callee
  arguments: (arguments ((_) @arity.arg ","?)*) @arity.args) @expr.call
(scoped_call_expression
  scope: (_) @member.recv
  name: (variable_name) @expr.callee
  arguments: (arguments ((_) @arity.arg ","?)*) @arity.args) @expr.call
(scoped_call_expression scope: [(name) (qualified_name)] @receiver.class name: (variable_name))
((scoped_call_expression scope: (relative_scope) @receiver.enclosing name: (variable_name))
 (#eq? @receiver.enclosing "self"))
((scoped_call_expression scope: (relative_scope) @receiver.called name: (variable_name))
 (#eq? @receiver.called "static"))
((scoped_call_expression scope: (relative_scope) @receiver.super name: (variable_name))
 (#eq? @receiver.super "parent"))
; The class a static call names is a class reference.
(scoped_call_expression scope: (name) @ref.type)
(scoped_call_expression scope: (qualified_name (name) @ref.type) @ref.spelled)

; What an operator reaches: after `->` or `?->` one of the object's methods
; or properties, after `::` one of the class's methods, constants or static
; properties, or `class`, the class itself (`Foo::class`). A method `::`
; reaches runs on no object, so an instance one is reached only where the
; call forwards the object the calling method runs on: from an instance
; method of the class named or one it extends (`parent::__construct()`);
; elsewhere it is PHP's Error. A static property is written after `::` as
; declared, `$` and all. Completion offers what the operator reaches.
"->" @member.op.arrow @space.method @space.property
"?->" @member.op.arrow @space.method @space.property
("::" @space.method.forward @space.constant
 (#set! member.word "class"))
"::" @space.static_property.spelled
; The `$` of a static property is part of the member written: completing
; `Foo::$` replaces it.
(scoped_property_access_expression name: (variable_name) @member.spelled)

; ---- construction ----
; `new Foo(…)` calls the constructor of the class `Foo` names on its
; arguments, and its value is an instance of that class; with no argument
; list it passes none. The class token is a reference to the class. `self`
; names the class the method is written in, `static` the class the call
; running it is made on, `parent` the class it extends, and any other
; expression (`new $cls`, `new ($o->kind)`) the class it gives.
((object_creation_expression
   . (name) @member.recv @receiver.class @ref.type
   (arguments ((_) @arity.arg ","?)*)?) @expr.construct @arity.args
 (#not-any-of? @receiver.class "self" "static" "parent"))
(object_creation_expression
  . (qualified_name (name) @ref.type) @member.recv @receiver.class @ref.spelled
  (arguments ((_) @arity.arg ","?)*)?) @expr.construct @arity.args
((object_creation_expression
   . (name) @member.recv @receiver.enclosing
   (arguments ((_) @arity.arg ","?)*)?) @expr.construct @arity.args
 (#eq? @receiver.enclosing "self"))
((object_creation_expression
   . (name) @member.recv @receiver.called
   (arguments ((_) @arity.arg ","?)*)?) @expr.construct @arity.args
 (#eq? @receiver.called "static"))
((object_creation_expression
   . (name) @member.recv @receiver.super
   (arguments ((_) @arity.arg ","?)*)?) @expr.construct @arity.args
 (#eq? @receiver.super "parent"))
((object_creation_expression
   . (_) @member.recv
   (arguments ((_) @arity.arg ","?)*)?) @expr.construct @arity.args
 (#not-is-kind? @member.recv name qualified_name anonymous_class comment))
; An attribute `#[Route(…)]` constructs its class on its arguments when
; it is read, so its arguments are a constructor call's.
(attribute
  . (name) @member.recv @receiver.class @ref.type
  parameters: (arguments ((_) @arity.arg ","?)*)?) @expr.construct @arity.args
(attribute
  . (qualified_name (name) @ref.type) @member.recv @receiver.class @ref.spelled
  parameters: (arguments ((_) @arity.arg ","?)*)?) @expr.construct @arity.args
; `new class(…) {…}` declares a class with no name, one per place it is
; written, and constructs it there: its `class` keyword anchors both. Its
; parents and its body are a class's, its body's names in force only for
; code written directly in it, as a named class's are. The arguments are code
; of what is around it: `new class($this) {…}` passes the object at hand.
(anonymous_class "class" @def.class.anchor @context.class body: (_) @scope.direct) @def.class
(anonymous_class
  "class" @def.class.anchor
  (base_clause
    [(name) @parent.super @ref.type
     (qualified_name (name) @ref.type) @parent.super @ref.spelled]))
(anonymous_class
  "class" @def.class.anchor
  (class_interface_clause
    [(name) @parent @ref.type
     (qualified_name (name) @ref.type) @parent @ref.spelled]))
(anonymous_class
  "class" @def.class.anchor
  body: (declaration_list
    (use_declaration
      [(name) @parent.mixin @ref.type
       (qualified_name (name) @ref.type) @parent.mixin @ref.spelled])))
(object_creation_expression
  (anonymous_class
    "class" @member.recv @receiver.declared
    (arguments ((_) @arity.arg ","?)*)?)) @expr.construct @arity.args

; ---- class literals ----
; `Foo::class` is the class `Foo` names, as a value; `self::class` is the
; class the method is written in, `static::class` the class the call
; running it is made on, `parent::class` the class it extends. The class
; token
; of a class literal and of a class constant `Foo::BAR` is a class
; reference.
((class_constant_access_expression
   . [(name) (qualified_name)] @receiver.class
   . (name) @_member) @expr.class
 (#eq? @_member "class"))
((class_constant_access_expression
   . (relative_scope) @receiver.enclosing
   . (name) @_member) @expr.class
 (#eq? @receiver.enclosing "self")
 (#eq? @_member "class"))
((class_constant_access_expression
   . (relative_scope) @receiver.called
   . (name) @_member) @expr.class
 (#eq? @receiver.called "static")
 (#eq? @_member "class"))
((class_constant_access_expression
   . (relative_scope) @receiver.super
   . (name) @_member) @expr.class
 (#eq? @receiver.super "parent")
 (#eq? @_member "class"))
(class_constant_access_expression . (name) @ref.type)
(class_constant_access_expression . (qualified_name (name) @ref.type) @ref.spelled)

; ---- the use-map ----
; A row binds in the table its keyword names: none the class table,
; `function` the function table, `const` the constant table, so a class and
; a function imported under one name never meet. A group's keyword covers
; every clause in it; a clause outside a group, or in a group without one,
; carries its own. The `.` anchor pins the name to the clause's first named
; child, so the alias node never matches as a second name. An imported
; class's leaf references the class the row names, so a rename of the class
; rewrites the `use` line too; the ref is the leaf alone, since the row it
; sits in already names the class in full (`spelled_identity`). An imported
; function's or constant's leaf references the function or constant the row
; names the same way.
(namespace_use_declaration
  (namespace_use_clause
    !type
    . [(name) @import.name @ref.type
       (qualified_name (name) @ref.type) @import.name]
    alias: (name)? @import.alias))
(namespace_use_declaration
  (namespace_use_clause
    type: "function" @import.function
    . [(name) @import.name @ref.import
       (qualified_name (name) @ref.import) @import.name]
    alias: (name)? @import.alias))
(namespace_use_declaration
  (namespace_use_clause
    type: "const" @import.constant
    . [(name) @import.name @ref.constant
       (qualified_name (name) @ref.constant) @import.name]
    alias: (name)? @import.alias))
; A `use` line still being typed, with no `;` yet, is an ERROR that holds
; the keyword and the path: it states the import all the same, so the
; cursor's module-path slot and the use-map read it.
(ERROR
  "use"
  .
  (namespace_name) @import.name)
; `use A\B\{C, D as E}`: each clause hangs off the shared prefix.
(namespace_use_declaration
  !type
  (namespace_name) @import.prefix
  body: (namespace_use_group
    (namespace_use_clause
      !type
      . (name) @import.name @ref.type
      alias: (name)? @import.alias)))
(namespace_use_declaration
  type: "function" @import.function
  (namespace_name) @import.prefix
  body: (namespace_use_group
    (namespace_use_clause
      . (name) @import.name @ref.import
      alias: (name)? @import.alias)))
(namespace_use_declaration
  type: "const" @import.constant
  (namespace_name) @import.prefix
  body: (namespace_use_group
    (namespace_use_clause
      . (name) @import.name @ref.constant
      alias: (name)? @import.alias)))
(namespace_use_declaration
  !type
  (namespace_name) @import.prefix
  body: (namespace_use_group
    (namespace_use_clause
      type: "function" @import.function
      . (name) @import.name @ref.import
      alias: (name)? @import.alias)))
(namespace_use_declaration
  !type
  (namespace_name) @import.prefix
  body: (namespace_use_group
    (namespace_use_clause
      type: "const" @import.constant
      . (name) @import.name @ref.constant
      alias: (name)? @import.alias)))

; ---- half-typed code: the expression brackets the cursor reparse may close
; when the user has not typed the closer yet (`f(a, |`). A token fact, stated
; once for the document. Never a block brace: an unclosed `{` is the normal
; state while writing a body, and closing it would buy a retry per request
; for nothing a cursor arm reads. The end of a statement is here because the
; name after `->` may be a variable or stand on the next line, so a half-typed
; `$this->` takes the line below as its member. ----
((ERROR) (#recover-pair! "(" ")") (#recover-pair! "[" "]") (#recover-end! ";"))
