//! The Perl builtin surface — the ONE table answering "is this name owned
//! by the Perl language, and as what".
//!
//! Every builtin-aware consumer projects membership from here: the
//! resolution BUILTIN tier sources completion names from `Function` rows,
//! diagnostics suppression asks `is_builtin` (any kind — a keyword or
//! filehandle surfacing as a call ref is still not user code), builtin
//! hover gates its perlfunc-doc lookup on the same membership
//! (`index/builtins_pod.rs` stays the doc-VALUE store, keyed by these
//! names), and the typed signature slots (`builtin_return_type` /
//! `builtin_first_arg_use`) are columns of the same rows — a typed name
//! that isn't a `Function` row cannot exist by construction.
//!
//! Perl-driver-scoped: consumers reach this table only on Perl-stamped
//! analyses (`FileAnalysis.language`) — pack languages never consult it.
//! Pure `&str` like `conventions.rs`; no tree-sitter.
//!
//! Anti-drift tripwire: `builtins_pod_tests.rs` asserts every perlfunc.pod
//! entry name is a row here (modulo its documented prose-noise set), and
//! every `Function` row has a perlfunc doc entry.

use super::file_analysis::{InferredType, ListOp, WriteKey};
use super::witnesses::{Ends, TypeObservation};

/// What kind of name the Perl language owns.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinKind {
    /// A callable builtin (`print`, `exp`, `fc`) — the BUILTIN resolution
    /// tier's completion source.
    Function,
    /// Core bareword filehandle (`STDIN`, `DATA`) — suppresses
    /// `print DATA` / `STDOUT->autoflush` / `-t STDIN` style false
    /// unresolved hints.
    BarewordFilehandle,
    /// Declarator / flow-control / operator / quote-like keyword (`my`,
    /// `if`, `eq`, `tr`). Suppression-only: never offered as a callable.
    Keyword,
}

use BuiltinKind as K;

// Column shorthands for the table below.
const N: Option<InferredType> = Some(InferredType::Numeric);
const S: Option<InferredType> = Some(InferredType::String);
const B: Option<InferredType> = Some(InferredType::Bool);
const X: Option<InferredType> = None;
// What passing a value as the first argument reveals about it.
const NU: Option<TypeObservation> = Some(TypeObservation::NumericUse);
const SU: Option<TypeObservation> = Some(TypeObservation::StringUse);
const XU: Option<TypeObservation> = None;
// How a call to it ends, where the language fixes it; `None` is no
// evidence, the top. `dump` aborts the process, so it comes back to
// nothing a handler could catch; `exec` replaces it, or returns false
// where the command could not start.
const UW: Option<Ends> = Some(Ends::UNWINDS);
const EX: Option<Ends> = Some(Ends::EXITS);
const EC: Option<Ends> = Some(Ends::EXITS.union(Ends::COMPLETES));
const XE: Option<Ends> = None;
const XH: Option<Handles> = None;

/// What a builtin does with what it is handed, where that is more than a
/// value: the table's last column.
#[derive(Debug, Clone, PartialEq)]
pub enum Handles {
    /// Edits the array it is handed first (`push @a, …`): adds at an end,
    /// takes one off, or splices at a position it computes.
    Edits(WriteKey),
    /// Makes a list of the list or container it is handed (`keys %h`).
    Views(ListOp),
    /// Its value is its operand read as one value (`scalar @a`).
    OneValue,
    /// Takes the element it is handed out of its container (`delete $h{k}`).
    Removes,
    /// Reports the demand its callable was asked under (`wantarray`).
    ReportsDemand,
}

/// `(name, kind, return_type, first_arg_use, ends, handles)` — sorted by name (ASCII:
/// uppercase filehandles first), so membership is a binary search. Names
/// come from perlfunc.pod (see the module doc's tripwire). Type columns
/// carry only stable scalar contracts.
#[rustfmt::skip]
static BUILTINS: &[(&str, BuiltinKind, Option<InferredType>, Option<TypeObservation>, Option<Ends>, Option<Handles>)] = &[
    ("ARGV", K::BarewordFilehandle, X, XU, XE, XH),
    ("ARGVOUT", K::BarewordFilehandle, X, XU, XE, XH),
    ("DATA", K::BarewordFilehandle, X, XU, XE, XH),
    ("STDERR", K::BarewordFilehandle, X, XU, XE, XH),
    ("STDIN", K::BarewordFilehandle, X, XU, XE, XH),
    ("STDOUT", K::BarewordFilehandle, X, XU, XE, XH),
    ("abs", K::Function, N, NU, XE, XH),
    ("accept", K::Function, X, XU, XE, XH),
    ("alarm", K::Function, X, XU, XE, XH),
    ("and", K::Keyword, X, XU, XE, XH),
    ("atan2", K::Function, X, NU, XE, XH),
    ("bind", K::Function, X, XU, XE, XH),
    ("binmode", K::Function, X, XU, XE, XH),
    ("bless", K::Function, X, XU, XE, XH),
    ("break", K::Keyword, X, XU, XE, XH),
    ("caller", K::Function, X, XU, XE, XH),
    ("catch", K::Keyword, X, XU, XE, XH),
    ("chdir", K::Function, X, XU, XE, XH),
    ("chmod", K::Function, X, XU, XE, XH),
    ("chomp", K::Function, X, SU, XE, XH),
    ("chop", K::Function, X, SU, XE, XH),
    ("chown", K::Function, X, XU, XE, XH),
    ("chr", K::Function, S, NU, XE, XH),
    ("chroot", K::Function, X, XU, XE, XH),
    ("class", K::Keyword, X, XU, XE, XH),
    ("close", K::Function, X, XU, XE, XH),
    ("closedir", K::Function, X, XU, XE, XH),
    ("cmp", K::Keyword, X, XU, XE, XH),
    ("connect", K::Function, X, XU, XE, XH),
    ("continue", K::Keyword, X, XU, XE, XH),
    ("cos", K::Function, X, NU, XE, XH),
    ("crypt", K::Function, S, XU, XE, XH),
    ("dbmclose", K::Function, X, XU, XE, XH),
    ("dbmopen", K::Function, X, XU, XE, XH),
    ("default", K::Keyword, X, XU, XE, XH),
    ("defer", K::Keyword, X, XU, XE, XH),
    ("defined", K::Function, B, XU, XE, XH),
    ("delete", K::Function, X, XU, XE, Some(Handles::Removes)),
    ("die", K::Function, X, XU, UW, XH),
    ("do", K::Keyword, X, XU, XE, XH),
    ("dump", K::Function, X, XU, EX, XH),
    ("each", K::Function, X, XU, XE, Some(Handles::Views(ListOp::Each))),
    ("else", K::Keyword, X, XU, XE, XH),
    ("elsif", K::Keyword, X, XU, XE, XH),
    ("endgrent", K::Function, X, XU, XE, XH),
    ("endhostent", K::Function, X, XU, XE, XH),
    ("endnetent", K::Function, X, XU, XE, XH),
    ("endprotoent", K::Function, X, XU, XE, XH),
    ("endpwent", K::Function, X, XU, XE, XH),
    ("endservent", K::Function, X, XU, XE, XH),
    ("eof", K::Function, X, XU, XE, XH),
    ("eq", K::Keyword, X, XU, XE, XH),
    ("eval", K::Function, X, XU, XE, XH),
    ("evalbytes", K::Function, X, XU, XE, XH),
    ("exec", K::Function, X, XU, EC, XH),
    ("exists", K::Function, B, XU, XE, XH),
    ("exit", K::Function, X, XU, EX, XH),
    ("exp", K::Function, X, NU, XE, XH),
    ("fc", K::Function, X, XU, XE, XH),
    ("fcntl", K::Function, X, XU, XE, XH),
    ("field", K::Keyword, X, XU, XE, XH),
    ("fileno", K::Function, N, XU, XE, XH),
    ("finally", K::Keyword, X, XU, XE, XH),
    ("flock", K::Function, X, XU, XE, XH),
    ("for", K::Keyword, X, XU, XE, XH),
    ("foreach", K::Keyword, X, XU, XE, XH),
    ("fork", K::Function, X, XU, XE, XH),
    ("format", K::Keyword, X, XU, XE, XH),
    ("formline", K::Function, X, XU, XE, XH),
    ("ge", K::Keyword, X, XU, XE, XH),
    ("getc", K::Function, X, XU, XE, XH),
    ("getgrent", K::Function, X, XU, XE, XH),
    ("getgrgid", K::Function, X, XU, XE, XH),
    ("getgrnam", K::Function, X, XU, XE, XH),
    ("gethostbyaddr", K::Function, X, XU, XE, XH),
    ("gethostbyname", K::Function, X, XU, XE, XH),
    ("gethostent", K::Function, X, XU, XE, XH),
    ("getlogin", K::Function, X, XU, XE, XH),
    ("getnetbyaddr", K::Function, X, XU, XE, XH),
    ("getnetbyname", K::Function, X, XU, XE, XH),
    ("getnetent", K::Function, X, XU, XE, XH),
    ("getpeername", K::Function, X, XU, XE, XH),
    ("getpgrp", K::Function, X, XU, XE, XH),
    ("getppid", K::Function, X, XU, XE, XH),
    ("getpriority", K::Function, X, XU, XE, XH),
    ("getprotobyname", K::Function, X, XU, XE, XH),
    ("getprotobynumber", K::Function, X, XU, XE, XH),
    ("getprotoent", K::Function, X, XU, XE, XH),
    ("getpwent", K::Function, X, XU, XE, XH),
    ("getpwnam", K::Function, X, XU, XE, XH),
    ("getpwuid", K::Function, X, XU, XE, XH),
    ("getservbyname", K::Function, X, XU, XE, XH),
    ("getservbyport", K::Function, X, XU, XE, XH),
    ("getservent", K::Function, X, XU, XE, XH),
    ("getsockname", K::Function, X, XU, XE, XH),
    ("getsockopt", K::Function, X, XU, XE, XH),
    ("given", K::Keyword, X, XU, XE, XH),
    ("glob", K::Function, X, XU, XE, XH),
    ("gmtime", K::Function, X, XU, XE, XH),
    ("goto", K::Keyword, X, XU, XE, XH),
    ("grep", K::Function, X, XU, XE, XH),
    ("gt", K::Keyword, X, XU, XE, XH),
    ("hex", K::Function, N, SU, XE, XH),
    ("if", K::Keyword, X, XU, XE, XH),
    ("import", K::Function, X, XU, XE, XH),
    ("index", K::Function, N, SU, XE, XH),
    ("int", K::Function, N, NU, XE, XH),
    ("ioctl", K::Function, X, XU, XE, XH),
    ("isa", K::Keyword, X, XU, XE, XH),
    ("join", K::Function, S, XU, XE, XH),
    ("keys", K::Function, X, XU, XE, Some(Handles::Views(ListOp::Keys))),
    ("kill", K::Function, X, XU, XE, XH),
    ("last", K::Keyword, X, XU, XE, XH),
    ("lc", K::Function, S, SU, XE, XH),
    ("lcfirst", K::Function, S, SU, XE, XH),
    ("le", K::Keyword, X, XU, XE, XH),
    ("length", K::Function, N, SU, XE, XH),
    ("link", K::Function, X, XU, XE, XH),
    ("listen", K::Function, X, XU, XE, XH),
    ("local", K::Keyword, X, XU, XE, XH),
    ("localtime", K::Function, X, XU, XE, XH),
    ("lock", K::Function, X, XU, XE, XH),
    ("log", K::Function, X, NU, XE, XH),
    ("lstat", K::Function, X, XU, XE, XH),
    ("lt", K::Keyword, X, XU, XE, XH),
    ("m", K::Keyword, X, XU, XE, XH),
    ("map", K::Function, X, XU, XE, XH),
    ("method", K::Keyword, X, XU, XE, XH),
    ("mkdir", K::Function, X, XU, XE, XH),
    ("msgctl", K::Function, X, XU, XE, XH),
    ("msgget", K::Function, X, XU, XE, XH),
    ("msgrcv", K::Function, X, XU, XE, XH),
    ("msgsnd", K::Function, X, XU, XE, XH),
    ("my", K::Keyword, X, XU, XE, XH),
    ("ne", K::Keyword, X, XU, XE, XH),
    ("next", K::Keyword, X, XU, XE, XH),
    ("no", K::Keyword, X, XU, XE, XH),
    ("not", K::Keyword, X, XU, XE, XH),
    ("oct", K::Function, N, SU, XE, XH),
    ("open", K::Function, X, XU, XE, XH),
    ("opendir", K::Function, X, XU, XE, XH),
    ("or", K::Keyword, X, XU, XE, XH),
    ("ord", K::Function, N, SU, XE, XH),
    ("our", K::Keyword, X, XU, XE, XH),
    ("pack", K::Function, S, XU, XE, XH),
    ("package", K::Keyword, X, XU, XE, XH),
    ("pipe", K::Function, X, XU, XE, XH),
    ("pop", K::Function, X, XU, XE, Some(Handles::Edits(WriteKey::Pop))),
    ("pos", K::Function, N, XU, XE, XH),
    ("print", K::Function, X, XU, XE, XH),
    ("printf", K::Function, X, XU, XE, XH),
    ("prototype", K::Function, X, XU, XE, XH),
    ("push", K::Function, X, XU, XE, Some(Handles::Edits(WriteKey::Append))),
    ("quotemeta", K::Function, S, SU, XE, XH),
    ("rand", K::Function, N, XU, XE, XH),
    ("read", K::Function, X, XU, XE, XH),
    ("readdir", K::Function, X, XU, XE, XH),
    ("readline", K::Function, S, XU, XE, XH),
    ("readlink", K::Function, S, XU, XE, XH),
    ("readpipe", K::Function, X, XU, XE, XH),
    ("recv", K::Function, X, XU, XE, XH),
    ("redo", K::Keyword, X, XU, XE, XH),
    ("ref", K::Function, S, XU, XE, XH),
    ("rename", K::Function, X, XU, XE, XH),
    ("require", K::Keyword, X, XU, XE, XH),
    ("reset", K::Function, X, XU, XE, XH),
    ("return", K::Keyword, X, XU, XE, XH),
    ("reverse", K::Function, X, XU, XE, Some(Handles::Views(ListOp::Reverse))),
    ("rewinddir", K::Function, X, XU, XE, XH),
    ("rindex", K::Function, N, SU, XE, XH),
    ("rmdir", K::Function, X, XU, XE, XH),
    ("s", K::Keyword, X, XU, XE, XH),
    ("say", K::Function, X, XU, XE, XH),
    ("scalar", K::Function, X, XU, XE, Some(Handles::OneValue)),
    ("seek", K::Function, X, XU, XE, XH),
    ("seekdir", K::Function, X, XU, XE, XH),
    ("select", K::Function, X, XU, XE, XH),
    ("semctl", K::Function, X, XU, XE, XH),
    ("semget", K::Function, X, XU, XE, XH),
    ("semop", K::Function, X, XU, XE, XH),
    ("send", K::Function, X, XU, XE, XH),
    ("setgrent", K::Function, X, XU, XE, XH),
    ("sethostent", K::Function, X, XU, XE, XH),
    ("setnetent", K::Function, X, XU, XE, XH),
    ("setpgrp", K::Function, X, XU, XE, XH),
    ("setpriority", K::Function, X, XU, XE, XH),
    ("setprotoent", K::Function, X, XU, XE, XH),
    ("setpwent", K::Function, X, XU, XE, XH),
    ("setservent", K::Function, X, XU, XE, XH),
    ("setsockopt", K::Function, X, XU, XE, XH),
    ("shift", K::Function, X, XU, XE, Some(Handles::Edits(WriteKey::Shift))),
    ("shmctl", K::Function, X, XU, XE, XH),
    ("shmget", K::Function, X, XU, XE, XH),
    ("shmread", K::Function, X, XU, XE, XH),
    ("shmwrite", K::Function, X, XU, XE, XH),
    ("shutdown", K::Function, X, XU, XE, XH),
    ("sin", K::Function, X, NU, XE, XH),
    ("sleep", K::Function, X, XU, XE, XH),
    ("socket", K::Function, X, XU, XE, XH),
    ("socketpair", K::Function, X, XU, XE, XH),
    ("sort", K::Function, X, XU, XE, XH),
    ("splice", K::Function, X, XU, XE, Some(Handles::Edits(WriteKey::Insert))),
    ("split", K::Function, X, XU, XE, XH),
    ("sprintf", K::Function, S, XU, XE, XH),
    ("sqrt", K::Function, N, NU, XE, XH),
    ("srand", K::Function, X, XU, XE, XH),
    ("stat", K::Function, X, XU, XE, XH),
    ("state", K::Keyword, X, XU, XE, XH),
    ("study", K::Function, X, XU, XE, XH),
    ("sub", K::Keyword, X, XU, XE, XH),
    ("substr", K::Function, S, SU, XE, XH),
    ("symlink", K::Function, X, XU, XE, XH),
    ("syscall", K::Function, X, XU, XE, XH),
    ("sysopen", K::Function, X, XU, XE, XH),
    ("sysread", K::Function, X, XU, XE, XH),
    ("sysseek", K::Function, X, XU, XE, XH),
    ("system", K::Function, X, XU, XE, XH),
    ("syswrite", K::Function, X, XU, XE, XH),
    ("tell", K::Function, N, XU, XE, XH),
    ("telldir", K::Function, X, XU, XE, XH),
    ("tie", K::Function, X, XU, XE, XH),
    ("tied", K::Function, X, XU, XE, XH),
    ("time", K::Function, N, XU, XE, XH),
    ("times", K::Function, X, XU, XE, XH),
    ("tr", K::Keyword, X, XU, XE, XH),
    ("truncate", K::Function, X, XU, XE, XH),
    ("try", K::Keyword, X, XU, XE, XH),
    ("uc", K::Function, S, SU, XE, XH),
    ("ucfirst", K::Function, S, SU, XE, XH),
    ("umask", K::Function, X, XU, XE, XH),
    ("undef", K::Function, X, XU, XE, XH),
    ("unless", K::Keyword, X, XU, XE, XH),
    ("unlink", K::Function, X, XU, XE, XH),
    ("unpack", K::Function, X, XU, XE, XH),
    ("unshift", K::Function, X, XU, XE, Some(Handles::Edits(WriteKey::Prepend))),
    ("untie", K::Function, X, XU, XE, XH),
    ("until", K::Keyword, X, XU, XE, XH),
    ("use", K::Keyword, X, XU, XE, XH),
    ("utime", K::Function, X, XU, XE, XH),
    ("values", K::Function, X, XU, XE, Some(Handles::Views(ListOp::Values))),
    ("vec", K::Function, X, XU, XE, XH),
    ("wait", K::Function, X, XU, XE, XH),
    ("waitpid", K::Function, X, XU, XE, XH),
    ("wantarray", K::Function, X, XU, XE, Some(Handles::ReportsDemand)),
    ("warn", K::Function, X, XU, XE, XH),
    ("when", K::Keyword, X, XU, XE, XH),
    ("while", K::Keyword, X, XU, XE, XH),
    ("write", K::Function, X, XU, XE, XH),
    ("x", K::Keyword, X, XU, XE, XH),
    ("xor", K::Keyword, X, XU, XE, XH),
    ("y", K::Keyword, X, XU, XE, XH),
];

fn row(name: &str) -> Option<&'static (&'static str, BuiltinKind, Option<InferredType>, Option<TypeObservation>, Option<Ends>, Option<Handles>)> {
    BUILTINS
        .binary_search_by_key(&name, |(n, ..)| n)
        .ok()
        .map(|i| &BUILTINS[i])
}

/// What the builtin `name` does with what it is handed (`Handles`).
fn handles(name: &str) -> Option<&'static Handles> {
    row(name).and_then(|r| r.5.as_ref())
}

/// The kind the Perl language assigns `name`, or `None` for user code.
pub fn builtin_kind(name: &str) -> Option<BuiltinKind> {
    row(name).map(|r| r.1)
}

/// Whether the builtin `name` reports the demand its caller's caller puts
/// on the callable it runs in (`wantarray`: true in list, false in scalar,
/// undef in void).
pub fn reports_call_demand(name: &str) -> bool {
    handles(name) == Some(&Handles::ReportsDemand)
}

/// Where Perl keeps one of its own variables.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VariableHome {
    /// Forced into `main` from every package (`is_forced_into_main`).
    Main,
    /// The current package's: `sort`'s `$a` / `$b`, a class's `@ISA`,
    /// autosplit's `@F`.
    Package,
}

use VariableHome::{Main as M, Package as P};

/// The variables `perlvar` documents, sigil-led and spelled as source
/// writes them: a one-letter caret name bare (`$^W`), a longer one braced
/// (`${^MATCH}`), with where each lives. English.pm's aliases (`$ERRNO`)
/// are not rows: they exist only after `use English`. Of the captures,
/// `$1` to `$9`; perlvar's deprecated and removed variables are left out.
///
/// Anti-drift tripwire: `builtins_pod_tests.rs` checks the rows against
/// the vendored `perlvar.pod`, and each row's home against
/// `is_forced_into_main`.
pub const PERL_VARIABLES: &[(&str, VariableHome)] = &[
    ("$_", M), ("@_", M), ("$0", M), ("$1", M), ("$2", M), ("$3", M), ("$4", M), ("$5", M), ("$6", M),
    ("$7", M), ("$8", M), ("$9", M), ("$&", M), ("$`", M), ("$'", M), ("$+", M), ("$^N", M), ("@+", M),
    ("@-", M), ("%+", M), ("%-", M), ("$.", M), ("$/", M), ("$|", M), ("$,", M), ("$\\", M), ("$\"", M),
    ("$;", M), ("$!", M), ("%!", M), ("$^E", M), ("$@", M), ("$$", M), ("$<", M), ("$>", M), ("$(", M),
    ("$)", M), ("$]", M), ("$^V", M), ("$^O", M), ("$^T", M), ("$^X", M), ("$^W", M), ("$^H", M),
    ("%^H", M), ("$^C", M), ("$^D", M), ("$^F", M), ("$^I", M), ("$^L", M), ("$^M", M), ("$^P", M),
    ("$^R", M), ("$^S", M), ("$^A", M), ("$%", M), ("$=", M), ("$-", M), ("$~", M), ("$^", M), ("$:", M),
    ("$?", M), ("$a", P), ("$b", P), ("$ARGV", M), ("@ARGV", M), ("%ENV", M), ("@INC", M), ("%INC", M),
    ("$INC", M), ("%SIG", M), ("@F", P), ("@ISA", P), ("${^CHILD_ERROR_NATIVE}", M),
    ("${^GLOBAL_PHASE}", M), ("${^LAST_FH}", M), ("${^LAST_SUCCESSFUL_PATTERN}", M), ("${^MATCH}", M),
    ("${^PREMATCH}", M), ("${^POSTMATCH}", M), ("${^MAX_NESTED_EVAL_BEGIN_BLOCKS}", M), ("${^OPEN}", M),
    ("${^RE_COMPILE_RECURSION_LIMIT}", M), ("${^RE_DEBUG_FLAGS}", M), ("${^RE_TRIE_MAXBUF}", M),
    ("${^SAFE_LOCALES}", M), ("${^TAINT}", M), ("${^UNICODE}", M), ("${^UTF8CACHE}", M),
    ("${^UTF8LOCALE}", M), ("${^WARNING_BITS}", M), ("@{^CAPTURE}", M), ("%{^CAPTURE}", M),
    ("%{^CAPTURE_ALL}", M), ("%{^HOOK}", M),
];

/// The identifiers besides `_` that Perl forces into `main` under any
/// sigil (perlvar, "The Syntax of Variable Names").
pub const FORCED_INTO_MAIN: &[&str] = &["ENV", "INC", "ARGV", "ARGVOUT", "SIG", "STDIN", "STDOUT", "STDERR"];

/// Whether Perl forces the variable `name` (sigil-led) into `main` from
/// every package: a name starting with a digit or punctuation (`$_`, `$@`,
/// `$0`, `${^W}`), `_`, or one of `FORCED_INTO_MAIN`. Such a name never
/// needs a declaration and never names user state.
pub fn is_forced_into_main(name: &str) -> bool {
    let base = name.get(1..).unwrap_or("");
    let base = base.strip_prefix('{').and_then(|b| b.strip_suffix('}')).unwrap_or(base);
    match base.chars().next() {
        None => true,
        Some(c) if !(c.is_alphabetic() || c == '_') => true,
        _ => base == "_" || FORCED_INTO_MAIN.contains(&base),
    }
}

/// Any-kind membership: "the Perl language owns this name". The
/// diagnostics-suppression surface.
pub fn is_builtin(name: &str) -> bool {
    builtin_kind(name).is_some()
}

/// The builtins that modify the array they are handed first (`push @a, …`),
/// so `push @{$h->{k}}, …` creates the key it dereferences.
pub fn modifies_its_array_argument(name: &str) -> bool {
    matches!(handles(name), Some(Handles::Edits(_)))
}

/// What a builtin does to the array it is handed first: `push` adds at
/// the end and `unshift` at the front, `shift` takes the first slot and
/// `pop` the last, `splice` adds or takes out at a position it computes. A
/// write to a part of the array, as an element write is.
pub fn list_end_edit(name: &str) -> Option<crate::model::file_analysis::WriteKey> {
    match handles(name) {
        Some(Handles::Edits(k)) => Some(k.clone()),
        _ => None,
    }
}

/// The builtins handed a container itself, never its count: the edits
/// (`shift @q`) and the views (`keys %h`).
pub fn takes_the_container_itself(name: &str) -> bool {
    modifies_its_array_argument(name) || builtin_list_op(name).is_some()
}

/// Which end of the array it is handed a builtin takes off and gives back
/// (`shift @q` its first slot, `pop @q` its last), as an index.
pub fn takes_list_end(name: &str) -> Option<i32> {
    match handles(name) {
        Some(Handles::Edits(WriteKey::Shift)) => Some(0),
        Some(Handles::Edits(WriteKey::Pop)) => Some(-1),
        _ => None,
    }
}

/// The builtins whose value is their operand read as one value
/// (`scalar @a` is the count).
pub fn gives_operand_as_one_value(name: &str) -> bool {
    handles(name) == Some(&Handles::OneValue)
}

/// The builtins whose value where a list is read is one value: a stable
/// scalar contract, the operand read as one value, the slot an end edit
/// takes off, the count an append leaves, the demand reported.
pub fn gives_one_value(name: &str) -> bool {
    builtin_return_type(name).is_some()
        || matches!(
            handles(name),
            Some(
                Handles::OneValue
                    | Handles::ReportsDemand
                    | Handles::Edits(WriteKey::Shift | WriteKey::Pop | WriteKey::Append | WriteKey::Prepend)
            )
        )
}

/// The builtins that take the element they are handed out of its container
/// (`delete $h{k}`), leaving the slot without a value.
pub fn removes_its_element_argument(name: &str) -> bool {
    handles(name) == Some(&Handles::Removes)
}

/// The functions of Perl's `builtin` namespace (`perldoc builtin`, perl
/// 5.36 on), in the order `builtin.pm` documents them. The interpreter
/// defines them, so `builtin.pm` declares none of them as a sub and the
/// module index has nothing to offer after `builtin::`. Checked against the
/// vendored `builtin.pod` (`builtins_pod_tests.rs`).
pub const BUILTIN_NAMESPACE_FUNCTIONS: &[&str] = &[
    "true", "false", "is_bool", "inf", "nan", "weaken", "unweaken", "is_weak", "blessed", "refaddr", "reftype",
    "created_as_string", "created_as_number", "stringify", "ceil", "floor", "indexed", "trim", "is_tainted",
    "export_lexically", "load_module",
];

/// The BUILTIN resolution tier's completion source: callable builtins only
/// (keywords would be noise in an identifier slot; filehandles are
/// suppression-side membership, not completion candidates).
pub fn builtin_functions() -> impl Iterator<Item = &'static str> {
    BUILTINS
        .iter()
        .filter(|(_, k, ..)| matches!(k, K::Function))
        .map(|(n, ..)| *n)
}

/// Return type of a builtin, for the ones with a stable scalar contract.
/// How a call to builtin `name` ends, where the language fixes it (`die`
/// unwinds; `exit`, `exec` and `dump` leave the process). `None` for
/// every other name: no evidence.
pub fn builtin_ends(name: &str) -> Option<Ends> {
    row(name).and_then(|r| r.4)
}

pub fn builtin_return_type(name: &str) -> Option<InferredType> {
    row(name).and_then(|r| r.2.clone())
}

/// What a Perl builtin's use of its first argument reveals about it.
pub fn builtin_first_arg_use(name: &str) -> Option<TypeObservation> {
    row(name).and_then(|r| r.3.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_sorted_and_unique() {
        for w in BUILTINS.windows(2) {
            assert!(
                w[0].0 < w[1].0,
                "BUILTINS not strictly sorted: '{}' >= '{}'",
                w[0].0,
                w[1].0,
            );
        }
    }

    #[test]
    fn membership_projections() {
        assert_eq!(builtin_kind("print"), Some(BuiltinKind::Function));
        assert_eq!(builtin_kind("STDIN"), Some(BuiltinKind::BarewordFilehandle));
        assert_eq!(builtin_kind("my"), Some(BuiltinKind::Keyword));
        assert_eq!(builtin_kind("frobnicate"), None);
        assert!(is_builtin("die") && is_builtin("chomp"));
        assert!(!is_builtin("my_custom_sub"));
        // `new` is a constructor CONVENTION (`conventions::is_constructor_name`),
        // not a builtin — keeping it out of this table is deliberate.
        assert!(!is_builtin("new"));
    }

    /// The drift the parallel encodings realized: names the typed tables /
    /// perlfunc knew that the old adapter allowlist lacked, producing false
    /// "unresolved function" hints. One surface now — pinned callable.
    #[test]
    fn drift_names_are_builtin_functions() {
        for name in ["exp", "fc", "evalbytes", "lock"] {
            assert_eq!(
                builtin_kind(name),
                Some(BuiltinKind::Function),
                "'{name}' must be a callable builtin",
            );
        }
        // exp is the typed-slot instance of the drift: its first-arg
        // constraint existed while the old allowlist missed the name.
        assert_eq!(builtin_first_arg_use("exp"), Some(TypeObservation::NumericUse));
    }

    /// A typed column on a non-callable row is a table bug: the type slots
    /// describe call contracts.
    #[test]
    fn typed_columns_only_on_function_rows() {
        for (name, kind, ret, arg, _, _) in BUILTINS.iter() {
            if ret.is_some() || arg.is_some() {
                assert_eq!(
                    *kind,
                    BuiltinKind::Function,
                    "typed column on non-Function row '{name}'",
                );
            }
        }
    }
}

/// The builtins that make a list of the list or container they are given
/// (`reverse @xs`, `keys %h`): the operator their value applies.
pub fn builtin_list_op(name: &str) -> Option<super::file_analysis::ListOp> {
    match handles(name) {
        Some(Handles::Views(op)) => Some(*op),
        _ => None,
    }
}
