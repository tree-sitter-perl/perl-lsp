//! A temporal read through `WitnessBag::live_at` answers what a read over
//! every witness answers, and costs what the window holds, not what the
//! variable's whole life holds.

use super::*;

fn at(row: usize, column: usize) -> Point {
    Point { row, column }
}

fn var() -> WitnessAttachment {
    WitnessAttachment::Variable { name: "$x".into(), scope: ScopeId(0) }
}

fn witness(attachment: WitnessAttachment, payload: WitnessPayload, start: Point, end: Point) -> Witness {
    Witness { attachment, source: WitnessSource::Builder("test".into()), payload, span: Span { start, end } }
}

/// A small deterministic generator, so a failing seed replays.
struct Lcg(u64);

impl Lcg {
    fn next(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % n
    }
}

/// One variable's life: writes, point facts, regions, edges that resolve
/// and one that doesn't, pushed out of source order the way later passes
/// land them.
fn random_bag(seed: u64) -> WitnessBag {
    let mut g = Lcg(seed);
    let mut bag = WitnessBag::new();
    let class = |i: usize| InferredType::ClassName(format!("C{i}"));
    for _ in 0..12 + g.next(30) {
        let row = g.next(14);
        let start = at(row, g.next(3));
        let region_end = at(row + 1 + g.next(3), 0);
        let point = |w: WitnessPayload| (w, start, start);
        let (payload, s, e) = match g.next(13) {
            0 | 1 => point(WitnessPayload::Reset),
            // A write made in a nested block holds to the block's end.
            11 => (WitnessPayload::Reset, start, region_end),
            12 => {
                let rhs = Span { start: at(row, 5), end: at(row, 9) };
                let target = WitnessAttachment::Expr(rhs);
                bag.push(witness(target.clone(), WitnessPayload::InferredType(BagType(class(g.next(4)))), rhs.start, rhs.end));
                (WitnessPayload::Edge(target), start, region_end)
            }
            2 => point(WitnessPayload::InferredType(BagType(class(g.next(4))))),
            3 => (WitnessPayload::InferredType(BagType(class(g.next(4)))), start, region_end),
            4 => point(WitnessPayload::InferredType(BagType(InferredType::String))),
            5 => (WitnessPayload::InferredType(BagType(InferredType::Numeric)), start, region_end),
            6 => point(WitnessPayload::ReturnExpr(ReturnExpr::Concrete(BagType(class(9))))),
            // Regions overlap, and two can disagree.
            9 => point(WitnessPayload::InferredType(BagType(InferredType::Regexp))),
            10 => {
                let t = if g.next(2) == 0 { InferredType::String } else { InferredType::Numeric };
                (WitnessPayload::InferredType(BagType(t)), start, at(row + g.next(6), 2))
            }
            7 => {
                let rhs = Span { start: at(row, 5), end: at(row, 9) };
                let target = WitnessAttachment::Expr(rhs);
                if g.next(4) > 0 {
                    bag.push(witness(target.clone(), WitnessPayload::InferredType(BagType(class(g.next(4)))), rhs.start, rhs.end));
                }
                point(WitnessPayload::Edge(target))
            }
            _ => point(WitnessPayload::InferredType(BagType(InferredType::ArrayRef))),
        };
        bag.push(witness(var(), payload, s, e));
    }
    bag
}

/// The window's soundness rests on one reducer reading windowed payloads on
/// a temporal attachment, and reading them through `LiveWindow`. A new
/// claimant has to say how it reads them first.
#[test]
fn only_the_windowed_fold_claims_windowed_payloads() {
    let reg = ReducerRegistry::with_defaults();
    let here = at(0, 0);
    for att in [var(), WitnessAttachment::Place(Box::new(crate::model::file_analysis::Place::variable(
        crate::model::file_analysis::Binding::Package("main".into(), "$x".into()),
    )))] {
        for payload in [
            WitnessPayload::Reset,
            WitnessPayload::InferredType(BagType(InferredType::HashRef)),
            WitnessPayload::Edge(WitnessAttachment::Expr(Span { start: here, end: here })),
        ] {
            assert!(payload.is_windowed());
            let claimants = reg.claimants(&witness(att.clone(), payload.clone(), here, here));
            assert!(
                claimants.iter().all(|c| *c == "framework_aware_type_fold"),
                "{payload:?} on {att:?} is claimed by {claimants:?}"
            );
        }
    }
}

fn perl_chain(links: usize) -> String {
    let mut src = String::from(
        "package A; sub new { bless {}, shift } sub add { my $s = shift; return $s }\n\
         package main; sub f { my $x = A->new;\n",
    );
    for _ in 0..links {
        src.push_str("$x = $x->add;\n");
    }
    src.push_str("}\n1;\n");
    src
}

/// Deterministic cost pin: every link of `$x = $x->add` reads `$x` at its
/// own point, and the variable holds every write of the chain. Reading
/// only the window keeps the witnesses read for every receiver linear in the chain;
/// reading them all is quadratic.
#[test]
fn a_chain_build_reads_each_write_a_bounded_number_of_times() {
    // Under either equivalence net every build has a twin (window off, or
    // memo off) that pays the quadratic read this pins; the nets check
    // answers, not cost.
    let cost = |links| {
        let src = perl_chain(links);
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
        let tree = parser.parse(&src, None).unwrap();
        let before = materialize_reads();
        crate::build::builder::build(&tree, src.as_bytes()).resolve_every_receiver(None);
        materialize_reads() - before
    };
    let (short, long) = (cost(60), cost(120));
    assert!(long < short * 3, "60 links read {short} witnesses, 120 read {long}: superlinear");
}

fn perl_guarded(writes: usize, write: &str, read: &str) -> String {
    let mut src = String::from("package G;\nsub f { my ($c) = @_; my %h; my $s;\n");
    for i in 0..writes {
        src.push_str(&format!("if ($c) {{ {} }}\n", write.replace("{i}", &i.to_string())));
    }
    src.push_str(&format!("return {read};\n}}\n1;\n"));
    src
}

/// Deterministic cost pin: each `if` that writes the variable joins it
/// after the block, and the join's untaken arm reads the variable where
/// the `if` starts. The write inside the block holds to the block's end, a
/// region; reading only the window keeps every join's read the size of
/// one write, so the chain is linear in the writes.
#[test]
fn a_read_past_guarded_writes_reads_each_write_a_bounded_number_of_times() {
    for (write, read) in [("$s = 'N';", "$s"), ("$h{k{i}} = 'N';", "\\%h"), ("$h{k{i}} = 'N';", "$h{k0}")] {
        let cost = |writes| {
            let src = perl_guarded(writes, write, read);
            let mut parser = tree_sitter::Parser::new();
            parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
            let tree = parser.parse(&src, None).unwrap();
            let fa = crate::build::builder::build(&tree, src.as_bytes());
            let before = materialize_reads();
            fa.sub_return_type_at_arity("f", None);
            materialize_reads() - before
        };
        let (short, long) = (cost(60), cost(120));
        assert!(short > 0, "{write}: the return read nothing");
        assert!(long < short * 3, "{write}: 60 writes read {short} witnesses, 120 read {long}: superlinear");
    }
}

/// Deterministic cost pin: `… if $o->{a}` reads `$o` in a test spelled past
/// the statement it decides, so the read skips that statement. It stands on
/// the join past the line before, as any read there does; laying every
/// earlier line's joins and key reads over it again is cubic in the lines.
#[test]
fn a_read_that_skips_its_statement_reads_the_window_too() {
    let cost = |lines| {
        let mut src = String::from("package G;\nsub f { my ($o) = @_; my @l;\n");
        for i in 0..lines {
            src.push_str(&format!("push @l, {{ k{i} => 1 }} if $o->{{a{i}}};\n"));
        }
        src.push_str("return $l[-1];\n}\n1;\n");
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
        let tree = parser.parse(&src, None).unwrap();
        let fa = crate::build::builder::build(&tree, src.as_bytes());
        let _scope = FoldMemoScope::enter();
        let before = materialize_reads();
        for r in fa.refs().iter().filter(|r| r.target_name == "$o") {
            fa.inferred_type_via_bag_ctx("$o", r.read_point(), None);
        }
        materialize_reads() - before
    };
    let (short, long) = (cost(40), cost(80));
    assert!(short > 0, "nothing was read");
    assert!(long < short * 3, "40 lines read {short} witnesses, 80 read {long}: superlinear");
}

/// A read that skips a statement stands on the latest write before that
/// statement, and on one between the statement and the read: a write the
/// statement makes has not run.
#[test]
fn a_window_stands_on_the_latest_write_the_read_does_not_skip() {
    let mut bag = WitnessBag::new();
    for row in 0..20 {
        bag.push(witness(var(), WitnessPayload::Reset, at(row, 0), at(row, 0)));
        bag.push(witness(var(), WitnessPayload::InferredType(BagType(InferredType::ClassName(format!("C{row}")))), at(row, 0), at(row, 0)));
    }
    let stands = |skips| {
        let point = ReadPoint { at: at(10, 5), skips };
        let latest = bag.live_floor(&var(), point).map(|f| f.latest.row);
        let seen: Vec<usize> = bag.live_at(&var(), point).unwrap().iter().map(|w| w.span.start.row).collect();
        (latest, seen)
    };
    let rows = |from, to| Some(Span { start: at(from, 0), end: at(to, 4) });
    assert_eq!(stands(None), (Some(10), vec![0, 10, 10]));
    assert_eq!(stands(rows(10, 10)), (Some(9), vec![0, 9, 9]));
    assert_eq!(stands(rows(8, 10)), (Some(7), vec![0, 7, 7]));
    assert_eq!(stands(rows(8, 9)), (Some(10), vec![0, 10, 10]));
    assert_eq!(stands(rows(0, 9)), (None, vec![10, 10]), "nothing before the latest is left to retire");
}

fn perl_uses(uses: usize) -> String {
    let mut src = String::from("package G; sub new { bless {}, shift } sub foo {}\nsub init { my $self = shift;\n");
    for i in 0..uses {
        src.push_str(&format!("$self->{{k{i}}} = 1;\n"));
    }
    src.push_str("$self->foo;\n}\n1;\n");
    src
}

/// Deterministic cost pin: every `$self->{k}` reads `$self` at its own
/// point and leaves one more use of it behind. Keeping only the latest use
/// of each kind keeps the witnesses read for every receiver linear in the uses.
#[test]
fn a_build_reads_each_use_a_bounded_number_of_times() {
    let cost = |uses| {
        let src = perl_uses(uses);
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
        let tree = parser.parse(&src, None).unwrap();
        let before = materialize_reads();
        crate::build::builder::build(&tree, src.as_bytes()).resolve_every_receiver(None);
        materialize_reads() - before
    };
    let (short, long) = (cost(100), cost(200));
    assert!(long < short * 3, "100 uses read {short} witnesses, 200 read {long}: superlinear");
}

/// Where an `Entry` bound asks whether a write retired it, the index answers
/// what a scan of every write marker answers, skipped statements included.
#[test]
fn the_latest_write_is_the_same_through_the_index() {
    let att = var();
    let mut indexed = 0;
    for seed in 0..400 {
        let bag = random_bag(seed);
        indexed += usize::from(bag.live_at(&att, ReadPoint::position(at(20, 0))).is_some());
        for row in 0..18usize {
            for skips in [None, Some(Span { start: at(row.saturating_sub(2), 0), end: at(row, 9) })] {
                let point = ReadPoint { at: at(row, 1), skips };
                let scan = bag
                    .iter_attachment(&att)
                    .filter(|w| matches!(w.payload, WitnessPayload::Reset) && point.reaches(w.span.start))
                    .map(|w| w.span.start)
                    .max();
                assert_eq!(bag.latest_reset(&att, Some(point)), scan, "seed {seed} at {row}");
            }
        }
        let anywhere = bag.iter_attachment(&att).filter(|w| matches!(w.payload, WitnessPayload::Reset)).map(|w| w.span.start).max();
        assert_eq!(bag.latest_reset(&att, None), anywhere, "seed {seed}, no point");
    }
    assert!(indexed > 100, "only {indexed} bags were indexed");
}

fn bound(ty: InferredType, enforcement: Enforcement, extent: Extent, start: Point) -> Witness {
    witness(var(), WitnessPayload::Bound { ty: BoundType::Type(BagType(ty)), evidence: Evidence::Declared(enforcement), extent }, start, start)
}

fn read(bag: &WitnessBag, p: Point) -> ReducedValue {
    let att = var();
    let q = ReducerQuery::new(&att, None).at(Some(ReadPoint::position(p)));
    ReducerRegistry::with_defaults().query(bag, &q)
}

/// A region is a write unless its producer says it is a guard's proof: the
/// span's shape decides nothing.
#[test]
fn a_region_reads_by_the_write_rule_unless_it_is_a_proof() {
    let base = InferredType::ClassName("Base".into());
    let other = InferredType::ClassName("Other".into());
    let region = |bag: &mut WitnessBag, payload| bag.push(witness(var(), payload, at(2, 0), at(4, 0)));
    let mut written = WitnessBag::new();
    written.push(bound(base.clone(), Enforcement::Converted, Extent::Lifetime, at(1, 0)));
    region(&mut written, WitnessPayload::InferredType(BagType(other.clone())));
    assert_eq!(read(&written, at(3, 0)), ReducedValue::Type(base.clone()), "a converted write reads the bound");
    let mut proven = written.clone();
    region(&mut proven, WitnessPayload::Proof);
    // No order in hand: nothing is decided, and an undecided proof stands.
    assert_eq!(read(&proven, at(3, 0)), ReducedValue::Type(other.clone()));
    assert_eq!(read(&proven, at(5, 0)), ReducedValue::Type(base.clone()), "past the region the proof is gone");
    // Asked at no point, a proof holds nowhere: even an advisory bound,
    // which keeps every written value, does not read the guard's refinement.
    let mut advisory = WitnessBag::new();
    advisory.push(bound(base.clone(), Enforcement::Advisory, Extent::Lifetime, at(1, 0)));
    region(&mut advisory, WitnessPayload::InferredType(BagType(other.clone())));
    region(&mut advisory, WitnessPayload::Proof);
    assert_eq!(read(&advisory, at(3, 0)), ReducedValue::Type(other));
    assert_eq!(read_anywhere(&advisory), ReducedValue::Type(base));
}

fn read_anywhere(bag: &WitnessBag) -> ReducedValue {
    let att = var();
    let q = ReducerQuery::new(&att, None);
    ReducerRegistry::with_defaults().query(bag, &q)
}

/// An advisory bound holds no value to it: a known value stands, and the
/// bound answers only where none is known. A checked one keeps a value it
/// decidedly rejects out.
#[test]
fn an_advisory_bound_answers_only_for_an_unknown_value() {
    let mut bag = WitnessBag::new();
    bag.push(bound(InferredType::Numeric, Enforcement::Advisory, Extent::Lifetime, at(1, 0)));
    bag.push(witness(var(), WitnessPayload::InferredType(BagType(InferredType::String)), at(2, 0), at(2, 0)));
    bag.push(witness(var(), WitnessPayload::Reset, at(3, 0), at(3, 0)));
    bag.push(witness(var(), WitnessPayload::InferredType(BagType(InferredType::Unknown)), at(3, 0), at(3, 0)));
    assert_eq!(read(&bag, at(2, 5)), ReducedValue::Type(InferredType::String));
    assert_eq!(read(&bag, at(3, 5)), ReducedValue::Type(InferredType::Numeric));
    let mut checked = WitnessBag::new();
    checked.push(bound(InferredType::Numeric, Enforcement::Checked, Extent::Lifetime, at(1, 0)));
    checked.push(witness(var(), WitnessPayload::InferredType(BagType(InferredType::String)), at(2, 0), at(2, 0)));
    assert_eq!(read(&checked, at(2, 5)), ReducedValue::Type(InferredType::Numeric));
}

/// A value fits by its arms: one decidedly outside the bound puts it
/// outside, and only arms the order cannot place leave it undecided.
#[test]
fn a_value_fits_by_its_arms() {
    use crate::model::file_analysis::{fit, join, Fit, Unordered};
    let class = |c: &str| InferredType::ClassName(c.into());
    let either = |a: &InferredType, b: &InferredType| join(a, b, &Unordered);
    let nullable = |t: &InferredType| either(t, &InferredType::Undef);
    let foo = class("Foo");
    assert_eq!(fit(&either(&foo, &InferredType::Numeric), &foo, &Unordered), Fit::No, "a C `NULL` arm");
    assert_eq!(fit(&either(&foo, &class("Bar")), &foo, &Unordered), Fit::Undecided);
    assert_eq!(fit(&nullable(&class("Bar")), &foo, &Unordered), Fit::No, "undef under a non-null bound");
    assert_eq!(fit(&nullable(&class("Bar")), &nullable(&foo), &Unordered), Fit::Undecided);
    assert_eq!(fit(&nullable(&foo), &nullable(&foo), &Unordered), Fit::Yes);
}
