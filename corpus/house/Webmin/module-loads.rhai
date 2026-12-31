// House plugin for Webmin (pinned in corpus/bootstrap.sh).
//
// Four modules load files of their own folder by a name only the server
// knows: `foreach my $m (keys %httpd_modules) { do "$m.pl"; }`. Read alone,
// that line may load anything, so what those files declare and what they
// call in each other is unknown.
//
// Each is keyed by the text of the `do` as the module writes it. The files
// are looked for beside the file that has it, and are only maybe there.

fn id() { "house-webmin-module-loads" }

fn api() { 2 }
fn language() { "perl" }

fn triggers() { [ "Always" ] }

fn may_run() {
    #{
        // apache: one file per module the installed httpd has.
        "\"$m.pl\"": [
            "mod_*.pl", "mpm_*.pl", "core.pl", "worker.pl", "prefork.pl",
            "perchild.pl", "auth-lib.pl", "autoindex.pl", "browsermatch.pl",
            "cache.pl",
        ],
        // proftpd: what `readdir` finds under this name.
        "$f": [ "mod_*.pl" ],
        // inetd: `get_mod_lib()`, by operating system.
        "$lib": [ "*-lib.pl" ],
        // pam: the page of the PAM module being edited.
        "\"./$module.pl\"": [ "pam_*.so.pl" ],
    }
}

fn patterns() {
    [
        #{
            name: "do_file",
            query: `(eval_expression (filename) @file)`,
            expect: [
                #{ src: "do \"$m.pl\";", matches: 1 },
                #{ src: "do $f;", matches: 1 },
                #{ src: "do { 1 };", matches: 0 },
            ],
        }
    ]
}

fn on_match(pattern, m) {
    let files = may_run()[m.captures.file.text];
    if files == () { return []; }
    files.map(|file| #{ MayLoad: #{ path: "./" + file, span: m.span } })
}
