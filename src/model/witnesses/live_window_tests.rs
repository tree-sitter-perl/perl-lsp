//! A temporal read through `WitnessBag::live_at` answers from the window,
//! and costs what the window holds, not what the variable's whole life
//! holds.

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
            WitnessPayload::InferredType(BagType::of(InferredType::HashRef)),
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
        bag.push(witness(var(), WitnessPayload::InferredType(BagType::of(InferredType::ClassName(format!("C{row}").into()))), at(row, 0), at(row, 0)));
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

/// The topic is rebound by each `for` in a body, every binding a region to
/// the body's end: a read stands on the latest, as it does among writes no
/// region bounds.
#[test]
fn a_window_stands_on_the_latest_of_writes_that_are_all_regions() {
    let mut bag = WitnessBag::new();
    for row in 0..20 {
        bag.push(witness(var(), WitnessPayload::Reset, at(row, 0), at(30, 0)));
        bag.push(witness(var(), WitnessPayload::InferredType(BagType::of(InferredType::String)), at(row, 0), at(30, 0)));
    }
    let seen: Vec<usize> = bag.live_at(&var(), ReadPoint::position(at(10, 5))).unwrap().iter().map(|w| w.span.start.row).collect();
    assert_eq!(seen, vec![0, 10, 10]);
}

/// Each guard that returns holds over the rest of the body and read the value
/// under the one before: a read takes the last one's facts and none of the
/// others', past an inner region the outer one's. A guard that states a type of
/// its own speaks for no other.
#[test]
fn a_window_holds_the_facts_of_the_last_guard_alone() {
    use super::types::{ProjectionStep, Unstripped};
    let mut bag = WitnessBag::new();
    bag.push(witness(var(), WitnessPayload::Reset, at(0, 0), at(0, 0)));
    bag.push(witness(var(), WitnessPayload::InferredType(BagType::of(InferredType::String)), at(0, 0), at(0, 0)));
    for row in 1..20 {
        let ends = if row == 10 { at(12, 0) } else { at(30, 0) };
        let read = WitnessAttachment::Expr(Span { start: at(row - 1, 8), end: at(row - 1, 9) });
        let fact = match row {
            5 => WitnessPayload::InferredType(BagType::of(InferredType::Numeric)),
            _ => WitnessPayload::Projected { base: read, step: ProjectionStep::Defined(Unstripped::Itself) },
        };
        let proof = fact.proof();
        bag.push(witness(var(), fact, at(row, 0), ends));
        bag.push(witness(var(), proof, at(row, 0), ends));
    }
    let seen = |row| -> Vec<usize> { bag.live_at(&var(), ReadPoint::position(at(row, 5))).unwrap().iter().map(|w| w.span.start.row).collect() };
    assert_eq!(seen(5), vec![0, 0, 4, 4, 5, 5]);
    assert_eq!(seen(9), vec![0, 0, 9, 9]);
    assert_eq!(seen(10), vec![0, 0, 10, 10]);
    assert_eq!(seen(25), vec![0, 0, 19, 19]);
}

/// Every write in a block holds to the block's end. A read in the block
/// stands on the latest of them and is told of none before it; a read past
/// the block is told once that the block ended.
#[test]
fn a_window_holds_one_region_for_each_block_that_ended() {
    let mut bag = WitnessBag::new();
    bag.push(witness(var(), WitnessPayload::Reset, at(0, 0), at(0, 0)));
    for row in 1..30 {
        bag.push(witness(var(), WitnessPayload::Reset, at(row, 0), at(30, 0)));
    }
    bag.push(witness(var(), WitnessPayload::Reset, at(31, 0), at(31, 0)));
    let window = |row| {
        let floor = bag.live_floor(&var(), ReadPoint { at: at(row, 5), skips: None }).expect("a write before the read");
        let seen: Vec<usize> = bag.floor_window(&var(), floor).iter().map(|w| w.span.start.row).collect();
        (floor.latest.row, seen)
    };
    assert_eq!(window(29), (29, vec![0, 29]));
    assert_eq!(window(32), (31, vec![0, 31]));
}

/// Read where the block ends, all its writes still hold: the first says that
/// something was bound before, and that the block ends there, for all of them.
#[test]
fn a_window_read_where_a_block_ends_holds_its_first_write_and_its_last() {
    let mut bag = WitnessBag::new();
    for row in 1..30 {
        bag.push(witness(var(), WitnessPayload::Reset, at(row, 0), at(30, 0)));
    }
    let floor = bag.live_floor(&var(), ReadPoint { at: at(30, 0), skips: None }).expect("a write before the read");
    let seen: Vec<usize> = bag.floor_window(&var(), floor).iter().map(|w| w.span.start.row).collect();
    assert_eq!(seen, [1, 29]);
}

/// Cost: each line of a loop reads the object where the line's own write is
/// the latest, and every line before it wrote the object to the same end.
#[test]
fn a_loop_of_guarded_writes_reads_each_a_bounded_number_of_times() {
    let cost = |lines| {
        let mut src = String::from("package G;\nsub f { my ($s) = @_;\nwhile (my $l = shift @_) {\n($s, $l) = (next_of($s), $l);\n");
        for i in 0..lines {
            src.push_str(&format!("$s->{{k{i}}} = $l if $s->{{k{}}};\n", i + 1));
        }
        src.push_str("}\nreturn $s;\n}\n1;\n");
        let mut parser = tree_sitter::Parser::new();
        parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
        let tree = parser.parse(&src, None).unwrap();
        let fa = crate::build::builder::build(&tree, src.as_bytes());
        let before = materialize_reads();
        fa.sub_return_type_at_arity("f", None);
        materialize_reads() - before
    };
    let (short, long) = (cost(40), cost(80));
    assert!(short > 0, "nothing was read");
    assert!(long < short * 3, "40 lines read {short} witnesses, 80 read {long}: superlinear");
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

/// Where an `Entry` bound asks whether a write retired it, the indexed bag
/// answers the last reset at or before the point, past the statement the
/// read is evaluated before.
#[test]
fn the_latest_write_is_the_same_through_the_index() {
    let att = var();
    let mut bag = WitnessBag::new();
    // Pushed out of source order, with writes between, so the bag indexes.
    for row in [12, 2, 9, 5] {
        bag.push(witness(var(), WitnessPayload::Reset, at(row, 0), at(row, 0)));
    }
    for row in 0..14 {
        bag.push(witness(var(), WitnessPayload::InferredType(BagType::of(InferredType::String)), at(row, 4), at(row, 4)));
    }
    assert!(bag.live_at(&att, ReadPoint::position(at(13, 0))).is_some(), "control: the bag is indexed");
    let latest = |row, skips: Option<(usize, usize)>| {
        let skips = skips.map(|(from, to)| Span { start: at(from, 0), end: at(to, 9) });
        bag.latest_reset(&att, Some(ReadPoint { at: at(row, 1), skips }))
    };
    assert_eq!(latest(1, None), None);
    assert_eq!(latest(3, None), Some(at(2, 0)));
    assert_eq!(latest(9, None), Some(at(9, 0)));
    assert_eq!(latest(10, Some((8, 10))), Some(at(5, 0)), "the reset inside the skipped statement is not yet made");
    assert_eq!(bag.latest_reset(&att, None), Some(at(12, 0)));
}

fn bound(ty: InferredType, enforcement: Enforcement, extent: Extent, start: Point) -> Witness {
    witness(var(), WitnessPayload::Bound { ty: BoundType::Type(BagType::of(ty)), evidence: Evidence::Declared(enforcement), extent }, start, start)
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
    region(&mut written, WitnessPayload::InferredType(BagType::of(other.clone())));
    assert_eq!(read(&written, at(3, 0)), ReducedValue::Type(base.clone()), "a converted write reads the bound");
    let mut proven = written.clone();
    region(&mut proven, WitnessPayload::Proof(Proves::States));
    // No order in hand: nothing is decided, and an undecided proof stands.
    assert_eq!(read(&proven, at(3, 0)), ReducedValue::Type(other.clone()));
    assert_eq!(read(&proven, at(5, 0)), ReducedValue::Type(base.clone()), "past the region the proof is gone");
    // Asked at no point, a proof holds nowhere: even an advisory bound,
    // which keeps every written value, does not read the guard's refinement.
    let mut advisory = WitnessBag::new();
    advisory.push(bound(base.clone(), Enforcement::Advisory, Extent::Lifetime, at(1, 0)));
    region(&mut advisory, WitnessPayload::InferredType(BagType::of(other.clone())));
    region(&mut advisory, WitnessPayload::Proof(Proves::States));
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
    bag.push(witness(var(), WitnessPayload::InferredType(BagType::of(InferredType::String)), at(2, 0), at(2, 0)));
    bag.push(witness(var(), WitnessPayload::Reset, at(3, 0), at(3, 0)));
    bag.push(witness(var(), WitnessPayload::InferredType(BagType::of(InferredType::Unknown)), at(3, 0), at(3, 0)));
    assert_eq!(read(&bag, at(2, 5)), ReducedValue::Type(InferredType::String));
    assert_eq!(read(&bag, at(3, 5)), ReducedValue::Type(InferredType::Numeric));
    let mut checked = WitnessBag::new();
    checked.push(bound(InferredType::Numeric, Enforcement::Checked, Extent::Lifetime, at(1, 0)));
    checked.push(witness(var(), WitnessPayload::InferredType(BagType::of(InferredType::String)), at(2, 0), at(2, 0)));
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
