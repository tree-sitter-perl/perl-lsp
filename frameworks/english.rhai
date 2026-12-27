// english: the variables `use English` aliases into the caller.
//
// English's `import` picks `@EXPORT` at runtime (`*EXPORT =
// \@COMPLETE_EXPORT` or `\@MINIMAL_EXPORT`, depending on
// `-no_match_vars`), so the static export surface is empty and every
// `$ERRNO` / `$EVAL_ERROR` would read as undeclared. The plugin states
// the list as an Import of globs: an exported `*NAME` binds every
// sigil's variable of that name, exactly as Exporter does.
//
// Each is another name of one of Perl's own, so each row names that one
// (`remote_name`). An explicit list (`use English qw($ERRNO)`) binds only
// what it lists.

fn id() { "english" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() { [ #{ UsesModule: "English" } ] }

// English.pm's @MINIMAL_EXPORT, in its order, each beside the variable of
// Perl's own it is another name of (perlvar).
fn minimal_export() {
    [
        ["*ARG", "*_"],
        ["*LAST_PAREN_MATCH", "*+"],
        ["*INPUT_LINE_NUMBER", "*."],
        ["*NR", "*."],
        ["*INPUT_RECORD_SEPARATOR", "*/"],
        ["*RS", "*/"],
        ["*OUTPUT_AUTOFLUSH", "*|"],
        ["*OUTPUT_FIELD_SEPARATOR", "*,"],
        ["*OFS", "*,"],
        ["*OUTPUT_RECORD_SEPARATOR", "*\\"],
        ["*ORS", "*\\"],
        ["*LIST_SEPARATOR", "*\""],
        ["*SUBSCRIPT_SEPARATOR", "*;"],
        ["*SUBSEP", "*;"],
        ["*FORMAT_PAGE_NUMBER", "*%"],
        ["*FORMAT_LINES_PER_PAGE", "*="],
        ["*FORMAT_LINES_LEFT", "*-"],
        ["*FORMAT_NAME", "*~"],
        ["*FORMAT_TOP_NAME", "*^"],
        ["*FORMAT_LINE_BREAK_CHARACTERS", "*:"],
        ["*FORMAT_FORMFEED", "*^L"],
        ["*CHILD_ERROR", "*?"],
        ["*OS_ERROR", "*!"],
        ["*ERRNO", "*!"],
        ["*EXTENDED_OS_ERROR", "*^E"],
        ["*EVAL_ERROR", "*@"],
        ["*PROCESS_ID", "*$"],
        ["*PID", "*$"],
        ["*REAL_USER_ID", "*<"],
        ["*UID", "*<"],
        ["*EFFECTIVE_USER_ID", "*>"],
        ["*EUID", "*>"],
        ["*REAL_GROUP_ID", "*("],
        ["*GID", "*("],
        ["*EFFECTIVE_GROUP_ID", "*)"],
        ["*EGID", "*)"],
        ["*PROGRAM_NAME", "*0"],
        ["*PERL_VERSION", "*^V"],
        ["*OLD_PERL_VERSION", "*]"],
        ["*ACCUMULATOR", "*^A"],
        ["*COMPILING", "*^C"],
        ["*DEBUGGING", "*^D"],
        ["*SYSTEM_FD_MAX", "*^F"],
        ["*INPLACE_EDIT", "*^I"],
        ["*PERLDB", "*^P"],
        ["*BASETIME", "*^T"],
        ["*WARNING", "*^W"],
        ["*EXECUTABLE_NAME", "*^X"],
        ["*OSNAME", "*^O"],
        ["*LAST_REGEXP_CODE_RESULT", "*^R"],
        ["*EXCEPTIONS_BEING_CAUGHT", "*^S"],
        ["*LAST_SUBMATCH_RESULT", "*^N"],
        ["@LAST_MATCH_START", "@-"], ["@LAST_MATCH_END", "@+"],
    ]
}

// @MATCH_EXPORT: left out under `-no_match_vars`.
fn match_export() { [["*MATCH", "*&"], ["*PREMATCH", "*`"], ["*POSTMATCH", "*'"]] }

// `name` as a list asks for it (`$ERRNO`), beside Perl's own; () for a name
// English does not export.
fn listed(name, exported) {
    for pair in exported {
        if pair[0] == name { return pair; }
        if pair[0].sub_string(0, 1) == "*" && pair[0].sub_string(1) == name.sub_string(1) {
            return [name, name.sub_string(0, 1) + pair[1].sub_string(1)];
        }
    }
}

fn on_use(ctx) {
    if ctx.module_name != "English" { return []; }
    let no_match_vars = false;
    let asked = [];
    for i in words(ctx.args) {
        if i == "-no_match_vars" { no_match_vars = true; } else { asked.push(i); }
    }
    let names = minimal_export();
    if !no_match_vars { names += match_export(); }
    if asked.len() > 0 {
        let exported = names;
        names = asked.map(|n| listed(n, exported)).filter(|pair| pair != ());
    }
    [
        #{
            Import: #{
                module_name: "English",
                imported_symbols: names.map(|pair| #{ local_name: pair[0], remote_name: pair[1] }),
                span: ctx.span,
            }
        }
    ]
}
