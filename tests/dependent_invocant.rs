//! A method's answer that depends on who calls it reaches a subclass caller
//! across files as that caller's own, on a cold index and on a warm one
//! (where the base file's stored conclusions answer in place of its bag).
//!
//! Two ways an answer depends on the caller: it IS the invocant (`return
//! $self`), or it comes from a call on the invocant that a subclass
//! overrides (`$self->thing`).

#[path = "../src/util/nextest_only.rs"]
mod nextest_only;

use std::io::Write;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_perl-lsp");

const BASE: &str = "\
package VBase;
sub new { my $class = shift; return bless {}, $class }
sub thing { return VA->new }
sub make { my $self = shift; return $self->thing }
sub me { my $self = shift; return $self }
package VA; sub new { bless {}, shift }
package VB; sub new { bless {}, shift }
1;
";

// `@ISA` rather than `use parent`: following parent.pm's use lines lands
// nine core modules on every cold run, none of which the question reads.
const CHILD: &str = "\
package VChild;
our @ISA = ('VBase');
sub thing { return VB->new }
1;
";

// The modules live in the project's `lib/`, which the search path already
// leads with: a `use lib` would land lib.pm and Config.pm on every run.
const USER: &str = "\
use VChild;
my $c = VChild->new;
my $m = $c->make;
my $s = $c->me;
";

/// What each row's hover at column 3 of `t.pl` says, all asked of one process.
fn hovers(dir: &std::path::Path, cache: &std::path::Path, rows: &[u32]) -> Vec<String> {
    let mut child = Command::new(BIN)
        .env("XDG_CACHE_HOME", cache)
        .args(["--batch", dir.to_str().unwrap()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn perl-lsp");
    let mut stdin = child.stdin.take().unwrap();
    for row in rows {
        writeln!(stdin, r#"{{"id":"{row}","q":"hover","file":"{}","line":{row},"col":3}}"#, dir.join("t.pl").display()).unwrap();
    }
    drop(stdin);
    let out = child.wait_with_output().unwrap();
    let answers: Vec<String> = String::from_utf8_lossy(&out.stdout).lines().map(str::to_string).collect();
    assert_eq!(answers.len(), rows.len(), "one answer per question: {answers:?}");
    answers
}

#[test]
fn a_subclass_caller_reads_its_own_answer_cold_and_warm() {
    let dir = std::env::temp_dir().join(format!("perl-lsp-dependent-invocant-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::write(dir.join("lib/VBase.pm"), BASE).unwrap();
    std::fs::write(dir.join("lib/VChild.pm"), CHILD).unwrap();
    std::fs::write(dir.join("t.pl"), USER).unwrap();
    let cache = dir.join(".test-cache");

    for pass in ["cold", "warm"] {
        let [made, me] = hovers(&dir, &cache, &[2, 3]).try_into().unwrap();
        assert!(made.contains("type: VB*"), "{pass}: `make` calls the subclass's `thing`: {made}");
        assert!(me.contains("type: VChild"), "{pass}: `me` returns the caller: {me}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
