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

#[test]
fn push_body_describes_array_append() {
    let parsed = parse_bundled_perlfunc().expect("bundled POD parses");
    let push = parsed.entries.get("push").expect("push entry");
    assert!(
        push.to_lowercase().contains("array"),
        "push body should mention `array`, got: {push}"
    );
}

/// Each syntax topic reads its section from its page, footed with the
/// page and the perl; a page the perl does not ship leaves its topics out.
#[test]
fn syntax_sections_come_from_their_pages() {
    use crate::model::builtins::SyntaxTopic as T;
    let read = |page: &str| match page {
        "perlsyn" => Some("=head2 Compound Statements\n\nBlocks.\n\n=head2 Statement Modifiers\n\nAfter.\n".to_string()),
        _ => None,
    };
    let sections = syntax_sections_from(read, "5.40.0");
    let compound = sections.get(&T::CompoundStatement).expect("perlsyn section");
    assert!(compound.starts_with("### Compound Statements"), "{compound}");
    assert!(compound.contains("Blocks.") && compound.ends_with("*from perlsyn.pod (perl 5.40.0)*"), "{compound}");
    assert!(sections.get(&T::StatementModifier).is_some_and(|m| m.contains("After.")));
    assert!(!sections.contains_key(&T::IoOperator), "perlop is not shipped here");
}

/// `model::builtins::PERL_VARIABLES` against the vendored `perlvar.pod`:
/// every variable perlvar documents outside its deprecated and removed
/// section is a row, unless it is an English.pm alias (an alphabetic name
/// that shares its `=item` group with a punctuation one: `$ARG` with `$_`);
/// every row is one perlvar documents (the captures `$1`..`$9` under its
/// `$<digits>` item); and each row's home is what `is_forced_into_main`
/// answers, whose identifiers are perlvar's own list.
#[test]
fn perlvar_variables_are_the_builtin_tables() {
    use crate::model::builtins::{is_forced_into_main, VariableHome, FORCED_INTO_MAIN, PERL_VARIABLES};
    const PERLVAR: &str = include_str!("../../vendored/perlvar.pod");
    let live = &PERLVAR[..PERLVAR.find("=head2 Deprecated and removed variables").expect("perlvar has the section")];

    // `=item` groups: consecutive items with no text between them.
    let mut groups: Vec<Vec<&str>> = Vec::new();
    let mut open = false;
    for line in live.lines() {
        if let Some(item) = line.strip_prefix("=item ") {
            let name = item.split_whitespace().next().unwrap_or("");
            if !open {
                groups.push(Vec::new());
            }
            groups.last_mut().unwrap().push(name);
            open = true;
        } else if !line.trim().is_empty() && !line.starts_with("X<") {
            open = false;
        }
    }
    let is_variable = |n: &str| n.chars().next().is_some_and(|c| matches!(c, '$' | '@' | '%')) && n.len() > 1;
    let alphabetic = |n: &str| n[1..].chars().next().is_some_and(|c| c.is_ascii_alphabetic());
    let rows: Vec<&str> = PERL_VARIABLES.iter().map(|(n, _)| *n).collect();

    let mut missing = Vec::new();
    let mut documented = std::collections::HashSet::new();
    for group in &groups {
        let has_punctuation = group.iter().any(|n| is_variable(n) && !alphabetic(n));
        for &name in group.iter().filter(|n| is_variable(n)) {
            documented.insert(name);
            if alphabetic(name) && has_punctuation {
                continue; // an English.pm alias
            }
            if name != "$<I<digits>>" && !rows.contains(&name) {
                missing.push(name);
            }
        }
    }
    assert!(missing.is_empty(), "perlvar variables missing from PERL_VARIABLES: {missing:?}");

    let captures = ["$1", "$2", "$3", "$4", "$5", "$6", "$7", "$8", "$9"];
    let undocumented: Vec<&str> =
        rows.iter().copied().filter(|n| !documented.contains(n) && !captures.contains(n)).collect();
    assert!(undocumented.is_empty(), "PERL_VARIABLES rows perlvar does not document: {undocumented:?}");

    let misplaced: Vec<&str> = PERL_VARIABLES
        .iter()
        .filter(|(n, home)| is_forced_into_main(n) != (*home == VariableHome::Main))
        .map(|(n, _)| *n)
        .collect();
    assert!(misplaced.is_empty(), "rows whose home disagrees with is_forced_into_main: {misplaced:?}");

    // perlvar lists the identifiers besides punctuation and digits in one
    // verbatim block after "exempt in these ways:".
    let note = &PERLVAR[PERLVAR.find("exempt in these ways:").expect("perlvar's note")..];
    let block = &note[note.find("\n\n").unwrap() + 2..];
    let block = &block[..block.find("\n\n").unwrap()];
    let mut listed: Vec<&str> = block.split_whitespace().collect();
    let mut ours = FORCED_INTO_MAIN.to_vec();
    listed.sort_unstable();
    ours.sort_unstable();
    assert_eq!(ours, listed, "FORCED_INTO_MAIN is perlvar's list");
}
