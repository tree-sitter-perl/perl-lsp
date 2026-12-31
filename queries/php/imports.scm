; Where a new import goes, and how one is written (`build::import_site`):
; under the last of these before the cursor. `@line` is an import there
; already, `@head` what a file or a namespace opens with.
((namespace_use_declaration) @line
 (#set! class "use {};")
 (#set! function "use function {};")
 (#set! constant "use const {};"))
(program (php_tag) @head)
(program (declare_statement) @head)
(namespace_definition !body) @head
(namespace_definition body: (compound_statement . "{" @head))
; One beside any of them stays on its line.
(comment) @comment

; A name still being typed, where the grammar reads no reference yet: alone
; on its line it is a label, elsewhere it is left over. `@word` may become
; any name, `@class` a class only; one being declared is `@declared`.
(named_label_statement (name) @word)
(ERROR (name) @word)
(object_creation_expression (ERROR . (name) @class .))
(ERROR (visibility_modifier) . (name) @class)
(ERROR ["class" "interface" "trait" "enum" "function" "fn" "const" "namespace" "goto"] . (name) @declared)
