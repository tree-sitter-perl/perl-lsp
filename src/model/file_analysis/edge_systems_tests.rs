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
                    let arity = crate::model::witnesses::ArgCount::Exactly(n as u32);
                    let args = PassedArgs::new(passed[..n].to_vec());
                    let q = ReducerQuery::new(&att, Some(&ctx))
                        .with_receiver(receiver.clone())
                        .with_arity(arity)
                        .with_demand(Some(demand))
                        .with_args(CallArgs::passed_args(args, arity));
                    let answer = match ReducerRegistry::with_defaults().query(&fa.witnesses, &q) {
                        ReducedValue::Type(t) => format_type_shape(&t),
                        ReducedValue::None => "-".into(),
                        other @ ReducedValue::Effects(_) => format!("{other:?}"),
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
                ReducedValue::None | ReducedValue::Effects(_) => {}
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

/// Which write waits on which call to another file is part of what a file
/// answers: a reader whose `Ext->stop` dies reads another value once the
/// calls trade places. Each pair names the same calls and values.
#[test]
fn calls_that_trade_places_show_in_the_surface() {
    let surface = |body: &str| surface_fingerprint(&Surface::project(&analyze(&format!("package P;\n{body}\n1;\n"))));
    // `BODY` runs, then `$x` is written.
    let two = |h: &str, f: &str| {
        let sub = |name: &str, body: &str, value: &str| format!("sub {name} {{ my $x = 'a'; if ($_[1]) {{ {body}; $x = {value} }} return $x }}\n");
        [sub("h", h, "1"), sub("f", f, "[]")].concat()
    };
    let on = |class: &str| format!("my $o = {class}->new; $o->stop");
    let guards = |h: &str, f: &str| {
        let sub = |name: &str, kind: &str, out: &str| format!("sub {name} {{ my $x = $_[1]; unless (ref $x eq '{kind}') {{ {out} }} return $x }}\n");
        [sub("h", "HASH", h), sub("f", "ARRAY", f)].concat()
    };
    let object = |class: &str| {
        format!("sub h {{ my ($s, $c, $d) = @_; my $o = {class}->new; my $p = Alt->new; if ($c) {{ $o->stop; $p = Ext->new }} my $x = 'a'; if ($d) {{ $p->go; $x = 1 }} return $x }}")
    };
    for (what, one, other) in [
        ("calls of two subs", two("Ext->stop", "Ext->go"), two("Ext->go", "Ext->stop")),
        ("classes the receivers are made of", two(&on("Ext"), &on("Alt")), two(&on("Alt"), &on("Ext"))),
        ("a call whose object waits on another call", object("Ext"), object("Alt")),
        ("the ways out of two guards", guards("Ext->stop", "Ext->go"), guards("Ext->go", "Ext->stop")),
    ] {
        assert_ne!(surface(&one), surface(&other), "{what}");
    }
    let file = two("Ext->stop", "Ext->go");
    assert_eq!(surface(&format!("# a comment moves every line\n{file}")), surface(&file));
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
/// classes takes in another (`KidA` may be an `A1`), so the file writes no
/// digest of it. Four classes are within the cap.
#[test]
fn a_union_cut_before_its_classes_are_ordered_has_no_digest() {
    let without = |classes: &[&str]| -> Vec<String> {
        let arms: String = classes.iter().enumerate().map(|(i, c)| format!("if ($_[0] == {i}) {{ return bless {{}}, '{c}' }} ")).collect();
        let fa = analyze(&format!("package P;\nsub h {{ {arms}return bless {{}}, 'A1' }}\nsub one {{ return 1 }}\n1;\n"));
        let e = fa.edge_answers(&Spell { nameless: &[] }).expect("within the file's worth");
        e.keys.iter().filter(|(_, d)| d.is_none()).map(|(k, _)| format!("{k:?}")).collect()
    };
    assert_eq!(without(&["A2", "A3", "A4"]), Vec::<String>::new());
    let cut = without(&["A2", "A3", "A4", "KidA"]);
    assert!(cut.iter().any(|k| k.contains("\"h\"")), "{cut:?}");
}

/// What a call passes by name, and what stands where it passes nothing, is
/// part of what a function answers: each pair answers alike every call that
/// fills each place.
#[cfg(all(feature = "php", feature = "python"))]
#[test]
fn a_parameters_name_and_default_show_in_the_surface() {
    let surface = |path: &str, src: &str| {
        let fa = crate::build::language_driver::LanguageRegistry::compiled().for_path(std::path::Path::new(path)).unwrap().analyze(src);
        surface_fingerprint(&Surface::project(&fa))
    };
    for (what, path, one, other) in [
        ("names traded", "t.php", "<?php\nfunction f($a, $b) { return $b; }\n", "<?php\nfunction f($b, $a) { return $a; }\n"),
        ("the default", "t.php", "<?php\nfunction f($a, $b = 1) { return $b; }\n", "<?php\nfunction f($a, $b = '') { return $b; }\n"),
        ("which name-only parameter", "t.py", "def f(*, a, b):\n    return a\n", "def f(*, a, b):\n    return b\n"),
        ("which gathered name", "t.py", "def f(**ks):\n    return ks['a']\n", "def f(**ks):\n    return ks['b']\n"),
    ] {
        assert_ne!(surface(path, one), surface(path, other), "{what}");
    }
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
/// the file, so one more reader costs the same beside two writes and six.
#[test]
fn a_write_many_subs_read_is_answered_once() {
    let work = |writes: usize, readers: usize| {
        let subs: String = (0..writes).map(|i| format!("sub set{i} {{ $h = C{i}->new }}\n")).chain((0..readers).map(|i| format!("sub get{i} {{ $h->m{i} }}\n"))).collect();
        let fa = analyze(&format!("package main;\nmy $h;\n{subs}1;\n"));
        let before = crate::model::witnesses::query_rec_bodies();
        fa.edge_answers(&Spell { nameless: &[] });
        crate::model::witnesses::query_rec_bodies() - before
    };
    let one_more = |writes| work(writes, 3) - work(writes, 2);
    assert_eq!(one_more(2), one_more(6));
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

/// An equation counts for every type it holds, not for one: a file whose few
/// equations each hold many is cut by what they write, not by how many they
/// are.
#[test]
fn an_answer_is_counted_by_every_type_it_holds() {
    let written = |classes: u32| {
        let slots: Vec<_> = (0..classes).map(|i| InferredType::ClassName(format!("A{i}"))).collect();
        let list = InferredType::Sequence(Seq::tuple(slots.into(), ListForm::Values));
        let mut said = Equations::default();
        said.answer(&list, &Spell { nameless: &[] }).expect("nothing is spent");
        (said.read(), said.written())
    };
    assert_eq!([written(1), written(40)], [(1, 2), (1, 41)]);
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

/// Cost: 58 questions a call, past any number of calls. Whether each call in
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
    assert_eq!((some - few, many - some), (8 * 58, 16 * 58));
}

/// Subs that share a name (every unnamed one of a package does) are told
/// apart: a call of the second one waits on the second one's body.
#[test]
fn an_edit_of_a_later_sub_of_a_shared_name_shows_in_the_surface() {
    let calling = |sub: &str, package: &str, second: &str| {
        format!("{package}my $first = sub {{ return 1 }};\nmy $second = sub {{ return {second} }};\nsub f {{ return {sub}->() }}\n1;\n")
    };
    let surface = |src: String| surface_fingerprint(&Surface::project(&analyze(&src)));
    for (what, one, other) in [
        ("second unnamed sub edited", calling("$second", "package P;\n", "2"), calling("$second", "package P;\n", "'a'")),
        ("the other unnamed sub called", calling("$first", "package P;\n", "'a'"), calling("$second", "package P;\n", "'a'")),
        ("the other unnamed sub called, no package", calling("$first", "", "'a'"), calling("$second", "", "'a'")),
    ] {
        assert_ne!(surface(one), surface(other), "{what}");
    }
}
