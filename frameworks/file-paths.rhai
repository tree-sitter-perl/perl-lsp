// file-paths: the core modules that put a path together. A file loaded by
// `require File::Spec->catfile($dir, 'x.pl')` is the one `require "$dir/x.pl"`
// loads. An answer nothing here states (`dirname($0)`) is a path no text of
// which is known, and that is enough where a fixed part follows it.

fn id() { "file-paths" }

fn api() { 2 }
fn language() { "perl" }

// Manifest hooks are global (consulted by name), so triggers are irrelevant.
fn triggers() { [] }

fn path_functions() {
    let out = [];
    for from in ["File::Spec", "File::Spec::Functions"] {
        out.push(#{ "module": from, name: "catfile", gives: "Joined" });
        out.push(#{ "module": from, name: "catdir", gives: "Joined" });
        out.push(#{ "module": from, name: "rel2abs", gives: "Absolute" });
    }
    for name in ["abs_path", "realpath", "fast_abs_path"] {
        out.push(#{ "module": "Cwd", name: name, gives: "Absolute" });
    }
    out
}
