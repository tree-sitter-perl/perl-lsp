//! A run under other query budgets reads no answer a default run stored,
//! and leaves none for it: one cache, alternating budgets, and every run
//! answers as it does on a cache of its own (`docs/adr/answer-memo.md`
//! §Query budgets).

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

    // Each budget on a cache of its own: what the shared cache must agree with.
    const TIGHT: &str = "20";
    let tight = hover(&dir, &dir.join(".own-tight"), Some(TIGHT));
    let default = hover(&dir, &dir.join(".own-default"), None);
    assert!(default.contains("type: VA"), "the default budgets answer the chain: {default:?}");
    assert_ne!(tight, default, "the tight budget no longer cuts this chain, so the test proves nothing");

    let shared = dir.join(".shared");
    for (pass, budget) in [("tight cold", Some(TIGHT)), ("default", None), ("tight", Some(TIGHT)), ("default again", None)] {
        let got = hover(&dir, &shared, budget);
        let want = if budget.is_some() { &tight } else { &default };
        assert_eq!(&got, want, "{pass}: a run read what a run under other budgets stored");
    }
    let _ = std::fs::remove_dir_all(&dir);
}
