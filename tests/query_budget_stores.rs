//! A run under other query budgets reads no answer a default run stored,
//! and leaves none for it (`docs/adr/answer-memo.md` §Query budgets).

#[path = "../src/util/nextest_only.rs"]
mod nextest_only;

use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_perl-lsp");

const BASE: &str = "\
package VBase;
sub new { my $class = shift; return bless {}, $class }
sub thing { return VA->new }
sub make { my $self = shift; return $self->thing }
package VA; sub new { bless {}, shift }
1;
";

// `VBase` lives in the project's `lib/`, which the search path already
// leads with: a `use lib` would land lib.pm and Config.pm on every run.
const USER: &str = "\
use VBase;
my $c = VBase->new;
my $m = $c->make;
";

fn hover(dir: &std::path::Path, cache: &std::path::Path, budget: Option<&str>) -> String {
    let mut cmd = Command::new(BIN);
    cmd.env("XDG_CACHE_HOME", cache);
    if let Some(work) = budget {
        cmd.args(["--query-work", work]);
    }
    let out = cmd.args(["--hover", dir.to_str().unwrap(), "t.pl", "2", "3"]).output().expect("spawn perl-lsp");
    String::from_utf8_lossy(&out.stdout).lines().filter(|l| l.contains("type:")).collect()
}

#[test]
fn a_tuned_run_and_a_default_run_share_a_cache_without_reading_each_other() {
    let dir = std::env::temp_dir().join(format!("perl-lsp-budget-stores-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("lib")).unwrap();
    std::fs::write(dir.join("lib/VBase.pm"), BASE).unwrap();
    std::fs::write(dir.join("t.pl"), USER).unwrap();

    // A work budget of 20 cuts the chain to `VA`, so the tight hover shows
    // no type; the default budgets answer it whole.
    const TIGHT: &str = "20";
    let cache = dir.join(".cache");
    assert_eq!(hover(&dir, &cache, Some(TIGHT)), "", "a cold tight run");
    assert_eq!(hover(&dir, &cache, None), "*type: VA*", "a default run read the cut answer a tight run stored");
    assert_eq!(hover(&dir, &cache, Some(TIGHT)), "", "a tight run read the whole answer a default run stored");
    let _ = std::fs::remove_dir_all(&dir);
}
