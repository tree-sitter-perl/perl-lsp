; Perl's own syntax, as hover explains it: which token names which
; documented construct. Read at cursor time by `build::syntax_docs`, over
; the token under the cursor only; the build never runs it.
;
;   @doc.<topic>   the token (or the node) hover explains as <topic>
;
; Each <topic> is a row of `syntax-docs.json`, which names the POD page
; and the heading of the section that documents it. A capture whose topic
; has no row, or a row no capture names, fails the compile.

; ---- compound statements: the keyword opens a block ----
(conditional_statement ["if" "unless"] @doc.compound)
(elsif "elsif" @doc.compound)
(else "else" @doc.compound)
(loop_statement ["while" "until"] @doc.compound)
(for_statement ["for" "foreach"] @doc.compound)
(cstyle_for_statement ["for" "foreach"] @doc.compound)

; ---- statement modifiers: the same words after a statement ----
(postfix_conditional_expression ["if" "unless"] @doc.modifier)
(postfix_loop_expression ["while" "until"] @doc.modifier)
(postfix_for_expression ["for" "foreach"] @doc.modifier)

; ---- special literals ----
(func0op_call_expression ["__FILE__" "__LINE__" "__PACKAGE__" "__SUB__"] @doc.special-literal)
(eof_marker) @doc.special-literal

; ---- operators ----
; The whole `<...>`: its filehandle (`<STDIN>`) is the operator's operand.
(readline_expression) @doc.io
(relational_expression "isa" @doc.isa)

; ---- `use feature 'class'` ----
(class_statement "class" @doc.class)
(variable_declaration "field" @doc.field)
; `async method` is Future::AsyncAwait's `async`; only `method` is perlclass's.
(method_declaration_statement "method" @doc.method)
(class_phaser_statement "ADJUST" @doc.adjust)

; ---- blocks and subs Perl runs itself ----
(phaser_statement ["BEGIN" "UNITCHECK" "CHECK" "INIT" "END"] @doc.phase)
; `sub DESTROY`, and `DESTROY { ... }`, which the grammar reads as a call
; with a block.
([(bareword) (function)] @doc.destructor (#eq? @doc.destructor "DESTROY"))
([(bareword) (function)] @doc.autoload (#eq? @doc.autoload "AUTOLOAD"))
