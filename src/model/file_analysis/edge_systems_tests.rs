use super::*;
use crate::index::module_index::ModuleIndex;
use crate::model::surface::{surface_fingerprint, Surface};
use crate::model::witnesses::{FoldMemoScope, ReducedValue};

fn analyze(src: &str) -> FileAnalysis {
    let mut parser = crate::build::builder::create_parser();
    let tree = parser.parse(src, None).expect("parse");
    crate::build::builder::build(&tree, src.as_bytes())
}

/// Other files a base file calls into, with a subclass of `P` or without.
fn world(subclass: bool) -> ModuleIndex {
    let idx = ModuleIndex::new_for_test();
    let mut files = vec![
        ("Ext", "package Ext;\nsub new { return bless {}, shift }\nsub stop { die 'x' }\nsub go { return 1 }\nsub num { return 1 }\nsub str { return 'a' }\nsub me { return $_[0] }\n1;\n"),
        ("Base", "package Base;\nsub new { return bless {}, shift }\nsub hook { return 1 }\nsub gone { die 'x' }\n1;\n"),
    ];
    if subclass {
        files.push(("Kid", "package Kid;\nuse parent -norequire, 'P';\nsub leaf { die 'x' }\nsub f { return [] }\n1;\n"));
    }
    for (name, src) in files {
        idx.register_workspace_module(format!("/w/{name}.pm").into(), std::sync::Arc::new(analyze(src)));
    }
    idx
}

/// What each callable of `fa` answers, at each receiver, count and context
/// tried.
fn answers(fa: &FileAnalysis, idx: Option<&dyn CrossFileLookup>) -> std::collections::BTreeSet<String> {
    let _memo = FoldMemoScope::enter();
    let _pass = fa.query_pass(idx);
    let ctx = fa.bag_context(idx);
    let passed = [InferredType::Numeric, InferredType::String, InferredType::ClassName("Ext".into())];
    let mut out = std::collections::BTreeSet::new();
    for s in fa.symbols() {
        if !matches!(s.kind, SymKind::Sub | SymKind::Method) || matches!(s.detail, SymbolDetail::Sub { lexical: true, .. }) {
            continue;
        }
        let att = match &s.package {
            Some(p) => ConclusionKey::returns_of(p.clone(), s.name.clone()).to_attachment().unwrap(),
            None => WitnessAttachment::Symbol(s.id),
        };
        for receiver in [None, Some(InferredType::ClassName("P".into()))] {
            for n in 0..=passed.len() {
                for demand in [CallDemand::Scalar, CallDemand::List] {
                    let arity = Some(n as u32);
                    let args = PassedArgs::from_places(passed[..n].to_vec(), &[]);
                    let q = ReducerQuery::new(&att, Some(&ctx))
                        .with_receiver(receiver.clone())
                        .with_arity(arity)
                        .with_demand(Some(demand))
                        .with_args(CallArgs::passed_args(args, arity));
                    let answer = match ReducerRegistry::with_defaults().query(&fa.witnesses, &q) {
                        ReducedValue::Type(t) => format_type_shape(&t),
                        ReducedValue::None => "-".into(),
                        other @ (ReducedValue::Effects(_) | ReducedValue::FactMap(_)) => format!("{other:?}"),
                    };
                    out.insert(format!("{:?}::{} on {receiver:?} with {n}, {demand:?} = {answer}", s.package, s.name));
                }
            }
        }
    }
    // Each slot the file names, read off each of its classes.
    for att in fa.witnesses.attachments() {
        let (WitnessAttachment::SlotWrites { space, name } | WitnessAttachment::Member { space, name, aspect: MemberAspect::Holds, .. }) = att else { continue };
        for class in fa.symbols().iter().filter(|s| matches!(s.kind, SymKind::Package | SymKind::Class)).map(|s| &s.name) {
            let slot = WitnessAttachment::holds_of(class.clone(), *space, name.clone());
            let held = ReducerRegistry::with_defaults().query(&fa.witnesses, &ReducerQuery::new(&slot, Some(&ctx)));
            match held {
                ReducedValue::Type(t) => {
                    out.insert(format!("{class}{{{name}}} = {}", format_type_shape(&t)));
                }
                ReducedValue::None | ReducedValue::Effects(_) | ReducedValue::FactMap(_) => {}
            }
        }
    }
    out
}

/// Files whose subs read each other, their own slots, a caller's arguments,
/// a class of another file and a call that may not come back.
const BASES: [&str; 8] = [
    "package P;\nour @ISA = ('Base');\nsub new { return bless {}, shift }\nsub f { my ($s, $x) = @_; my $o = Ext->new; if ($x) { $o->stop; return 1 } return 'a' }\nsub g { my $s = shift; return $s->f(1) }\nsub h { my ($s, $x) = @_; if ($x) { $s->leaf; return [] } return g($s) }\nsub leaf { return 1 }\nsub i { return $_[0]->h(2) }\n1;\n",
    "package P;\nsub a { my $n = shift; return $n if $n > 3; return b($n + 1) }\nsub b { my $n = shift; return 'x' if $n > 5; return a($n, 1) }\nsub c { return [ a(1), b('q') ] }\nsub d { my @l = (a(1), b(2)); return $l[1] }\nsub e { return wantarray ? c() : d() }\n1;\n",
    "package P;\nsub f { return 1 }\nsub f { return 'a' }\nsub g { return f() }\nsub k { my $h = { a => g(), b => f() }; return $h->{a} }\nsub m { return k()->{b} }\n1;\n",
    "package P;\nuse Moo;\nhas x => (is => 'rw');\nhas y => (is => 'ro', default => sub { 1 });\nsub set { my ($s, $v) = @_; $s->{x} = $v; $s->{z} = 'q'; return $s }\nsub get { my $s = shift; return $s->{z} }\nsub two { my $s = shift; return $s->set(1)->get }\nsub three { my $s = shift; $s->{z} = 3; return $s->two }\n1;\n",
    "my $top = 1;\nour $pk = 'a';\nsub f { return $top }\nsub g { return $pk }\nmy sub l { die 'x' }\nsub h { if ($_[0]) { l(); return 1 } return 'b' }\nsub i { my $c = sub { return f() }; return $c->() }\nsub j { return &h(@_) }\n1;\n",
    "package P;\nsub die2 { die 'x' }\nsub maybe { die2() if $_[0]; return 1 }\nsub f { my $x = shift; die2() unless defined $x; return $x }\nsub g { my $x = 'a'; if ($_[1]) { die2(); $x = 1 } return $x }\nsub h { my $x = 'a'; if ($_[1]) { Ext->stop; $x = 1 } return $x }\nsub i { my $x = 'a'; if ($_[1]) { Base::gone(); $x = 1 } return $x }\npackage Q;\nour @ISA = ('P');\nsub die2 { return 2 }\nsub z { my $s = shift; return $s->g(1, 2) }\n1;\n",
    "package P;\nsub s1 { Ext->stop }\nsub s2 { my $o = Ext->new; $o->go }\nsub f { my $x = 'a'; my $y = 'a'; while ($_[1]) { if ($_[2]) { s1(); $x = [$x] } $y = Ext->me($y) } return { x => $x, y => $y } }\nsub g { my $x = shift; unless (ref $x eq 'HASH') { Ext->stop } my $y = 1; if ($_[1]) { s2(); $y = 'b' } return [$x, $y] }\nsub h { my $x = shift; unless (ref $x eq 'ARRAY') { Ext->go } my $y = 1; if ($_[1]) { s1(); $y = 'b' } return [$x, $y] }\n1;\n",
    "package P;\nsub new { return bless { b => 1, c => Ext->num }, 'P' }\nsub set { my $s = shift; $s->{a} = Ext->str; $_[0]{d} = 2; return 1 }\nsub a { return $_[0]{a} }\nsub b { return $_[1]{b} }\nsub put { my ($s, $o) = @_; $o->{e} = 'a'; Ext->me($s)->{f} = [1] }\nsub f { return $_[0]{f} }\n1;\n",
];

/// An edit that leaves the surface as it was leaves every answer as it was,
/// whatever the other files are. The edits swap one token for another of the
/// file's, or for a name another file declares, or swap two.
#[test]
fn fuzz_an_edit_that_keeps_the_surface_keeps_every_answer() {
    let (without, with) = (world(false), world(true));
    let worlds: [Option<&dyn CrossFileLookup>; 3] = [None, Some(&without), Some(&with)];
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let tokens = |s: &str| -> Vec<String> {
        let mut v: Vec<String> = vec![];
        for c in s.chars() {
            match v.last_mut() {
                Some(l) if word(c) && l.ends_with(word) => l.push(c),
                _ => v.push(c.to_string()),
            }
        }
        v
    };
    let seed = std::env::var("FUZZ_SEED").ok().and_then(|s| s.parse::<u64>().ok()).unwrap_or(1);
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut rnd = |n: usize| {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        (x % n as u64) as usize
    };
    let elsewhere = ["stop", "go", "num", "str", "me", "gone", "hook", "leaf", "Ext", "Base", "0", "1", "2", "7"];
    let bases = BASES.map(|src| {
        let fa = analyze(src);
        let said = worlds.map(|w| answers(&fa, w));
        (src, surface_fingerprint(&Surface::project(&fa)), said)
    });
    let (mut kept, mut broken) = (0, Vec::new());
    for _ in 0..6000 {
        let (src, surface, said) = &bases[rnd(BASES.len())];
        let mut v = tokens(src);
        let i = rnd(v.len());
        if v[i].trim().is_empty() {
            continue;
        }
        let is_word = v[i].starts_with(word);
        let like: Vec<usize> = (0..v.len()).filter(|&j| v[j].starts_with(word) == is_word && !v[j].trim().is_empty()).collect();
        let old = v[i].clone();
        match rnd(3) {
            0 if is_word => v[i] = elsewhere[rnd(elsewhere.len())].to_string(),
            0 | 1 => v[i] = v[like[rnd(like.len())]].clone(),
            _ => v.swap(i, like[rnd(like.len())]),
        }
        if old == v[i] {
            continue;
        }
        let edited = analyze(&v.concat());
        if surface_fingerprint(&Surface::project(&edited)) != *surface {
            continue;
        }
        kept += 1;
        for (w, before) in worlds.iter().zip(said) {
            let now = answers(&edited, *w);
            if now != *before {
                let line = v[..i].concat().matches('\n').count();
                broken.push(format!("{old:?} -> {:?} in `{}`: {:?}", v[i], src.lines().nth(line).unwrap_or(""), now.difference(before).next()));
                break;
            }
        }
    }
    assert!(kept > 100, "only {kept} edits kept the surface");
    assert!(broken.is_empty(), "{} of {kept} edits that kept the surface moved an answer:\n{}", broken.len(), broken.join("\n"));
}

/// Other files the swapped calls go to.
fn swap_world() -> ModuleIndex {
    let idx = ModuleIndex::new_for_test();
    for (n, s) in [
        ("Ext", "package Ext;\nsub new { return bless {}, shift }\nsub stop { die 'x' }\nsub go { return 1 }\nsub wr { $_[1] = 5; return 1 }\nsub nw { return 1 }\n1;\n"),
        ("Alt", "package Alt;\nsub new { return bless {}, shift }\nsub stop { return 1 }\nsub go { die 'x' }\n1;\n"),
        ("Kid", "package Kid;\nuse parent -norequire, 'P';\nsub leaf { return 1 }\nsub ok { die 'x' }\nsub nn { return 1 }\nsub wrk { $_[1] = 5; return 1 }\n1;\n"),
    ] { idx.register_workspace_module(format!("/w/{n}.pm").into(), std::sync::Arc::new(analyze(s))); }
    idx
}

fn p(b: &str) -> String {
    format!("package P;\nsub new {{ return bless {{}}, shift }}\nsub leaf {{ die 'x' }}\nsub twig {{ die 'x' }}\nsub ok {{ return 1 }}\nsub yes {{ return 1 }}\n{b}\n1;\n")
}

fn two(a: &str, b: &str) -> String {
    p(&format!("sub h {{ my $x = 'a'; if ($_[1]) {{ {a}; $x = 1 }} return $x }}\nsub f {{ my $x = 'a'; if ($_[1]) {{ {b}; $x = [] }} return $x }}"))
}

fn one(a: &str) -> String {
    p(&format!("sub h {{ my $x = 'a'; if ($_[1]) {{ {a}; $x = 1 }} return $x }}"))
}

/// Each case is two spellings of a file: where they answer differently, their
/// surfaces differ too. Which write waits on which call to another file is
/// part of what the file answers.
fn the_surface_shows_every_moved_answer(cases: Vec<(&str, String, String)>) {
    let idx = swap_world();
    let mut broken = Vec::new();
    for (what, a, b) in &cases {
        let (a, b) = (analyze(a), analyze(b));
        let same = surface_fingerprint(&Surface::project(&a)) == surface_fingerprint(&Surface::project(&b));
        let moved = answers(&a, Some(&idx)) != answers(&b, Some(&idx));
        println!("same surface {same}, moved {moved}: {what}");
        if same && moved {
            broken.push(what);
        }
        if ["CONTROL same", "comment above"].contains(what) {
            assert!(same, "{what}: nothing the file answers changed");
        }
    }
    assert!(broken.is_empty(), "the surface stood and an answer moved: {broken:?}");
}

/// The controls: a changed call shows, the same call and a comment above it do not.
#[test]
fn an_edit_that_swaps_controls_and_comments_shows_in_the_surface() {
    the_surface_shows_every_moved_answer(vec![
        ("CONTROL stop->go", one("Ext->stop"), one("Ext->go")),
        ("CONTROL same", one("Ext->stop"), one("Ext->stop")),
        ("comment above", one("Ext->stop"), format!("# hi\n{}", one("Ext->stop"))),
    ]);
}

/// Two calls swapped between two subs, however the calls are spelled.
#[test]
fn an_edit_that_swaps_calls_swapped_between_two_subs_shows_in_the_surface() {
    the_surface_shows_every_moved_answer(vec![
        ("two subs, same variable name, calls swapped", two("Ext->stop", "Ext->go"), two("Ext->go", "Ext->stop")),
        ("same, plain functions", two("Ext::stop(1)", "Ext::go(1)"), two("Ext::go(1)", "Ext::stop(1)")),
        ("same, two classes", two("Ext->stop", "Alt->stop"), two("Alt->stop", "Ext->stop")),
        ("same, receivers in variables", two("my $o = Ext->new; $o->stop", "my $o = Ext->new; $o->go"), two("my $o = Ext->new; $o->go", "my $o = Ext->new; $o->stop")),
        ("same, constructor of the receiver", two("my $o = Ext->new; $o->stop", "my $o = Alt->new; $o->stop"), two("my $o = Alt->new; $o->stop", "my $o = Ext->new; $o->stop")),
        ("two blocks of one sub, swapped", p("sub h { my $r = 0; if ($_[1]) { my $x = 'a'; if ($_[2]) { Ext->stop; $x = 1 } return $x } my $x = 'b'; if ($_[2]) { Ext->go; $x = [] } return $x }"), p("sub h { my $r = 0; if ($_[1]) { my $x = 'a'; if ($_[2]) { Ext->go; $x = 1 } return $x } my $x = 'b'; if ($_[2]) { Ext->stop; $x = [] } return $x }")),
        ("return arms in two subs, swapped", p("sub h { if ($_[1]) { Ext->stop; return 1 } return 'a' }\nsub f { if ($_[1]) { Ext->go; return [] } return 'a' }"), p("sub h { if ($_[1]) { Ext->go; return 1 } return 'a' }\nsub f { if ($_[1]) { Ext->stop; return [] } return 'a' }")),
        ("argument written, two subs swapped", p("sub h { my $x = 'a'; Ext->wr($x); return $x }\nsub f { my $x = []; Ext->nw($x); return $x }"), p("sub h { my $x = 'a'; Ext->nw($x); return $x }\nsub f { my $x = []; Ext->wr($x); return $x }")),
    ]);
}

/// Which of two methods a call names, where a subclass overrides one.
#[test]
fn an_edit_that_swaps_methods_a_subclass_overrides_shows_in_the_surface() {
    the_surface_shows_every_moved_answer(vec![
        ("subclass overrides one of two dying methods", one("P->new->leaf"), one("P->new->twig")),
        ("same, receiver in a variable", one("my $o = P->new; $o->leaf"), one("my $o = P->new; $o->twig")),
        ("same, own receiver", p("sub h { my $s = shift; my $x = 'a'; if ($_[0]) { $s->leaf; $x = 1 } return $x }"), p("sub h { my $s = shift; my $x = 'a'; if ($_[0]) { $s->twig; $x = 1 } return $x }")),
        ("subclass overrides one of two returning methods", one("P->new->ok"), one("P->new->yes")),
    ]);
}

/// Calls reached through the file's own subs.
#[test]
fn an_edit_that_swaps_calls_through_own_subs_shows_in_the_surface() {
    the_surface_shows_every_moved_answer(vec![
        ("own sub in between, swapped", p("sub s1 { Ext->stop; return }\nsub s2 { Ext->go; return }\nsub h { my $x = 'a'; if ($_[1]) { s1(); $x = 1 } return $x }"), p("sub s1 { Ext->go; return }\nsub s2 { Ext->stop; return }\nsub h { my $x = 'a'; if ($_[1]) { s1(); $x = 1 } return $x }")),
        ("own lexical subs, swapped", p("my sub s1 { Ext->stop; return }\nmy sub s2 { Ext->go; return }\nsub h { my $x = 'a'; if ($_[1]) { s1(); $x = 1 } return $x }"), p("my sub s1 { Ext->go; return }\nmy sub s2 { Ext->stop; return }\nsub h { my $x = 'a'; if ($_[1]) { s1(); $x = 1 } return $x }")),
        ("own subs that wait, swapped between two callers", p("sub s1 { Ext->stop }\nsub s2 { Ext->go }\nsub h { my $x = 'a'; if ($_[1]) { s1(); $x = 1 } return $x }\nsub f { my $x = 'a'; if ($_[1]) { s2(); $x = [] } return $x }"), p("sub s1 { Ext->stop }\nsub s2 { Ext->go }\nsub h { my $x = 'a'; if ($_[1]) { s2(); $x = 1 } return $x }\nsub f { my $x = 'a'; if ($_[1]) { s1(); $x = [] } return $x }")),
        ("own subs' receivers swapped", p("sub s1 { my $o = Ext->new; $o->stop }\nsub s2 { my $o = Alt->new; $o->stop }\nsub h { my $x = 'a'; if ($_[1]) { s1(); $x = 1 } return $x }"), p("sub s1 { my $o = Alt->new; $o->stop }\nsub s2 { my $o = Ext->new; $o->stop }\nsub h { my $x = 'a'; if ($_[1]) { s1(); $x = 1 } return $x }")),
    ]);
}

/// Which value, gate, loop or slot a call waits behind.
#[test]
fn an_edit_that_swaps_values_gates_and_loops_shows_in_the_surface() {
    the_surface_shows_every_moved_answer(vec![
        ("ninth call", one("Ext->go; Ext->go; Ext->go; Ext->go; Ext->go; Ext->go; Ext->go; Ext->go; Ext->go"), one("Ext->go; Ext->go; Ext->go; Ext->go; Ext->go; Ext->go; Ext->go; Ext->go; Ext->stop")),
        ("the two written values swapped, one sub", p("sub h { my $x = 'a'; if ($_[1]) { Ext->stop; $x = 1 } if ($_[2]) { Ext->go; $x = [] } return $x }"), p("sub h { my $x = 'a'; if ($_[1]) { Ext->stop; $x = [] } if ($_[2]) { Ext->go; $x = 1 } return $x }")),
        ("a call's object waits on a call whose object changes class", p("sub h { my ($s, $c, $d) = @_; my $o = Ext->new; my $p = Alt->new; if ($c) { $o->stop; $p = Ext->new } my $x = 'a'; if ($d) { $p->go; $x = 1 } return $x }"), p("sub h { my ($s, $c, $d) = @_; my $o = Alt->new; my $p = Alt->new; if ($c) { $o->stop; $p = Ext->new } my $x = 'a'; if ($d) { $p->go; $x = 1 } return $x }")),
        ("gate moved to the other write", p("sub h { my $x = 'a'; if ($_[1]) { Ext->stop; $x = 1 } if ($_[2]) { Ext->go; $x = [] } return $x }"), p("sub h { my $x = 'a'; if ($_[1]) { Ext->go; $x = 1 } if ($_[2]) { Ext->stop; $x = [] } return $x }")),
        ("two variables with the same values", p("sub h { my $x = 'a'; my $y = 'a'; if ($_[1]) { Ext->stop; $x = 1 } if ($_[2]) { Ext->go; $y = 1 } return { x => $x, y => $y } }"), p("sub h { my $x = 'a'; my $y = 'a'; if ($_[1]) { Ext->stop; $x = 1 } if ($_[2]) { Ext->go; $y = 1 } return { x => $y, y => $x } }")),
        ("the way out of a guard", p("sub h { my $x = $_[1]; unless (ref $x eq 'HASH') { Ext->stop } return $x }\nsub f { my $x = $_[1]; unless (ref $x eq 'ARRAY') { Ext->go } return $x }"), p("sub h { my $x = $_[1]; unless (ref $x eq 'HASH') { Ext->go } return $x }\nsub f { my $x = $_[1]; unless (ref $x eq 'ARRAY') { Ext->stop } return $x }")),
        ("in a loop", p("sub h { my $x = 'a'; my $y = 'a'; while ($_[1]) { if ($_[2]) { Ext->stop; $x = [$x] } if ($_[3]) { Ext->go; $y = [$y] } } return { x => $x, y => $y } }"), p("sub h { my $x = 'a'; my $y = 'a'; while ($_[1]) { if ($_[2]) { Ext->go; $x = [$x] } if ($_[3]) { Ext->stop; $y = [$y] } } return { x => $x, y => $y } }")),
        ("a call round a loop", p("sub h { my $x = 'a'; while ($_[1]) { $x = Ext->go($x) } return $x }\nsub f { my $x = []; while ($_[1]) { $x = Ext->new($x) } return $x }"), p("sub h { my $x = 'a'; while ($_[1]) { $x = Ext->new($x) } return $x }\nsub f { my $x = []; while ($_[1]) { $x = Ext->go($x) } return $x }")),
        ("below two lists", p("sub h { return [[1, 'a'], [2]] }"), p("sub h { return [['b', 'a'], [2]] }")),
        ("slots", p("sub h { my $s = shift; if ($_[1]) { Ext->wr($s->{a}) } if ($_[2]) { Ext->nw($s->{b}) } return $s }\nsub a { return $_[0]{a} }\nsub b { return $_[0]{b} }"), p("sub h { my $s = shift; if ($_[1]) { Ext->nw($s->{a}) } if ($_[2]) { Ext->wr($s->{b}) } return $s }\nsub a { return $_[0]{a} }\nsub b { return $_[0]{b} }")),
    ]);
}

/// Each unknown of a system is named once when the system is taken out of its
/// run: a value one of whose arms became the whole of it (an argument written
/// round a loop, then handed on) named one twice, and the key had no digest.
#[test]
fn a_system_whose_argument_goes_round_a_loop_has_a_digest() {
    let fa = analyze(
        r#"package main;
sub Init {
	my ($hash) = @_;
	my $function;
	my sub expectOK {
		my ($msg) = @_;
		$function = \&expectSome;
		DevIo_SimpleWrite($hash, "OK\r\n", 2);
	};
	my sub receive {
		$hash->{'PARTIAL'} .= DevIo_SimpleRead($hash);
		while ($hash->{'PARTIAL'} =~ m/\r\n/) {
			(my $msg, $hash->{'PARTIAL'}) = split (/\r\n/, $hash->{'PARTIAL'}, 2);
			$function->($msg);
		};
	};
	$hash->{'directReadFn'} = \&receive;
	DevIo_SimpleWrite($hash, "!?\r\n", 2);
};
1;
"#,
    );
    let e = fa.edge_answers(&Spell { nameless: &[] }).expect("within the file's worth");
    let without: Vec<_> = e.keys.iter().filter(|(_, d)| d.is_none()).collect();
    assert!(e.whole, "no digest for {without:?}");
}

/// A union past the cap is cut by the reader, which knows which of its
/// classes takes in another: `KidA` is an `A1`, `Zed` is no one's.
#[test]
fn a_union_cut_before_its_classes_are_ordered_leaves_the_answer_to_the_file() {
    let idx = ModuleIndex::new_for_test();
    let mut files: Vec<(&str, String)> = ["A1", "A2", "A3", "A4", "Zed", "Top1", "Top2"].map(|c| (c, String::new())).into();
    files.push(("KidA", "our @ISA = ('A1');\n".into()));
    for (n, isa) in &files {
        let src = format!("package {n};\n{isa}sub new {{ return bless {{}}, shift }}\nsub k {{ return 1 }}\n1;\n");
        idx.register_workspace_module(format!("/w/{n}.pm").into(), std::sync::Arc::new(analyze(&src)));
    }
    let arms = |last: &str| ["A2", "A3", "A4", last].iter().enumerate().map(|(i, c)| format!("if ($_[0] == {i}) {{ return bless {{}}, '{c}' }} ")).collect::<String>() + "return bless {}, 'A1'";
    let held = |last: &str, then: &str| {
        let sets: String = ["A2", "A3", "A4", last].iter().enumerate().map(|(i, c)| format!("if ($_[{i}]) {{ $x = bless {{ k => 1 }}, '{c}' }} ")).collect();
        format!("my $x = bless {{ k => 1 }}, 'A1'; {sets}{then}")
    };
    let round = |last: &str| format!("my $x = bless {{}}, 'A1'; while ($_[1]) {{ {} }} return $x", ["A2", "A3", "A4", last].iter().enumerate().map(|(i, c)| format!("if ($x->k == {i}) {{ $x = bless {{}}, '{c}' }} ")).collect::<String>());
    type Body<'a> = &'a dyn Fn(&str) -> String;
    let bodies: [(&str, Body); 5] = [
        ("returned", &arms),
        ("in a variable", &|c| held(c, "return $x")),
        ("in a list", &|c| held(c, "return [$x]")),
        ("read through", &|c| held(c, "return $x->{k}")),
        ("round a loop", &round),
    ];
    let mut broken = Vec::new();
    for (what, body) in bodies {
        let file = |h: &str, f: &str| analyze(&format!("package P;\nsub h {{ {} }}\nsub f {{ {} }}\n1;\n", body(h), body(f)));
        let (a, b) = (file("KidA", "Zed"), file("Zed", "KidA"));
        let same = surface_fingerprint(&Surface::project(&a)) == surface_fingerprint(&Surface::project(&b));
        let moved = answers(&a, Some(&idx)) != answers(&b, Some(&idx));
        println!("same surface {same}, moved {moved}: {what}");
        if same && moved {
            broken.push(what);
        }
    }
    assert!(broken.is_empty(), "the surface stood and an answer moved: {broken:?}");
}

/// Perl looks a method up in a class's parents in the order they stand.
#[test]
fn parents_in_another_order_show_in_the_surface() {
    let file = |isa: &str| surface_fingerprint(&Surface::project(&analyze(&format!("package K;\nour @ISA = ({isa});\n1;\n"))));
    assert_ne!(file("'Mid1', 'Mid2'"), file("'Mid2', 'Mid1'"));
    assert_eq!(file("'Mid1', 'Mid2'"), file("'Mid1', 'Mid2', 'Mid1'"));
}

/// Every sub that reads a variable reads each write to it, and what a write
/// answers does not turn on which sub reads it: it is worked out once for
/// the file, whether it waits on a class of another file or not.
#[test]
fn a_write_many_subs_read_is_answered_once() {
    let work = |n: usize, elsewhere: bool| {
        let classes: String = (0..n).filter(|_| !elsewhere).map(|i| format!("package C{i};\nsub new {{ bless {{}}, shift }}\nsub m{i} {{ 1 }}\n")).collect();
        let subs: String = (0..n).map(|i| format!("sub set{i} {{ $h = C{i}->new }}\nsub get{i} {{ $h->m{i} }}\n")).collect();
        let fa = analyze(&format!("{classes}package main;\nmy $h;\n{subs}1;\n"));
        let before = crate::model::witnesses::query_rec_bodies();
        fa.edge_answers(&Spell { nameless: &[] });
        crate::model::witnesses::query_rec_bodies() - before
    };
    for elsewhere in [false, true] {
        let (few, many) = (work(4, elsewhere), work(12, elsewhere));
        println!("elsewhere {elsewhere}: {few} then {many}");
        assert!(many < few * 4, "three times the subs is {few} then {many} answers worked out (elsewhere: {elsewhere})");
    }
}

/// A file variable that every sub reads through a level is one system, which
/// each key would write out whole: what the keys write grows with the square
/// of the reads, the file's facts with the reads, so some number of copies
/// ends it at every size.
#[test]
fn keys_that_share_one_system_are_cut_by_what_they_write() {
    let file = |subs: usize| {
        let reads = |i: usize| (0..3).map(|k| format!("my $v{k} = $own{{T}}{{data}}{{k{i}_{k}}};\n")).collect::<String>();
        let subs: String = (0..subs).map(|i| format!("sub p{i} {{\n{}}}\n", reads(i))).collect();
        analyze(&format!("package P;\nmy %own;\nsub load {{ $own{{T}} = decode($_[0]); }}\n{subs}1;\n"))
    };
    let within = |subs: usize| file(subs).edge_answers_said(&Spell { nameless: &[] }, 2, &mut Equations::default()).is_some();
    assert_eq!([1, 6].map(within), [true, false]);
}

/// Each line asks what the one before it left in the variable, a call another
/// file decides. The answers name each other, so each line is worked out once
/// and its equations are read once, however many lines come after it.
#[test]
fn a_run_of_calls_another_file_decides_is_read_once_a_line() {
    let cost = |line: &str, lines: usize| {
        let fa = analyze(&format!("package P;\nsub f {{\nmy ($x, $y) = @_;\n{}return $x;\n}}\n1;\n", line.repeat(lines)));
        let before = crate::model::witnesses::query_rec_bodies();
        let mut said = Equations::default();
        let whole = fa.edge_answers_said(&Spell { nameless: &[] }, MOST_COPIES, &mut said).is_some_and(|e| e.whole);
        assert!(whole, "{line}");
        (crate::model::witnesses::query_rec_bodies() as i64 - before as i64, said.read() as i64)
    };
    // The most answers worked out and equations read for each line past the fourth.
    let most = [
        ("$x = $x->leaf if $y->ok;\n", (22, 13)),
        ("$x = $x->leaf($y) if $y->ok;\n", (58, 23)),
        ("$x = $x->{leaf} if $y->ok;\n", (29, 5)),
        ("$x = R->new if $y->ok; $x = $x->leaf;\n", (17, 8)),
    ];
    for (line, (answers, equations)) in most {
        let (few, many) = (cost(line, 4), cost(line, 24));
        let each = ((many.0 - few.0) as f64 / 20.0, (many.1 - few.1) as f64 / 20.0);
        assert!(each.0 <= answers as f64 && each.1 <= equations as f64, "each line of {line} works out {} answers and reads {} equations", each.0, each.1);
    }
}

/// A slot the file only writes to is asked by the files that read it, and so
/// is one whose accessor leaves the object to its caller (`$_[0]{a}`): what
/// each holds is in the surface.
#[test]
fn what_an_edit_puts_in_a_slot_no_read_here_names_shows_in_the_surface() {
    let surface = |src: String| surface_fingerprint(&Surface::project(&analyze(&src)));
    let shapes = [
        "sub new { bless {}, shift }\nsub set { my $s = shift; $s->{a} = VALUE; 1 }\nsub a { $_[0]{a} }",
        "sub new { bless { a => VALUE }, 'P' }\nsub a { $_[0]{a} }",
        "sub new { bless {}, shift }\nsub set { my $s = shift; $s->{a} = VALUE; 1 }\nsub a { $_[1]{a} }",
        "sub new { bless {}, shift }\nsub set { my $s = shift; $s->{a} = VALUE; 1 }",
        "sub new { bless { a => VALUE }, shift }",
    ];
    for shape in shapes {
        let with = |value: &str| surface(format!("package P;\n{}\n1;\n", shape.replace("VALUE", value)));
        for (from, to) in [("Aa->new", "Bb->new"), ("5", "'a'"), ("undef", "Aa->new")] {
            assert_ne!(with(from), with(to), "{from} -> {to} in {shape}");
        }
        assert_eq!(with("Aa->new"), with("Aa->new"), "{shape}");
    }
}

/// Cost: 49 questions a call, past any number of calls. Whether each call in
/// a loop comes back is another file's to say, so the loop never has a value
/// here; it is worked out once all the same, and every question after reads
/// it by name.
#[test]
fn a_loop_other_files_decide_is_worked_out_once() {
    let cost = |arms: usize| {
        let mut src = String::from("package Tree;\nsub parse {\n  my ($self, $tokens) = @_;\n  my @left;\n  while (@$tokens) {\n    my $token = shift @$tokens;\n");
        for i in 0..arms {
            let word = if i == 0 { "if" } else { "elsif" };
            src.push_str(&format!("    {word} ($token eq 'AND{i}') {{\n      my @right = $self->parse($tokens);\n      @left = [ $token => [ @left, @right ] ];\n    }}\n"));
        }
        src.push_str("  }\n  return @left;\n}\n1;\n");
        let fa = analyze(&src);
        let before = crate::model::witnesses::query_rec_bodies();
        let answers = fa.edge_answers(&Spell { nameless: &[] }).expect("within the copies a file may write");
        assert!(answers.whole);
        crate::model::witnesses::query_rec_bodies() - before
    };
    let (few, some, many) = (cost(8), cost(16), cost(32));
    assert_eq!((some - few, many - some), (8 * 49, 16 * 49));
}
