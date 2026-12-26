; R language pack. Same vocabulary, same driver, same engine.
;
; R's bones fit the engine unusually well: `list(a=1)` /
; `data.frame(age=...)` ARE keyed shapes (HashWithKeys), `df$age` IS a
; key access, S3 methods are name conventions (`print.myclass`), and
; `source("util.R")` hands cross-file resolution a literal path.

; ---- defs ----
; `f <- function(...)` — a sub. The general var pattern below also
; matches; the driver's def-dedup prefers the more specific kind.
(binary_operator
  lhs: (identifier) @def.sub.name
  ["<-" "="]
  rhs: (function_definition)) @def.sub

; `name = function(...)` as a list()/R6Class() member — the R OOP idiom.
; These are `argument` nodes, not `binary_operator`, so the pattern above
; misses them (the scout found 195 such method defs lost across tidyverse).
(argument
  name: (identifier) @def.sub.name
  value: (function_definition)) @def.sub @scope

; A variable belongs to the function it is assigned in: the first write
; declares it, and every later write and every read in the body is that
; one variable.
(binary_operator
  lhs: (identifier) @def.assigned.name @flow.target
  ["<-" "="]
  rhs: (_) @flow.source) @def.assigned @flow.assign

; A loop variable is a variable of the function it runs in: each pass
; rebinds it to an element of what the loop iterates.
(for_statement
  variable: (identifier) @def.assigned.name @flow.rebind
  sequence: (_) @flow.element) @def.assigned @flow.assign

(parameter
  name: (identifier) @def.var.name) @def.var

; ---- scopes ----
(function_definition) @scope.sub

; ---- refs ----
(call
  function: (identifier) @ref.call) @expr.call
(extract_operator
  lhs: (identifier) @ref.var
  rhs: (identifier) @ref.key)
(identifier) @expr.read.var

; ---- imports: library(pkg) / require(pkg) / source("path") ----
; R's imports are CALLS. The callees that import are the predicate's; the
; argument names the module as written, a bare package name or a quoted
; path alike.
(call
  function: (identifier) @_import
  arguments: (arguments
    (argument value: (identifier) @import.arg))
  (#any-of? @_import "library" "require" "source"))
(call
  function: (identifier) @_import
  arguments: (arguments
    (argument value: (string (string_content) @import.arg)))
  (#any-of? @_import "library" "require" "source"))

; ---- literals ----
; Parentheses hold the value they wrap.
((parenthesized_expression (_) @expr.wrapper.inner) @expr.wrapper
 (#not-is-kind? @expr.wrapper.inner comment))
; `a <- b <- f()`: an assignment read as a value is the value it assigns.
((binary_operator ["<-" "="] rhs: (_) @expr.wrapper.inner) @expr.wrapper
 (#not-has-parent? @expr.wrapper program))
(string) @expr.lit.string
(float) @expr.lit.number
(integer) @expr.lit.number
(null) @expr.lit.null

; ---- keyed shapes: list(a = 1, 2) / data.frame(age = ..., ...) ----
; One match per argument of a shape constructor: a named argument keys its
; value, a positional one is an element. Which callees construct a
; $-accessible value is the predicate's.
((call
  function: (identifier) @_ctor
  arguments: (arguments)) @expr.shape.map
 (#any-of? @_ctor "list" "data.frame" "tibble"))
((call
  function: (identifier) @_ctor
  arguments: (arguments
    (argument
      name: (identifier) @shape.key
      value: (_) @shape.value))) @expr.shape.map
 (#any-of? @_ctor "list" "data.frame" "tibble"))
((call
  function: (identifier) @_ctor
  arguments: (arguments
    (argument
      !name
      value: (_) @shape.element))) @expr.shape.map
 (#any-of? @_ctor "list" "data.frame" "tibble"))

; `c(...)` concatenates: each argument's values splice in, and a scalar is
; a length-one vector (`c(xs, 4)` flattens xs). `c()` is NULL, no list.
((call
  function: (identifier) @_ctor
  arguments: (arguments
    (argument value: (_) @shape.value) @shape.concat)) @expr.shape.list
 (#eq? @_ctor "c"))

; ---- subscript reads: `x$k` and `x[["k"]]` key, `x[[1]]` counts from one ----
(extract_operator
  lhs: (_) @drill.base
  operator: "$"
  rhs: (identifier) @drill.key) @expr.drill
(subset2
  function: (_) @drill.base
  arguments: (arguments . (argument value: (string content: (string_content) @drill.key)) .)) @expr.drill
(subset2
  function: (_) @drill.base
  arguments: (arguments . (argument value: [(float) (integer)] @drill.ordinal) .)) @expr.drill
; Any other `[[` key drills nothing on a read; written, it may be any entry.
((subset2
  function: (_) @drill.base
  arguments: (arguments . (argument value: (_) @drill.computed) .)) @expr.drill
 (#not-is-kind? @drill.computed string float integer))

; ---- part writes: `x$k <- v`, `x[["k"]] <- v` write the part named ----
; R copies a value on pass and assignment, so nothing hands one on.
(binary_operator
  lhs: [(extract_operator) (subset2)] @flow.place
  ["<-" "="]
  rhs: (_) @flow.source) @flow.assign
