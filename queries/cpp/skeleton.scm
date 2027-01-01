; C++ language pack — Tier 1 (ring-1 skeleton): outline, scopes,
; namespaces, includes, calls. The capture vocabulary is the
; language-neutral contract the driver reads; node kinds are C++'s.
;
; What the preprocessor costs this tier is MEASURED by the obstacle
; course (cpp_obstacle.rs): declaration-generating macros (ring 3) are
; invisible here by construction, and declarator-position macros
; corrupt the parse (a `class API_EXPORT Foo` reparses as a function) —
; that damage is the input to the preprocessing-design question, not a
; bug in these patterns.

; ---- includes: the import edge (header path is the module name).
; capture the string CONTENT for quoted paths so the cache key is the
; clean relative path ("util.h", not "\"util.h\""); system <...>
; headers have no content node, so keep the whole token. ----
; `#include` splices a PATH and binds no name, so the capture says so; the
; path-shaped lanes (goto-def on a header, "who includes this") are on for a
; language whose document mints it.
(preproc_include path: (string_literal (string_content) @import.path))
(preproc_include path: (system_lib_string) @import.path)

; ---- #define macros become SYMBOLS (completion / goto-def / outline).
; For a macro-heavy API (perl5: Newx/SvPV; embedded HALs) the macros ARE
; the surface. Object-like (`#define MAX 1`) → a constant (Variable);
; function-like (`#define MIN(a,b) ...`) → a callable (Sub).
(preproc_def name: (identifier) @def.var.name) @def.var
; …and tagged a macro, so it presents as one (hover says "macro").
(preproc_def name: (identifier) @mark.macro)
; a distinct skel-kind (not the plain "sub" a real function uses) so the
; Symbol can be tagged "macro" (hover/completion say "macro", not
; "function") while still resolving as a callable Sub everywhere else.
(preproc_function_def name: (identifier) @def.macro.name) @def.macro
; An object-like macro whose body is a bare type spelling is a TYPE ALIAS the
; same as a `typedef` — `#define PERL_BITFIELD16 U16` / `#define BITF16 unsigned`.
; The alias graph resolves it (incl. cross-file, since the #define is a
; file-scope symbol): a field typed `PERL_BITFIELD16` in another header chases
; through to `unsigned short`. Non-type bodies (`#define MAX 100`) are gated out
; at emission by `annot_type`.
(preproc_def name: (identifier) @macro.alias.name value: (preproc_arg) @macro.alias.of)

; ---- namespaces: a Package SYMBOL (so its members nest under it in the
; outline) + a sticky context + a real scope for its body ----
(namespace_definition
  name: (namespace_identifier) @def.package.name @context.namespace
  body: (declaration_list) @scope) @def.package

; `inline namespace v11` — a name-only sibling (the def/scope/context still
; come from the base pattern above; an optional "inline"? capture there would
; kill the pattern's other captures). The extractor joins by name span and
; tags the Package symbol "inline", so the qualified-completion gather lifts
; its members into the enclosing namespace (C++ inline-namespace
; transparency).
(namespace_definition
  "inline"
  name: (namespace_identifier) @ns.inline)

; ---- type defs: class / struct / union / enum ----
; @context.class tags the body's members with the class name (package),
; so member completion (`obj.`) and symbol_in_class resolve them.
(class_specifier
  name: (type_identifier) @def.class.name @context.class
  body: (field_declaration_list) @scope) @def.class
(struct_specifier
  name: (type_identifier) @def.class.name @context.class
  body: (field_declaration_list) @scope) @def.class

; out-of-line nested class definition `class Outer::Inner { ... }` — the
; name is a qualified_identifier; @qualifier carries the `Outer::` owner.
(class_specifier
  name: (qualified_identifier
    scope: (_) @qualifier
    name: (type_identifier) @def.class.name @context.class)
  body: (field_declaration_list) @scope) @def.class

; ---- class template specializations (full `template<> struct X<A>` and
; partial `struct X<T*>`): the name is a `template_type`, and the spec is
; its OWN Class (per-spec identity — a spec REPLACES the primary's members
; wholesale, so it must own a distinct member table; fork 4 of
; docs/adr/cpp-templates.md). The symbol/package name is the canonical
; template spelling (`formatter<int, char>` — see
; `canonical_template_spelling`); @spec.primary records the base name so
; extraction mints the `Specializes` family edge (goto-implementation
; traverses it; member resolution never does). The inner `type_identifier`
; also fires the @ref.type catch-all, so gr/rename on the primary reach
; each spec's name token. ----
(class_specifier
  name: (template_type name: (type_identifier) @spec.primary) @def.class.name @context.class
  body: (field_declaration_list) @scope) @def.class
(struct_specifier
  name: (template_type name: (type_identifier) @spec.primary) @def.class.name @context.class
  body: (field_declaration_list) @scope) @def.class

; ---- template parameter names, joined to the class they parameterize
; (`template <typename T, class U> class Box` → Box's params [T, U];
; a partial spec `template <typename T> struct fmt<vector<T>>` keys its
; params under the spec's canonical spelling). One match per param; the
; driver orders by source position. This is the substitution axis
; instantiation-aware typing reads (`FileAnalysis.template_params`).
(template_declaration
  parameters: (template_parameter_list
    [(type_parameter_declaration (type_identifier) @tmpl.param)
     (optional_type_parameter_declaration name: (type_identifier) @tmpl.param)])
  [(class_specifier name: (_) @tmpl.owner)
   (struct_specifier name: (_) @tmpl.owner)])

; ---- inheritance: `class Circle : public Shape` → Circle parent Shape.
; A dedicated pattern (non-inheriting classes keep matching the body
; pattern above); one @parent per base, so multiple inheritance works.
(class_specifier
  name: (type_identifier) @def.class.name
  (base_class_clause (type_identifier) @parent))
(struct_specifier
  name: (type_identifier) @def.class.name
  (base_class_clause (type_identifier) @parent))
; template BASE (`struct D : base<T>` / the fmt idiom `formatter<X> :
; formatter<string_view>`): TWO parent edges per base — the canonical
; template spelling (joins a per-spec Class when one exists) and the bare
; base name (joins the primary; the dependent `base<T>` spelling names no
; class, so member resolution falls through to the primary). The walk's
; seen-set dedups; a miss on either edge resolves to nothing, harmlessly.
(class_specifier
  name: [(type_identifier) (template_type)] @def.class.name
  (base_class_clause (template_type name: (type_identifier) @parent) @parent))
(struct_specifier
  name: [(type_identifier) (template_type)] @def.class.name
  (base_class_clause (template_type name: (type_identifier) @parent) @parent))
; spec defs inherit through plain bases too
(class_specifier
  name: (template_type) @def.class.name
  (base_class_clause (type_identifier) @parent))
(struct_specifier
  name: (template_type) @def.class.name
  (base_class_clause (type_identifier) @parent))
; namespace-QUALIFIED bases (`: public detail::buffer<T>`, `: detail::tag`)
; — the fmt idiom. The qualifier drops (classes key unqualified, same as
; `annot_type`); the template form gets the same two edges as above.
(class_specifier
  name: [(type_identifier) (template_type)] @def.class.name
  (base_class_clause
    (qualified_identifier
      name: (template_type name: (type_identifier) @parent) @parent)))
(struct_specifier
  name: [(type_identifier) (template_type)] @def.class.name
  (base_class_clause
    (qualified_identifier
      name: (template_type name: (type_identifier) @parent) @parent)))
(class_specifier
  name: [(type_identifier) (template_type)] @def.class.name
  (base_class_clause
    (qualified_identifier name: (type_identifier) @parent)))
(struct_specifier
  name: [(type_identifier) (template_type)] @def.class.name
  (base_class_clause
    (qualified_identifier name: (type_identifier) @parent)))
; out-of-line nested class WITH a base (`class Block::Iter : public Iterator`,
; `class Version::LevelFileNumIterator : public Iterator`): the class NAME is a
; qualified_identifier (the def pattern above files it under its inner
; type_identifier). The base patterns above only match a bare/template name, so
; a qualified-named subclass never minted its `@parent` edge — invisible to the
; INHERITS_INV implementations walk. Capture the SAME inner name as
; @def.class.name (so the child edge joins the identity the class filed under)
; plus every base spelling (bare / template / namespace-qualified).
(class_specifier
  name: (qualified_identifier name: (type_identifier) @def.class.name)
  (base_class_clause (type_identifier) @parent))
(struct_specifier
  name: (qualified_identifier name: (type_identifier) @def.class.name)
  (base_class_clause (type_identifier) @parent))
(class_specifier
  name: (qualified_identifier name: (type_identifier) @def.class.name)
  (base_class_clause (template_type name: (type_identifier) @parent) @parent))
(struct_specifier
  name: (qualified_identifier name: (type_identifier) @def.class.name)
  (base_class_clause (template_type name: (type_identifier) @parent) @parent))
(class_specifier
  name: (qualified_identifier name: (type_identifier) @def.class.name)
  (base_class_clause
    (qualified_identifier name: (type_identifier) @parent)))
(struct_specifier
  name: (qualified_identifier name: (type_identifier) @def.class.name)
  (base_class_clause
    (qualified_identifier name: (type_identifier) @parent)))
(union_specifier name: (type_identifier) @def.class.name) @def.class
; a BODIED named union additionally scopes its members (outline nesting +
; the hover overlay's sibling group) and tags them with the union's name.
; `@def.union` (not `@def.class`) so the Symbol carries the "union"
; attribute the overlay/outline consumers key on; the bare pattern above
; still fires, and the type-kind family dedup keeps the union-tagged row.
(union_specifier
  name: (type_identifier) @def.union.name @context.class
  body: (field_declaration_list) @scope) @def.union
(enum_specifier name: (type_identifier) @def.class.name) @def.class

; ---- C typedef'd aggregates: `typedef struct { ... } Name;` — the
; dominant C type idiom (the anonymous struct has no name of its own, so
; the typedef NAME is the type). The name comes AFTER the body, so
; @context.class can't tag the members (already walked) — a body-scope
; post-pass in into_file_analysis does that instead.
(type_definition
  type: (struct_specifier body: (field_declaration_list) @scope)
  declarator: (type_identifier) @def.class.name) @def.class
(type_definition
  type: (union_specifier body: (field_declaration_list) @scope)
  declarator: (type_identifier) @def.union.name) @def.union
(type_definition
  type: (enum_specifier)
  declarator: (type_identifier) @def.class.name) @def.class

; ---- field-unions: a union declared inline as a struct member. The
; members stay flat on the ENCLOSING struct for completion/refs (C's
; access model — sticky @context.class tags them), but the outline nests
; them under a container: the field itself when named (`op_pmreplrootu`),
; a synthetic `(union)` node when anonymous. The body @scope is the
; overlay's sibling group: members sharing it overlay the same storage.
(field_declaration
  type: (union_specifier body: (field_declaration_list) @scope)
  declarator: (field_identifier)? @def.unionfield.name) @def.unionfield
; a field typed by an ANONYMOUS aggregate (`struct { int ping; } data;`
; inside a named union/struct): the anon members are flattened onto the
; enclosing NAMED container (sticky @context.class), so the field's own
; type IS that container — the anon hop is identity. `u->data.ping` then
; resolves `ping` where the model put it, including cross-file.
(field_declaration
  type: [(struct_specifier !name body: (_)) (union_specifier !name body: (_))]
  declarator: (field_identifier) @anonagg.member)
; enum CONSTANTS (RED, GREEN) — named values, findable + completable.
; @def.enumerator (not @def.var) marks them so the extractor can tag each
; with its parent enum (span-contained): `enum Color { RED }` → RED's
; container + type is `Color`, so hover renders `RED: Color` the same
; `name: type` way a struct field does. They stay in the ENCLOSING scope
; (C enumerators leak out of the enum body — no @scope), so a bare
; `x = RED` still resolves to the enumerator.
(enumerator name: (identifier) @def.enumerator.name) @def.enumerator
; scalar / function-pointer typedefs: `typedef uint32_t u32;`,
; `typedef void (*CB)(int);` — the named alias is a findable type. (The
; struct/union/enum forms above already matched with a @scope; the
; name-dedup in into_file_analysis collapses the overlap.)
(type_definition
  declarator: (type_identifier) @def.class.name) @def.class
; the fn-ptr name sits inside a parenthesized_declarator:
; `(*CB)` = parenthesized_declarator > pointer_declarator > type_identifier.
; A pointer-RETURNING fn-ptr (`typedef void *(*loader)(int);`) wraps the
; whole function_declarator in one more pointer_declarator — second pattern.
(type_definition
  declarator: (function_declarator
    declarator: (parenthesized_declarator
      (pointer_declarator
        declarator: (type_identifier) @def.class.name)))) @def.class
(type_definition
  declarator: (pointer_declarator
    declarator: (function_declarator
      declarator: (parenthesized_declarator
        (pointer_declarator
          declarator: (type_identifier) @def.class.name))))) @def.class

; ---- scalar / primitive / alias-chain typedefs → the alias EDGE. ----
; `typedef unsigned short U16;`, `typedef uint32_t u32;`, `typedef V16 W16;`
; — the underlying is a SCALAR (a struct/union/enum, bodied or bare tag,
; aliases through @parent above, so it's excluded here). @alias.of carries
; the underlying type TEXT, joined to @alias.name by match; the extractor
; mints a `TypeName(alias) → <underlying>` witness so a declared `U16 x;`
; chases the alias to its leaf type (`unsigned short`) for hover / typing.
; A `template_type` underlying (`typedef vec<int> IntVec;`) rides the same
; edge — `annot_type` peels the spelling into the `Instance` flavor, so an
; `IntVec v; v.size()` dispatches through the template base.
(type_definition
  type: [(primitive_type) (sized_type_specifier) (type_identifier) (template_type)] @alias.of
  declarator: (type_identifier) @alias.name)
; C++ `using U16 = unsigned short;` — same alias, `alias_declaration` shape.
(alias_declaration
  name: (type_identifier) @alias.name
  type: (type_descriptor) @alias.of)

; typedef of a NAMED tag whose body is elsewhere: `typedef struct op OP;`
; (perl5's dominant idiom — `struct op` is defined in op.h, OP is the public
; name). OP is an ALIAS for the tag, so record the tag as OP's @parent: member
; completion + goto-def then see through the alias to `struct op`'s fields via
; the cross-file ancestor walk. (The bodied forms above already give the tag
; its own members; this only adds the alias edge.)
(type_definition
  type: (struct_specifier name: (type_identifier) @parent)
  declarator: (type_identifier) @def.class.name) @def.class
(type_definition
  type: (union_specifier name: (type_identifier) @parent)
  declarator: (type_identifier) @def.class.name) @def.class
(type_definition
  type: (enum_specifier name: (type_identifier) @parent)
  declarator: (type_identifier) @def.class.name) @def.class

; ---- free functions & out-of-line / inline method definitions ----
; the name lives at the bottom of the declarator chain; one pattern per
; shape it can take (plain / member / qualified / pointer-return).
;
; @scope is minted SEPARATELY, by the universal `(function_definition) @scope`
; below — one pattern for EVERY body shape (operator[]/operator=/conversion
; operators/constructors/destructors/templated/out-of-line), so no function's
; body ever leaks into the enclosing class scope. The name patterns here only
; carry @def; they are not the scope source (a name-shaped scope source would
; miss the operator/cast/in-class-destructor declarator shapes).
; A free function carries its declared return type like a method does, so a
; call (and a function-like macro delegating to it) types through the sub-return
; path. A type-less definition (a constructor `Foo(){}`, K&R) still matches the
; second, rettype-free pattern; @def.sub dedups by name in `into_file_analysis`.
(function_definition
  type: (_) @rettype
  declarator: (function_declarator
    declarator: (identifier) @def.sub.name)) @def.sub
(function_definition
  declarator: (function_declarator
    declarator: (identifier) @def.sub.name)) @def.sub
(function_definition
  type: (_) @rettype
  declarator: (function_declarator
    declarator: (field_identifier) @def.method.name)) @def.method
; Trailing returns (`auto f() -> T`) — SIBLING patterns, not an optional
; tail on the ones above (a quantified capture silently kills the whole
; pattern's other captures). The descriptor's `type:` field (not the whole
; descriptor) drops cv-qualifiers/pointers, matching how leading returns
; extract. The leading pattern still fires with `auto` (annot_type → None);
; the name-span dedup in `into_file_analysis` keeps this rettype-bearing
; row. No @scope.sub here — the base patterns already mint the scope.
(function_definition
  declarator: (function_declarator
    declarator: (identifier) @def.sub.name
    (trailing_return_type (type_descriptor type: (_) @rettype)))) @def.sub
(function_definition
  declarator: (function_declarator
    declarator: (field_identifier) @def.method.name
    (trailing_return_type (type_descriptor type: (_) @rettype)))) @def.method
(field_declaration
  declarator: (function_declarator
    declarator: (field_identifier) @def.method.name
    (trailing_return_type (type_descriptor type: (_) @rettype)))) @def.method
; out-of-line definitions `RetT Class::method(...) { ... }` (incl.
; pointer/reference returns, multi-level qualifiers `A::B::m`, and
; ctors/dtors with no return type). ONE general capture per return-type
; presence: the driver follows the links below from the definition to its
; function declarator and down the qualified name to its leaf (the member
; name) and owning class. This fires for EVERY function_definition; a
; non-qualified declarator (free function / in-class method, owned by the
; patterns above/below) yields nothing. `!type` splits the ctor/dtor shape off
; (a `?`-quantified type capture would kill the sibling capture). No @scope here
; — the universal `(function_definition) @scope.sub` mints it.
(function_definition type: (_) @rettype) @ool.def
(function_definition !type) @ool.def

; ---- links: one level each, which the driver chains to any depth (no
; fixed-depth pattern reaches `Foo**& A::B::m()`). `@link.from.<walk>` names
; the walk a link belongs to; a walk starts at its root capture and reads only
; its own links.
;
; The `ool` walk, rooted at `@ool.def` above: a definition and a function
; declarator link to what they declare, a declarator wrapper to its operand, a
; qualified name to its scope and name, and a templated owner (`Buf<T>::grow`)
; to the base name it files under. ----
(function_definition declarator: (_) @link.declares) @link.from.ool
(function_declarator declarator: (_) @link.declares) @link.from.ool
(pointer_declarator declarator: (_) @link.inner) @link.from.ool
(reference_declarator . (_) @link.inner) @link.from.ool
(parenthesized_declarator . (_) @link.inner) @link.from.ool
(qualified_identifier scope: (_) @link.scope) @link.from.ool
(qualified_identifier name: (_) @link.name) @link.from.ool
(template_type name: (_) @link.base) @link.from.ool
; The `qualifier` walk, rooted at each `@qualifier`: a templated owner to the
; base name it files under.
(template_type name: (_) @link.base) @link.from.qualifier
; The `deref` walk, rooted at each `@nested.target`: a pointer or reference
; declarator links to its operand, and the marks say what each level is. A
; level contributes a pointer or reference step, a cv-qualifier among its
; children rides onto that step, and the leaf's suffix names the def it mints,
; so a pointer member outlines as a field and a pointer local as a local
; (`Box** a`, `char* const& b`, at any depth).
(pointer_declarator declarator: (_) @link.inner) @link.from.deref
(reference_declarator . (_) @link.inner) @link.from.deref
(pointer_declarator) @deref.pointer
(reference_declarator) @deref.ref
(pointer_declarator (type_qualifier) @deref.annot)
(pointer_declarator declarator: (identifier) @deref.leaf.local)
(pointer_declarator declarator: (field_identifier) @deref.leaf.field)
(reference_declarator . (identifier) @deref.leaf.local)
(reference_declarator . (field_identifier) @deref.leaf.field)
; Grouping parens and a function pointer's function declarator add no step:
; `int (*read)(char *)` peels to one pointer level over the field `read`.
(function_declarator declarator: (_) @link.inner) @link.from.deref
(parenthesized_declarator . (_) @link.inner) @link.from.deref
(function_declarator) @deref.pass
(parenthesized_declarator) @deref.pass
(function_definition
  declarator: (pointer_declarator
    declarator: (function_declarator
      declarator: (identifier) @def.sub.name))) @def.sub
; rettype-bearing sibling: a pointer-returning free function's declared
; type (`Widget *mkStruct(...)`) rides on the `type:` field, sibling to the
; `pointer_declarator` — so `mkStruct()->field` types the call receiver
; through the same sub-return path a value-returning def already uses.
; Name-span dedup (`upgrade_ret`) keeps THIS copy over the rettype-free one.
(function_definition
  type: (_) @rettype
  declarator: (pointer_declarator
    declarator: (function_declarator
      declarator: (identifier) @def.sub.name))) @def.sub

; every function body is a lexical scope — one node-kind, so operator methods
; (`operator[]`/`operator=`), conversion operators (`operator bool()`),
; constructors (with or without member-init lists), destructors (in-class
; `~S()` + out-of-line `S::~S()`), templated methods, and out-of-line
; `Ret Class::m()` bodies ALL mint a @scope, not just the plain/field/qualified
; declarator shapes the name patterns above enumerate. Params sit inside the
; function_definition span, so they scope to the function (drives declared-type
; inference); the scope-based moved-from region + narrowing cutoff stay
; bounded instead of leaking across scope-less sibling functions.
; `@scope.sub` (not plain `@scope`): a function's params/locals are
; sub-body content — `scope_within_sub_body` shields them from the outline
; and keeps them out of the class-content lane a sticky class package
; would otherwise drag them into. `.implicit_receiver`: a body elides the
; member receiver for reads AND sibling calls (`return inner_;`, `grow()`),
; since C++ name lookup finds the member before any free function.
(function_definition) @scope.sub.implicit_receiver

; ---- how a call ends ----
; `[[noreturn]]` / `__attribute__((noreturn))` says a call never comes back,
; on a definition or a prototype; how it leaves is the body's business.
([(function_definition
    [(attribute_declaration (attribute name: (identifier) @_attr))
     (attribute_specifier (argument_list (identifier) @_attr))]
    declarator: (function_declarator declarator: [(identifier) @ends.never (field_identifier) @ends.never (qualified_identifier name: (identifier) @ends.never)]))
  (declaration
    [(attribute_declaration (attribute name: (identifier) @_attr))
     (attribute_specifier (argument_list (identifier) @_attr))]
    declarator: (function_declarator declarator: [(identifier) @ends.never (qualified_identifier name: (identifier) @ends.never)]))
  (field_declaration
    [(attribute_declaration (attribute name: (identifier) @_attr))
     (attribute_specifier (argument_list (identifier) @_attr))]
    declarator: (function_declarator declarator: (field_identifier) @ends.never))]
 (#any-of? @_attr "noreturn" "__noreturn__"))

; ---- top-level / namespaced function prototypes (the bulk of any
; header file) — a `declaration`, not a `function_definition`. A
; prototype has no body, so its parameter_list is the whole signature
; region: `@scope.sub` there keeps the params (referenced by nothing)
; out of the outline and the class-content lane. ----
(declaration
  declarator: (function_declarator
    declarator: (identifier) @def.sub.name
    parameters: (parameter_list) @scope.sub)) @def.sub
(declaration
  declarator: (function_declarator
    declarator: (qualified_identifier
      scope: (_) @qualifier
      name: (identifier) @def.method.name)
    parameters: (parameter_list) @scope.sub)) @def.method
; rettype-bearing siblings for the prototypes above: a header-only decl
; (`Widget *mkStruct(void);`) is the ONLY declaration of a function whose
; body lives elsewhere, so its `type:` is the sole return-type source — a
; call receiver (`mkStruct()->field`) has nothing else to type through.
; Rettype-free sibling stays as the fallback (implicit-int / typeless), and
; name-span dedup keeps this rettype-bearing copy when both fire.
(declaration
  type: (_) @rettype
  declarator: (function_declarator
    declarator: (identifier) @def.sub.name
    parameters: (parameter_list) @scope.sub)) @def.sub
(declaration
  type: (_) @rettype
  declarator: (function_declarator
    declarator: (qualified_identifier
      scope: (_) @qualifier
      name: (identifier) @def.method.name)
    parameters: (parameter_list) @scope.sub)) @def.method
; pointer-returning prototypes (`struct T *make_t(int a);`): the
; function_declarator nests inside a pointer_declarator, same as the
; definition form above — without this the decl is dropped and its
; params leak as top-level Variables.
(declaration
  declarator: (pointer_declarator
    declarator: (function_declarator
      declarator: (identifier) @def.sub.name
      parameters: (parameter_list) @scope.sub))) @def.sub
(declaration
  declarator: (pointer_declarator
    declarator: (function_declarator
      declarator: (qualified_identifier
        scope: (_) @qualifier
        name: (identifier) @def.method.name)
      parameters: (parameter_list) @scope.sub))) @def.method
; rettype-bearing siblings for the pointer-returning prototypes: same story
; as the plain prototype above — `type:` is the sole return-type source for a
; header-only pointer-returning decl, so the call-receiver field-access path
; can resolve. Rettype-free sibling stays as fallback; dedup keeps this copy.
(declaration
  type: (_) @rettype
  declarator: (pointer_declarator
    declarator: (function_declarator
      declarator: (identifier) @def.sub.name
      parameters: (parameter_list) @scope.sub))) @def.sub
(declaration
  type: (_) @rettype
  declarator: (pointer_declarator
    declarator: (function_declarator
      declarator: (qualified_identifier
        scope: (_) @qualifier
        name: (identifier) @def.method.name)
      parameters: (parameter_list) @scope.sub))) @def.method

; ---- in-class method declarations (prototypes) & member fields ----
; @rettype carries the declared return type → the method's return-type
; witness (drives `box.getInner().` chaining through MethodOnClass).
(field_declaration
  type: (_) @rettype
  declarator: (function_declarator
    declarator: (field_identifier) @def.method.name
    parameters: (parameter_list) @scope.sub)) @def.method
; pointer- / reference-returning methods (`Foo* m()`, `Foo& m()`):
; the function_declarator nests inside a pointer/reference wrapper.
(field_declaration
  type: (_) @rettype
  declarator: (pointer_declarator
    declarator: (function_declarator
      declarator: (field_identifier) @def.method.name
      parameters: (parameter_list) @scope.sub))) @def.method
(field_declaration
  type: (_) @rettype
  declarator: (reference_declarator
    (function_declarator
      declarator: (field_identifier) @def.method.name
      parameters: (parameter_list) @scope.sub))) @def.method
; A `static` member is its class's, not an object's: a static member
; function runs on no object (its body's `this` refers to nothing, and a
; bare instance member names nothing), and a static data member is read by
; bare name there all the same.
(function_definition
  (storage_class_specifier "static")
  declarator: [
    (function_declarator declarator: (field_identifier) @mark.static)
    (pointer_declarator declarator: (function_declarator declarator: (field_identifier) @mark.static))
    (reference_declarator (function_declarator declarator: (field_identifier) @mark.static))])
(field_declaration
  (storage_class_specifier "static")
  declarator: [
    (field_identifier) @mark.static
    (pointer_declarator declarator: (field_identifier) @mark.static)
    (reference_declarator (field_identifier) @mark.static)
    (function_declarator declarator: (field_identifier) @mark.static)
    (pointer_declarator declarator: (function_declarator declarator: (field_identifier) @mark.static))
    (reference_declarator (function_declarator declarator: (field_identifier) @mark.static))])
; operator overloads: the declarator name is an `operator_name` token
; (`operator+`, `operator<<`), not an identifier/field_identifier, so the
; name patterns above never see them. In-class decls are Methods; free
; forms mint @def.sub (the Sub-owned-by-class reclassification in
; `into_file_analysis` flips in-class definitions to Method). Out-of-line
; `Ret Vec2::operator+(...)` joins its class via @qualifier.
(field_declaration
  type: (_) @rettype
  declarator: (function_declarator
    declarator: (operator_name) @def.method.name
    parameters: (parameter_list) @scope.sub)) @def.method
(declaration
  declarator: (function_declarator
    declarator: (operator_name) @def.sub.name
    parameters: (parameter_list) @scope.sub)) @def.sub
(function_definition
  type: (_) @rettype
  declarator: (function_declarator
    declarator: (operator_name) @def.sub.name)) @def.sub
(function_definition
  declarator: (function_declarator
    declarator: (operator_name) @def.sub.name)) @def.sub
; reference- / pointer-returning inline operator DEFINITIONS
; (`T& operator[](...) { ... }`, `T* operator->() { ... }`): the return
; wrapper nests the function_declarator, exactly like the field-decl operator
; forms above. Without these the inline body's method symbol is never minted,
; so the implicit receiver's enclosing class (the body scope's owning method
; SYMBOL) is missing and a bare sibling call inside the operator body
; resolves nowhere.
(function_definition
  type: (_) @rettype
  declarator: (reference_declarator
    (function_declarator
      declarator: (operator_name) @def.sub.name))) @def.sub
(function_definition
  type: (_) @rettype
  declarator: (pointer_declarator
    declarator: (function_declarator
      declarator: (operator_name) @def.sub.name))) @def.sub
; pointer-/reference-returning operator decls (`Vec2& operator+=(...)`)
(field_declaration
  type: (_) @rettype
  declarator: (reference_declarator
    (function_declarator
      declarator: (operator_name) @def.method.name
      parameters: (parameter_list) @scope.sub))) @def.method
(field_declaration
  type: (_) @rettype
  declarator: (pointer_declarator
    declarator: (function_declarator
      declarator: (operator_name) @def.method.name
      parameters: (parameter_list) @scope.sub))) @def.method

; destructor `~Widget()` — tree-sitter parses it as a `declaration` (no
; return type), with a `destructor_name` declarator, so the field_declaration
; method patterns above miss it. @def.sub + the in-class method
; reclassification make it a Method. (Constructors are field_identifiers
; and already match.)
(declaration
  declarator: (function_declarator
    declarator: (destructor_name) @def.sub.name)) @def.sub
; (out-of-line `Class::~Class() {...}` / `Class::Class() {...}` definitions are
; captured by the general `@ool.def` patterns above — the qualifier walk reaches
; a `destructor_name` / ctor-`identifier` leaf like any other member name.)

; ---- explicit instantiation (`template struct X<int>;` / `template void
; f<char>(..);` — fmt's src/format.cc is entirely this shape). It is a USE
; of the named template, not a def-with-body — but a deliberate,
; enumerable one, so it mints an outline symbol (fork 2 of
; docs/adr/cpp-templates.md): the class form under the canonical
; instantiation spelling, the function form under the function's name
; (qualified forms join their class via @qualifier, whose template_type
; is peeled to the base name — `buffer<char>::append` files under
; `buffer`). The template NAME token inside fires the @ref.type /
; @expr.read catch-alls, so gr on the primary reaches the site; renaming
; the primary rewrites it. The node-wide `@scope.sub` swallows the
; signature's parameter_declarations, so this shape can't leak `loc`/`x`
; as top-level Variables. ----
(template_instantiation) @scope.sub
(template_instantiation
  type: (struct_specifier name: (template_type) @def.class.name)) @def.class
(template_instantiation
  type: (class_specifier name: (template_type) @def.class.name)) @def.class
(template_instantiation
  type: (union_specifier name: (template_type) @def.class.name)) @def.class
(template_instantiation
  declarator: (function_declarator
    declarator: (identifier) @def.sub.name)) @def.sub
(template_instantiation
  declarator: (pointer_declarator
    (function_declarator
      declarator: (identifier) @def.sub.name))) @def.sub
(template_instantiation
  declarator: (function_declarator
    declarator: (template_function name: (identifier) @def.sub.name))) @def.sub
(template_instantiation
  declarator: (function_declarator
    declarator: (qualified_identifier
      scope: (_) @qualifier
      name: (identifier) @def.method.name))) @def.method
(template_instantiation
  declarator: (function_declarator
    declarator: (qualified_identifier
      scope: (_) @qualifier
      name: (template_function name: (identifier) @def.method.name)))) @def.method

; ---- `using X = T;` aliases (plain and template): the name is a findable,
; renamable TYPE symbol; the @alias.name/@alias.of witness below carries
; the same edge it always did (the symbol adds identity, not typing). ----
(alias_declaration
  name: (type_identifier) @def.class.name) @def.class

; ---- `using Base::insert;` inside a class body: a member RE-EXPORT — an
; import edge, not a definition. It mints an outline entry under the class
; (the re-exported name IS part of the class's API) carried as a Method
; with the "reexport" attribute; member resolution sees THROUGH it to the
; origin (`method_resolution_on_class` skips reexports), so hover/gd land
; on the ancestor's real def. Scoped to field_declaration_list so a
; namespace-level `using std::swap;` mints nothing. ----
(field_declaration_list
  (using_declaration
    (qualified_identifier
      name: (identifier) @def.reexport.name)) @def.reexport)

; ---- concepts: the name is a findable type-level symbol; the
; requires-expression's parameters (`requires(T a, T b)`) are signature
; machinery, not file structure — `@scope.sub` shields them like any
; other sub-body content. ----
(concept_definition
  name: (identifier) @def.class.name) @def.class
(requires_expression) @scope.sub

; a struct/class DATA MEMBER — structurally distinct from a plain variable
; (the `field_declaration` node only appears inside a class/struct body),
; so it gets its own kind (hover/outline "field", not "variable") without
; any name-based guessing.
(field_declaration
  declarator: (field_identifier) @def.field.name) @def.field
; a data member's TYPE — the type witness needs field_declaration (the
; `declaration` patterns below only see locals). Only plain-field
; declarators match (a function_declarator is a method, not a field), so
; member-access chains (`box.inner.`) can type `inner` on its class.
(field_declaration
  type: (_) @type.annot
  declarator: (field_identifier) @flow.target)
; pointer / reference data members of any depth (`Box* inner;`, `Node** next;`).
; The leaf is a field_identifier, so the `deref` walk's leaf mark mints a
; @def.field (a class member), not a @def.local.
(field_declaration
  type: (_) @type.annot
  declarator: [(pointer_declarator) (reference_declarator)] @nested.target)
; a function-POINTER data member (`int (*read)(char *);`): a stored slot
; whose value is called. The parenthesized declarator is what tells it from
; a method prototype (`int read();`). `ops->read(buf)` reaches the slot
; because a class keeps one member namespace.
(field_declaration
  type: (_) @type.annot
  declarator: (function_declarator
    declarator: (parenthesized_declarator)) @nested.target)

; ---- C goto labels: `done:` is a nav target, `goto done;` jumps to it.
; The def is an unpackaged Variable symbol (outline-hidden, like a local);
; the goto resolves to it function-wide (order-independent — forward gotos).
(labeled_statement label: (statement_identifier) @def.label)
(goto_statement label: (statement_identifier) @ref.label)

; ---- calls. Each call pattern captures its argument list (@arity.args) in
; the callee's match; the arguments are the @arity.arg tags in that list, so
; the call's Invoke carries its arguments and the callee ref its written arg
; count — overload
; arity ranking fuel (structural counts only; "which overload fits" is
; downstream interpretation, `ParamArity::fit`). A def's parameter list is
; joined to the def by span containment. ----
(call_expression
  function: (identifier) @ref.call
  arguments: (argument_list) @arity.args) @expr.call

; qualified calls (`fmt::format_to(...)`, `a::b::f(...)`,
; `Widget::create(...)`, `ns::f<T>(...)`) are named by their whole spelling
; and rewritten at the name token; the scopes they pass are the qualifier the
; ref resolves in — the namespace-participation half of gr identity.
(call_expression
  function: (qualified_identifier) @ref.call @ref.spelled
  arguments: (argument_list) @arity.args) @expr.call
; The `spelled` walk, rooted at each @ref.spelled: a qualifier nests per
; segment (`a::b::f` is `a::(b::f)`), each level naming its scope, and a
; template call's name sits under its argument list (`f` in `f<T>`).
(qualified_identifier scope: (_) @link.scope) @link.from.spelled
(qualified_identifier name: (_) @link.name) @link.from.spelled
(template_function name: (_) @link.base) @link.from.spelled
(template_method name: (_) @link.base) @link.from.spelled

(function_declarator parameters: (parameter_list) @arity.sig)
; each declared parameter of a signature is required, defaulted, or takes
; any number of values (a template pack or C's `...`)
(function_declarator parameters: (parameter_list (parameter_declaration) @arity.required))
(function_declarator parameters: (parameter_list (optional_parameter_declaration) @arity.optional))
(function_declarator parameters: (parameter_list [(variadic_parameter_declaration) "..."] @arity.variadic))
; every argument of every list, the list tagged too so a list nested in an
; argument holds its own
(argument_list (_) @arity.arg) @arity.args
; a pack expansion (`f(args...)`) passes any number of values.
(argument_list (parameter_pack_expansion) @arity.spread)

; ---- member access (`recv.field` / `recv->field`): the receiver subtree is
; the invocant, carried (span+text) for query-time typing via
; expr_type_at_span. A read mints FieldAccess; a called member
; (`recv.f(...)`) mints the same MethodCall ref core resolves for Perl
; `$obj->m`, so goto-def / hover / references / rename flow from it. A
; call_expression's only children are its callee and its argument_list, so a
; field_expression whose parent is a call is the callee. The read's value is
; the receiver's slot (@expr.member); the call's is an Invoke of the member
; on the receiver (@expr.call). A receiver written as a bare name is
; @member.recv.name (it may spell a class, and op-DX checks its operator by
; the name); any other is an expression, @member.recv.
((field_expression
  argument: (identifier) @member.recv.name
  operator: _ @member.op
  field: (field_identifier) @ref.member.value) @expr.member
 (#not-has-parent? @expr.member call_expression))
((field_expression
  argument: (_) @member.recv
  operator: _ @member.op
  field: (field_identifier) @ref.member.value) @expr.member
 (#not-has-parent? @expr.member call_expression)
 (#not-is-kind? @member.recv identifier))
(call_expression
  function: (field_expression
    argument: (identifier) @member.recv.name
    operator: _ @member.op
    field: (field_identifier) @ref.member.call)
  arguments: (argument_list) @arity.args) @expr.call
((call_expression
  function: (field_expression
    argument: (_) @member.recv
    operator: _ @member.op
    field: (field_identifier) @ref.member.call)
  arguments: (argument_list) @arity.args) @expr.call
 (#not-is-kind? @member.recv identifier))

; `this` is the object the enclosing method runs on, an instance of the
; method's class (out-of-line bodies included), never a name to spell a
; class; its token refers to that object, as php's `$this` does.
(this) @receiver.enclosing @ref.receiver

; which operator a member access wrote, so op-DX can name the other one. A
; token no pattern names here claims no operator.
(field_expression operator: "->" @member.op.arrow)
(field_expression operator: "." @member.op.dot)

; ---- domain typing (int-used-as-enum): a struct-field SLOT compared or
; assigned against ANY value. `o->op_type == OP_CONST` / `o->op_type =
; OP_FREED` / `o->op_targ = pad_alloc(...)`. @domain.slot is the field access,
; @domain.value the other operand — an enumerator carries its `enum`, resolved
; cross-file at query time, then the sites fold onto `Member{owner, name, Holds}`
; (op_type → opcode). The value is deliberately UNGATED (`(_)`): a site whose
; operand is NOT an enumerator (integer literal, arithmetic, a call) is
; counter-evidence in the coherence vote's denominator — capturing only
; enum-shaped operands made a dominantly-plain-int slot look 100% coherent.
; Both operand orders; no operator gate. ----
(binary_expression
  left: (field_expression field: (field_identifier) @domain.slot)
  right: (_) @domain.value)
(binary_expression
  left: (_) @domain.value
  right: (field_expression field: (field_identifier) @domain.slot))
(assignment_expression
  left: (field_expression field: (field_identifier) @domain.slot)
  right: (_) @domain.value)

; ---- type witnesses: C++ leaks types at every DECLARATION site (its
; static-typing richness — the annot_type predicate carries the load).
; `T x = init;` emits both the declared bound and a flow edge to
; the initializer; `T x;` emits the declared type alone. `auto` defers
; to the edge (annot_type returns None), driving the cross-var chase. ----
(declaration
  type: (_) @type.annot
  declarator: (init_declarator
    declarator: (identifier) @flow.target @def.local
    value: (_) @flow.source))
; The bare (initializer-less) form also captures the storage class as a
; symbol attribute: `extern struct redisServer server;` DECLARES, the
; initializer-less `struct redisServer server;` DEFINES — goto-def's
; decl→def ranking asks the symbol (`attributes` carries "extern"), never
; a header-vs-TU shape branch. An initialized `extern int x = 5;` is a
; definition regardless, so the init form above deliberately skips the
; capture.
(declaration
  (storage_class_specifier)? @sym.attr
  type: (_) @type.annot
  declarator: (identifier) @flow.target @def.local)

; array declarations (`extern const unsigned char kPropertyBits[256];`,
; `int table[8] = {...};`): the declarator is an array_declarator wrapping the
; leaf identifier, which the plain-identifier forms above never see — so a
; NAMESPACE/file-scope array global was minted as NO symbol at all (dead
; goto-def, absent from outline). Capture the leaf as @def.local: the sticky
; namespace context tags it with its owning namespace (package) and a
; file/namespace-scope decl outlines, while a function-body array stays a
; scope-hidden local — the same scope-driven local-vs-global distinction the
; scalar forms already ride. (Bare + extern first, then the braced-init form.)
(declaration
  (storage_class_specifier)? @sym.attr
  type: (_) @type.annot
  declarator: (array_declarator
    declarator: (identifier) @flow.target @def.local))
(declaration
  type: (_) @type.annot
  declarator: (init_declarator
    declarator: (array_declarator
      declarator: (identifier) @flow.target @def.local)
    value: (_) @flow.source))

; pointer / reference locals of ANY depth, bare and initialized — `T* p;`,
; `T** pp;`, `T& r = x;`, `if (Derived* d = dynamic_cast<...>(b))`. The
; @nested.target chain is unravelled by the `deref` walk (see params). The init form also
; carries @flow.source so the initializer's type flows to the leaf.
(declaration
  (storage_class_specifier)? @sym.attr
  type: (_) @type.annot
  declarator: [(pointer_declarator) (reference_declarator)] @nested.target)
(declaration
  type: (_) @type.annot
  declarator: (init_declarator
    declarator: [(pointer_declarator) (reference_declarator)] @nested.target
    value: (_) @flow.source))

; ---- function PARAMETERS carry a type too (the dominant embedded site:
; `void f(Handle *h) { h->... }`). Value / pointer / reference forms;
; pointer-/reference-ness dropped for navigation, like locals. ----
(parameter_declaration
  type: (_) @type.annot
  declarator: (identifier) @flow.target @def.local)
; pointer / reference parameters of ANY depth — `Handle* h`, `OP** op_p`,
; `char**** x`, `Box*& rp`. One @nested.target capture; the `deref` walk
; unravels the declarator chain to the leaf identifier + the deref stack
; (arbitrary depth, cv-qualifiers per level), emitting the leaf as a synthetic
; @flow.target/@def.local. The plain-value form above has no chain.
(parameter_declaration
  type: (_) @type.annot
  declarator: [(pointer_declarator) (reference_declarator)] @nested.target)

; ---- type-name uses: every `type_identifier` in type position is a
; REFERENCE to the named type (rule #7 — `Widget w;`, `struct op* o`, a
; base-class clause, a typedef/alias spelling, a type-alias macro like
; `PERL_BITFIELD16`). Minted as the same `PackageRef` a Perl package-name
; use carries, so type goto-def / find-references flow through the
; existing Package machinery. Def-site name tokens (a class/enum/typedef
; declaring its own name) are suppressed at extraction — a declaration is
; the Symbol, not a use of itself. ----
(type_identifier) @ref.type

; ---- literals + variable reads (the edge-chase substrate) ----
; Parentheses hold the value they wrap, and so, for the class a member
; access dispatches on, do `*p` and `&o` (pointer-ness is the declarator
; stack's, not the type's).
((parenthesized_expression (_) @expr.wrapper.inner) @expr.wrapper
 (#not-is-kind? @expr.wrapper.inner comment))
(pointer_expression argument: (_) @expr.wrapper.inner) @expr.wrapper
; An assignment gives what it wrote to (`(p = make())->go()`).
((assignment_expression left: (_) @expr.wrapper.inner) @expr.wrapper
 (#not-has-parent? @expr.wrapper expression_statement))
; A choice gives one of its parts; GNU's `a ?: b` gives `a` where that is
; true.
(conditional_expression consequence: (_) @expr.choice.arm) @expr.choice
(conditional_expression consequence: (_) alternative: (_) @expr.choice.arm) @expr.choice
(conditional_expression condition: (_) @expr.choice.set !consequence) @expr.choice
(conditional_expression !consequence alternative: (_) @expr.choice.floor) @expr.choice
(number_literal) @expr.lit.number
(string_literal) @expr.lit.string
(true) @expr.lit.bool
(false) @expr.lit.bool
(null) @expr.lit.null
; A comparison / logical operator yields `bool` in C++ (unlike Perl's
; value-preserving `&&`/`||`, C++'s ARE boolean). Gate on the operator so
; an arithmetic `a + b` (same node kind) stays untyped and defers to the
; edge chase.
(binary_expression
  operator: ["==" "!=" "<" ">" "<=" ">=" "&&" "||"]) @expr.lit.bool
(identifier) @expr.read.var

; `return EXPR;` — the returned expression's OWN span already carries
; whatever witness the general rules above minted for its shape (a literal,
; a variable read, a member access, a call); this capture just marks the
; site so `into_file_analysis` can chain the enclosing function's `Symbol`
; onto it when the function has no declared return (`auto`) — cpp's side of
; Perl's implicit-return machinery, one arm per `return` statement.
(return_statement (_) @expr.return.value)

; ---- bind shapes + guard narrowing (the value-flow tier, cpp side) ----

; `for (auto x : items)` — the range-for var rebinds per element, holding an
; element of `items`, so the narrowing cutoff ends a region at the loop.
(for_range_loop
  declarator: (identifier) @flow.rebind @flow.assign
  right: (_) @flow.element)

; the std container / optional / smart-pointer resets put a moved-from object
; back into a known state: a use after `x.clear()` is NOT a use-after-move. A
; variable receiver rebinds at the call; a member receiver's place gets a
; value again. An ordinary `x.use()` is not here, so the canonical bug still
; flags.
(call_expression
  function: (field_expression
    argument: [
      (identifier) @flow.rebind
      (field_expression) @flow.place
    ]
    field: (field_identifier) @_m)
  (#match? @_m "^(clear|reset|assign|emplace|swap)$"))

; `x = rhs` writes x once the rhs has read it and replaces what x held, so
; `x = x.next()` reads the old x on its right. `T x`'s declared type
; outlives the write: an untyped rhs still reads `T`.
(assignment_expression
  left: (identifier) @flow.target
  operator: "="
  right: (_) @flow.source) @flow.assign
; A compound write keeps the kind of value x holds.
(assignment_expression
  left: (identifier) @flow.rebind
  operator: _ @_op
  (#not-eq? @_op "="))

; An assignment writes the place its left side denotes, whatever that is: a
; member read's place is the member of the class its receiver is
; (`this->p = v`, `o.p = v`, `q->p += 1`). A write gives that place a value
; again, so it ends a narrowing or a move of the member. Every assignment
; operator writes the place; only `=` states the value it takes.
(assignment_expression
  left: (_) @flow.place)
(assignment_expression
  left: (_) @flow.place
  operator: "="
  right: (_) @flow.source)

; `std::move(x)` leaves x in a moved-from (valid-but-unspecified) state: a
; subsequent READ of x before it is reassigned is a use-after-move bug.
; Capture the moved var or member (`std::move(o.msg)` moves only that part)
; + the whole call span; the minter checks scope/name
; against std/move (the driver has no query predicates). The moved-from region
; runs from the call to the first @flow rebind of x (or scope end) — the same
; cutoff the narrowing tier uses (`earliest_rebind_in`).
(call_expression
  function: (qualified_identifier
    scope: (namespace_identifier) @move.scope
    name: (identifier) @move.name)
  arguments: (argument_list [(identifier) (field_expression)] @move.var)) @move.call

; unevaluated operands — `noexcept(...)` / `sizeof(...)` / `decltype(...)`
; don't RUN their operand, so a `std::move` inside one never moves anything.
; Extraction records these regions and drops moves whose call sits inside one
; (the noexcept-specifier `noexcept(noexcept(T(std::move(b))))` is the dominant
; real-world spelling — the move there is a type-trait, not a move).
(noexcept) @unevaluated
(sizeof_expression) @unevaluated
(decltype) @unevaluated

; control-flow constructs — a `std::move` nested in one of these (relative to
; its enclosing @scope) is NOT straight-line, so the moved-from region can't be
; bounded without path-sensitivity and the use-after-move check stays silent
; (`FileAnalysis::use_after_move_reads` gate C). Braced if/else arms are their
; OWN @scope, so their region starts BEFORE the arm — the containment test
; (region strictly inside the move's scope) excludes them; only braceless
; arms, loops (bodies aren't scopes), switch (cases aren't scopes), the ternary,
; and preprocessor conditionals actually gate a move. Capturing the whole
; construct (not just braceless bodies) keeps the pattern uniform; the
; containment test does the braced/braceless discrimination.
(while_statement) @ctl.loop
(for_statement) @ctl.loop
(for_range_loop) @ctl.loop
(do_statement) @ctl.loop
(switch_statement body: (_) @ctl.loop.body @ctl.block)
(preproc_if) @ctl.branch
(preproc_ifdef) @ctl.branch
(preproc_elif) @ctl.branch

; parameter lists — the use-after-move check reads these to tell a moved LOCAL
; (`Widget x;` in the body) from a moved PARAMETER. A moved parameter is
; overwhelmingly a forwarding / subobject-move idiom (move-constructors,
; `operator=`, perfect-forwarding wrappers) that reads sibling members after
; the move; separating those from a genuine bug needs subobject + path
; analysis this tier lacks, so parameter moves are not flagged (gate E).
(parameter_list) @param.region

; Guard narrowing. An atom states what a test proves of its subject, a
; local or a member (`o.b`): `dynamic_cast<Derived*>(b)` that b is a
; Derived, pointer-ness dropped for navigation like a local's. A
; `std::optional<T>` tested as engaged holds a T: no type token rides that
; test, so the pack's narrow_guard reads the subject's DECLARED type and
; peels T, and a non-optional subject (`if (ptr)`) declares no inner type
; and narrows nothing. Engagement is the subject's own truth (`opt`,
; `!opt`, `opt && …`) or `opt.has_value()`; `!= std::nullopt` is left out.
((call_expression
   function: (template_function
     name: (identifier) @_cast
     arguments: (template_argument_list
       (type_descriptor type: (type_identifier) @narrow.type)))
   arguments: (argument_list [(identifier) (field_expression)] @narrow.var)) @narrow.is
 (#eq? @_cast "dynamic_cast"))
((call_expression
   function: (field_expression
     argument: (identifier) @narrow.var
     field: (field_identifier) @_m)) @narrow.is
 (#eq? @_m "has_value"))
(condition_clause value: (identifier) @narrow.var @narrow.is)
(conditional_expression condition: (identifier) @narrow.var @narrow.is)
(binary_expression left: (identifier) @narrow.var @narrow.is operator: ["&&" "||"])
(binary_expression operator: ["&&" "||"] right: (identifier) @narrow.var @narrow.is)
(unary_expression operator: "!" argument: (identifier) @narrow.var @narrow.is)
(parenthesized_expression (identifier) @narrow.var @narrow.is)
; A condition built of atoms decides them through its connectives.
(unary_expression operator: "!") @narrow.not
(binary_expression operator: "&&") @narrow.and
(binary_expression operator: "||") @narrow.or
(parenthesized_expression) @narrow.group
; Where a condition decides what runs: an `if` body runs where it holds,
; its `else` where it fails; a ternary yields its consequence or its
; alternative; the right of `&&` runs where the left holds, of `||` where
; it fails. An `else` arm is the statement it holds, so `else if` is the
; next link of the chain. The edge-driven cutoff ends a narrowing at any
; rebind.
(if_statement condition: (condition_clause value: (_) @ctl.cond) consequence: (_) @ctl.then) @ctl.branch
((if_statement
   condition: (condition_clause value: (_) @ctl.cond)
   alternative: (else_clause (_) @ctl.else)) @ctl.branch
 (#not-is-kind? @ctl.else comment))
(conditional_expression condition: (_) @ctl.cond consequence: (_) @ctl.then) @ctl.branch
(conditional_expression condition: (_) @ctl.cond alternative: (_) @ctl.else) @ctl.branch
(binary_expression left: (_) @ctl.cond operator: "&&" right: (_) @ctl.then) @ctl.branch
(binary_expression left: (_) @ctl.cond operator: "||" right: (_) @ctl.else) @ctl.branch
; A loop runs its body while its test holds (a range `for` while items
; remain), a `for`'s update after each pass; a `do` runs its body first. A
; `break` leaves the `switch` around it as it leaves a loop.
(while_statement condition: (condition_clause value: (_) @ctl.cond) body: (_) @ctl.loop.body) @ctl.loop
(for_statement body: (_) @ctl.loop.body) @ctl.loop
(for_statement condition: (_) @ctl.cond) @ctl.loop
(for_statement update: (_) @ctl.loop.step) @ctl.loop
(for_range_loop body: (_) @ctl.loop.body) @ctl.loop
; A range `for` tests for a next item as it binds it.
(for_range_loop declarator: (_) @ctl.cond) @ctl.loop
(for_range_loop right: (_) @ctl.loop.list) @ctl.loop
; A `switch` runs from the case its value picks, on through the ones below
; until something leaves: a case runs or is passed over, and the next starts
; from either. Past the last one nothing ran, which a `default` rules out
; wherever it stands, so there the last case has no way around it.
(switch_statement body: (compound_statement (case_statement !value)) @tag.defaulted)
(switch_statement body: (compound_statement (case_statement value: (_) @ctl.cond) @ctl.branch @ctl.then.rest . (_)))
(switch_statement body: (compound_statement (case_statement "default" @ctl.cond) @ctl.branch @ctl.then.rest . (_)))
((switch_statement body: (compound_statement (case_statement value: (_) @ctl.cond) @ctl.branch @ctl.then.rest .) @_cases)
 (#not-tagged? @_cases "defaulted"))
(do_statement body: (_) @ctl.loop.body condition: (_) @ctl.cond) @ctl.loop.once

; A statement that leaves its block: nothing after it there runs, and
; whether a chain of arms falls through follows from its arms' statements
; (`query_extract/extract/narrowing.rs`).
; TODO(noreturn-callee): `std::abort()`, `exit()` and a `[[noreturn]]`
; function leave too: an effect on the callee, minted from the pack's
; runtime-function document (and the declaration) once one exists.
[(return_statement) (co_return_statement)] @ctl.leave.return
(throw_statement) @ctl.leave.throw
(continue_statement) @ctl.leave.continue
(break_statement) @ctl.leave.break
; A `goto` lands on the statement of its function that its name labels.
(goto_statement label: (_) @ctl.label) @ctl.leave.jump
(labeled_statement label: (_) @ctl.label) @ctl.landing
; A bare block's statements run where it stands, and so does a labelled one.
[(compound_statement) (labeled_statement) (case_statement)] @flow.block

; How a call to a function ends is how its body does; a call a statement
; runs (the statement itself, or the value an assignment or a declaration
; stores) lets control past it only if it comes back
; (`docs/adr/cfg-tier.md` §Effects).
(function_definition body: (compound_statement) @ctl.body.hoisted)
(lambda_expression body: (compound_statement) @ctl.body)
(expression_statement (call_expression) @ctl.gate)
(assignment_expression right: (call_expression) @ctl.gate)
(parenthesized_expression (call_expression) @ctl.gate)
(init_declarator value: (call_expression) @ctl.gate)
; The `gate` walk, rooted at `@ctl.gate`: each node links to the one a
; level out that runs it whenever it runs, so `a = (b = f())` gates at any
; depth. The walk's end is the statement.
(expression_statement (_) @link.from.gate) @link.outer
(assignment_expression right: (_) @link.from.gate) @link.outer
((parenthesized_expression (_) @link.from.gate) @link.outer
 (#not-is-kind? @link.from.gate comment))
(init_declarator value: (_) @link.from.gate) @link.outer
(declaration declarator: (init_declarator) @link.from.gate) @link.outer

; ---- branch arms are lexical scopes (conditional-move soundness) ----
; if/else arm bodies each mint a @scope, so a `std::move` in one arm bounds its
; moved-from region to THAT arm — a read in a sibling arm (or after the if) is
; in a different scope subtree and never false-flags. Switch cases are not
; compound_statements, so a per-case region is a residual (a move+read across
; two `case:` labels still shares the switch-body scope).
(if_statement consequence: (compound_statement) @scope)
(if_statement alternative: (else_clause (compound_statement) @scope))

; ---- half-typed code: the expression brackets the cursor reparse may close
; when the user has not typed the closer yet (`f(a, |`). A token fact, stated
; once for the document. Never a block brace: an unclosed `{` is the normal
; state while writing a body, and closing it would buy a retry per request
; for nothing a cursor arm reads. ----
((ERROR) (#recover-pair! "(" ")") (#recover-pair! "[" "]"))
