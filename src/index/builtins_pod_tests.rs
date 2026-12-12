use super::*;

#[test]
fn bundled_perlfunc_yields_common_builtins() {
    let parsed = parse_bundled_perlfunc().expect("bundled POD parses");
    for name in ["push", "pop", "shift", "scalar", "keys", "values", "join", "split"] {
        assert!(
            parsed.entries.contains_key(name),
            "bundled perlfunc.pod should contain `{name}` (got {} entries)",
            parsed.entries.len(),
        );
    }
}

#[test]
fn entries_carry_version_footer() {
    let parsed = parse_bundled_perlfunc().expect("bundled POD parses");
    let push = parsed.entries.get("push").expect("push entry");
    assert!(
        push.contains("perl ") && push.contains("bundled"),
        "expected version footer in entry body, got tail: {}",
        push.chars().rev().take(80).collect::<String>().chars().rev().collect::<String>(),
    );
}

/// The anti-drift tripwire between the doc-VALUE store (perlfunc.pod) and
/// the ONE builtin surface (`model::builtins`): a perlfunc entry name the
/// table doesn't know is exactly the false-positive/undocumented-hover
/// asymmetry the parallel encodings used to produce.
///
/// `PERLFUNC_PROSE_NOISE` is the closed set of `=item` names the perlfunc
/// walker extracts that are NOT builtin names — deliberate exclusions, each
/// with its reason. Growing this set is a judgment call, not a formality.
#[test]
fn every_perlfunc_entry_is_on_the_builtin_surface() {
    // - flags/minimum/order/precision/size/vector: sprintf's format-attribute
    //   prose sub-items, not names.
    // - elseif: documented only to warn "it's spelled elsif".
    // - all/any: experimental keyword_all/keyword_any (5.42) — deliberately
    //   NOT suppressed so the List::Util import hint (the overwhelmingly
    //   common source of bare `any {...}`) keeps firing. Revisit on
    //   stabilization.
    const PERLFUNC_PROSE_NOISE: &[&str] = &[
        "all", "any", "elseif", "flags", "minimum", "order", "precision", "size", "vector",
    ];
    let parsed = parse_bundled_perlfunc().expect("bundled POD parses");
    let mut unknown: Vec<&str> = parsed
        .entries
        .keys()
        .map(|s| s.as_str())
        .filter(|n| !crate::model::builtins::is_builtin(n))
        .filter(|n| !PERLFUNC_PROSE_NOISE.contains(n))
        .collect();
    unknown.sort_unstable();
    assert!(
        unknown.is_empty(),
        "perlfunc.pod entries missing from model::builtins (add rows or extend \
         the documented noise set): {unknown:?}",
    );

    // Reverse direction: every callable row is documented — a Function row
    // perlfunc has never heard of is a typo'd or invented name.
    let mut undocumented: Vec<&str> = crate::model::builtins::builtin_functions()
        .filter(|n| !parsed.entries.contains_key(*n))
        .collect();
    undocumented.sort_unstable();
    assert!(
        undocumented.is_empty(),
        "Function rows in model::builtins with no perlfunc doc entry: {undocumented:?}",
    );
}

/// perlfunc says, in so many words, which builtins give something else
/// "in scalar context" than in a list; each such row states what it gives
/// as one value (`builtin_scalar_reads`), which the scalar operator reads.
///
/// `NOT_ITS_VALUE` is the closed set the phrase says nothing a column could
/// hold for: an argument's context (`print`, `sprintf`, `return`, `scalar`,
/// `eval`), the caller's (`wantarray`), or a value that turns on the call's
/// form (`delete` of one element gives it, of a slice the last; `select` of
/// four arguments a count, of one a handle). `endservent` is where the walker
/// files the shared `getpwnam`…`endservent` section, whose lookup rows state
/// their values.
#[test]
fn every_scalar_context_entry_states_its_one_value() {
    const NOT_ITS_VALUE: &[&str] = &["delete", "endservent", "eval", "print", "return", "scalar", "select", "sprintf", "wantarray"];
    let parsed = parse_bundled_perlfunc().expect("bundled POD parses");
    let says = |body: &str| body.split_whitespace().collect::<Vec<_>>().join(" ").to_lowercase().contains("scalar context");
    let mut missing: Vec<&str> = parsed
        .entries
        .iter()
        .filter(|(name, body)| says(body) && crate::model::builtins::builtin_kind(name) == Some(crate::model::builtins::BuiltinKind::Function))
        .map(|(name, _)| name.as_str())
        .filter(|n| crate::model::builtins::builtin_scalar_reads(n).is_none() && !NOT_ITS_VALUE.contains(n))
        .collect();
    missing.sort_unstable();
    assert!(missing.is_empty(), "perlfunc says these read otherwise as one value; give their rows a scalar column: {missing:?}");
}

#[test]
fn push_body_describes_array_append() {
    let parsed = parse_bundled_perlfunc().expect("bundled POD parses");
    let push = parsed.entries.get("push").expect("push entry");
    assert!(
        push.to_lowercase().contains("array"),
        "push body should mention `array`, got: {push}"
    );
}
