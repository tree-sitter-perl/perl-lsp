//! Every unknown a question sets aside is solved before the question ends
//! (the solver's tables assert it in a debug build). Here a stored row of
//! a recursive reader (`_read_hash` writes what `_read_nested` returns,
//! which returns `_read_hash`) is answered under a call whose receiver is
//! still being solved: one fill of the system's calls stops at a call
//! answering through a frame open above, and a later fill, or a system
//! solved beside it, must leave every case and every closed name as the
//! tables hold them.

#[path = "../src/util/nextest_only.rs"]
mod nextest_only;

use std::process::Command;

const BIN: &str = env!("CARGO_BIN_EXE_perl-lsp");

const READER: &str = "\
package Rd::Reader;
sub new { bless {}, shift }
sub read { my $self = shift; my $doc = $self->_read }
sub _read { my $self = shift; return $self->_read_hash(1, 0) }
sub _read_nested {
    my $self = shift;
    my ($line, $indent) = $self->_peek;
    return $self->_read_hash($line, $indent);
}
sub _read_hash {
    my ($self, $line, $limit) = @_;
    my ($hash, $key, $value);
    while (1) {
        if (defined $value) { }
        else { $hash->{$key} = $self->_read_nested }
    }
    return $hash;
}
1;
";

// The prose line parses as calls on barewords: their answers are what
// leaves the reader's call open above the stored row.
const USER: &str = "\
Save the test results. Should be called after all tests have run.
my ($self, $name) = @_;
my $reader = Rd::Reader->new;
$self->{_} = $self->result_class->new(
    $reader->read(
);
$self->results->generation($self->results->generation + 1);
";

#[test]
fn a_question_leaves_no_unknown_unsolved() {
    let dir = std::env::temp_dir().join(format!("perl-lsp-solver-tables-close-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("lib/Rd")).unwrap();
    std::fs::write(dir.join("lib/Rd/Reader.pm"), READER).unwrap();
    std::fs::write(dir.join("State.pm"), USER).unwrap();
    let cache = dir.join(".test-cache");
    let out = Command::new(BIN)
        .env("XDG_CACHE_HOME", &cache)
        .args(["--check", dir.to_str().unwrap()])
        .output()
        .expect("spawn perl-lsp");
    let stderr = String::from_utf8_lossy(&out.stderr);
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!stderr.contains("panicked"), "{stderr}");
}
