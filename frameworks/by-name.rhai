// by-name: the core modules whose default exports replace Perl's own
// functions with ones that return an object (File::stat's `stat`, whose
// result is read `$st->size`, and as an array reference `$st->[7]`).
//
// A bare `use` lists nothing, and whether a word is Perl's own function is
// read off the file, so the plugin states what the module puts in its place.
// An explicit list names it already, and `use Time::Piece ()` brings nothing.

fn id() { "by-name" }

fn api() { 2 }
fn language() { "perl" }

// Each module's @EXPORT, as of Perl 5.42.
fn replaces() {
    #{
        "File::stat": ["stat", "lstat"],
        "Net::hostent": ["gethostbyname", "gethostbyaddr", "gethost"],
        "Net::netent": ["getnetbyname", "getnetbyaddr", "getnet"],
        "Net::protoent": ["getprotobyname", "getprotobynumber", "getprotoent", "getproto"],
        "Net::servent": ["getservbyname", "getservbyport", "getservent", "getserv"],
        "Time::gmtime": ["gmtime", "gmctime"],
        "Time::localtime": ["localtime", "ctime"],
        "Time::Piece": ["localtime", "gmtime"],
        "User::grent": ["getgrent", "getgrgid", "getgrnam", "getgr"],
        "User::pwent": ["getpwent", "getpwuid", "getpwnam", "getpw"],
    }
}

fn triggers() { replaces().keys().map(|m| #{ UsesModule: m }) }

fn on_use(ctx) {
    let names = replaces()[ctx.module_name];
    if names == () || ctx.negated || ctx.args.len() > 0 { return []; }
    [#{ Import: #{ module_name: ctx.module_name, imported_symbols: names.map(|n| #{ local_name: n }), span: ctx.span } }]
}
