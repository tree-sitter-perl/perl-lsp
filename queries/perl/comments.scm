; What an ignore comment needs of Perl's grammar (`build::ignore_comments`).
((comment) @comment (#set! line_comment "#"))
(block) @body
; `@{ ... }` is a value, not a block of statements.
(varname (block) @value)
