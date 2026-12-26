; What an ignore comment needs of C++'s grammar (`build::ignore_comments`).
((comment) @comment (#set! line_comment "//"))
[(compound_statement) (field_declaration_list) (declaration_list)] @body
; Outside a body: under a `case`, an unbraced `if`, an `#ifdef`. Spelled out:
; the grammar reaches a `case`'s statements past its `statement` supertype.
[(attributed_statement) (break_statement) (case_statement) (co_return_statement) (co_yield_statement)
 (continue_statement) (do_statement) (expression_statement) (for_range_loop) (for_statement) (goto_statement)
 (if_statement) (labeled_statement) (return_statement) (switch_statement) (throw_statement) (try_statement)
 (while_statement) (declaration) (field_declaration) (function_definition) (template_declaration)
 (type_definition) (alias_declaration) (using_declaration) (namespace_definition)] @statement
