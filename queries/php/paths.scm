; How PHP spells the path `require` and `include` run a file by
; (`build::path_spelling`). Read inside that one expression only, so a file
; that loads nothing pays nothing. What no pattern names (a variable, a
; constant, a call) is a stretch of the path the source does not fix.
(string_content) @text

; A string, a concatenation and a paren are their parts in a row.
[(string) (encapsed_string)] @joined
(string (_) @part) @joined
(encapsed_string (_) @part) @joined
(parenthesized_expression (_) @part) @joined
(binary_expression left: (_) @part operator: ".") @joined
(binary_expression operator: "." right: (_) @part) @joined

; `__DIR__` is the directory of the file it is written in, `__FILE__` the
; file, and `dirname(…)` the directory above, so many times.
((name) @here (#any-of? @here "__DIR__" "__dir__"))
((name) @file (#any-of? @file "__FILE__" "__file__"))
((function_call_expression
   function: [(name) (qualified_name)] @_f
   arguments: (arguments . (argument (_) @part) .)) @above
 (#any-of? @_f "dirname" "\\dirname"))
((function_call_expression
   function: [(name) (qualified_name)] @_f
   arguments: (arguments . (argument (_) @part) . (argument (integer) @levels) .)) @above
 (#any-of? @_f "dirname" "\\dirname"))
