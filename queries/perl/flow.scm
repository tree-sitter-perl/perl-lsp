; Perl value-flow capture pack — the assignment SHAPES, declarative.
;
; Run inside build() by `mint_flow_edges_via_query` (NOT the spike extractor),
; so FlowEdges carry the BUILDER's scope. Capture vocabulary:
;
;   @flow.target   the LHS a value flows into: a bare scalar, a `my`/`local`/
;                  `our` declaration (single OR list), or a bare `($x, $y)`
;                  group — the minter iterates a list's slots positionally
;   @flow.source   the value expression the LHS receives
;   @flow.clear    a bind with no value (`my $x;`, `local $x`, `undef $x`):
;                  the name resets to undef
;   @flow.rebind   a loop variable, rebound to each element of its source
;   @flow.pass     the body a rebind is bound through, from its start
;
; Names are the shared capture vocabulary (`query_extract::vocab::FlowCap`),
; read through `Capture::parse`: a misspelt capture fails the compile.
;
; The minter reuses `lhs_list_targets`/`list_element_nodes` for the positional
; pairing — the shape is declared here, the pairing logic is shared. A
; parenthesized RHS (`= (1, 2)`) arrives as the `right:` field's
; `parenthesized_expression`; `list_element_nodes` unwraps it.

; `my $x = EXPR` / `my @a = EXPR` / `my ($a, $b) = EXPR`
(assignment_expression
  left: (variable_declaration) @flow.target
  right: (_) @flow.source)

; bare reassignment: `$x = EXPR`
(assignment_expression
  left: (scalar) @flow.target
  right: (_) @flow.source)

; bare LIST reassignment `($x, $y) = EXPR` (no `my` — the LHS is a
; parenthesized group, not a variable_declaration). Each slot rebinds: the
; cutoff + positional typing.
(assignment_expression
  left: (parenthesized_expression) @flow.target
  right: (_) @flow.source)

; `$x++` / `++$x` / `$x--` / `--$x` — the scalar holds what the operator
; makes; the write lands where the expression ends.
; TODO(magic-increment): `++` on a string that matches /^[a-zA-Z]*[0-9]*$/
; makes a string (`"aa"++` is "ab"), which the operator's value (Numeric,
; `infer_expression_result_type`) does not say. Rule: the value of `++` is
; Numeric joined with String where the operand may be a string, read at
; query time with the operand (order-free for a loop counter the solver
; holds). Owner: the perf-recovery thread.
(postinc_expression operand: (scalar) @flow.target) @flow.source
(preinc_expression operand: (scalar) @flow.target) @flow.source

; --- binding shapes (no inflowing value) — the rebind coverage the narrowing
; --- cutoff needs, plus a real type where the bind clears the var. ---

; bare `my $x;` / `my ($x,$y);` — a declaration that is NOT an assignment LHS
; (a direct child of the statement; the `= …` form nests under assignment_expression
; and so won't match here). Clears to undef.
(expression_statement (variable_declaration) @flow.clear)

; `local $x` / `local @a` / `local ($x, %h)` — each name clears for the
; dynamic scope.
(localization_expression [(scalar) (array) (hash)] @flow.clear)
(localization_expression
  (parenthesized_expression [(scalar) (array) (hash)] @flow.clear))
(localization_expression
  (parenthesized_expression
    (list_expression [(scalar) (array) (hash)] @flow.clear)))

; `undef $x` / `undef(@a)` — the name is left without a value, the write
; `$x = undef` makes.
(undef_expression [(scalar) (array) (hash)] @flow.clear)
(undef_expression
  (parenthesized_expression [(scalar) (array) (hash)] @flow.clear))

; `foreach my $x (LIST) BLOCK` — the loop var rebinds per element as each
; pass enters the block; the list reads the name around the loop.
(for_statement
  variable: (scalar) @flow.rebind
  list: (_) @flow.source
  block: (_)? @flow.pass)
(for_statement
  variables: (_) @flow.rebind
  list: (_) @flow.source
  block: (_)? @flow.pass)
