; What an ignore comment needs of PHP's grammar (`build::ignore_comments`).
((comment) @comment (#set! line_comment "//"))
[(compound_statement) (declaration_list) (enum_declaration_list) (property_hook_list) (colon_block) (switch_block)] @body
(statement) @statement
(php_tag) @preamble
