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
    out
}

/// Files whose subs read each other, their own slots, a caller's arguments,
/// a class of another file and a call that may not come back.
const BASES: [&str; 6] = [
    "package P;\nour @ISA = ('Base');\nsub new { return bless {}, shift }\nsub f { my ($s, $x) = @_; my $o = Ext->new; if ($x) { $o->stop; return 1 } return 'a' }\nsub g { my $s = shift; return $s->f(1) }\nsub h { my ($s, $x) = @_; if ($x) { $s->leaf; return [] } return g($s) }\nsub leaf { return 1 }\nsub i { return $_[0]->h(2) }\n1;\n",
    "package P;\nsub a { my $n = shift; return $n if $n > 3; return b($n + 1) }\nsub b { my $n = shift; return 'x' if $n > 5; return a($n, 1) }\nsub c { return [ a(1), b('q') ] }\nsub d { my @l = (a(1), b(2)); return $l[1] }\nsub e { return wantarray ? c() : d() }\n1;\n",
    "package P;\nsub f { return 1 }\nsub f { return 'a' }\nsub g { return f() }\nsub k { my $h = { a => g(), b => f() }; return $h->{a} }\nsub m { return k()->{b} }\n1;\n",
    "package P;\nuse Moo;\nhas x => (is => 'rw');\nhas y => (is => 'ro', default => sub { 1 });\nsub set { my ($s, $v) = @_; $s->{x} = $v; $s->{z} = 'q'; return $s }\nsub get { my $s = shift; return $s->{z} }\nsub two { my $s = shift; return $s->set(1)->get }\nsub three { my $s = shift; $s->{z} = 3; return $s->two }\n1;\n",
    "my $top = 1;\nour $pk = 'a';\nsub f { return $top }\nsub g { return $pk }\nmy sub l { die 'x' }\nsub h { if ($_[0]) { l(); return 1 } return 'b' }\nsub i { my $c = sub { return f() }; return $c->() }\nsub j { return &h(@_) }\n1;\n",
    "package P;\nsub die2 { die 'x' }\nsub maybe { die2() if $_[0]; return 1 }\nsub f { my $x = shift; die2() unless defined $x; return $x }\nsub g { my $x = 'a'; if ($_[1]) { die2(); $x = 1 } return $x }\nsub h { my $x = 'a'; if ($_[1]) { Ext->stop; $x = 1 } return $x }\nsub i { my $x = 'a'; if ($_[1]) { Base::gone(); $x = 1 } return $x }\npackage Q;\nour @ISA = ('P');\nsub die2 { return 2 }\nsub z { my $s = shift; return $s->g(1, 2) }\n1;\n",
];

/// An edit that leaves the surface as it was leaves every answer as it was,
/// whatever the other files are. The edits swap one token for another of the
/// file's, or for a name another file declares.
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
    for _ in 0..3000 {
        let (src, surface, said) = &bases[rnd(BASES.len())];
        let mut v = tokens(src);
        let i = rnd(v.len());
        if v[i].trim().is_empty() {
            continue;
        }
        let is_word = v[i].starts_with(word);
        let new = if is_word && rnd(2) == 0 {
            elsewhere[rnd(elsewhere.len())].to_string()
        } else {
            let pool: Vec<&String> = v.iter().filter(|p| p.starts_with(word) == is_word && !p.trim().is_empty()).collect();
            pool[rnd(pool.len())].clone()
        };
        let old = std::mem::replace(&mut v[i], new);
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
