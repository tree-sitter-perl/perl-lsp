//! The Perl builtin surface — the ONE table answering "is this name owned
//! by the Perl language, and as what".
//!
//! Every builtin-aware consumer projects membership from here: the
//! resolution BUILTIN tier sources completion names from `Function` rows,
//! diagnostics suppression asks `is_builtin` (any kind — a keyword or
//! filehandle surfacing as a call ref is still not user code), builtin
//! hover gates its perlfunc-doc lookup on the same membership
//! (`index/builtins_pod.rs` stays the doc-VALUE store, keyed by these
//! names), and the typed signature slots (`builtin_returns` /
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

use super::file_analysis::{ListOp, WriteKey};
use super::witnesses::{Ends, OneValueKind, ScalarReads, ScalarUse};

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
    /// `if`, `eq`, `tr`, `-d`). Suppression-only: never offered as a callable.
    Keyword,
}

use BuiltinKind as K;

// Column shorthands for the table below.
const N: Option<HeldKind> = Some(HeldKind::One(OneValueKind::Numeric));
const S: Option<HeldKind> = Some(HeldKind::One(OneValueKind::String));
const B: Option<HeldKind> = Some(HeldKind::One(OneValueKind::Bool));
// perlfunc's "returns undef if …": the value may be undef on every input.
const MN: Option<HeldKind> = Some(HeldKind::One(OneValueKind::NumericOrUndef));
const MS: Option<HeldKind> = Some(HeldKind::One(OneValueKind::StringOrUndef));
// A list of strings (`split`, the lines `readline` reads); what one value of
// it is stands in the last column.
const LT: Option<HeldKind> = Some(HeldKind::ListOf(OneValueKind::String));
const X: Option<HeldKind> = None;
// What passing a value as the first argument reveals about it.
const NU: Option<ScalarUse> = Some(ScalarUse::Numeric);
const SU: Option<ScalarUse> = Some(ScalarUse::String);
const XU: Option<ScalarUse> = None;
// How a call to it ends, where the language fixes it; `None` is no
// evidence, the top. `dump` aborts the process, so it comes back to
// nothing a handler could catch; `exec` replaces it, or returns false
// where the command could not start.
const UW: Option<Ends> = Some(Ends::UNWINDS);
const EX: Option<Ends> = Some(Ends::EXITS);
const EC: Option<Ends> = Some(Ends::EXITS.union(Ends::COMPLETES));
const XE: Option<Ends> = None;
const XH: Option<Handles> = None;
// What a call gives where one value is asked of it, for a builtin whose
// value in a list is a list (perlfunc's "in scalar context"); `None` where
// the call is one value either way.
const CT: Option<ScalarReads> = Some(ScalarReads::Count);
const GN: Option<ScalarReads> = Some(ScalarReads::Gives(OneValueKind::Numeric));
const GS: Option<ScalarReads> = Some(ScalarReads::Gives(OneValueKind::String));
const GMN: Option<ScalarReads> = Some(ScalarReads::Gives(OneValueKind::NumericOrUndef));
const GMS: Option<ScalarReads> = Some(ScalarReads::Gives(OneValueKind::StringOrUndef));
const GB: Option<ScalarReads> = Some(ScalarReads::Gives(OneValueKind::Bool));
const UK: Option<ScalarReads> = Some(ScalarReads::Unknown);
const LS: Option<ScalarReads> = Some(ScalarReads::Last);
const XS: Option<ScalarReads> = None;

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
    /// Says something about the operand and hands no value of it on
    /// (`defined $x`, `exists $h{k}`).
    Asks(Asked),
    /// Its value is a part of the string it is handed first, and writing the
    /// part writes the string (`vec($v, 0, 8) = 1`); a call given the
    /// replacement at this argument position writes it too
    /// (`substr($s, 0, 1, 'x')`).
    PartOf { replaced_by: Option<u8> },
    /// Runs the text it is handed as code, in the lexical scope the call is
    /// written in (`eval $code`, `evalbytes $code`).
    RunsText,
    /// Cuts text by the pattern it is handed first: what a group in the
    /// pattern matched stands among the parts, undef where the group took no
    /// part (`split /(,)|;/, $s`).
    CutsBy,
    /// Reports the demand its callable was asked under (`wantarray`).
    ReportsDemand,
    /// Assigns the scalars it is handed at these argument positions
    /// (`open(my $fh, …)` makes `$fh`); empty: every one it is handed.
    Assigns(&'static [u8]),
    /// As `Assigns`, and what it leaves there is a string: `read($fh, $buf,
    /// …)` fills `$buf`, `chomp($a, $b)` cuts each.
    Fills(&'static [u8]),
}

/// What an asking builtin says of its operand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Asked {
    /// Whether it holds a value (`defined`).
    Defined,
    /// Whether the element is there (`exists`).
    Exists,
}

/// `(name, kind, return_type, first_arg_use, ends, handles, as_one_value)` — sorted by name (ASCII:
/// file tests, then uppercase filehandles, first), so membership is a binary search. Names
/// come from perlfunc.pod (see the module doc's tripwire). Type columns
/// carry only stable scalar contracts.
#[rustfmt::skip]
static BUILTINS: &[(&str, BuiltinKind, Option<HeldKind>, Option<ScalarUse>, Option<Ends>, Option<Handles>, Option<ScalarReads>)] = &[
    // The file tests (perlfunc `-X`): each asks the file system about the name
    // or handle it is handed, and writes neither.
    ("-A", K::Keyword, X, XU, XE, XH, XS),
    ("-B", K::Keyword, X, XU, XE, XH, XS),
    ("-C", K::Keyword, X, XU, XE, XH, XS),
    ("-M", K::Keyword, X, XU, XE, XH, XS),
    ("-O", K::Keyword, X, XU, XE, XH, XS),
    ("-R", K::Keyword, X, XU, XE, XH, XS),
    ("-S", K::Keyword, X, XU, XE, XH, XS),
    ("-T", K::Keyword, X, XU, XE, XH, XS),
    ("-W", K::Keyword, X, XU, XE, XH, XS),
    ("-X", K::Keyword, X, XU, XE, XH, XS),
    ("-b", K::Keyword, X, XU, XE, XH, XS),
    ("-c", K::Keyword, X, XU, XE, XH, XS),
    ("-d", K::Keyword, X, XU, XE, XH, XS),
    ("-e", K::Keyword, X, XU, XE, XH, XS),
    ("-f", K::Keyword, X, XU, XE, XH, XS),
    ("-g", K::Keyword, X, XU, XE, XH, XS),
    ("-k", K::Keyword, X, XU, XE, XH, XS),
    ("-l", K::Keyword, X, XU, XE, XH, XS),
    ("-o", K::Keyword, X, XU, XE, XH, XS),
    ("-p", K::Keyword, X, XU, XE, XH, XS),
    ("-r", K::Keyword, X, XU, XE, XH, XS),
    ("-s", K::Keyword, X, XU, XE, XH, XS),
    ("-t", K::Keyword, X, XU, XE, XH, XS),
    ("-u", K::Keyword, X, XU, XE, XH, XS),
    ("-w", K::Keyword, X, XU, XE, XH, XS),
    ("-x", K::Keyword, X, XU, XE, XH, XS),
    ("-z", K::Keyword, X, XU, XE, XH, XS),
    ("ARGV", K::BarewordFilehandle, X, XU, XE, XH, XS),
    ("ARGVOUT", K::BarewordFilehandle, X, XU, XE, XH, XS),
    ("DATA", K::BarewordFilehandle, X, XU, XE, XH, XS),
    ("STDERR", K::BarewordFilehandle, X, XU, XE, XH, XS),
    ("STDIN", K::BarewordFilehandle, X, XU, XE, XH, XS),
    ("STDOUT", K::BarewordFilehandle, X, XU, XE, XH, XS),
    ("abs", K::Function, N, NU, XE, XH, XS),
    ("accept", K::Function, X, XU, XE, Some(Handles::Assigns(&[0])), XS),
    ("alarm", K::Function, MN, XU, XE, XH, XS),
    ("and", K::Keyword, X, XU, XE, XH, XS),
    ("atan2", K::Function, X, NU, XE, XH, XS),
    ("bind", K::Function, X, XU, XE, XH, XS),
    ("binmode", K::Function, X, XU, XE, XH, XS),
    ("bless", K::Function, X, XU, XE, XH, XS),
    ("break", K::Keyword, X, XU, XE, XH, XS),
    ("caller", K::Function, X, XU, XE, XH, GMS),
    ("catch", K::Keyword, X, XU, XE, XH, XS),
    ("chdir", K::Function, B, XU, XE, XH, XS),
    ("chmod", K::Function, N, XU, XE, XH, XS),
    ("chomp", K::Function, N, SU, XE, Some(Handles::Fills(&[])), XS),
    ("chop", K::Function, X, SU, XE, Some(Handles::Fills(&[])), XS),
    ("chown", K::Function, N, XU, XE, XH, XS),
    ("chr", K::Function, S, NU, XE, XH, XS),
    ("chroot", K::Function, B, XU, XE, XH, XS),
    ("class", K::Keyword, X, XU, XE, XH, XS),
    ("close", K::Function, B, XU, XE, XH, XS),
    ("closedir", K::Function, X, XU, XE, XH, XS),
    ("cmp", K::Keyword, X, XU, XE, XH, XS),
    ("connect", K::Function, X, XU, XE, XH, XS),
    ("continue", K::Keyword, X, XU, XE, XH, XS),
    ("cos", K::Function, X, NU, XE, XH, XS),
    ("crypt", K::Function, S, XU, XE, XH, XS),
    ("dbmclose", K::Function, X, XU, XE, XH, XS),
    ("dbmopen", K::Function, X, XU, XE, Some(Handles::Assigns(&[0])), XS),
    ("default", K::Keyword, X, XU, XE, XH, XS),
    ("defer", K::Keyword, X, XU, XE, XH, XS),
    ("defined", K::Function, B, XU, XE, Some(Handles::Asks(Asked::Defined)), XS),
    ("delete", K::Function, X, XU, XE, Some(Handles::Removes), XS),
    ("die", K::Function, X, XU, UW, XH, XS),
    ("do", K::Keyword, X, XU, XE, XH, XS),
    ("dump", K::Function, X, XU, EX, XH, XS),
    ("each", K::Function, X, XU, XE, Some(Handles::Views(ListOp::Each)), UK),
    ("else", K::Keyword, X, XU, XE, XH, XS),
    ("elsif", K::Keyword, X, XU, XE, XH, XS),
    ("endgrent", K::Function, X, XU, XE, XH, XS),
    ("endhostent", K::Function, X, XU, XE, XH, XS),
    ("endnetent", K::Function, X, XU, XE, XH, XS),
    ("endprotoent", K::Function, X, XU, XE, XH, XS),
    ("endpwent", K::Function, X, XU, XE, XH, XS),
    ("endservent", K::Function, X, XU, XE, XH, XS),
    ("eof", K::Function, B, XU, XE, XH, XS),
    ("eq", K::Keyword, X, XU, XE, XH, XS),
    ("eval", K::Function, X, XU, XE, Some(Handles::RunsText), XS),
    ("evalbytes", K::Function, X, XU, XE, Some(Handles::RunsText), XS),
    ("exec", K::Function, X, XU, EC, XH, XS),
    ("exists", K::Function, B, XU, XE, Some(Handles::Asks(Asked::Exists)), XS),
    ("exit", K::Function, X, XU, EX, XH, XS),
    ("exp", K::Function, X, NU, XE, XH, XS),
    ("fc", K::Function, S, XU, XE, XH, XS),
    ("fcntl", K::Function, X, XU, XE, Some(Handles::Assigns(&[2])), XS),
    ("field", K::Keyword, X, XU, XE, XH, XS),
    ("fileno", K::Function, MN, XU, XE, XH, XS),
    ("finally", K::Keyword, X, XU, XE, XH, XS),
    ("flock", K::Function, B, XU, XE, XH, XS),
    ("for", K::Keyword, X, XU, XE, XH, XS),
    ("foreach", K::Keyword, X, XU, XE, XH, XS),
    ("fork", K::Function, MN, XU, XE, XH, XS),
    ("format", K::Keyword, X, XU, XE, XH, XS),
    ("formline", K::Function, X, XU, XE, XH, XS),
    ("ge", K::Keyword, X, XU, XE, XH, XS),
    ("getc", K::Function, MS, XU, XE, XH, XS),
    ("getgrent", K::Function, X, XU, XE, XH, GMS),
    ("getgrgid", K::Function, X, XU, XE, XH, GMS),
    ("getgrnam", K::Function, X, XU, XE, XH, GMN),
    ("gethostbyaddr", K::Function, X, XU, XE, XH, GMS),
    ("gethostbyname", K::Function, X, XU, XE, XH, GMS),
    ("gethostent", K::Function, X, XU, XE, XH, GMS),
    ("getlogin", K::Function, MS, XU, XE, XH, XS),
    ("getnetbyaddr", K::Function, X, XU, XE, XH, GMS),
    ("getnetbyname", K::Function, X, XU, XE, XH, GMN),
    ("getnetent", K::Function, X, XU, XE, XH, GMS),
    ("getpeername", K::Function, MS, XU, XE, XH, XS),
    ("getpgrp", K::Function, N, XU, XE, XH, XS),
    ("getppid", K::Function, N, XU, XE, XH, XS),
    ("getpriority", K::Function, N, XU, XE, XH, XS),
    ("getprotobyname", K::Function, X, XU, XE, XH, GMN),
    ("getprotobynumber", K::Function, X, XU, XE, XH, GMS),
    ("getprotoent", K::Function, X, XU, XE, XH, GMS),
    ("getpwent", K::Function, X, XU, XE, XH, GMS),
    ("getpwnam", K::Function, X, XU, XE, XH, GMN),
    ("getpwuid", K::Function, X, XU, XE, XH, GMS),
    ("getservbyname", K::Function, X, XU, XE, XH, GMN),
    ("getservbyport", K::Function, X, XU, XE, XH, GMS),
    ("getservent", K::Function, X, XU, XE, XH, GMS),
    ("getsockname", K::Function, MS, XU, XE, XH, XS),
    ("getsockopt", K::Function, X, XU, XE, XH, XS),
    ("given", K::Keyword, X, XU, XE, XH, XS),
    ("glob", K::Function, LT, XU, XE, XH, GMS),
    ("gmtime", K::Function, X, XU, XE, XH, GS),
    ("goto", K::Keyword, X, XU, XE, XH, XS),
    ("grep", K::Function, X, XU, XE, XH, CT),
    ("gt", K::Keyword, X, XU, XE, XH, XS),
    ("hex", K::Function, N, SU, XE, XH, XS),
    ("if", K::Keyword, X, XU, XE, XH, XS),
    ("import", K::Function, X, XU, XE, XH, XS),
    ("index", K::Function, N, SU, XE, XH, XS),
    ("int", K::Function, N, NU, XE, XH, XS),
    ("ioctl", K::Function, X, XU, XE, Some(Handles::Assigns(&[2])), XS),
    ("isa", K::Keyword, X, XU, XE, XH, XS),
    ("join", K::Function, S, XU, XE, XH, XS),
    ("keys", K::Function, X, XU, XE, Some(Handles::Views(ListOp::Keys)), CT),
    ("kill", K::Function, N, XU, XE, XH, XS),
    ("last", K::Keyword, X, XU, XE, XH, XS),
    ("lc", K::Function, S, SU, XE, XH, XS),
    ("lcfirst", K::Function, S, SU, XE, XH, XS),
    ("le", K::Keyword, X, XU, XE, XH, XS),
    ("length", K::Function, N, SU, XE, XH, XS),
    ("link", K::Function, B, XU, XE, XH, XS),
    ("listen", K::Function, X, XU, XE, XH, XS),
    ("local", K::Keyword, X, XU, XE, XH, XS),
    ("localtime", K::Function, X, XU, XE, XH, GS),
    ("lock", K::Function, X, XU, XE, XH, XS),
    ("log", K::Function, X, NU, XE, XH, XS),
    ("lstat", K::Function, X, XU, XE, XH, GB),
    ("lt", K::Keyword, X, XU, XE, XH, XS),
    ("m", K::Keyword, X, XU, XE, XH, XS),
    ("map", K::Function, X, XU, XE, XH, CT),
    ("method", K::Keyword, X, XU, XE, XH, XS),
    ("mkdir", K::Function, B, XU, XE, XH, XS),
    ("msgctl", K::Function, X, XU, XE, Some(Handles::Assigns(&[2])), XS),
    ("msgget", K::Function, X, XU, XE, XH, XS),
    ("msgrcv", K::Function, X, XU, XE, Some(Handles::Fills(&[1])), XS),
    ("msgsnd", K::Function, X, XU, XE, XH, XS),
    ("my", K::Keyword, X, XU, XE, XH, XS),
    ("ne", K::Keyword, X, XU, XE, XH, XS),
    ("next", K::Keyword, X, XU, XE, XH, XS),
    ("no", K::Keyword, X, XU, XE, XH, XS),
    ("not", K::Keyword, X, XU, XE, XH, XS),
    ("oct", K::Function, N, SU, XE, XH, XS),
    ("open", K::Function, MN, XU, XE, Some(Handles::Assigns(&[0])), XS),
    ("opendir", K::Function, X, XU, XE, Some(Handles::Assigns(&[0])), XS),
    ("or", K::Keyword, X, XU, XE, XH, XS),
    ("ord", K::Function, N, SU, XE, XH, XS),
    ("our", K::Keyword, X, XU, XE, XH, XS),
    ("pack", K::Function, S, XU, XE, XH, XS),
    ("package", K::Keyword, X, XU, XE, XH, XS),
    ("pipe", K::Function, X, XU, XE, Some(Handles::Assigns(&[0, 1])), XS),
    ("pop", K::Function, X, XU, XE, Some(Handles::Edits(WriteKey::Pop)), XS),
    ("pos", K::Function, MN, XU, XE, XH, XS),
    ("print", K::Function, X, XU, XE, XH, XS),
    ("printf", K::Function, X, XU, XE, XH, XS),
    ("prototype", K::Function, MS, XU, XE, XH, XS),
    ("push", K::Function, N, XU, XE, Some(Handles::Edits(WriteKey::Append)), XS),
    ("quotemeta", K::Function, S, SU, XE, XH, XS),
    ("rand", K::Function, N, XU, XE, XH, XS),
    ("read", K::Function, MN, XU, XE, Some(Handles::Fills(&[1])), XS),
    ("readdir", K::Function, LT, XU, XE, XH, GMS),
    ("readline", K::Function, LT, XU, XE, XH, GMS),
    ("readlink", K::Function, MS, XU, XE, XH, XS),
    ("readpipe", K::Function, LT, XU, XE, XH, GMS),
    ("recv", K::Function, MS, XU, XE, Some(Handles::Fills(&[1])), XS),
    ("redo", K::Keyword, X, XU, XE, XH, XS),
    ("ref", K::Function, S, XU, XE, XH, XS),
    ("rename", K::Function, B, XU, XE, XH, XS),
    ("require", K::Keyword, X, XU, XE, XH, XS),
    ("reset", K::Function, X, XU, XE, XH, XS),
    ("return", K::Keyword, X, XU, XE, XH, XS),
    ("reverse", K::Function, X, XU, XE, Some(Handles::Views(ListOp::Reverse)), GS),
    ("rewinddir", K::Function, X, XU, XE, XH, XS),
    ("rindex", K::Function, N, SU, XE, XH, XS),
    ("rmdir", K::Function, B, XU, XE, XH, XS),
    ("s", K::Keyword, X, XU, XE, XH, XS),
    ("say", K::Function, X, XU, XE, XH, XS),
    ("scalar", K::Function, X, XU, XE, Some(Handles::OneValue), XS),
    ("seek", K::Function, X, XU, XE, XH, XS),
    ("seekdir", K::Function, X, XU, XE, XH, XS),
    ("select", K::Function, X, XU, XE, XH, XS),
    ("semctl", K::Function, X, XU, XE, Some(Handles::Assigns(&[3])), XS),
    ("semget", K::Function, X, XU, XE, XH, XS),
    ("semop", K::Function, X, XU, XE, XH, XS),
    ("send", K::Function, MN, XU, XE, XH, XS),
    ("setgrent", K::Function, X, XU, XE, XH, XS),
    ("sethostent", K::Function, X, XU, XE, XH, XS),
    ("setnetent", K::Function, X, XU, XE, XH, XS),
    ("setpgrp", K::Function, X, XU, XE, XH, XS),
    ("setpriority", K::Function, X, XU, XE, XH, XS),
    ("setprotoent", K::Function, X, XU, XE, XH, XS),
    ("setpwent", K::Function, X, XU, XE, XH, XS),
    ("setservent", K::Function, X, XU, XE, XH, XS),
    ("setsockopt", K::Function, X, XU, XE, XH, XS),
    ("shift", K::Function, X, XU, XE, Some(Handles::Edits(WriteKey::Shift)), XS),
    ("shmctl", K::Function, X, XU, XE, Some(Handles::Assigns(&[2])), XS),
    ("shmget", K::Function, X, XU, XE, XH, XS),
    ("shmread", K::Function, X, XU, XE, Some(Handles::Fills(&[2])), XS),
    ("shmwrite", K::Function, X, XU, XE, XH, XS),
    ("shutdown", K::Function, X, XU, XE, XH, XS),
    ("sin", K::Function, X, NU, XE, XH, XS),
    ("sleep", K::Function, N, XU, XE, XH, XS),
    ("socket", K::Function, X, XU, XE, Some(Handles::Assigns(&[0])), XS),
    ("socketpair", K::Function, X, XU, XE, Some(Handles::Assigns(&[0, 1])), XS),
    ("sort", K::Function, X, XU, XE, XH, UK),
    ("splice", K::Function, X, XU, XE, Some(Handles::Edits(WriteKey::Insert(0))), LS),
    ("split", K::Function, LT, XU, XE, Some(Handles::CutsBy), CT),
    ("sprintf", K::Function, S, XU, XE, XH, XS),
    ("sqrt", K::Function, N, NU, XE, XH, XS),
    ("srand", K::Function, X, XU, XE, XH, XS),
    ("stat", K::Function, X, XU, XE, XH, GB),
    ("state", K::Keyword, X, XU, XE, XH, XS),
    ("study", K::Function, B, XU, XE, XH, XS),
    ("sub", K::Keyword, X, XU, XE, XH, XS),
    ("substr", K::Function, MS, SU, XE, Some(Handles::PartOf { replaced_by: Some(3) }), XS),
    ("symlink", K::Function, B, XU, XE, XH, XS),
    ("syscall", K::Function, X, XU, XE, XH, XS),
    ("sysopen", K::Function, X, XU, XE, Some(Handles::Assigns(&[0])), XS),
    ("sysread", K::Function, MN, XU, XE, Some(Handles::Fills(&[1])), XS),
    ("sysseek", K::Function, X, XU, XE, XH, XS),
    ("system", K::Function, N, XU, XE, XH, XS),
    ("syswrite", K::Function, MN, XU, XE, XH, XS),
    ("tell", K::Function, N, XU, XE, XH, XS),
    ("telldir", K::Function, MN, XU, XE, XH, XS),
    ("tie", K::Function, X, XU, XE, Some(Handles::Assigns(&[0])), XS),
    ("tied", K::Function, X, XU, XE, XH, XS),
    ("time", K::Function, N, XU, XE, XH, XS),
    ("times", K::Function, X, XU, XE, XH, GN),
    ("tr", K::Keyword, X, XU, XE, XH, XS),
    ("truncate", K::Function, X, XU, XE, XH, XS),
    ("try", K::Keyword, X, XU, XE, XH, XS),
    ("uc", K::Function, S, SU, XE, XH, XS),
    ("ucfirst", K::Function, S, SU, XE, XH, XS),
    ("umask", K::Function, MN, XU, XE, XH, XS),
    ("undef", K::Function, X, XU, XE, Some(Handles::Assigns(&[0])), XS),
    ("unless", K::Keyword, X, XU, XE, XH, XS),
    ("unlink", K::Function, N, XU, XE, XH, XS),
    ("unpack", K::Function, X, XU, XE, XH, UK),
    ("unshift", K::Function, N, XU, XE, Some(Handles::Edits(WriteKey::Prepend)), XS),
    ("untie", K::Function, X, XU, XE, XH, XS),
    ("until", K::Keyword, X, XU, XE, XH, XS),
    ("use", K::Keyword, X, XU, XE, XH, XS),
    ("utime", K::Function, N, XU, XE, XH, XS),
    ("values", K::Function, X, XU, XE, Some(Handles::Views(ListOp::Values)), CT),
    ("vec", K::Function, N, XU, XE, Some(Handles::PartOf { replaced_by: None }), XS),
    ("wait", K::Function, N, XU, XE, XH, XS),
    ("waitpid", K::Function, N, XU, XE, XH, XS),
    ("wantarray", K::Function, X, XU, XE, Some(Handles::ReportsDemand), XS),
    ("warn", K::Function, B, XU, XE, XH, XS),
    ("when", K::Keyword, X, XU, XE, XH, XS),
    ("while", K::Keyword, X, XU, XE, XH, XS),
    ("write", K::Function, X, XU, XE, XH, XS),
    ("x", K::Keyword, X, XU, XE, XH, XS),
    ("xor", K::Keyword, X, XU, XE, XH, XS),
    ("y", K::Keyword, X, XU, XE, XH, XS),
];

type Row = (&'static str, BuiltinKind, Option<HeldKind>, Option<ScalarUse>, Option<Ends>, Option<Handles>, Option<ScalarReads>);

/// The row of the builtin `name` calls, written bare or through the
/// namespace Perl keeps its own in (`push`, `CORE::push`): every question
/// here is asked of the name as the source spells it.
fn row(name: &str) -> Option<&'static Row> {
    let name = super::conventions::core_function(name);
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

/// What the runtime keeps in a variable of its own, where that is one kind
/// of value: the type a read has when nothing in sight wrote it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Holds {
    pub kind: HeldKind,
    /// A value written there becomes the kind (`$ENV{A} = $object` stores the
    /// object's string). Where it does not (`local @ARGV = ($object)`), what
    /// the source wrote is what it reads.
    pub converts: bool,
}

/// The value of a [`Holds`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HeldKind {
    One(OneValueKind),
    ListOf(OneValueKind),
    MapOf(OneValueKind),
}

impl HeldKind {
    pub fn every() -> impl Iterator<Item = HeldKind> {
        use OneValueKind::*;
        [Numeric, String, Bool, NumericOrUndef, StringOrUndef]
            .into_iter()
            .flat_map(|one| [HeldKind::One(one), HeldKind::ListOf(one), HeldKind::MapOf(one)])
    }
}

const fn converted(kind: HeldKind) -> Option<Holds> {
    Some(Holds { kind, converts: true })
}

const fn as_written(kind: HeldKind) -> Option<Holds> {
    Some(Holds { kind, converts: false })
}

// The variable table's shorthands: text, text a match may leave undef, and
// numbers, alone or in a list (`S`) or map (`M`). A `W` one keeps a value of
// any kind written to it.
const TX: Option<Holds> = converted(HeldKind::One(OneValueKind::String));
const MT: Option<Holds> = converted(HeldKind::One(OneValueKind::StringOrUndef));
const TM: Option<Holds> = converted(HeldKind::MapOf(OneValueKind::String));
const MTS: Option<Holds> = converted(HeldKind::ListOf(OneValueKind::StringOrUndef));
const NM: Option<Holds> = converted(HeldKind::One(OneValueKind::Numeric));
const MNS: Option<Holds> = converted(HeldKind::ListOf(OneValueKind::NumericOrUndef));
const TW: Option<Holds> = as_written(HeldKind::One(OneValueKind::String));
const MTW: Option<Holds> = as_written(HeldKind::One(OneValueKind::StringOrUndef));
const TSW: Option<Holds> = as_written(HeldKind::ListOf(OneValueKind::String));
const NW: Option<Holds> = as_written(HeldKind::One(OneValueKind::Numeric));
const XV: Option<Holds> = None;

/// What the runtime keeps in the variable `name` (sigil-led). Every number
/// past the table's `$9` names a capture too.
pub fn variable_holds(name: &str) -> Option<Holds> {
    static ROWS: std::sync::LazyLock<std::collections::HashMap<&str, Holds>> =
        std::sync::LazyLock::new(|| PERL_VARIABLES.iter().filter_map(|(n, _, h)| Some((*n, (*h)?))).collect());
    ROWS.get(name).copied().or(if super::conventions::names_a_capture(name) { MT } else { None })
}

/// The rows of a language's own variables: name, home, what it holds.
pub type RuntimeVariables = &'static [(&'static str, VariableHome, Option<Holds>)];

/// The variables `perlvar` documents, sigil-led and spelled as source
/// writes them: a one-letter caret name bare (`$^W`), a longer one braced
/// (`${^MATCH}`), with where each lives and what
/// it holds (`None`: any value, or one the program sets). English.pm's aliases (`$ERRNO`)
/// are not rows: they exist only after `use English`. Of the captures,
/// `$1` to `$9`; perlvar's deprecated and removed variables are left out.
///
/// Anti-drift tripwire: `builtins_pod_tests.rs` checks the rows against
/// the vendored `perlvar.pod`, and each row's home against
/// `is_forced_into_main`.
pub const PERL_VARIABLES: RuntimeVariables = &[
    ("$_", M, XV), ("@_", M, XV), ("$0", M, TX), ("$1", M, MT), ("$2", M, MT), ("$3", M, MT), ("$4", M, MT),
    ("$5", M, MT), ("$6", M, MT), ("$7", M, MT), ("$8", M, MT), ("$9", M, MT), ("$&", M, MT), ("$`", M, MT),
    ("$'", M, MT), ("$+", M, MT), ("$^N", M, MT), ("@+", M, MNS), ("@-", M, MNS), ("%+", M, TM), ("%-", M, XV),
    ("$.", M, XV), ("$/", M, XV), ("$|", M, XV), ("$,", M, XV), ("$\\", M, XV), ("$\"", M, XV), ("$;", M, XV),
    ("$!", M, XV), ("%!", M, XV), ("$^E", M, XV), ("$@", M, XV), ("$$", M, NW), ("$<", M, NM), ("$>", M, NM),
    ("$(", M, XV), ("$)", M, XV), ("$]", M, NM), ("$^V", M, XV), ("$^O", M, TX), ("$^T", M, NM),
    ("$^X", M, TW), ("$^W", M, XV), ("$^H", M, XV), ("%^H", M, XV), ("$^C", M, XV), ("$^D", M, XV),
    ("$^F", M, XV), ("$^I", M, XV), ("$^L", M, XV), ("$^M", M, XV), ("$^P", M, XV), ("$^R", M, XV),
    ("$^S", M, XV), ("$^A", M, XV), ("$%", M, XV), ("$=", M, XV), ("$-", M, XV), ("$~", M, XV), ("$^", M, XV),
    ("$:", M, XV), ("$?", M, NM), ("$a", P, XV), ("$b", P, XV), ("$ARGV", M, MTW), ("@ARGV", M, TSW),
    ("%ENV", M, TM), ("@INC", M, XV), ("%INC", M, XV), ("$INC", M, XV), ("%SIG", M, XV), ("@F", P, XV),
    ("@ISA", P, XV), ("${^CHILD_ERROR_NATIVE}", M, NM), ("${^GLOBAL_PHASE}", M, TX), ("${^LAST_FH}", M, XV),
    ("${^LAST_SUCCESSFUL_PATTERN}", M, XV), ("${^MATCH}", M, MT), ("${^PREMATCH}", M, MT),
    ("${^POSTMATCH}", M, MT), ("${^MAX_NESTED_EVAL_BEGIN_BLOCKS}", M, XV), ("${^OPEN}", M, XV),
    ("${^RE_COMPILE_RECURSION_LIMIT}", M, XV), ("${^RE_DEBUG_FLAGS}", M, XV), ("${^RE_TRIE_MAXBUF}", M, XV),
    ("${^SAFE_LOCALES}", M, XV), ("${^TAINT}", M, XV), ("${^UNICODE}", M, XV), ("${^UTF8CACHE}", M, XV),
    ("${^UTF8LOCALE}", M, XV), ("${^WARNING_BITS}", M, XV), ("@{^CAPTURE}", M, MTS), ("%{^CAPTURE}", M, TM),
    ("%{^CAPTURE_ALL}", M, XV), ("%{^HOOK}", M, XV),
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

/// The functions that are Perl's only while no sub of the name is known where
/// the call stands: `lock` always was, the ones a `feature` turns on are
/// plain names without it, and `import` is no function of Perl's own.
const GIVE_WAY_TO_A_SUB: &[&str] = &["evalbytes", "fc", "import", "lock", "say"];

/// Whether `name`'s list may follow a handle (`print FH LIST`) or the
/// program to run (`exec PROGRAM LIST`), with no comma between.
pub fn takes_a_handle_first(name: &str) -> bool {
    matches!(name, "print" | "printf" | "say" | "exec" | "system")
}

/// Whether a bare call of `name` runs Perl's own function even where its
/// package declares a sub of that name (`sub push` is reached as a method,
/// as `&push` or by its full name). Only an imported sub replaces one.
pub fn runs_over_a_sub(name: &str) -> bool {
    builtin_kind(name) == Some(BuiltinKind::Function) && !GIVE_WAY_TO_A_SUB.contains(&name)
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

/// Which end of the array it is handed a builtin takes off and gives back
/// (`shift @q` its first slot, `pop @q` its last), as an index.
pub fn takes_list_end(name: &str) -> Option<i32> {
    match handles(name) {
        Some(Handles::Edits(WriteKey::Shift)) => Some(0),
        Some(Handles::Edits(WriteKey::Pop)) => Some(-1),
        _ => None,
    }
}

/// Whether an edit of the array it is handed gives back the values it takes
/// out (`shift`, `pop`, `splice`), not a count (`push`, `unshift`).
pub fn gives_what_it_takes_out(name: &str) -> bool {
    matches!(handles(name), Some(Handles::Edits(WriteKey::Shift | WriteKey::Pop | WriteKey::Insert(_))))
}

/// Whether a builtin takes a run of values out of the middle of the array it
/// is handed and gives them (`splice @a, 1, 2`).
pub fn takes_a_run(name: &str) -> bool {
    matches!(handles(name), Some(Handles::Edits(WriteKey::Insert(_))))
}

/// The builtins whose value is their operand read as one value
/// (`scalar @a` is the count).
pub fn gives_operand_as_one_value(name: &str) -> bool {
    handles(name) == Some(&Handles::OneValue)
}

/// Whether a builtin hands on the values of the container it is handed
/// (`values %h`, `shift @q`, `map … @l`): not where it reads the container
/// as one value (`scalar @a`), lists only its keys (`keys %h`), answers a
/// question about it (`defined $x`) or edits each value where it stands
/// (`chomp @a`).
pub fn hands_on_operand_values(name: &str) -> bool {
    !matches!(handles(name), Some(Handles::OneValue | Handles::Fills(&[]) | Handles::Asks(_) | Handles::Views(super::file_analysis::ListOp::Keys)))
}

/// What a builtin that asks about its operand asks (`defined $x`).
pub fn asks_of_operand(name: &str) -> Option<Asked> {
    match handles(name) {
        Some(Handles::Asks(a)) => Some(*a),
        _ => None,
    }
}

/// The builtins that run the text they are handed in the lexical scope they
/// are written in, so it may write any lexical it names.
pub fn runs_its_text(name: &str) -> bool {
    handles(name) == Some(&Handles::RunsText)
}

/// The names whose row says what they do with their operand: no reader
/// spells one (`layering_tests::handled_builtins_are_read_off_the_table`).
#[cfg(test)]
pub fn handled_names() -> impl Iterator<Item = &'static str> {
    BUILTINS.iter().filter(|r| r.5.is_some()).map(|r| r.0)
}

/// The builtins whose value where a list is read is one value: a stable
/// scalar contract, the operand read as one value, the slot an end edit
/// takes off, the count an append leaves, the demand reported.
pub fn gives_one_value(name: &str) -> bool {
    matches!(builtin_returns(name), Some(HeldKind::One(_)))
        || matches!(
            handles(name),
            Some(
                Handles::OneValue
                    | Handles::ReportsDemand
                    | Handles::Edits(WriteKey::Shift | WriteKey::Pop | WriteKey::Append | WriteKey::Prepend)
            )
        )
}

/// Whether a call to `name` may assign the scalar it is handed at argument
/// `pos`. Perl hands a callee its arguments by alias, so a sub may write
/// any of them (`$_[0] = …`); a builtin writes only where its row says.
pub fn assigns_argument(name: Option<&str>, pos: usize) -> bool {
    match name.and_then(row) {
        None => true,
        Some(r) => match &r.5 {
            Some(Handles::Assigns(at) | Handles::Fills(at)) => at.is_empty() || at.iter().any(|&p| p as usize == pos),
            _ => false,
        },
    }
}

/// Whether what the builtin `name` assigns to a scalar it is handed is a
/// string (`Handles::Fills`).
pub fn fills_with_text(name: &str) -> bool {
    matches!(handles(name), Some(Handles::Fills(_)))
}

/// The builtins that assign whatever they are handed, `$_` where that is
/// nothing (`chomp`, `chop`).
pub fn assigns_every_argument(name: &str) -> bool {
    matches!(handles(name), Some(Handles::Assigns(at) | Handles::Fills(at)) if at.is_empty())
}

/// Whether a call of `name` writes the string its value is a part of
/// (`Handles::PartOf`): `passes` says whether the call has an argument at a
/// position, `through` whether the value itself is written.
pub fn writes_the_string_it_parts(name: &str, passes: impl FnOnce(usize) -> bool, through: bool) -> bool {
    match handles(name) {
        Some(Handles::PartOf { replaced_by }) => through || replaced_by.is_some_and(|at| passes(at as usize)),
        _ => false,
    }
}

/// Whether a builtin may assign one of the scalars a list flattened into
/// its arguments from `pos` on hands it (`chomp(@lines)`).
pub fn assigns_a_flattened_argument(name: &str, pos: usize) -> bool {
    match row(name).map(|r| &r.5) {
        None => true,
        Some(Some(Handles::Assigns(at) | Handles::Fills(at))) => at.is_empty() || at.iter().any(|&p| p as usize >= pos),
        Some(_) => false,
    }
}

/// Whether a builtin takes the container a deref hands it at `pos` as an
/// lvalue, making the reference where there is none (`chomp(@{$h{n}})`,
/// `keys %{$h{n}}`): it may assign the values flattened there, or walks the
/// container's own iterator. A list op over the values (`reverse`,
/// `join`) reads them as an rvalue, which dies on undef.
pub fn takes_its_container(name: &str, pos: usize) -> bool {
    use super::file_analysis::ListOp;
    assigns_a_flattened_argument(name, pos) || matches!(handles(name), Some(Handles::Views(ListOp::Keys | ListOp::Values | ListOp::Each)))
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

/// The features `use feature` turns on and the bundles of them, as
/// `feature.pm` documents them; `array_base`, unavailable since perl 5.30, is
/// left out. Like the lists below, checked against the vendored POD
/// (`builtins_pod_tests.rs`).
const FEATURES: &[&str] = &[
    "apostrophe_as_package_separator", "bareword_filehandles", "bitwise", "class", "current_sub", "declared_refs",
    "defer", "enhanced_xx", "evalbytes", "extra_paired_delimiters", "fc", "indirect", "isa", "keyword_all",
    "keyword_any", "lexical_subs", "module_true", "multidimensional", "postderef", "postderef_qq", "refaliasing",
    "say", "signatures", "smartmatch", "state", "switch", "try", "unicode_eval", "unicode_strings", ":default",
    ":5.10", ":5.12", ":5.14", ":5.16", ":5.18", ":5.20", ":5.22", ":5.24", ":5.26", ":5.28", ":5.30", ":5.32",
    ":5.34", ":5.36", ":5.38", ":5.40", ":5.42", ":5.44",
];

/// `warnings.pm`'s category hierarchy.
const WARNING_CATEGORIES: &[&str] = &[
    "all", "closure", "deprecated", "deprecated::delimiter_will_be_paired", "deprecated::dot_in_inc",
    "deprecated::subsequent_use_version", "deprecated::unicode_property_name", "deprecated::version_downgrade",
    "exiting", "experimental", "experimental::args_array_with_signatures", "experimental::builtin",
    "experimental::class", "experimental::declared_refs", "experimental::defer", "experimental::enhanced_xx",
    "experimental::extra_paired_delimiters", "experimental::keyword_all", "experimental::keyword_any",
    "experimental::private_use", "experimental::re_strict", "experimental::refaliasing", "experimental::regex_sets",
    "experimental::signature_named_parameters", "experimental::try", "experimental::uniprop_wildcards",
    "experimental::vlb", "glob", "imprecision", "io", "closed", "exec", "layer", "newline", "pipe", "syscalls",
    "unopened", "locale", "misc", "missing", "missing_import", "numeric", "once", "overflow", "pack", "portable",
    "recursion", "redefine", "redundant", "regexp", "scalar", "severe", "debugging", "inplace", "internal",
    "malloc", "shadow", "signal", "substr", "syntax", "ambiguous", "bareword", "digit", "illegalproto",
    "parenthesis", "precedence", "printf", "prototype", "qw", "reserved", "semicolon", "taint", "threads",
    "uninitialized", "unpack", "untie", "utf8", "non_unicode", "nonchar", "surrogate", "void",
];

/// The features `experimental.pm` turns on without their warning, but those
/// perl has since removed.
const EXPERIMENTS: &[&str] = &[
    "args_array_with_signatures", "bitwise", "builtin", "class", "const_attr", "declared_refs", "defer",
    "extra_paired_delimiters", "for_list", "isa", "keyword_all", "keyword_any", "lexical_subs", "postderef",
    "postderef_qq", "re_strict", "refaliasing", "regex_sets", "signatures", "smartmatch", "switch", "try",
    "win32_perlio",
];

/// What `strict.pm` restricts.
const STRICTURES: &[&str] = &["refs", "vars", "subs"];

/// The perls `use VERSION` loads a feature bundle for (`feature.pm`), as a
/// v-string spells them.
pub const PERL_VERSIONS: &[&str] = &[
    "v5.10", "v5.12", "v5.14", "v5.16", "v5.18", "v5.20", "v5.22", "v5.24", "v5.26", "v5.28", "v5.30", "v5.32",
    "v5.34", "v5.36", "v5.38", "v5.40", "v5.42", "v5.44",
];

/// The command paragraphs of POD (`perlpod`).
pub const POD_COMMANDS: &[&str] = &[
    "=pod", "=cut", "=head1", "=head2", "=head3", "=head4", "=head5", "=head6", "=over", "=item", "=back",
    "=begin", "=end", "=for", "=encoding",
];

/// The words the pragma `module` takes in its import list; empty for a module
/// that is not one of the interpreter's own closed vocabularies. None of them
/// is a sub, so the pragma's export surface cannot answer.
pub fn pragma_words(module: &str) -> &'static [&'static str] {
    match module {
        "feature" => FEATURES,
        "warnings" => WARNING_CATEGORIES,
        "strict" => STRICTURES,
        "experimental" => EXPERIMENTS,
        "builtin" => BUILTIN_NAMESPACE_FUNCTIONS,
        _ => &[],
    }
}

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

/// What a call to builtin `name` gives where one value is asked of it, for
/// the builtins whose value in a list is a list: `grep` its count,
/// `reverse` a string. `None` for a builtin that is one value either way,
/// and for every other name.
pub fn builtin_scalar_reads(name: &str) -> Option<ScalarReads> {
    row(name).and_then(|r| r.6)
}

/// What a Perl builtin gives, `None` when its row says nothing of it.
pub fn builtin_returns(name: &str) -> Option<HeldKind> {
    row(name).and_then(|r| r.2)
}

/// What reads up to the record separator, each time it is asked for a value.
pub const READS_RECORDS: &[&str] = &["readline", "readpipe"];

/// The builtins a `while` assigns to `$_` when a call to one is its whole
/// test, and asks whether what it gave is defined (perlop, "I/O Operators").
pub const LOOPS_INTO_THE_TOPIC: &[&str] = &["each", "glob", "readdir", "readline"];

/// Whether the builtin `name` cuts text by a pattern (`Handles::CutsBy`).
pub fn cuts_by_a_pattern(name: &str) -> bool {
    handles(name) == Some(&Handles::CutsBy)
}

/// What a call to builtin `name` gives, read as one value (`one`) or not.
pub fn builtin_gives(name: &str, one: bool) -> Option<HeldKind> {
    match builtin_scalar_reads(name).filter(|_| one) {
        Some(ScalarReads::Count) => Some(HeldKind::One(OneValueKind::Numeric)),
        Some(ScalarReads::Gives(kind)) => Some(HeldKind::One(kind)),
        Some(_) => None,
        None => builtin_returns(name),
    }
}

/// What a Perl builtin's use of its first argument reveals about it.
pub fn builtin_first_arg_use(name: &str) -> Option<ScalarUse> {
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
        assert_eq!(builtin_first_arg_use("exp"), Some(ScalarUse::Numeric));
    }

    /// A typed column on a non-callable row is a table bug: the type slots
    /// describe call contracts.
    #[test]
    fn typed_columns_only_on_function_rows() {
        for (name, kind, ret, arg, ..) in BUILTINS.iter() {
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
