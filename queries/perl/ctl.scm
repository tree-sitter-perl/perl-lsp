; Perl control structure, in the `@ctl.*` vocabulary every language's
; document speaks (`docs/adr/cfg-tier.md`, `query_extract::vocab::CtlCap`).
; Read by `build::builder::control`, never stored.
;
;   @ctl.branch / @ctl.loop   the construct; `@ctl.loop.once` for a body
;                             that runs before the first test
;   @ctl.cond                 the condition its arms are taken on
;   @ctl.then / @ctl.else     what runs where the condition holds / fails
;   @ctl.else.unset           what runs where the condition's value is unset
;   @ctl.loop.body            what a loop runs while its test holds
;   @ctl.loop.until           the word that runs the body while the test fails
;   @ctl.loop.step            what runs after each pass, before the next test
;   @ctl.loop.list            what a loop iterates: runs once, before the first test
;   @ctl.block.next           a block `last` and `next` leave, testing nothing
;   @ctl.block.return         a block a `return` leaves, landing past it
;   @ctl.try / @ctl.try.quiet a body and what runs where it dies
;   @ctl.try.body / .catch / .finally   its arms
;   @ctl.raise    where a tried body may die
;   @ctl.label                the name a construct or a statement carries, or a
;                             jump aims at
;   @ctl.landing              a statement a `goto` lands on
;   @ctl.leave.<kind>         a statement that leaves its block
;
; Every arm pattern carries its construct, so arms group by construct node.
; A condition, a loop list and a `for` initialiser run whenever their
; construct does, so they are no arm.

; ---- if / unless, elsif, else ----
; `unless` runs its block where the condition fails, and its `elsif` /
; `else` where it holds.
(conditional_statement "if" condition: (_) @ctl.cond block: (_) @ctl.then) @ctl.branch
(conditional_statement "if" condition: (_) @ctl.cond [(elsif) @ctl.else (else block: (_) @ctl.else)]) @ctl.branch
(conditional_statement "unless" condition: (_) @ctl.cond block: (_) @ctl.else) @ctl.branch
(conditional_statement "unless" condition: (_) @ctl.cond [(elsif) @ctl.then (else block: (_) @ctl.then)]) @ctl.branch
(elsif condition: (_) @ctl.cond block: (_) @ctl.then) @ctl.branch
(elsif condition: (_) @ctl.cond [(elsif) @ctl.else (else block: (_) @ctl.else)]) @ctl.branch

; ---- statement modifiers ----
(postfix_conditional_expression . (_) @ctl.then "if" condition: (_) @ctl.cond) @ctl.branch
(postfix_conditional_expression . (_) @ctl.else "unless" condition: (_) @ctl.cond) @ctl.branch

; ---- ?: and the short-circuits ----
; `//`'s right runs where its left is undefined; a left that is defined and
; false skips it and still fails the test around. `xor` evaluates both
; sides, so it decides nothing.
(conditional_expression condition: (_) @ctl.cond consequent: (_) @ctl.then) @ctl.branch
(conditional_expression condition: (_) @ctl.cond alternative: (_) @ctl.else) @ctl.branch
(lowprec_logical_expression left: (_) @ctl.cond "and" right: (_) @ctl.then) @ctl.branch
(lowprec_logical_expression left: (_) @ctl.cond "or" right: (_) @ctl.else) @ctl.branch
(binary_expression left: (_) @ctl.cond "&&" right: (_) @ctl.then) @ctl.branch
(binary_expression left: (_) @ctl.cond "||" right: (_) @ctl.else) @ctl.branch
(binary_expression left: (_) @ctl.cond "//" right: (_) @ctl.else.unset) @ctl.branch
; `$x ||= f()` is `$x || ($x = f())`: the right side runs, and the write
; lands, only where the target's test sends it there.
(assignment_expression left: (_) @ctl.cond "&&=" right: (_) @ctl.then) @ctl.branch
(assignment_expression left: (_) @ctl.cond "||=" right: (_) @ctl.else) @ctl.branch
(assignment_expression left: (_) @ctl.cond "//=" right: (_) @ctl.else.unset) @ctl.branch
; A parameter's default runs only where the call leaves the argument out.
[(optional_parameter default: (_) @ctl.else) (named_parameter default: (_) @ctl.else)] @ctl.branch

; ---- evaluation order ----
; What is written first runs first, except these parts, which run after
; what is written after them. A `do … while` body runs first, but a
; modifier's body is marked late whatever it is: later is never wrong.
; Only a plain `=` reads its target last: a compound one reads the old value
; before its right side runs.
(assignment_expression left: (_) @ctl.order.late "=")
(postfix_conditional_expression . (_) @ctl.order.late)
(postfix_loop_expression . (_) @ctl.order.late)
(postfix_for_expression . (_) @ctl.order.late)
(cstyle_for_statement iterator: (_) @ctl.order.late)
; A call reads what it calls after its arguments: `$h->{cb}->(f())` runs
; `f()` first, and a computed method name (`$o->$m(…)`) is read last.
(coderef_call_expression . (_) @ctl.order.late)
(function_call_expression function: (_) @ctl.order.late)
(method_call_expression method: (_) @ctl.order.late)

; ---- loops ----
(loop_statement block: (_) @ctl.loop.body) @ctl.loop
; `while () {…}` tests nothing.
(loop_statement condition: (_) @ctl.cond) @ctl.loop
(loop_statement "until" @ctl.loop.until) @ctl.loop
(loop_statement continue: (_) @ctl.loop.step) @ctl.loop
(cstyle_for_statement block: (_) @ctl.loop.body) @ctl.loop
(cstyle_for_statement condition: (_) @ctl.cond) @ctl.loop
(cstyle_for_statement iterator: (_) @ctl.loop.step) @ctl.loop
(for_statement block: (_) @ctl.loop.body) @ctl.loop
; A `foreach` tests for a next item as it binds it, past its list, which runs once.
(for_statement variable: (_) @ctl.cond) @ctl.loop
(for_statement variables: (_) @ctl.cond) @ctl.loop
(for_statement list: (_) @ctl.loop.list) @ctl.loop
(for_statement continue: (_) @ctl.loop.step) @ctl.loop
(postfix_loop_expression (do_expression) @ctl.loop.body condition: (_) @ctl.cond) @ctl.loop.once
(postfix_loop_expression . (_) @ctl.loop.body condition: (_) @ctl.cond) @ctl.loop
(postfix_loop_expression (do_expression) "until" @ctl.loop.until) @ctl.loop.once
(postfix_loop_expression "until" @ctl.loop.until) @ctl.loop
(postfix_for_expression . (_) @ctl.loop.body list: (_) @ctl.loop.list) @ctl.loop
(statement_label label: (_) @ctl.label statement: [(loop_statement) (cstyle_for_statement) (for_statement)] @ctl.loop)

; A `map`/`grep`/`sort` callback, and an `s///` replacement, runs once per
; element or match, maybe never; a
; `last` or `next` in it leaves the loop around, not the callback.
(map_grep_expression callback: (_) @ctl.loop.body) @ctl.loop.through
(map_grep_expression list: (_) @ctl.loop.list) @ctl.loop.through
(sort_expression callback: (_) @ctl.loop.body) @ctl.loop.through
(sort_expression list: (_) @ctl.loop.list) @ctl.loop.through

(substitution_regexp (replacement) @ctl.loop.body) @ctl.loop.through

; A `do` block runs once where it stands; a jump in it leaves the loop
; around.
(do_expression (block) @ctl.loop.body) @ctl.block.through
; A `BEGIN` block runs once, at compile time, before what follows it.
(phaser_statement "BEGIN" (block) @ctl.loop.body) @ctl.block.through

; A bare block is a loop that runs once: `last` and `next` leave it. It
; tests nothing, so its body is itself.
(block_statement) @ctl.block.next @ctl.loop.body

; ---- try ----
; `try` runs its block; where the block dies, its `catch`; past both, its
; `finally`. An `eval` block catches every death and lands past itself.
(try_statement try_block: (_) @ctl.try.body) @ctl.try
(try_statement catch_block: (_) @ctl.try.catch) @ctl.try
(try_statement finally_block: (_) @ctl.try.finally) @ctl.try
(eval_expression (block) @ctl.try.body) @ctl.try.quiet
; A `return` in it ends the eval, not the sub around it.
(eval_expression (block) @ctl.block.return @ctl.loop.body)

; Where a tried block may die: a call of any kind (`die` among them), a
; `require`, or a division, which dies on a zero divisor. A write nothing
; here follows in the block reaches no `catch`.
[(function_call_expression) (ambiguous_function_call_expression) (method_call_expression)
 (func0op_call_expression) (func1op_call_expression) (coderef_call_expression)
 (require_expression)] @ctl.raise
(binary_expression ["/" "%"]) @ctl.raise
(statement_label label: (_) @ctl.label statement: (block_statement) @ctl.block.next)

; ---- leaving ----
; `die` and `exit` are calls; how a call ends is the effect lane's
; (`model/builtins.rs`). `redo` restarts the body, a bare block's too,
; without the test.
(return_expression) @ctl.leave.return
(loopex_expression "last" (label)? @ctl.label) @ctl.leave.break
(loopex_expression "next" (label)? @ctl.label) @ctl.leave.continue
(loopex_expression "redo" (label)? @ctl.label) @ctl.leave.redo
; A `goto` lands on the statement its label names, spelled bare or as a
; string; one that computes the name may land on any label of its sub.
; `goto &f` hands the call over to `f` and never comes back, as a `return` of
; `f`'s value does.
(statement_label label: (_) @ctl.label) @ctl.landing
(goto_expression
  [(label) @ctl.label
   (string_literal content: (string_content) @ctl.label)
   (interpolated_string_literal content: (string_content) @ctl.label)]) @ctl.leave.jump
(goto_expression
  [(interpolated_string_literal content: (string_content (_))) (scalar) (array_element_expression)
   (hash_element_expression) (anonymous_slice_expression) (conditional_expression)
   (binary_expression) (parenthesized_expression)]) @ctl.leave.jump
(goto_expression [(function_call_expression) (method_call_expression)]) @ctl.leave.return
