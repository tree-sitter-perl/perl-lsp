use super::*;

/// perlfunc writes each way to call a builtin as an item of its own and the
/// text once, under the last of them: every name above it has that text.
#[test]
fn a_builtin_written_several_ways_keeps_its_text() {
    let parsed = parse_bundled_perlfunc().expect("bundled POD parses");
    let says = |name: &str, text: &str| assert!(parsed.entries[name].contains(text), "{name}: {}", parsed.entries[name]);
    says("substr", "Extracts a substring out of EXPR");
    says("open", "Associates an internal FILEHANDLE with the external file");
    says("lc", "Returns a lowercased version of EXPR");
}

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
    let rows: Vec<&str> = PERL_VARIABLES.iter().map(|(n, ..)| *n).collect();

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
        .filter(|(n, home, _)| is_forced_into_main(n) != (*home == VariableHome::Main))
        .map(|(n, ..)| *n)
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

/// `model::builtins::BUILTIN_NAMESPACE_FUNCTIONS` against the vendored
/// `builtin.pod` (perl5's `lib/builtin.pm`): one `=head2` per function under
/// its `=head1 FUNCTIONS`, in the order it documents them.
#[test]
fn builtin_pod_functions_are_the_builtin_namespace() {
    const BUILTIN: &str = include_str!("../../vendored/builtin.pod");
    let functions = &BUILTIN[BUILTIN.find("\n=head1 FUNCTIONS\n").expect("builtin.pod has FUNCTIONS")..];
    let functions = &functions[..functions[1..].find("\n=head1 ").map_or(functions.len(), |end| end + 1)];
    let documented: Vec<&str> = functions
        .lines()
        .filter_map(|line| line.strip_prefix("=head2 "))
        .map(str::trim)
        .collect();
    assert_eq!(
        crate::model::builtins::BUILTIN_NAMESPACE_FUNCTIONS,
        documented.as_slice(),
        "BUILTIN_NAMESPACE_FUNCTIONS is builtin.pod's function list",
    );
}

/// `model::builtins`' pragma words against the vendored PODs that document
/// them: `feature.pod`'s `=head2 The '...' feature` sections but those of a
/// feature it calls unavailable, and its bundles; `warnings.pod`'s category
/// hierarchy; `strict.pod`'s `=item C<strict ...>`; `experimental.pod`'s
/// `=item * C<...>` but those it says a perl removed.
#[test]
fn pragma_words_are_the_documented_ones() {
    use crate::model::builtins::pragma_words;
    fn sorted<'a>(words: impl AsRef<[&'a str]>) -> Vec<&'a str> {
        let mut words = words.as_ref().to_vec();
        words.sort_unstable();
        words.dedup();
        words
    }

    const FEATURE: &str = include_str!("../../vendored/feature.pod");
    let mut features = Vec::new();
    for section in FEATURE.split("\n=head2 The ").skip(1) {
        let (title, body) = section.split_once('\n').unwrap();
        if !body.split("\n=head").next().unwrap().contains("unavailable since") {
            features.extend(title.split('\'').skip(1).step_by(2));
        }
    }
    let bundles = &FEATURE[FEATURE.find("\n=head1 FEATURE BUNDLES").expect("feature.pod lists its bundles")..];
    features.extend(bundles.lines().filter_map(|l| l.strip_prefix("  :")?.split_whitespace().next()).map(|name| {
        let at = bundles.find(&format!("  :{name}")).unwrap() + 2;
        &bundles[at..at + 1 + name.len()]
    }));
    assert_eq!(sorted(pragma_words("feature")), sorted(features), "feature.pod's features and bundles");

    const WARNINGS: &str = include_str!("../../vendored/warnings.pod");
    let hierarchy = &WARNINGS[WARNINGS.find("The current hierarchy is:").expect("warnings.pod has the hierarchy")..];
    let mut categories = vec!["all"];
    categories.extend(
        hierarchy
            .lines()
            .skip(2)
            .take_while(|l| l.is_empty() || l.starts_with(' '))
            .filter_map(|l| l.split_once("+- ")?.1.split_whitespace().next()),
    );
    assert_eq!(sorted(pragma_words("warnings")), sorted(categories), "warnings.pod's hierarchy");

    const STRICT: &str = include_str!("../../vendored/strict.pod");
    let kinds: Vec<&str> = STRICT.lines().filter_map(|l| l.strip_prefix("=item C<strict ")?.strip_suffix('>')).collect();
    assert_eq!(sorted(pragma_words("strict")), sorted(kinds), "strict.pod's strictures");

    const EXPERIMENTAL: &str = include_str!("../../vendored/experimental.pod");
    let listed = EXPERIMENTAL.split("\n=item * C<").skip(1).filter_map(|item| {
        let (name, body) = item.split_once('>')?;
        let body = body.split("\n=").next()?;
        (!body.contains("removed in perl")).then_some(name)
    });
    assert_eq!(
        sorted(pragma_words("experimental")),
        sorted(listed.collect::<Vec<_>>()),
        "experimental.pod's features"
    );
}

/// `model::builtins::PERL_VERSIONS` are the perls `feature.pod` names a
/// bundle for, and `POD_COMMANDS` the commands `perlpod.pod` describes.
#[test]
fn versions_and_pod_commands_are_the_documented_ones() {
    use crate::model::builtins::{PERL_VERSIONS, POD_COMMANDS};
    const FEATURE: &str = include_str!("../../vendored/feature.pod");
    let bundles = &FEATURE[FEATURE.find("\n=head1 FEATURE BUNDLES").expect("feature.pod lists its bundles")..];
    let versions: Vec<String> = bundles
        .lines()
        .filter_map(|l| l.strip_prefix("  :5.")?.split_whitespace().next())
        .map(|minor| format!("v5.{minor}"))
        .collect();
    assert_eq!(PERL_VERSIONS, versions, "feature.pod's version bundles");

    const PERLPOD: &str = include_str!("../../vendored/perlpod.pod");
    let mut commands: Vec<&str> = PERLPOD
        .lines()
        .filter_map(|l| l.strip_prefix("=item C<=")?.split([' ', '>']).next())
        .collect();
    let mut ours: Vec<&str> = POD_COMMANDS.iter().map(|c| c.trim_start_matches('=')).collect();
    commands.sort_unstable();
    ours.sort_unstable();
    assert_eq!(ours, commands, "perlpod.pod's commands");
}

/// Each way to call `name`, as `LEAD | FIRST, SECOND, REST...`.
fn forms(name: &str) -> Vec<String> {
    let usage = builtin_usage(name).expect("a builtin perlfunc has");
    let form = |f: &BuiltinForm| {
        let shown: Vec<String> =
            f.params.iter().map(|p| format!("{}{}", p.name, if p.pass.is_rest() { "..." } else { "" })).collect();
        match shown.split_first() {
            Some((lead, rest)) if f.leads => format!("{lead} | {}", rest.join(", ")),
            _ => shown.join(", "),
        }
    };
    usage.forms.iter().map(form).collect()
}

/// A form is one of perlfunc's own lines; one that only leaves the last
/// arguments of another off says nothing more.
#[test]
fn a_builtins_forms_are_perlfuncs_lines() {
    assert_eq!(forms("substr"), ["EXPR, OFFSET, LENGTH, REPLACEMENT"]);
    assert_eq!(forms("push"), ["ARRAY, LIST..."]);
    assert_eq!(forms("chomp"), ["VARIABLE", "LIST..."]);
    assert_eq!(forms("printf"), ["FILEHANDLE | FORMAT, LIST...", "FORMAT, LIST..."]);
    assert_eq!(forms("map"), ["BLOCK | LIST...", "EXPR, LIST..."]);
    assert_eq!(forms("select"), ["FILEHANDLE", "RBITS, WBITS, EBITS, TIMEOUT"]);
    assert_eq!(forms("time"), [""]);
    assert_eq!(builtin_usage("substr").unwrap().summary, "get or alter a portion of a string");
}

/// Every function the language owns can be called some way, and says what
/// it does.
#[test]
fn every_builtin_function_has_a_usage() {
    let missing: Vec<&str> = crate::model::builtins::builtin_functions()
        .filter(|n| builtin_usage(n).is_none_or(|u| u.forms.is_empty() || u.summary.is_empty()))
        .collect();
    assert_eq!(missing, [""; 0]);
}
