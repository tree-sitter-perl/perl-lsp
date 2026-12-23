//! Shapes that grow, share and recur, at sizes where a mistake is a hang:
//! every case finishes inside `WALL`, reduces a bounded number of
//! attachments, and answers the exact type where one is determined. The
//! same cases as files, for the CLI verbs, are `stress/shapes/`.

use super::*;
use std::time::{Duration, Instant};

/// A hang guard, not a cost bound: `work` (attachments reduced) is the
/// deterministic budget. Generous for a loaded box in either profile; CI
/// runs these unoptimized, where the same work takes several times longer.
/// A case that is wrong takes minutes or does not return.
const WALL: Duration = Duration::from_secs(if cfg!(debug_assertions) { 60 } else { 5 });

fn build(source: &str) -> FileAnalysis {
    let mut parser = tree_sitter::Parser::new();
    parser.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    let tree = parser.parse(source, None).unwrap();
    crate::build::builder::build(&tree, source.as_bytes())
}

fn pkg(body: &str) -> FileAnalysis {
    build(&format!("package S;\nsub new {{ bless {{}}, shift }}\n{body}\n1;\n"))
}

/// `sub`'s return, asked afresh: inside the wall, within `work` attachments
/// reduced, and naming no pass.
fn ask(fa: &FileAnalysis, sub: &str, work: u64) -> Option<InferredType> {
    ask_with(fa, sub, None, work)
}

fn ask_with(fa: &FileAnalysis, sub: &str, idx: Option<&dyn CrossFileLookup>, work: u64) -> Option<InferredType> {
    let before = crate::model::witnesses::query_rec_bodies();
    let start = Instant::now();
    let t = fa.sub_return_type_at_arity_ctx(sub, None, idx);
    let (bodies, wall) = (crate::model::witnesses::query_rec_bodies() - before, start.elapsed());
    assert!(wall < WALL, "{sub} took {wall:?}");
    assert!(bodies <= work, "{sub} reduced {bodies} attachments, over {work}");
    assert!(!t.as_ref().is_some_and(InferredType::names_a_pass), "{sub} answers a pass's name: {t:?}");
    t
}

fn shape(fa: &FileAnalysis, sub: &str) -> String {
    ask(fa, sub, 2_000).as_ref().map_or_else(|| "-".into(), format_type_shape)
}

/// Bytes on the wire: what a value costs to store, and a walk of all of it.
fn wire(t: &InferredType) -> usize {
    let bytes = bincode::serialize(t).expect("serializes");
    let back: InferredType = bincode::deserialize(&bytes).expect("deserializes");
    assert_eq!(&back, t);
    bytes.len()
}

fn under(t: &InferredType, key: &str) -> InferredType {
    t.key_value(key).flatten().unwrap_or_else(|| panic!("no `{key}` under {}", format_type_shape(t)))
}

/// What a key holds, past the hope and the openness an escape gives it.
fn held(t: &InferredType) -> &InferredType {
    match t.without_hope() {
        InferredType::Open(inner) => inner,
        t => t,
    }
}

fn keys_of(t: &InferredType) -> Vec<String> {
    match t {
        InferredType::HashWithKeys { keys, .. } => {
            let mut names: Vec<String> = keys.iter().map(|(k, _)| k.clone()).collect();
            names.sort();
            names
        }
        _ => Vec::new(),
    }
}

/// `n` subs, each holding the next one's answer under `fan` keys.
fn chain(n: usize, fan: usize, last: &str) -> String {
    let mut src = String::new();
    for i in 0..n {
        let hold: Vec<String> = (1..=fan).map(|k| format!("k{k} => $self->f{}", i + 1)).collect();
        src.push_str(&format!("sub f{i} {{ my $self = shift; return {{ {} }} }}\n", hold.join(", ")));
    }
    src.push_str(&format!("sub f{n} {{ my $self = shift; return {last} }}\n"));
    src
}

/// A chain of 80 links held two and three times is 80 shapes, each held
/// by the one above: whole down every path, and as long on the wire as the
/// chain. Asked from the far end first, as a pass over a file's subs under
/// one memo scope reaches them.
#[test]
fn a_long_chain_is_as_big_as_its_links() {
    for fan in [2usize, 3] {
        let n = 80;
        let fa = pkg(&chain(n, fan, "{ end => 1 }"));
        let _scope = crate::model::witnesses::FoldMemoScope::enter();
        for i in (1..=n).rev() {
            ask(&fa, &format!("f{i}"), 200);
        }
        let top = ask(&fa, "f0", 200).expect("typed");
        let (mut first, mut last) = (top.clone(), top.clone());
        for depth in 0..n {
            assert_eq!(keys_of(&first).len(), fan, "at {depth}");
            assert_eq!(first, last, "at {depth}");
            first = under(&first, "k1");
            last = under(&last, &format!("k{fan}"));
        }
        assert_eq!(format_type_shape(&first), "{ end: Numeric }");
        assert_eq!(first, last);
        assert!(wire(&top) < n * fan * 40, "{} bytes", wire(&top));
        assert!(format_type_shape(&top).len() < n * fan * 40);
    }
}

/// Asked from the top with nothing remembered, a chain is answered whole,
/// down every link, at work linear in its length; the same chain closing on
/// its first link is one recursion.
#[test]
fn a_chain_asked_from_the_top_is_answered_whole() {
    for fan in [2usize, 3] {
        let work = |n: usize, last: &str| {
            let fa = pkg(&chain(n, fan, last));
            let before = crate::model::witnesses::query_rec_bodies();
            let t = ask(&fa, "f0", 40_000).expect("typed");
            (t, crate::model::witnesses::query_rec_bodies() - before)
        };
        let (short, short_work) = work(40, "{ end => 1 }");
        let (long, long_work) = work(120, "{ end => 1 }");
        assert!(long_work < short_work * 4, "40 links reduced {short_work}, 120 reduced {long_work}: superlinear");
        for (t, n) in [(&short, 40), (&long, 120)] {
            let mut t = t.clone();
            let mut depth = 0;
            while keys_of(&t).iter().any(|k| k == "k1") {
                assert_eq!(keys_of(&t).len(), fan, "n={n} depth {depth}");
                t = t.key_value("k1").flatten().expect("k1 typed");
                depth += 1;
            }
            assert_eq!(depth, n, "reached {depth} of {n} links");
            assert_eq!(keys_of(&t), ["end"]);
        }
        assert!(wire(&long) < 3 * wire(&short) + 1_000, "{} bytes vs {}", wire(&long), wire(&short));
        let (ring, _) = work(40, "{ end => 1, back => $self->f0 }");
        assert!(wire(&ring) < 4 * wire(&short), "ring: {} bytes", wire(&ring));
    }
}

/// A chain that closes on its first link, short enough for one chase, is
/// one recursion as long as the chain, whichever link is asked.
#[test]
fn a_chain_closing_on_itself_is_one_recursion() {
    for fan in [2usize, 3] {
        let n = 40;
        let fa = pkg(&chain(n, fan, "{ end => 1, back => $self->f0 }"));
        for start in [0, 7, n] {
            let top = ask(&fa, &format!("f{start}"), 2_000).expect("typed");
            let mut t = top.clone();
            for i in start..n {
                assert_eq!(keys_of(&t).len(), fan, "at {i}");
                assert_eq!(under(&t, "k1"), under(&t, &format!("k{fan}")));
                t = under(&t, "k1");
            }
            assert_eq!(keys_of(&t), ["back", "end"]);
            t = under(&t, "back");
            for _ in 0..start {
                t = under(&t, "k1");
            }
            assert_eq!(t, top, "from f{start}");
            assert!(wire(&top) < (n + 2) * fan * 40, "{} bytes", wire(&top));
        }
    }
}

/// Six subs holding the same six below them, twelve levels deep: 6^12
/// paths over 72 shapes.
#[test]
fn a_wide_diamond_is_as_big_as_its_shapes() {
    let (w, d) = (6usize, 12usize);
    let mut src = String::new();
    for l in 0..d {
        for i in 0..w {
            let hold: Vec<String> = (0..w).map(|k| format!("k{k} => $self->d{}_{k}", l + 1)).collect();
            src.push_str(&format!("sub d{l}_{i} {{ my $self = shift; return {{ {} }} }}\n", hold.join(", ")));
        }
    }
    for i in 0..w {
        src.push_str(&format!("sub d{d}_{i} {{ my $self = shift; return {{ leaf => {i} }} }}\n"));
    }
    let fa = pkg(&src);
    let top = ask(&fa, "d0_0", (w * d * 80) as u64).expect("typed");
    let (mut first, mut last) = (top.clone(), top.clone());
    for depth in 0..d {
        assert_eq!(keys_of(&first).len(), w, "at {depth}");
        assert_eq!(first, last, "at {depth}");
        first = under(&first, "k0");
        last = under(&last, &format!("k{}", w - 1));
    }
    assert_eq!(format_type_shape(&first), "{ leaf: Numeric }");
    assert!(wire(&top) < w * w * d * 40, "{} bytes", wire(&top));
}

/// Two unlike subs a level, each holding both below: 2^80 paths.
#[test]
fn a_deep_diamond_is_as_big_as_its_shapes() {
    let d = 80usize;
    let mut src = String::new();
    for l in 0..d {
        for (i, tag) in ["x", "y"].iter().enumerate() {
            src.push_str(&format!(
                "sub d{l}_{i} {{ my $self = shift; return {{ a => $self->d{n}_0, b => $self->d{n}_1, {tag} => 1 }} }}\n",
                n = l + 1
            ));
        }
    }
    src.push_str(&format!("sub d{d}_0 {{ return {{ leaf => 0 }} }}\nsub d{d}_1 {{ return {{ leaf => 'x' }} }}\n"));
    let fa = pkg(&src);
    let top = ask(&fa, "d0_0", (d * 2 * 40) as u64).expect("typed");
    let (mut a, mut b) = (top.clone(), top.clone());
    for depth in 0..d {
        assert_eq!(keys_of(&a), ["a", "b", "x"], "at {depth}");
        assert_eq!(under(&a, "a"), under(&b, "a"), "at {depth}");
        b = under(&a, "b");
        a = under(&a, "a");
        assert_eq!(keys_of(&b), if depth + 1 < d { vec!["a", "b", "y"] } else { vec!["leaf"] });
    }
    assert_eq!(format_type_shape(&a), "{ leaf: Numeric }");
    assert_eq!(format_type_shape(&b), "{ leaf: String }");
    assert!(wire(&top) < d * 2 * 100, "{} bytes", wire(&top));
}

/// Subs in a ring, each holding the next two. Their answers are alike, so
/// the ring is one recursion of one shape, however many subs spell it.
#[test]
fn a_ring_of_like_subs_is_one_binder() {
    for n in [2usize, 3, 7, 40] {
        let mut src = String::new();
        for i in 0..n {
            src.push_str(&format!(
                "sub r{i} {{ my $self = shift; return {{ id => {i}, a => $self->r{}, b => $self->r{} }} }}\n",
                (i + 1) % n,
                (i + 2) % n
            ));
        }
        let fa = pkg(&src);
        for i in [0, 1, n - 1] {
            let t = ask(&fa, &format!("r{i}"), (n * 40) as u64).expect("typed");
            assert_eq!(format_type_shape(&t), "μT1. { a: T1, b: T1, id: Numeric }", "r{i} of {n}");
        }
    }
}

/// A ring whose subs each answer a shape of their own is one recursion with
/// a binder a sub, the same one from wherever it is asked.
#[test]
fn a_ring_of_unlike_subs_has_a_binder_each() {
    for n in [2usize, 3, 60] {
        for holder in ["return { tag%I => 1, next => $self->r%N }", "my $h = { tag%I => 1 }; $h->{next} = $self->r%N; return $h"] {
            let mut src = String::new();
            for i in 0..n {
                let body = holder.replace("%I", &i.to_string()).replace("%N", &((i + 1) % n).to_string());
                src.push_str(&format!("sub r{i} {{ my $self = shift; {body} }}\n"));
            }
            let fa = pkg(&src);
            let asked: Vec<InferredType> = [0, 1, n - 1].iter().map(|i| ask(&fa, &format!("r{i}"), (n * 60) as u64).expect("typed")).collect();
            let top = &asked[0];
            let mut t = top.clone();
            for i in 0..n {
                assert!(keys_of(&t).contains(&format!("tag{i}")), "at {i} of {n}: {:?}", keys_of(&t));
                if i == 1 {
                    assert_eq!(t, asked[1]);
                }
                if i == n - 1 {
                    assert_eq!(t, asked[2]);
                }
                t = under(&t, "next");
            }
            assert_eq!(&t, top);
            assert!(wire(top) < n * 120, "{} bytes", wire(top));
        }
    }
}

/// Recursion through returns, key writes and literals, alone and in rings
/// (`stress/shapes/lib/SelfRec.pm`).
#[test]
fn subs_that_hold_their_own_answer() {
    let fa = build(include_str!("../../../stress/shapes/lib/SelfRec.pm"));
    for (sub, expected) in [
        ("list", "μT1. { head: Numeric, tail: Hopefully<T1> }"),
        ("maybe_list", "μT1. Maybe<{ head: Numeric, tail: T1 }>"),
        ("tree", "μT1. { kids: Hopefully<Sequence<T1, T1>>, left: Hopefully<T1>, right: Hopefully<T1>, val: Numeric }"),
        // `deeper` calls itself before it returns, every time: no call comes
        // back, so the least value has nothing there. A slot's right side is
        // typed when a read opens it, after the frame closed
        // (`docs/adr/lazy-right-sides.md`): both slots read the frame's whole
        // value, wider than the least one at `deeper`.
        ("by_write", "μT1. { down: { deeper: T1 }, next: Hopefully<T1>, val: Numeric }"),
        ("ping", "μT1. { n: Numeric, pong: { ping: Hopefully<T1>, s: String } }"),
        ("pong", "μT1. { ping: Hopefully<{ n: Numeric, pong: T1 }>, s: String }"),
        // Two tuples of unlike length stay two arms below the union cap.
        ("tuple", "μT1. Sequence<Numeric>|Sequence<Numeric, T1>"),
        // Two of one length are one tuple, slot by slot.
        ("ra", "{ b: μT1. { c: Sequence<Maybe<{ b: T1 }>, String>, tag: String } }"),
        // Nothing but itself is no value.
        ("only_itself", "-"),
        ("only_each_other_a", "-"),
        ("only_each_other_b", "-"),
        ("read_list", "Hopefully<Numeric>"),
        ("read_tree", "Hopefully<Numeric>"),
        ("read_ring", "Hopefully<String>"),
        ("read_tuple", "Hopefully<Numeric>"),
    ] {
        assert_eq!(shape(&fa, sub), expected, "{sub}");
    }
    // A sub reading INTO its own answer calls itself before it returns,
    // every time: no call comes back, so it has no value, as `only_itself`.
    assert_eq!(shape(&fa, "reads_itself"), "-");
}

/// Loops that grow a structure each time round
/// (`stress/shapes/lib/Loops.pm`).
#[test]
fn loops_that_grow_what_they_hold() {
    let fa = build(include_str!("../../../stress/shapes/lib/Loops.pm"));
    for (sub, expected) in [
        // A loop storing its variable into the new node copies it, which
        // escapes it where it is read: every node below the newest reads
        // opened. TODO(escape-own-read): an escape holding from the end of
        // its read gives back the closed recursions (`μT1. { i, leaf,
        // prev: T1 }`).
        ("wrap_in_loop", "{ i: Hopefully<Numeric>, leaf: Hopefully<Numeric>, prev: Hopefully<{ i: Hopefully<Numeric|…>, leaf: Hopefully<Numeric|…>, prev: Hopefully<μT1. { i: Hopefully<Numeric|…>, leaf: Hopefully<Numeric|…>, prev: Hopefully<T1>, … }|…>, … }> }"),
        // `%$h` copies what `$h` holds out, so its parts read opened, and
        // the recursion closes two levels in, past the opened copy.
        ("spread_self", "{ k: Hopefully<{ k: Hopefully<μT1. { k: Hopefully<T1>, seed: Hopefully<Numeric|…>, … }|…>, seed: Hopefully<Numeric|…>, … }>, seed: Numeric }"),
        ("double_hash", "{ l: Hopefully<{ l: Hopefully<μT1. { l: Hopefully<T1>, leaf: Hopefully<Numeric|…>, r: Hopefully<T1>, … }|…>, leaf: Hopefully<Numeric|…>, r: Hopefully<T1>, … }>, leaf: Hopefully<Numeric>, r: Hopefully<{ l: Hopefully<T1>, leaf: Hopefully<Numeric|…>, r: Hopefully<T1>, … }> }"),
        // An array literal round a loop joins with the empty array before
        // it, at the loop head: a list of what it holds.
        ("double", "Sequence<>|Sequence<Sequence<μT1. Sequence<T1…>|……>, Sequence<T1…>>"),
        // Each pass pushes a copy of the list, a splice of the loop's own
        // list the solver holds by name.
        // TODO(held-list-splice): the copies' entries still read open
        // (`Numeric|…`); exact is `μT1. Sequence<Numeric, T1…>`. Owner: the
        // term-algebra thread.
        ("push_copy", "Sequence<Numeric, Sequence<Numeric|…, μT1. Sequence<Numeric|…, T1…>|……>…>"),
        // `push @a, \@a while ...`: the list holds references to itself.
        ("push_self", "Sequence<μT1. Sequence<T1, unknown…>|…, μT2. Sequence<T1, T2…>|……>"),
        // A slot written with a reference to its own list holds the list.
        ("self_ref_array", "Sequence<μT1. Sequence<T1, Numeric|…, unknown…>|…, Numeric|…, unknown…>"),
        // Each loop leaves what it adds: the innermost every key, the
        // middle one its row, the outer its plane. Each loop's `$n` stored
        // into the hash it builds is an escape of its own, opening what `$n`
        // held there, so the levels below the outer plane read open.
        // TODO(escape-own-read): nothing but `$n` holds them.
        (
            "nested_three",
            "{ depth: Hopefully<Numeric>, plane: Hopefully<{ depth: Hopefully<Numeric|…>, plane: Hopefully<μT1. { depth: Hopefully<Numeric|…>, plane: Hopefully<T1>, row: Hopefully<μT2. { depth: Hopefully<Numeric|…>, i: Hopefully<Numeric|…>, j: Hopefully<Numeric|…>, k: Hopefully<Numeric|…>, plane: Hopefully<T1>, row: Hopefully<T2>, under: Hopefully<T2>, … }|…>, … }|…>, row: Hopefully<T2>, … }> }",
        ),
        ("loop_in_recursion", "μT1. { base: Hopefully<Numeric>, step: Hopefully<μT2. { base: Hopefully<Numeric|…>, step: Hopefully<μT3. { base: Hopefully<Numeric|…>, step: Hopefully<T3>, sub: Hopefully<μT4. { base: Hopefully<Numeric>, step: Hopefully<T2>, sub: Hopefully<T1> }|…>, … }|…>, sub: Hopefully<T4>, … }>, sub: Hopefully<T1> }"),
        // A write of a value into itself holds the value itself. A write
        // into `r` types `r`'s right side first, so the tree rolls at the top.
        ("self_ref_write", "μT1. { name: Hopefully<String|…>, r: Hopefully<{ name: Hopefully<String|…>, r: T1, … }|…>, … }"),
        // `$n = $n->{prev}` copies each level out, so the levels read opened.
        // The loop leaves past its condition's use of `$n` as a hash, so what
        // comes back is one: the opened rest a hash ref, the absence gone.
        ("walk_down", "{ i: Hopefully<Numeric|…>, leaf: Hopefully<Numeric|…>, prev: Hopefully<μT1. { i: Hopefully<Numeric|…>, leaf: Hopefully<Numeric|…>, prev: Hopefully<T1>, … }|…>, … }"),
        // `\@stack` is moved into the returned hash: no escape opens it.
        (
            "combos",
            "{ flags: Numeric|…, stack: Sequence<Sequence<μT1. { pair: Hopefully<μT2. Sequence<T1, unknown>|…>, under: Hopefully<μT3. { pair: Hopefully<T2>, under: Hopefully<T3>, v: Hopefully<Numeric|…>, … }|…>, v: Hopefully<Numeric|…>, … }, unknown, Numeric>…>, top: { pair: Hopefully<Sequence<T1, unknown>>, under: Hopefully<T1>, v: Numeric|… } }",
        ),
    ] {
        assert_eq!(shape(&fa, sub), expected, "{sub}");
    }
}

/// Loops that hold a read of what they have built so far
/// (`stress/shapes/lib/Reads.pm`): a spread, a dereference, a key or an
/// element of the answer so far is that part of the pass, so each time
/// round holds the pass and not one more copy of the round before, and the
/// rounds agree. A copy held in the name's place is an answer twice as
/// big each round and a loop that never settles.
#[test]
fn loops_that_hold_a_read_of_what_they_hold() {
    let fa = build(include_str!("../../../stress/shapes/lib/Reads.pm"));
    for sub in ["spread_twice", "deref_twice", "key_twice", "element_twice", "spread_in_recursion", "parse"] {
        let t = ask(&fa, sub, 3_000);
        let bytes = t.as_ref().map_or(0, wire);
        assert!(bytes < 4_000, "{sub}: {bytes} bytes");
    }
}

/// Subs that hold each other round a loop that grows what they return
/// (`stress/shapes/lib/Mutual.pm`): each answer is a recursion a few shapes
/// long, reached in a few passes round the loop. Asked afresh, then as a
/// pass over the file's subs under one memo scope reaches them.
#[test]
fn subs_that_hold_each_other_round_a_loop() {
    let fa = build(include_str!("../../../stress/shapes/lib/Mutual.pm"));
    let subs = [("prim", 400), ("item", 1_500), ("climb", 5_000), ("tree", 1_200)];
    let fresh: Vec<InferredType> = subs
        .iter()
        .map(|&(sub, work)| {
            let t = ask(&fa, sub, work).unwrap_or_else(|| panic!("{sub} untyped"));
            // TODO(write-spelling): with a closed write the solver's, `item`
            // reads the same meaning as the registry's own write gave (each
            // `le` the other) spelled with its recursions unrolled, ~2.7 kB.
            // The solver prints the whole value afresh on each write, parts
            // it never reached included; those should come back as they were.
            // Owner: the solver port thread.
            // `tree` holds `item`'s list of `climb`s, each holding itself:
            // a μ each, where the least solution had no value (~2.2 kB)
            let cap = match sub {
                "tree" => 3_500,
                "item" => 3_000,
                "climb" => 2_500,
                _ => 2_000,
            };
            assert!(wire(&t) < cap, "{sub}: {} bytes", wire(&t));
            t
        })
        .collect();
    for (sub, expected) in [
        // `prim` and `expr` each call the other before they return, and each
        // value holds the other's: a value that holds itself is the μ, base
        // case or none.
        (
            "expr",
            "μT1. { lhs: Hopefully<μT2. { lhs: Hopefully<μT3. { lhs: Hopefully<T3>, params: Hopefully<μT4. { lhs: Hopefully<T2>, params: Hopefully<T1>, rhs: Hopefully<μT5. { params: Hopefully<T4>, … }> }|…>, rhs: Hopefully<μT6. { params: Hopefully<T4>, … }|…>, … }|…>, params: Hopefully<T4>, rhs: Hopefully<T6>, … }>, params: Hopefully<T1>, rhs: Hopefully<T5> }",
        ),
        // `tree` hands `climb` its `$self->item` as a term of the ring, one
        // value, so the `0` after it is `$min` and never a `$lhs`.
        (
            "tree",
            "{ lhs: Hopefully<μT1. { lhs: Hopefully<μT2. { lhs: Hopefully<T2>, params: Hopefully<μT3. { lhs: Hopefully<T1>, list: Hopefully<μT4. Sequence<T1>>, params: Hopefully<μT5. { lhs: Hopefully<T1>, list: Hopefully<T4>, params: Hopefully<T5>, rhs: Hopefully<T1>, type: Hopefully<String> }>, rhs: Hopefully<T1>, type: Hopefully<String> }|…>, rhs: Hopefully<T2>, … }|…>, params: Hopefully<T3>, rhs: Hopefully<T2>, … }>, params: Hopefully<T5>, rhs: Hopefully<T1> }",
        ),
    ] {
        assert_eq!(shape(&fa, sub), expected, "{sub}");
    }
    let _scope = crate::model::witnesses::FoldMemoScope::enter();
    for (&(sub, work), fresh) in subs.iter().zip(&fresh) {
        let t = ask(&fa, sub, work).unwrap_or_else(|| panic!("{sub} untyped"));
        // TODO(memo-spelling): under one memo `climb` reads the same meaning
        // as fresh (each `le` the other) but spelled unrolled, ~2.6 kB. A
        // memo hit should give the canonical spelling. Owner: term-algebra thread.
        assert!(wire(&t) <= wire(fresh).max(3_000), "{sub}: {} bytes", wire(&t));
    }
}

/// A write that grows a value which may be a pass still being solved
/// leaves it that pass too: the grown shape beside the pass's name.
#[test]
fn a_shape_grown_from_a_pass_is_still_the_pass() {
    let n = InferredType::pending(7, Some(tower(1, InferredType::Numeric)));
    assert_eq!(n.passes_standing(), Some(InferredType::pending(7, None)));
    let either = InferredType::Union(UnionArms::unjoined(vec![tower(1, InferredType::String), n.clone(), InferredType::pending(9, None)]));
    assert_eq!(
        either.passes_standing(),
        Some(InferredType::Union(UnionArms::unjoined(vec![InferredType::pending(7, None), InferredType::pending(9, None)]))),
    );
    assert_eq!(tower(1, InferredType::Numeric).passes_standing(), None);
    // What stands is every arm as far as it is solved.
    let stands = either.standing(&Unordered).expect("stands");
    assert!(!stands.names_a_pass(), "{stands:?}");
    // A list that may be a pass spreads as far as the pass is solved, never
    // as one value held by the pass's name; a pass not solved at all gives
    // any number of values, alone or as an arm.
    use crate::model::file_analysis::{Held, ListForm, Seq};
    let values = |slots: &[InferredType]| InferredType::Sequence(Seq::tuple(slots.to_vec().into(), ListForm::Values));
    let one = values(&[InferredType::Numeric]);
    let InferredType::Sequence(seq) = &one else { unreachable!() };
    assert_eq!(InferredType::pending(7, Some(one.clone())).spread(&Unordered).as_ref(), Some(seq));
    let any = Seq::new(Vec::new(), vec![Held::new(InferredType::Unknown)], Vec::new(), ListForm::Values);
    assert_eq!(InferredType::pending(7, None).spread(&Unordered), Some(any.clone()));
    let unsolved = InferredType::Union(UnionArms::unjoined(vec![one.clone(), InferredType::pending(7, None)]));
    let spread = unsolved.spread(&Unordered).expect("an arm that may be a list spreads");
    assert!(!spread.is_exact(), "{spread:?}");
}

/// A part several reads deep (`$n = $n->{a}{b}` round a loop) is the
/// reader's copy as a part one read deep is, and the pass closes the same
/// whether a remembered answer holds the part or none does: the reads
/// between the pass and the part have no copy of their own.
#[test]
fn a_part_several_reads_deep_closes_the_same_from_either_end() {
    use crate::solver::value::Read;
    let hash = |key: &str, under: InferredType| InferredType::HashWithKeys {
        keys: vec![(key.to_string(), Some(Held::new(under)))].into(),
        rest: None,
        form: crate::model::file_analysis::ListForm::Ref,
    };
    let leaf = tower(1, InferredType::String);
    for path in [&["a", "b"][..], &["a", "b", "c"][..]] {
        let whole = path.iter().rev().fold(leaf.clone(), |under, key| hash(key, under));
        let reads: Vec<Read> = path.iter().map(|k| Read::Key(k.to_string())).collect();
        let part = InferredType::Pending { pass: 7, so_far: Some(Box::new(leaf.clone())), part: reads.clone() };
        let body = InferredType::Union(UnionArms::unjoined(vec![whole.clone(), part.clone()]));
        let alone = close_pass(7, Some(&body), &[], &Default::default(), &Unordered);
        let held = close_pass(7, Some(&body), &[&part], &Default::default(), &Unordered);
        let value = alone.value.expect("closed");
        // the reads of keys the leaf lacks: the pass may be absent
        assert_eq!(value, InferredType::Hopefully(Box::new(join(&whole, &leaf, &Unordered))), "{}", format_type_shape(&value));
        assert_eq!(held.value.as_ref(), Some(&value), "{path:?}");
        // A part the reader took no copy of is the same read of the pass,
        // and reads the finished pass from either end.
        let bare = InferredType::Pending { pass: 7, so_far: None, part: reads };
        let body = InferredType::Union(UnionArms::unjoined(vec![whole.clone(), bare.clone()]));
        let alone = close_pass(7, Some(&body), &[], &Default::default(), &Unordered);
        let holder = hash("x", InferredType::pending(7, None));
        let pass_first = close_pass(7, Some(&body), &[&bare, &holder], &Default::default(), &Unordered);
        let part_first = close_pass(7, Some(&body), &[&holder, &bare], &Default::default(), &Unordered);
        assert_eq!(alone.value.as_ref(), Some(&value), "{path:?}");
        assert_eq!(pass_first.value, alone.value, "{path:?}");
        assert_eq!(part_first.value, alone.value, "{path:?}");
        assert_eq!(pass_first.holders[0], Some(InferredType::Hopefully(Box::new(leaf.clone()))), "{path:?}");
        assert_eq!(part_first.holders[1], pass_first.holders[0], "{path:?}");
    }
}

/// A part met where two slots join (`{ a: $n->{a}{b} }` beside
/// `{ a: { b: … } }`) waits on the read it is a part of, and that read
/// takes the reader's copy from the join as a pass takes it from its own
/// arms: the pass closes the same whether a remembered answer is the read
/// between them or none is.
#[test]
fn a_part_joined_into_the_head_it_reads_closes_the_same_from_either_end() {
    use crate::solver::value::Read;
    let hash = |key: &str, under: InferredType| InferredType::HashWithKeys {
        keys: vec![(key.to_string(), Some(Held::new(under)))].into(),
        rest: None,
        form: crate::model::file_analysis::ListForm::Ref,
    };
    let key = |k: &str| Read::Key(k.to_string());
    let copy = hash("b", InferredType::String);
    let part = InferredType::Pending { pass: 7, so_far: Some(Box::new(copy)), part: vec![key("a"), key("b")] };
    let body = InferredType::Union(UnionArms::unjoined(vec![
        hash("a", part),
        hash("a", hash("b", hash("b", InferredType::Numeric))),
    ]));
    let between = InferredType::Pending { pass: 7, so_far: None, part: vec![key("a")] };
    let alone = close_pass(7, Some(&body), &[], &Default::default(), &Unordered);
    let held = close_pass(7, Some(&body), &[&between], &Default::default(), &Unordered);
    let value = alone.value.expect("closed");
    assert_eq!(held.value.as_ref(), Some(&value), "{}", format_type_shape(&value));
}

/// A part of a pass that is itself among the values the pass may be
/// (`$n = $n->{prev}` round a loop) is the reader's copy, and the pass's
/// value is the same whether the close reaches the pass or the part first:
/// a remembered answer that is the part is closed over before the pass.
#[test]
fn a_part_among_its_passes_values_closes_the_same_from_either_end() {
    use crate::solver::value::Read;
    let leaf = tower(1, InferredType::String);
    let whole = InferredType::HashWithKeys {
        keys: vec![("prev".to_string(), Some(Held::new(leaf.clone())))].into(),
        rest: None,
        form: crate::model::file_analysis::ListForm::Ref,
    };
    let part = InferredType::Pending { pass: 7, so_far: Some(Box::new(leaf.clone())), part: vec![Read::Key("prev".to_string())] };
    let body = InferredType::Union(UnionArms::unjoined(vec![whole.clone(), part.clone()]));
    let alone = close_pass(7, Some(&body), &[], &Default::default(), &Unordered);
    let held = close_pass(7, Some(&body), &[&part], &Default::default(), &Unordered);
    let value = alone.value.expect("closed");
    // `$n->{prev}` of the leaf is a key it lacks: the pass may be absent
    assert_eq!(value, InferredType::Hopefully(Box::new(join(&whole, &leaf, &Unordered))), "{}", format_type_shape(&value));
    assert_eq!(held.value.as_ref(), Some(&value));
    assert_eq!(held.holders, vec![Some(InferredType::Hopefully(Box::new(leaf)))]);
}

/// Two recursions through a list join into the recursion through the
/// joined list: the lists are one arm by their layouts, decided before
/// either slot is solved, so the join is the same value however often it
/// is made.
#[test]
fn recursions_through_a_list_join_by_its_layout() {
    use crate::model::file_analysis::{ListForm, Seq};
    let list_of = |pass: u32, extra: Option<Held>| InferredType::HashWithKeys {
        keys: [
            Some((
                "kids".to_string(),
                Some(Held::new(InferredType::Sequence(Seq::tuple(
                    vec![Held::unfolded(InferredType::pending(pass, None))].into(),
                    ListForm::Ref,
                )))),
            )),
            extra.map(|v| ("v".to_string(), Some(v))),
        ]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .into(),
        rest: None,
        form: ListForm::Ref,
    };
    let close = |body: InferredType| close_pass(7, Some(&body), &[], &Default::default(), &Unordered).value.expect("closed");
    let bare = close(list_of(7, None));
    let valued = close(list_of(7, Some(Held::new(InferredType::Numeric))));
    let both = close(list_of(7, Some(Held::new(InferredType::Numeric).hoped(true))));
    assert_eq!(format_type_shape(&both), "μT1. { kids: Sequence<T1>, v: Hopefully<Numeric> }");
    let joined = join(&bare, &valued, &Unordered);
    assert_eq!(joined, both);
    assert_eq!(join(&joined, &valued, &Unordered), joined);
    assert_eq!(join(&joined, &bare, &Unordered), joined);
    assert_eq!(join(&valued, &bare, &Unordered), joined);
}

/// A long run of literals, each holding the one before it four times, and a
/// run of writes each one key deeper.
#[test]
fn a_long_run_of_literals_and_writes() {
    let n = 40;
    let mut src = String::from("sub lit { my $self = shift;\n my $v0 = { end => 1 };\n");
    for i in 1..=n {
        src.push_str(&format!(" my $v{i} = {{ a => $v{p}, b => $v{p}, c => [ $v{p}, $v{p} ] }};\n", p = i - 1));
    }
    src.push_str(&format!(" return $v{n};\n}}\nsub written {{ my $self = shift;\n my $h = {{}};\n"));
    for i in 1..=30 {
        let path: String = (1..=i).map(|k| format!("{{k{k}}}")).collect();
        src.push_str(&format!(" $h->{path}{{v}} = {i};\n"));
    }
    src.push_str(" return $h;\n}\n");
    let fa = pkg(&src);
    // One chase reads every literal, each whole: the bytes the query holds
    // grow with the run, not with each answer's tree.
    let top = ask(&fa, "lit", 4_000).expect("typed");
    let mut t = top.clone();
    let mut depth = 0;
    // Each literal is stored into the next one, so each is escaped there:
    // the key holds it hoped and open.
    while let Some(Some(next)) = t.key_value("a") {
        assert_eq!(keys_of(held(&t)), ["a", "b", "c"], "at {depth}");
        assert_eq!(under(held(&t), "b"), next);
        t = held(&next).clone();
        depth += 1;
    }
    assert_eq!(depth, n, "reached {depth} literals; stopped at {}", &format_type_shape(&t).chars().take(400).collect::<String>());
    // Linear in the run: each level is held escaped (hoped, open, a rest).
    assert!(wire(&top) < n * 640, "{} bytes", wire(&top));

    let top = ask(&fa, "written", 4_000).expect("typed");
    let mut t = top.clone();
    for depth in 1..=30 {
        t = under(&t, &format!("k{depth}"));
        assert_eq!(under(&t, "v"), InferredType::Numeric, "at {depth}");
    }
    assert!(wire(&top) < 30 * 60, "{} bytes", wire(&top));
}

/// Many unlike recursions met in one value (`stress/shapes/lib/Unions.pm`),
/// and two dozen of them.
#[test]
fn unlike_recursions_in_one_value() {
    let fa = build(include_str!("../../../stress/shapes/lib/Unions.pm"));
    for (sub, expected) in [
        ("la", "μT1. { a: Numeric, next: Hopefully<T1> }"),
        // Each call holds the next: a value that holds itself is the μ,
        // base case or none.
        ("lf", "μT1. { f: Sequence<T1> }"),
        (
            "any",
            "String|{ a: Hopefully<Numeric>, b: Hopefully<Numeric>, c: Hopefully<Numeric>, f: Hopefully<μT1. Sequence<{ f: T1 }>>, next: Hopefully<μT2. { a: Hopefully<Numeric>, b: Hopefully<Numeric>, c: Hopefully<Numeric>, next: Hopefully<T2> }> }|Sequence<String>|Sequence<String, μT3. Sequence<String>|Sequence<String, T3>>|Sequence<String, μT4. Sequence<String>|Sequence<String, T4, T4>, T4>",
        ),
        // The recursions `again` holds are the ones `v` holds, so the
        // text names them once, though each lies in its own answer. `$v`
        // is moved into the returned hash, so it stays as it was.
        (
            "ternaries",
            "{ again: μT1. Maybe<{ again: T1, v: { a: Hopefully<Numeric>, b: Hopefully<Numeric>, next: Hopefully<μT2. { a: Hopefully<Numeric>, b: Hopefully<Numeric>, next: Hopefully<T2> }> }|Sequence<String>|Sequence<String, μT3. Sequence<String>|Sequence<String, T3>>|Sequence<String, μT4. Sequence<String>|Sequence<String, T4, T4>, T4> }>, v: { a: Hopefully<Numeric>, b: Hopefully<Numeric>, next: Hopefully<T2> }|Sequence<String>|Sequence<String, T3>|Sequence<String, T4, T4> }",
        ),
    ] {
        assert_eq!(shape(&fa, sub), expected, "{sub}");
    }

    let n = 24;
    let mut src = String::new();
    for i in 0..n {
        src.push_str(&format!(
            "sub u{i} {{ my $self = shift; return {{ tag{i} => 1, next => $self->u{i} }} if $self->{{m}}; return {{ tag{i} => 0 }} }}\n"
        ));
    }
    src.push_str("sub any { my $self = shift;\n");
    for i in 0..n {
        src.push_str(&format!("    return $self->u{i} if $self->{{{i}}};\n"));
    }
    src.push_str("    return undef;\n}\n");
    let fa = pkg(&src);
    let any = ask(&fa, "any", 2_000).expect("typed");
    // Shapes join key by key, so the two dozen lists are one list holding
    // every tag.
    let InferredType::Optional(joined) = &any else { panic!("{any:?}") };
    assert_eq!(keys_of(joined).len(), n + 1);
    // `next` is on the recursive arm only, so it is hoped for.
    let next = under(joined, "next").without_hope().clone();
    assert_eq!(keys_of(&next).len(), n + 1);
    assert_eq!(under(&next, "next"), InferredType::hoped(next.clone()));
    assert_eq!(format_type_shape(&any).matches('μ').count(), 1);
    assert!(wire(&any) < n * 80);
}

/// Subs in two files that return each other's shapes, and in a ring of
/// twelve files, asked through the index.
#[test]
fn recursion_through_the_index() {
    use crate::index::module_index::ModuleIndex;
    let a = std::sync::Arc::new(build(include_str!("../../../stress/shapes/lib/CrossA.pm")));
    let b = std::sync::Arc::new(build(include_str!("../../../stress/shapes/lib/CrossB.pm")));
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(std::path::PathBuf::from("/tmp/CrossA.pm"), a.clone());
    idx.register_workspace_module(std::path::PathBuf::from("/tmp/CrossB.pm"), b.clone());
    let read = |fa: &FileAnalysis, sub: &str| {
        ask_with(fa, sub, Some(&idx), 500)
            .as_ref()
            .map_or_else(|| "-".into(), format_type_shape)
    };
    assert_eq!(
        read(&a, "node"),
        "μT1. { a: Numeric, other: { b: String, other: Hopefully<T1> } }"
    );
    assert_eq!(
        read(&b, "node"),
        "μT1. { b: String, other: Hopefully<{ a: Numeric, other: T1 }> }"
    );
    assert_eq!(read(&a, "probe"), "Hopefully<String>");
    assert_eq!(read(&b, "probe"), "Hopefully<Numeric>");

    let n = 12;
    let idx = ModuleIndex::new_for_test();
    let files: Vec<std::sync::Arc<FileAnalysis>> = (0..n)
        .map(|i| {
            let next = (i + 1) % n;
            let fa = std::sync::Arc::new(build(&format!(
                "package R{i};\nuse R{next};\nsub new {{ bless {{}}, shift }}\n\
                 sub node {{ my $self = shift; return {{ tag{i} => 1, next => R{next}->new->node }} }}\n1;\n"
            )));
            idx.register_workspace_module(std::path::PathBuf::from(format!("/tmp/R{i}.pm")), fa.clone());
            fa
        })
        .collect();
    let top = ask_with(&files[0], "node", Some(&idx), 2_000).expect("typed");
    let mut t = top.clone();
    for i in 0..n {
        assert_eq!(keys_of(&t), ["next".to_string(), format!("tag{i}")], "at {i}");
        t = under(&t, "next");
    }
    assert_eq!(t, top);
    assert_eq!(under(&top, "next"), ask_with(&files[1], "node", Some(&idx), 2_000).expect("typed"));
    assert!(wire(&top) < n * 120, "{} bytes", wire(&top));
}

/// A router's walk down its own tree: each pass takes the node under a
/// key no one wrote here, or leaves. The node is then whatever the tree
/// holds there, so no read through it is of a key it lacks, whichever read
/// is asked first and whatever the loop goes on to do.
#[test]
fn a_walk_down_a_tree_through_unknown_keys() {
    use crate::model::witnesses::{ProjectionStep, WitnessAttachment, WitnessPayload};
    let walk = |tail: &str| {
        format!(
            "package S;
sub new {{ bless {{ root => {{ children => {{}}, handler => undef }} }}, shift }}
sub add {{
    my ($self, $path, $handler) = @_;
    my $node = $self->{{root}};
    for my $part (split m{{/}}, $path) {{
        $node = $node->{{children}}{{$part}} //= {{ children => {{}}, handler => undef, parent => $node }};
    }}
    $node->{{handler}} = $handler;
    return $node;
}}
sub match {{
    my ($self, $path) = @_;
    my $node = $self->{{root}};
    for my $part (split m{{/}}, $path) {{
        $node = $node->{{children}}{{$part}} || $node->{{children}}{{'*'}} || return;
{tail}    }}
    return $node;
}}
1;
"
        )
    };
    for tail in ["", "        my $seen = $node;\n", "        my $kids = $node->{children};\n"] {
        let fa = build(&walk(tail));
        for scoped in [false, true] {
            let _scope = scoped.then(crate::model::witnesses::FoldMemoScope::enter);
            // Both reads of the node in `match`'s loop are of one value, the
            // second past the first's use as a hash: what the first read
            // saw, met with what that use takes, its `children` vivified by
            // the first read's `{$part}`.
            let reads: Vec<Option<InferredType>> = fa
                .witnesses
                .all()
                .iter()
                .filter_map(|w| match &w.payload {
                    WitnessPayload::Projected { base: WitnessAttachment::Expr(base), step: ProjectionStep::HashKey(k) }
                        if k == "children" && w.span.start.row == 15 =>
                    {
                        Some(fa.expr_type_at_span(*base, None))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(reads.len(), 2, "tail {tail:?}");
            let hash_use = crate::model::witnesses::UseNeeds {
                rep: crate::model::witnesses::RefRep::Hash,
                strings: false,
                undef: crate::model::witnesses::UndefAtUse::Vivifies,
                objects: true,
            };
            let met = reads[0].as_ref().map(|t| {
                let mut t = t.admitted(hash_use, &Unordered);
                let hops = [WriteKey::Hash("children".into()), WriteKey::Admits(hash_use)];
                crate::model::witnesses::extend_in_place(&mut t, &hops, None, false, &Unordered);
                t
            });
            // The second read is at least what the first leaves past its
            // use: the same keys, `children` a hash. The registry meets the
            // use after the vivify it lays, so the open part, taken as a
            // hash there, may still lack `children`.
            let names = |t: &Option<InferredType>| t.as_ref().and_then(|t| t.spread_keys(&Unordered)).map(|(keys, _)| keys.into_iter().map(|(k, _)| k).filter(|k| k != "*").collect::<Vec<_>>());
            assert_eq!(names(&met), names(&reads[1]), "tail {tail:?}, one memo {scoped}");
            let children = reads[1].as_ref().and_then(|t| t.key_value("children")).flatten().expect("children is read");
            assert!(children.admitted(hash_use, &Unordered).is_hash_shaped(), "tail {tail:?}, one memo {scoped}: {children:?}");
            let typos: Vec<String> = fa.projected_key_typos(None).into_iter().map(|t| t.key).collect();
            assert!(typos.is_empty(), "tail {tail:?}, one memo {scoped}: reads {typos:?} as misspelt");
            let got = ask(&fa, "match", 2_000).expect("the entering node is known");
            assert!(got.closed_keys_lacking("*").is_none(), "tail {tail:?}: {}", format_type_shape(&got));
            ask(&fa, "add", 2_000);
        }
    }
}

/// A stack that holds a few dozen levels of a derived walk, as
/// `witnesses_tests::SMALL_STACK`: what runs on it and comes back grew its
/// own stack.
const SMALL_STACK: usize = 256 * 1024;

/// `depth` shapes, each held by the one above under a key of its own, the
/// innermost holding `leaf`.
fn tower(depth: usize, leaf: InferredType) -> InferredType {
    (0..depth).rev().fold(leaf, |under, i| InferredType::HashWithKeys {
        keys: vec![(format!("n{i}"), Some(Held::new(under))), ("v".to_string(), Some(Held::new(InferredType::Numeric)))].into(),
        rest: None,
        form: crate::model::file_analysis::ListForm::Ref,
    })
}

/// A list of hashes that may each be the list itself, where a list is a
/// map keyed by position (PHP's one `array`): the hash joins with the list, whose index type
/// the lattice supplies as the hash's rest key. That key joins with a slot
/// of the graph and is a node of it; held as the lattice's own join it is
/// a value with a node's placeholder inside, which leaves in the answer
/// and is read as a node of the next graph it meets.
#[test]
fn a_slot_joined_with_a_value_the_lattice_supplies_stays_in_the_graph() {
    use crate::model::file_analysis::{ListForm, Seq};
    let hash = InferredType::HashWithKeys {
        keys: vec![("value".to_string(), Some(Held::new(InferredType::String)))].into(),
        rest: Some(KeyRest { key: Held::new(InferredType::Numeric), value: Held::new(InferredType::pending(7, None)) }),
        form: ListForm::Ref,
    };
    let each = InferredType::Union(UnionArms::unjoined(vec![hash, InferredType::pending(7, None)]));
    let body = InferredType::Sequence(Seq::new(vec![], vec![Held::new(each)], vec![], ListForm::Ref));
    let php = LatticeRules::new(&[Subsumption::ListIntoMap]);
    let closed = close_pass(7, Some(&body), &[], &Default::default(), &php).value.expect("closed");
    assert!(!closed.names_a_pass(), "{closed:?}");
    wire(&closed);
    // The answer joins with its own elements on a fresh graph.
    let again = join(&closed, &closed.element(0, &php).expect("a list"), &php);
    assert!(!again.names_a_pass(), "{again:?}");
}

/// A pass whose answer does not hold its own name is no recursion: each
/// hold of the name is the answer, joined in where the name was one of the
/// values a holder may be, put in its slot where a shape held it, and gone
/// where the pass answered nothing.
#[test]
fn a_pass_whose_answer_does_not_hold_it_closes_by_substitution() {
    let n = InferredType::pending(7, None);
    let foo = InferredType::ClassName("Foo".into());
    let bar = InferredType::ClassName("Bar".into());
    let either = join(&foo, &n, &Unordered);
    let slot = tower(2, n.clone());
    let closed = close_pass(7, Some(&bar), &[&n, &either, &slot], &Default::default(), &Unordered);
    assert_eq!(closed.value, Some(bar.clone()));
    assert_eq!(closed.holders[0], Some(bar.clone()));
    assert_eq!(closed.holders[1], Some(join(&foo, &bar, &Unordered)));
    assert_eq!(closed.holders[2], Some(tower(2, bar.clone())));
    let nothing = close_pass(7, None, &[&n, &either], &Default::default(), &Unordered);
    assert_eq!(nothing.value, None);
    assert_eq!(nothing.holders, vec![None, Some(foo)]);
}

/// A recursion's shape is named by what the closing pass said it is the
/// value of: the answer's name, or a holder's. Two names for one shape are
/// no name, and a label then writes the binder.
#[test]
fn a_closed_shape_is_named_by_the_one_value_it_is() {
    let words = |name: &RecName| match name {
        RecName::Variable(v) => v.clone(),
        RecName::Returns(f) => format!("{f}()"),
    };
    struct Words<'a>(&'a dyn Fn(&RecName) -> String);
    impl TypeWords for Words<'_> {
        fn tag(&self, _: &str) -> Option<String> {
            None
        }
        fn back_reference(&self, name: &RecName) -> Option<String> {
            Some((self.0)(name))
        }
    }
    let label = |t: &InferredType| format_type_in(t, &Words(&words), TypeDetail::Label);
    let list = |pass: u32| InferredType::HashWithKeys {
        keys: vec![
            ("head".to_string(), Some(Held::new(InferredType::Numeric))),
            ("tail".to_string(), Some(Held::unfolded(InferredType::pending(pass, None)))),
        ]
        .into(),
        rest: None,
        form: crate::model::file_analysis::ListForm::Ref,
    };
    let named = |answer: Option<DefName>, holders: Vec<Option<DefName>>| Naming { answer, holders };
    let n = DefName::new(RecName::Variable("$n".into()), None);
    let m = DefName::new(RecName::Variable("$m".into()), None);
    let by_answer = close_pass(7, Some(&list(7)), &[], &named(Some(n.clone()), vec![]), &Unordered).value.expect("closed");
    assert_eq!(label(&by_answer), "{ head: Numeric, tail: $n }");
    let held = list(7);
    let by_holder = close_pass(7, Some(&list(7)), &[&held], &named(None, vec![Some(m.clone())]), &Unordered);
    assert_eq!(label(by_holder.holders[0].as_ref().expect("held")), "{ head: Numeric, tail: $m }");
    let twice = close_pass(7, Some(&list(7)), &[&held], &named(Some(n), vec![Some(m)]), &Unordered).value.expect("closed");
    assert_eq!(label(&twice), "μT1. { head: Numeric, tail: T1 }");
    // The name is no part of the type.
    assert_eq!(twice, by_answer);
    assert_eq!(format_type_shape(&by_answer), "μT1. { head: Numeric, tail: T1 }");
}

/// Every walk over a value goes as deep as the value does, on whatever
/// stack it is given: comparison, printing, the wire, the node walks, the
/// join, rendering, closing a pass over it, and dropping it.
#[test]
fn a_walk_is_as_deep_as_its_value_on_any_stack() {
    // Deep enough that one walk made per level (its square) runs past the
    // test's budget.
    const DEPTH: usize = 2_000;
    // A join compares what it joins at every level, so it is run shallower.
    const JOINED: usize = 250;
    std::thread::Builder::new()
        .stack_size(SMALL_STACK)
        .spawn(|| {
            let a = tower(DEPTH, InferredType::String);
            let b = tower(DEPTH, InferredType::String);
            let other = tower(DEPTH, InferredType::Numeric);
            assert!(a == b && a != other);
            assert_eq!(a.cmp(&b), std::cmp::Ordering::Equal);
            assert_ne!(a.cmp(&other), std::cmp::Ordering::Equal);
            assert!(format!("{a:?}").len() > DEPTH);
            assert!(wire(&a) > DEPTH);

            let mut nodes = 0;
            assert!(!a.any_node(&mut |_| {
                nodes += 1;
                false
            }));
            assert!(nodes > DEPTH);
            let swapped = a
                .rewrite(&Unordered, &mut |t| matches!(t, InferredType::String).then_some(InferredType::Numeric), &mut |_| None)
                .expect("the leaf is rewritten");
            assert!(swapped == other);

            let (short, short_other) = (tower(JOINED, InferredType::String), tower(JOINED, InferredType::Numeric));
            let joined = join(&short, &short_other, &Unordered);
            assert!(joined != short && joined != short_other);
            assert!(format_type_shape(&joined).len() > JOINED);

            let looped = tower(DEPTH, InferredType::pending(7, None));
            let closed = close_pass(7, Some(&looped), &[&looped], &Default::default(), &Unordered);
            let value = closed.value.expect("the pass holds itself");
            assert!(!value.names_a_pass());
            assert!(closed.holders[0].as_ref() == Some(&value));
            assert!(wire(&value) > DEPTH);
            assert!(format_type_shape(&value).len() > DEPTH);
            let short_loop = tower(JOINED, InferredType::pending(7, None));
            let short_value = close_pass(7, Some(&short_loop), &[], &Default::default(), &Unordered).value.expect("the pass holds itself");
            assert!(join(&short_value, &short, &Unordered).is_known());

            drop((a, b, other, swapped, joined, looped, closed.holders, value, short_value));
        })
        .expect("spawn")
        .join()
        .expect("no walk overflows the stack");
}

/// A label is one line beside code: it writes a shape's keys, the first
/// four of them and two levels of shapes, and names what a value holds of
/// itself. The whole shape is `format_type_shape`'s.
#[test]
fn a_label_writes_a_shapes_keys_and_elides_past_its_room() {
    let fa = pkg(
        "sub flat { return { host => 'h', port => 1 } }\n\
         sub wide { return { a => 1, b => 2, c => 3, d => 4, e => 5, f => 6 } }\n\
         sub deep { return { name => 'q', limits => { depth => 2, burst => { size => 3 } } } }\n\
         sub node { my $self = shift; return { job => 'x', next => $self->node } }\n\
         sub far { my $self = shift; return { a => { b => $self->node } } }\n\
         sub none { return {} }",
    );
    let label = |sub: &str| ask(&fa, sub, 2_000).as_ref().map_or_else(|| "-".into(), |t| fa.render_type(t));
    assert_eq!(label("flat"), "{ host: String, port: Numeric }");
    assert_eq!(label("wide"), "{ a: Numeric, b: Numeric, c: Numeric, d: Numeric, … }");
    assert_eq!(label("deep"), "{ limits: { burst: {…}, depth: Numeric }, name: String }");
    assert_eq!(shape(&fa, "deep"), "{ limits: { burst: { size: Numeric }, depth: Numeric }, name: String }");
    // What a value holds of itself is written by what it is the value of.
    assert_eq!(label("node"), "{ job: String, next: node() }");
    // A recursion that starts past the label's room is elided with it.
    assert_eq!(label("far"), "{ a: { b: … } }");
    assert_eq!(label("none"), "HashRef");
}


/// Accessors caching into a slot of their object, copied into a hash under
/// slots of the same names, one branch each (`stress/shapes` `SlotCopies`):
/// whose slot a write is depends on what its object is, never on what it
/// holds, so finding a slot's writers does not read every earlier write.
#[test]
fn slot_copies_of_caching_accessors() {
    let n = 30;
    let mut src = String::new();
    for i in 1..=n {
        let next = i % n + 1;
        src.push_str(&format!(
            "sub k{i} {{ my ($self) = @_; return $self->{{k{i}}} if exists $self->{{k{i}}}; if ($self->{{error}}) {{ $self->{{k{i}}} = undef; return $self->{{k{i}}} }} $self->{{k{i}}} = $self->k{next}; return $self->{{k{i}}} }}\n"
        ));
    }
    src.push_str("sub to_hash { my ($self, $p) = @_;\n my $h = { k1 => $self->k1 };\n");
    for i in 1..=n {
        src.push_str(&format!(" if ($p->{{k{i}}}) {{ $h->{{k{i}}} = $self->k{i} }}\n"));
    }
    src.push_str(" foreach my $f (@{ $p->{fields} }) { $h->{$f} = $self->k1 }\n return $h;\n}\n");
    let fa = pkg(&src);
    let t = ask(&fa, "to_hash", 4_000).expect("typed");
    let mut want: Vec<String> = (1..=n).map(|i| format!("k{i}")).collect();
    want.sort();
    assert_eq!(keys_of(&t), want);
}

/// A guard on a parameter named `$self` or `$class` says which values one
/// branch takes, not that the sub is no method: the name decides, so the
/// calls after the guard keep their class (goto-def and rename read it).
#[test]
fn a_kind_guard_keeps_a_named_invocants_class() {
    let fa = pkg(
        "sub item { return S::Item->new }\n\
         sub dies { my ($self) = @_; die 'bad' if ref $self eq 'ARRAY'; my $p = $self->item; return $p }\n\
         sub other_branch { my $self = shift; if (ref $self eq 'CODE') { return $self->() } my $p = $self->item; return $p }\n\
         sub only_objects { my ($self) = @_; die unless ref $self eq 'S'; my $p = $self->item; return $p }\n\
         sub class { my $class = shift; die if ref $class eq 'HASH'; my $p = $class->item; return $p }\n\
         package S::Item; sub new { bless {}, shift }",
    );
    let calls: Vec<Option<InferredType>> = fa
        .refs()
        .iter()
        .filter(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "item")
        .map(|r| {
            let RefKind::MethodCall { invocant_span, .. } = &r.kind else { unreachable!() };
            invocant_span.and_then(|s| fa.expr_type_at_span(s, None))
        })
        .collect();
    assert_eq!(calls.len(), 4);
    for (i, t) in calls.iter().enumerate() {
        assert_eq!(t.as_ref().and_then(|t| t.class_name()), Some("S"), "call {i}: {t:?}");
    }
}

/// A return hint names the sub's own receiver, read off its parameters: a
/// file of subs that hand theirs back settles each guess a few times, not
/// once per sub that asks.
#[test]
fn return_hints_settle_each_guess_once() {
    let n = 60;
    let subs: String = (0..n)
        .map(|i| format!("sub m{i} {{ my ($obj, $v) = @_; $obj->{{a{i}}} = $v; return $obj }}\n"))
        .collect();
    let fa = pkg(&subs);
    let before = super::deferral::guesses_decided();
    let hints = fa.type_hints(Point { row: 0, column: 0 }..=Point { row: usize::MAX, column: usize::MAX }, None);
    let decided = super::deferral::guesses_decided() - before;
    assert_eq!(hints.iter().filter(|h| h.label.to_string() == "→ $obj").count(), n);
    assert!(decided <= 40 * n as u64, "{n} subs decided {decided} guesses");
}

/// A list linked both ways, each write one node's link stored into its
/// neighbour's: a slot inside the recursion is a right side typed only when
/// something reads it, and may answer a value still being solved. The
/// recursion then holds that name, and closes with it.
#[test]
fn a_recursion_holds_a_value_still_being_solved() {
    let fa = build(
        "sub remove {
    my $this = shift;
    $this->{prev}->{next} = $this->{next};
    $this->{next}->{prev} = $this->{prev};
    return $this->{prev};
}
sub inline {
    my $this = shift;
    my $parent = $this->{parent};
    my $kid;
    while ($kid) {
        $kid->{parent} = $parent;
        $kid = $kid->{next};
    }
    if (1) {
        if (1) {
            $this->{prev}->{next} = $this->{head};
            $this->{head}->{prev} = $this->{prev};
        }
    }
    if (1) {
        if (1) {
            $this->{next}->{prev} = $this->{tail};
            $this->{tail}->{next} = $this->{next};
        }
        else {
            $parent->{tail} = $this->{tail};
        }
    }
    return $this->{next};
}
1;
",
    );
    assert_eq!(shape(&fa, "remove"), "μT1. { next: Hopefully<{ prev: Hopefully<T1>, … }|…>, … }|…");
    assert_eq!(shape(&fa, "inline"), "μT1. { prev: Hopefully<{ next: Hopefully<T1>, … }|…>, … }|…");
    // Every value the file writes, as `--check` asks them.
    let at = |span: crate::model::file_analysis::Span| fa.expr_type_at_span(span, None);
    for w in fa.witnesses.all() {
        if let crate::model::witnesses::WitnessAttachment::Expr(span) = &w.attachment {
            assert!(!at(*span).is_some_and(|t| t.names_a_pass()), "{span:?} answers a pass's name");
        }
    }
}
