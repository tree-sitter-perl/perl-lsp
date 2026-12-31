; The positions in a Perl file that only a word of its own fits, as
; completion asks for them. Run at cursor time by `build::cursor_positions`,
; over the buffer finished with a placeholder at the cursor; the build never
; runs it. A capture outside this vocabulary, or one of it never captured,
; fails the compile.

; ---- `use Module LIST`, `no Module LIST`, `require Module` ----
;   @import   the statement
;   @module   the name of the module it loads
(use_statement module: (package) @module) @import
(require_expression (bareword) @module)
; The line below, read as the arguments of a name no `;` ends.
(require_expression (ambiguous_function_call_expression function: (function) @module))

;   @half     half of the `::` a name goes on with: its other half goes there
(ERROR ":" @half)
; In a sub whose block is still open it reads as the start of attributes.
(subroutine_declaration_statement (ERROR) . ":" @half)
(method_declaration_statement (ERROR) . ":" @half)
(anonymous_subroutine_expression (ERROR) . ":" @half)

;   @item     a node its parent holds as an item of a list. A word is one of
;             the import list when only items lie between it and the statement.
(use_statement (_) @item)
(list_expression (_) @item)
(parenthesized_expression (_) @item)
(anonymous_array_expression (_) @item)
; A list no `;` ends takes the line below into its statement, as the rest of
; an expression the list then starts, or as an error around the list, which
; `(_)` does not match.
([(use_statement (ERROR) @item) (list_expression (ERROR) @item) (parenthesized_expression (ERROR) @item)])
(ERROR (_) @item)
(assignment_expression left: (_) @item)
(method_call_expression invocant: (_) @item)
(ambiguous_function_call_expression function: (function) @item)
; The text of a string or a `qw`.
(string_literal (_) @item)
(interpolated_string_literal (_) @item)
(quoted_word_list (_) @item)

;   @quoted   the text of a string, one word
;   @words    the text of a `qw`, words that blanks part
;   @bare     a word outside any quotes
(string_literal content: (string_content) @quoted)
(interpolated_string_literal content: (string_content) @quoted)
(quoted_word_list content: (string_content) @words)
(bareword) @bare
(ambiguous_function_call_expression function: (function) @bare)
; A flag (`-norequire`) is a word, dash and all. One letter behind the dash
; reads as a file test.
((autoquoted_bareword) @bare (#match? @bare "^-"))
(func1op_call_expression "-x" @bare @item)
;   @dash     the dash of a flag no `;` ends, an operator before it
(unary_expression "-" @dash (ambiguous_function_call_expression function: (function)) @item)

; ---- `with 'Role'`, `$x->isa('Foo')` ----
;   @call     a call. A quoted word is one of its arguments when only items lie
;             between the two.
([
  (function_call_expression arguments: (_))
  (ambiguous_function_call_expression arguments: (_))
  (method_call_expression arguments: (_))
] @call)

; ---- `use VERSION` ----
;   @version  the version a file asks for, spelled as a v-string
((use_version_statement version: (version) @version) (#match? @version "^v"))
((require_version_expression version: (version) @version) (#match? @version "^v"))
; No `;` ends it: the line below is read as the module.
((use_statement (ERROR (version) @version)) (#match? @version "^v"))
;   @number   a version a letter typed after it breaks: a digit goes there
(version) @number

; ---- jumps ----
;   @jump.around   the label of a loop or block the jump is written in
;   @jump.beside   the label of any statement of a block it is written in
(loopex_expression (label) @jump.around)
(goto_expression (label) @jump.beside)
; The line below, read as the arguments of a label no `;` ends.
(loopex_expression (ambiguous_function_call_expression function: (function) @jump.around))
(goto_expression (ambiguous_function_call_expression function: (function) @jump.beside))

; ---- `$^W`, `${^MATCH}` ----
;   @caret    a variable with a caret name, its sigil and braces included
([(scalar (varname) @name) (array (varname) @name) (hash (varname) @name)] @caret (#match? @name "^\\^"))

; ---- POD ----
;   @doc      a block of POD, one token here: the POD grammar finds the
;             command in it (`build::pod::command_at`)
(pod) @doc

; ---- what is still open ----
;   @open     an opening delimiter the grammar found no closing one for
(ERROR ["'" "{"] @open)
(unterminated_quote "'" @open)
