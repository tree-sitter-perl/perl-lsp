//! External-behavior pins for residual Part 5c — parametric types
//! over DBIC ResultSet shapes. Tests use `find_definition` /
//! `crate::index::resolve::refs_to` only, so they're agnostic to the
//! internal encoding of the parametric type (single `type_arg:
//! String` vs `type_args: Vec<String>` vs nested `TypeArg` enum).
//! Pins the external surface; encoding is settled separately.
//!
//! ALL TESTS IN THIS FILE FAIL TODAY — they're TDD pins for the
//! Part 5c implementation. See `docs/prompt-type-inference-residual.md`
//! Part 5c for the spec.

use super::*;
use std::path::PathBuf;
use std::sync::Arc;
use tree_sitter::{Parser, Point, Tree};

use crate::model::file_analysis::ParametricType;
use crate::index::open_docs::{FileKey, OpenDocs};
use crate::index::module_index::ModuleIndex;
use crate::index::resolve::{refs_to, RoleMask, TargetKind, TargetRef};

fn parse(source: &str) -> FileAnalysis {
    let mut parser = Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    crate::build::builder::build(&tree, source.as_bytes())
}

/// Parse + build, returning both the FA and the tree. The
/// hash-key-arg consumer in `find_definition` needs the tree to
/// know cursor-on-key vs cursor-on-method, so most tests here
/// thread it through.
fn parse_with_tree(source: &str) -> (FileAnalysis, Tree) {
    let mut parser = Parser::new();
    parser
        .set_language(&ts_parser_perl::LANGUAGE.into())
        .unwrap();
    let tree = parser.parse(source, None).unwrap();
    let fa = crate::build::builder::build(&tree, source.as_bytes());
    (fa, tree)
}

/// Locate `needle` in `source` and return a Point at the FIRST
/// character past its start (so a needle of `"name =>"` lands the
/// cursor on the `n` of `name`). Panics on miss — fixtures are
/// small enough that ambiguity is a test bug.
fn point_at(source: &str, needle: &str) -> Point {
    let byte = source
        .find(needle)
        .unwrap_or_else(|| panic!("needle {:?} not in source:\n{}", needle, source));
    let row = source[..byte].matches('\n').count();
    let col = byte - source[..byte].rfind('\n').map(|i| i + 1).unwrap_or(0);
    Point::new(row, col)
}

/// Schema::Result::Users with two columns. Reused across most of
/// the fixtures so the line numbers stay stable.
const USERS_RESULT: &str = "package Schema::Result::Users;
use base 'DBIx::Class::Core';
__PACKAGE__->add_columns(
    name  => { data_type => 'varchar' },
    email => { data_type => 'varchar' },
);
1;
";

// Row indices of column defs in USERS_RESULT (0-indexed):
//   row 3: `    name  => { ... }`
//   row 4: `    email => { ... }`
const NAME_COL_DEF_ROW: usize = 3;
const EMAIL_COL_DEF_ROW: usize = 4;

/// **Internal-shape pin (encoding direction).** The
/// `recv->resultset('Foo')` call's bag-resolved type is exactly
/// `Parametric(ResultSet { base: "DBIx::Class::ResultSet",
/// row: "Foo" })`. Pins:
///   - `ResultSet` is the variant (not generic
///     `Parametric { base, type_args }`).
///   - `base` carries the resolved resultset class.
///   - `row` carries the row class.
///
/// This pin is what makes `RowOf<ResultSet { row, .. }>` valid
/// when it lands. A refactor that flips the encoding to a single-
/// class shape (`ResultSet(String)` for either dispatch class OR
/// row class) would silently break the projection — this test
/// would catch it before any user-visible behavior shifts.
///
/// External-behavior tests (find_definition, refs_to) won't
/// catch encoding regressions of this kind because they only
/// see the projection's output, not the structure underneath.
#[test]
fn parametric_resultset_carries_base_and_row() {
    let src = "
package main;
my $schema;
$schema->resultset('Schema::Result::Users');
";
    let fa = parse(src);

    // Find the resultset MethodCall ref.
    let rs_idx = fa
        .refs
        .iter()
        .position(|r| {
            matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "resultset"
        })
        .expect("resultset MethodCall ref");

    let ty = fa
        .call_value_type(rs_idx, None)
        .expect("resultset's return type is bag-resolvable");

    match ty {
        InferredType::Parametric(ParametricType::ResultSet { base, row }) => {
            assert_eq!(base, "DBIx::Class::ResultSet");
            assert_eq!(row.class(), Some("Schema::Result::Users"));
        }
        other => panic!(
            "expected `Parametric(ResultSet {{ base, row }})`; got {:?}",
            other
        ),
    }
}

/// (a) **Happy path**. `$schema->resultset('Users')->search({ name => 'X' })`
/// — cursor on `name` in the search args lands on the `name`
/// column def synthesized by `add_columns`.
#[test]
fn goto_def_through_resultset_chain() {
    let src = format!(
        "{}
package main;
my $schema;
$schema->resultset('Schema::Result::Users')->search({{ name => 'X' }});
",
        USERS_RESULT,
    );
    let (fa, _tree) = parse_with_tree(&src);
    // Cursor on `name` in the search-arg hash. Pin column-def row
    // by name (hardcoded line numbers rot when fixtures shift).
    let pt = point_at(&src, "name => 'X'");
    let def = fa.find_definition(pt, None);
    assert_eq!(
        def.map(|s| s.start.row),
        Some(NAME_COL_DEF_ROW),
        "cursor on `name` in $$schema->resultset('Users')->search({{ name => ... }}) \
         should land on the `name` column def in add_columns",
    );
}

/// (b) **Variable rebound**. `my $rs = $schema->resultset('Users');
/// $rs->search({ name => ... })` — the parametric type flows
/// through the variable assignment.
#[test]
fn goto_def_via_rebound_resultset_variable() {
    let src = format!(
        "{}
package main;
my $schema;
my $rs = $schema->resultset('Schema::Result::Users');
$rs->search({{ email => 'x@y' }});
",
        USERS_RESULT,
    );
    let (fa, _tree) = parse_with_tree(&src);
    let pt = point_at(&src, "email => 'x@y'");
    let def = fa.find_definition(pt, None);
    assert_eq!(
        def.map(|s| s.start.row),
        Some(EMAIL_COL_DEF_ROW),
        "the parametric type must thread through `my $$rs = …->resultset(…)`; \
         got def: {:?}",
        def,
    );
}

/// (c) **Chained search**. `$rs->search({...})->search({ name => ... })`
/// — search-family methods preserve the parametric type, so each
/// hop's hash-key completion still resolves against the row class. The
/// arms DBIC's plugin states live where `DBIx::Class::ResultSet` does, so
/// the chain reads through an index of DBIC stubs.
#[test]
fn goto_def_through_chained_search() {
    let src = format!(
        "{}
package main;
my $schema;
$schema->resultset('Schema::Result::Users')->search({{ name => 'A' }})->search({{ email => 'B' }});
",
        USERS_RESULT,
    );
    let (fa, _tree) = parse_with_tree(&src);
    let idx = crate::index::module_index::stub_index::with_dbic_stubs();
    let pt = point_at(&src, "email => 'B'");
    let def = fa.find_definition(pt, Some(&idx));
    assert_eq!(
        def.map(|s| s.start.row),
        Some(EMAIL_COL_DEF_ROW),
        "chained search must keep the parametric type — `email` on the second \
         hop must still resolve against Users",
    );
}

/// (d) **`find` shape**. `$rs->find({ id => 1 })` — `find` is in
/// the search family per the spec; same column resolution as
/// search.
#[test]
fn goto_def_through_find() {
    let src = format!(
        "{}
package main;
my $schema;
$schema->resultset('Schema::Result::Users')->find({{ name => 'X' }});
",
        USERS_RESULT,
    );
    let (fa, _tree) = parse_with_tree(&src);
    let pt = point_at(&src, "name => 'X'");
    let def = fa.find_definition(pt, None);
    assert_eq!(
        def.map(|s| s.start.row),
        Some(NAME_COL_DEF_ROW),
        "`->find` must thread the parametric type the same way `->search` does",
    );
}

/// A SUPER-qualified search still claims its hash-key args on the
/// receiver's VALUE: `$rs->SUPER::search({ name => ... })` starts
/// method lookup at the writing package's parents, but the receiver is
/// still the resultset — so the `name` key gets the row-class owner
/// exactly like the bare `->search` spelling. Pins the invocant
/// ladder's two projections: `method_call_invocant_type` is
/// token-blind (the Parametric flavor survives a `SUPER::` qualifier,
/// and the column-keyed verb is asked by its bare name), while
/// the dispatch projection honors the token (no resolvable parent here
/// → honest None, never the receiver's own class).
#[test]
fn super_qualified_search_still_fills_hash_key_owner() {
    let src = format!(
        "{}
package main;
my $schema;
my $rs = $schema->resultset('Schema::Result::Users');
$rs->SUPER::search({{ name => 'X' }});
",
        USERS_RESULT,
    );
    let (fa, _tree) = parse_with_tree(&src);
    let key = point_at(&src, "name => 'X'");
    let r = fa.ref_at(key).expect("name key ref");
    let owner = fa.key_owner(r, None).single().cloned();
    assert!(
        matches!(
            &owner,
            Some(crate::model::file_analysis::HashKeyOwner::Bridged { class })
                if class == "Schema::Result::Users"
        ),
        "SUPER::search's hash-key arg must carry the row-class Bridged owner; got {owner:?}",
    );
    let def = fa.find_definition(key, None);
    assert_eq!(
        def.map(|s| s.start.row),
        Some(NAME_COL_DEF_ROW),
        "`name` in SUPER::search args must land on the column def like the bare spelling",
    );
    // Dispatch stays token-aware: `main` has no resolvable parents, so
    // the SUPER call's dispatch class is an honest miss.
    let super_ref = fa
        .refs
        .iter()
        .find(|r| r.target_name == "SUPER::search")
        .expect("SUPER::search MethodCall ref");
    assert_eq!(fa.receiver_classes(super_ref, None, ReceiverPolicy::Navigate).single().map(str::to_string), None);
}

/// (e) **Receiver dispatch unchanged**. `$rs->all()` and
/// `$rs->count()` are ResultSet methods; the parametric type must
/// NOT make them resolve against the row class. We don't define
/// `all` or `count` anywhere in the fixture, so a regression
/// (where Parametric pretends to be the row class for *every*
/// purpose) would surface as goto-def landing on… nothing on the
/// row class either, but the failure mode we want to pin is "does
/// not hallucinate". Easiest pin: assert that goto-def on `all`
/// returns None — neither the row class nor anything else has an
/// `all` method.
#[test]
fn receiver_method_dispatch_not_redirected_to_row_class() {
    let src = format!(
        "{}
package main;
my $schema;
$schema->resultset('Schema::Result::Users')->all();
",
        USERS_RESULT,
    );
    let (fa, _tree) = parse_with_tree(&src);
    let pt = point_at(&src, "all()");
    let def = fa.find_definition(pt, None);
    // Either None (no DBIx::Class::ResultSet stub in fixture) or a
    // span pointing into a ResultSet class — but NEVER a span on
    // the Users row-class file. The negative pin is "doesn't
    // resolve to a row-class method," because that's the failure
    // mode a too-aggressive parametric redirect would produce.
    if let Some(span) = def {
        assert!(
            span.start.row > EMAIL_COL_DEF_ROW + 1,
            "`->all()` must not resolve to a position inside the Users \
             row-class definition. got span at row {}",
            span.start.row,
        );
    }
}

/// (f) **Wrong-column negative**. `$rs->search({ not_a_column => 1 })`
/// — the type_arg is honored, so unknown keys don't resolve to
/// some random matching column elsewhere in the workspace.
#[test]
fn goto_def_for_unknown_column_returns_nothing() {
    let src = format!(
        "{}
package main;
my $schema;
$schema->resultset('Schema::Result::Users')->search({{ definitely_not_a_column => 1 }});
",
        USERS_RESULT,
    );
    let (fa, _tree) = parse_with_tree(&src);
    let pt = point_at(&src, "definitely_not_a_column");
    let def = fa.find_definition(pt, None);
    assert!(
        def.is_none(),
        "unknown column must not resolve to anything; got: {:?}",
        def,
    );
}

/// (g) **Cross-file**. Producer file defines `Schema::Result::Users`
/// with `add_columns`; consumer file does
/// `$schema->resultset('Schema::Result::Users')->search({ KEY })`.
/// The parametric type must compose through cross-file enrichment
/// — the column def lives in the producer, the call site in the
/// consumer; refs_to(HashKeyOfBridged) finds the consumer's hash-key
/// access ref pointing at the producer's column def.
#[test]
fn cross_file_resultset_column_resolution() {
    let producer_src = USERS_RESULT;
    let consumer_src = "use Schema::Result::Users;
package main;
my $schema;
$schema->resultset('Schema::Result::Users')->search({ name => 'X' });
1;
";

    let producer_path = PathBuf::from("/tmp/parametric_users.pm");
    let consumer_path = PathBuf::from("/tmp/parametric_consumer.pm");

    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(producer_path.clone(), Arc::new(parse(producer_src)));

    let mut consumer_fa = parse(consumer_src);
    consumer_fa.enrich_imported_types_with_keys(Some(&idx));

    let store = OpenDocs::new();
    idx.insert_workspace_for_test(producer_path.clone(), parse(producer_src));
    idx.insert_workspace_for_test(consumer_path.clone(), consumer_fa);

    let target = TargetRef {
        names: crate::model::conventions::PERL_SPELLINGS,
        name: "name".to_string(),
        kind: TargetKind::HashKeyOfBridged("Schema::Result::Users".to_string()),
        method_classes: Default::default(), scope: crate::index::resolve::OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
    };
    let refs = refs_to(&store, Some(&idx), &target, RoleMask::WORKSPACE);
    let consumer_hit = refs
        .iter()
        .any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&consumer_path)));
    assert!(
        consumer_hit,
        "refs_to(HashKeyOfBridged(Schema::Result::Users), name) must include the \
         consumer's $$schema->resultset('…')->search({{ name => … }}) call site. \
         the parametric type must compose through cross-file enrichment. hits: {:?}",
        refs.iter().map(|r| (&r.key, r.span.start.row)).collect::<Vec<_>>(),
    );
    // Also: the producer's column def itself shows up (declaration entry).
    let producer_hit = refs
        .iter()
        .any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&producer_path)));
    assert!(
        producer_hit,
        "refs_to must include the producer's `name` column def. hits: {:?}",
        refs.iter().map(|r| (&r.key, r.span.start.row)).collect::<Vec<_>>(),
    );
}

/// (k) **Row-class method dispatch on `->find` result**.
/// `$schema->resultset('Users')->find($id)->name` — cursor on
/// `name` resolves to the row-class column accessor. The
/// idiomatic DBIC pattern (`$row->{name}` works only via
/// `DBIx::Class::ResultClass::HashRefInflator` which we don't
/// support; method-call access via the synthesized accessor is
/// the supported path).
///
/// Status: red-pin. Requires per-method return-type projection:
///   * `->search` / `->search_rs` preserve `Parametric{B, [T]}`
///   * `->find` / `->first` / `->single` / `->next` / `->create`
///     project to `ClassName(T)` (return a single row, not a
///     resultset)
///
/// Today the builder doesn't model either projection — `find`
/// resolves to the cross-file `ResultSet::find` return type,
/// which is unknown without a stub. Queued with the
/// DBIC-as-plugin work; the per-method projection rules belong
/// to the plugin's parametric-semantics declaration (see
/// `docs/prompt-dbic-as-plugin.md` + `docs/adr/parametric-types.md`).
#[test]
fn method_dispatch_through_find_resolves_to_row_class() {
    let src = format!(
        "{}
package main;
my $schema;
my $name = $schema->resultset('Schema::Result::Users')->find(1)->name;
",
        USERS_RESULT,
    );
    let (fa, _tree) = parse_with_tree(&src);
    // Cursor on `name` in `->name` (the trailing method call).
    let pt = point_at(&src, "->name");
    let pt = Point::new(pt.row, pt.column + 2);
    let def = fa.find_definition(pt, None);
    assert_eq!(
        def.map(|s| s.start.row),
        Some(NAME_COL_DEF_ROW),
        "$$row->name where $$row = $$rs->find(...) must dispatch \
         against the row class. Requires `find` to project \
         Parametric{{ResultSet, [Users]}} → ClassName(Users) at \
         the return-type. got: {:?}",
        def,
    );
}

/// NAV chained-return edge: the `$rs->find(1)->name` dispatch must
/// resolve through a REAL stamped `resolved_method_target` edge — not
/// the deleted same-name fallback. The receiver of `->name` is the
/// `find` method call (a chained method return, not a variable);
/// `resolve_receiver` resolves it via `expr_type_at_span`
/// (RowOf projection over the parametric `find` receiver) and freezes a
/// `Local` edge to the Row accessor. Pins that the edge is present so
/// the fallback's removal is provably safe; goto-def + references both
/// ride the edge.
#[test]
fn chained_method_return_dispatch_resolves_to_the_row_accessor() {
    let src = format!(
        "{}
package main;
my $schema;
my $name = $schema->resultset('Schema::Result::Users')->find(1)->name;
",
        USERS_RESULT,
    );
    let (fa, _tree) = parse_with_tree(&src);
    // The trailing `->name` MethodCall resolves to the Row accessor (the
    // load-bearing fact, not just the goto-def output).
    let name_ref = fa
        .refs
        .iter()
        .find(|r| matches!(&r.kind, RefKind::MethodCall { invocant, .. }
            if *invocant == crate::model::conventions::Invocant::Expr)
            && r.target_name == "name")
        .expect("trailing ->name MethodCall ref");
    assert!(
        matches!(
            &fa.member_target(name_ref, None),
            Some(crate::model::file_analysis::MethodTarget::Local { invocant_class, .. })
                if invocant_class == "Schema::Result::Users"
        ),
        "chained `$$rs->find(1)->name` must resolve to the Row accessor \
         (class Schema::Result::Users), not a same-name fallback. \
         got: {:?}",
        fa.member_target(name_ref, None),
    );

    // References for the Row's `name` method must include the chained
    // call site: it resolves the same way goto-def does.
    let store = OpenDocs::new();
    let idx = crate::index::module_index::ModuleIndex::new_for_test();
    idx.insert_workspace_for_test(PathBuf::from("/tmp/nav_chained_return.pm"), fa);
    let refs = refs_to(
        &store,
        Some(&idx),
        &TargetRef {
            names: crate::model::conventions::PERL_SPELLINGS,
            name: "name".to_string(),
            kind: TargetKind::Method {
                class: "Schema::Result::Users".to_string(),
            },
            method_classes: Default::default(), scope: crate::index::resolve::OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
        },
        RoleMask::EDITABLE,
    );
    let call_row = point_at(&src, "->name").row;
    assert!(
        refs.iter().any(|r| r.span.start.row == call_row),
        "references for the Row `name` method must include the chained \
         `->name` call site (row {call_row}). got: {:?}",
        refs.iter().map(|r| r.span.start.row).collect::<Vec<_>>(),
    );
}

/// (j) **Custom ResultSet method discovery**. `$schema->resultset('Users')`
/// should offer methods defined on the `*::ResultSet::Users`
/// class (a custom resultset that inherits from
/// `DBIx::Class::ResultSet` and adds project-specific helpers like
/// `admins`, `recently_active`, etc.). Today the Parametric base
/// is hard-coded to `DBIx::Class::ResultSet`, so custom methods
/// don't resolve — pinned as a sanity test the user will
/// definitely notice when it changes. Expected to FAIL until
/// resultset_class discovery lands (a follow-up phase). Documented
/// so the gap is visible in the test list, not invisible in the
/// roadmap.
#[test]
fn goto_def_offers_custom_resultset_method() {
    let src = r#"
package Schema::Result::Users;
use base 'DBIx::Class::Core';
__PACKAGE__->add_columns(
    name  => { data_type => 'varchar' },
);

package Schema::ResultSet::Users;
use base 'DBIx::Class::ResultSet';
sub admins { my $self = shift; $self->search({ is_admin => 1 }) }

package main;
my $schema;
$schema->resultset('Schema::Result::Users')->admins;
"#;
    let (fa, _tree) = parse_with_tree(src);
    let pt = point_at(src, "->admins");
    // Cursor lands on `-` before `admins`; bump past `->` to `a`.
    let pt = Point::new(pt.row, pt.column + 2);
    let def = fa.find_definition(pt, None);
    // The admins sub is in package Schema::ResultSet::Users,
    // declared on a single line. Goto-def should land on its
    // declaration row (the 8th line of the fixture, 0-indexed
    // accounting for the leading newline).
    assert!(
        def.is_some(),
        "$$schema->resultset('Users')->admins must resolve to the \
         custom resultset_class's `admins` method. got: {:?}. \
         Requires discovering `*::ResultSet::Users` as the \
         Parametric base instead of hard-coding `DBIx::Class::ResultSet`.",
        def,
    );
}

/// (i) **Negative — wrong method name**. Only `resultset` (and
/// search-family follow-ups) carry the parametric type. A
/// same-shape method with a different name (`->frobnicate('Users')`)
/// must NOT silently emit a parametric witness, otherwise
/// completion for arbitrary method calls with string-literal
/// first args would fire false positives.
#[test]
fn unrelated_method_does_not_emit_parametric() {
    let src = format!(
        "{}
package main;
my $schema;
$schema->frobnicate('Schema::Result::Users')->search({{ name => 'X' }});
",
        USERS_RESULT,
    );
    let (fa, _tree) = parse_with_tree(&src);
    let pt = point_at(&src, "name => 'X'");
    let def = fa.find_definition(pt, None);
    // `frobnicate` is not `resultset` — no parametric witness
    // emitted. The chain hop's invocant is therefore unknown,
    // hash-key resolution has no class to look up, def returns
    // None.
    assert!(
        def.is_none(),
        "`frobnicate('Users')` must not be treated as resultset; \
         goto-def on the chained search arg should return None. got: {:?}",
        def,
    );
}

// ─────────────────────────────────────────────────────────────────
// Composition stress tests — verify the architecture pieces
// (const folding + Parametric emission + RowOf projection +
// Mojo helper synthesis + cross-file enrichment) compose without
// per-scenario seam fixes. Failures here mean a real
// architectural gap, not a missing test.
// ─────────────────────────────────────────────────────────────────

/// **Composition: const-folded resultset arg.**
/// `my $sner = 'Schema::Result::Sner'; $schema->resultset($sner)
/// ->search({ name => ... })` — column completion via a
/// resultset whose row class is named via a scalar constant
/// rather than a string literal. Exercises the const-folding
/// path in `extract_resultset_parametric`.
#[test]
fn const_folded_resultset_arg_resolves_columns() {
    let src = "
package Schema::Result::Sner;
use base 'DBIx::Class::Core';
__PACKAGE__->add_columns(
    name => { data_type => 'varchar' },
);

package main;
my $schema;
my $sner = 'Schema::Result::Sner';
$schema->resultset($sner)->search({ name => 'foo' });
";
    let (fa, _tree) = parse_with_tree(src);
    let pt = point_at(src, "name => 'foo'");
    let def = fa.find_definition(pt, None);
    assert!(
        def.is_some(),
        "const-folded `resultset($$sner)` must thread Parametric \
         through to column completion. got: {:?}",
        def,
    );
    // Row should be the `name => { data_type ... }` line in
    // Schema::Result::Sner (line 4).
    assert_eq!(def.unwrap().start.row, 4);
}

/// **Composition: const folding + RowOf + method dispatch.**
/// `my $row = $schema->resultset($sner)->find(1); $row->name`
/// — const fold gives Parametric; find projects through RowOf;
/// $row types as the row class; `->name` dispatches to the
/// column accessor. Tests that the projection composes through
/// const folding the same as it does through literal args.
#[test]
fn const_folded_resultset_find_to_row_method_dispatch() {
    let src = "
package Schema::Result::Sner;
use base 'DBIx::Class::Core';
__PACKAGE__->add_columns(
    name => { data_type => 'varchar' },
);

package main;
my $schema;
my $sner = 'Schema::Result::Sner';
my $row = $schema->resultset($sner)->find(1);
$row->name;
";
    let (fa, _tree) = parse_with_tree(src);
    let pt = point_at(src, "->name");
    let pt = Point::new(pt.row, pt.column + 2);
    let def = fa.find_definition(pt, None);
    assert!(
        def.is_some(),
        "const-fold + find→row composition must let `$$row->name` \
         resolve to the column accessor. got: {:?}",
        def,
    );
    assert_eq!(def.unwrap().start.row, 4);
}

/// **Composition: in-file Mojo helper returning Parametric.**
/// Single-file variant — helper synth + edge-back-pointer + body-
/// inferred Parametric return type compose during one builder
/// pass. The action's package inherits from Mojolicious::Controller
/// via `Mojo::Base`, so `visit_sub`'s `pkg_is_subclass` check
/// marks `$c = shift` as the invocant — `$c` types as the
/// controller class, method dispatch walks parents up to the
/// helper's bridged namespace.
#[test]
fn mojo_helper_returning_resultset_composes_in_file() {
    let src = "
package Schema::Result::Sner;
use base 'DBIx::Class::Core';
__PACKAGE__->add_columns(
    name => { data_type => 'varchar' },
);

package MyApp;
use Mojo::Base 'Mojolicious';
my $schema;
my $app;
$app->helper(sner_r => sub {
    my $sner = 'Schema::Result::Sner';
    return $schema->resultset($sner);
});

package MyApp::Controller::X;
use Mojo::Base 'Mojolicious::Controller';
sub action {
    my $c = shift;
    $c->sner_r->search({ name => 'foo' });
}
1;
";
    let (fa, _tree) = parse_with_tree(src);
    let pt = point_at(src, "name => 'foo'");
    let def = fa.find_definition(pt, None);
    assert!(
        def.is_some(),
        "in-file helper composition (helper synth + `callable` \
         + Parametric body inference + parent-chain dispatch + row-\
         class hash-key narrowing) must let `$$c->sner_r->search\
         ({{ name }})` resolve to Sner's column. got: {:?}",
        def,
    );
    assert_eq!(def.unwrap().start.row, 4);
}

/// **Composition: rebound coderef in helper arg slot.** Same end
/// result as `…composes_in_file` but the callback is bound to a
/// scalar first (`my $body = sub { … }; $app->helper(name =>
/// $body)`). The bag's `CodeRef.return_edge` has
/// to carry through the rebinding: the helper returns what calling
/// `$body`'s value returns (`callable`), read at query time.
#[test]
fn mojo_helper_returning_resultset_via_rebound_coderef_composes() {
    let src = "
package Schema::Result::Sner;
use base 'DBIx::Class::Core';
__PACKAGE__->add_columns(
    name => { data_type => 'varchar' },
);

package MyApp;
use Mojo::Base 'Mojolicious';
my $schema;
my $app;
my $body = sub {
    my $sner = 'Schema::Result::Sner';
    return $schema->resultset($sner);
};
$app->helper(sner_r => $body);

package MyApp::Controller::X;
use Mojo::Base 'Mojolicious::Controller';
sub action {
    my $c = shift;
    $c->sner_r->search({ name => 'foo' });
}
1;
";
    let (fa, _tree) = parse_with_tree(src);
    let pt = point_at(src, "name => 'foo'");
    let def = fa.find_definition(pt, None);
    assert!(
        def.is_some(),
        "rebound-coderef helper must compose the same as a literal \
         in-arg-slot helper: `my $$body = sub {{...}}; \
         $$app->helper(name => $$body)` should let \
         `$$c->sner_r->search({{ name }})` resolve to Sner's column. \
         got: {:?}",
        def,
    );
    assert_eq!(def.unwrap().start.row, 4);
}

/// A dotted helper runs its callback like a plain one, so its last segment
/// returns what the callback does.
#[test]
fn a_dotted_mojo_helper_returns_what_its_callback_does() {
    let src = "
package Schema::Result::Sner;
use base 'DBIx::Class::Core';
__PACKAGE__->add_columns(
    name => { data_type => 'varchar' },
);

package MyApp;
use Mojo::Base 'Mojolicious';
my $schema;
my $app;
$app->helper('db.sners' => sub {
    return $schema->resultset('Schema::Result::Sner');
});

package MyApp::Controller::X;
use Mojo::Base 'Mojolicious::Controller';
sub action {
    my $c = shift;
    $c->db->sners->search({ name => 'foo' });
}
1;
";
    let (fa, _tree) = parse_with_tree(src);
    let def = fa.find_definition(point_at(src, "name => 'foo'"), None).expect("the column");
    assert_eq!(def.start.row, 4);
}

/// **Composition: same as the in-file test, split across two
/// files.** Producer declares `Schema::Result::Sner` + the
/// `MyApp` helper; consumer is a Mojolicious::Controller subclass
/// using the helper. `refs_to(HashKeyOfBridged(Sner), name)` should
/// find the consumer's call site if cross-file enrichment carries
/// the Parametric all the way through.
#[test]
fn mojo_helper_returning_resultset_composes_cross_file() {
    let producer_src = "
package Schema::Result::Sner;
use base 'DBIx::Class::Core';
__PACKAGE__->add_columns(
    name => { data_type => 'varchar' },
);

package MyApp;
use Mojo::Base 'Mojolicious';
my $schema;
my $app;
$app->helper(sner_r => sub {
    my $sner = 'Schema::Result::Sner';
    return $schema->resultset($sner);
});
1;
";
    let consumer_src = "
package MyApp::Controller::X;
use Mojo::Base 'Mojolicious::Controller';
sub action {
    my $c = shift;
    $c->sner_r->search({ name => 'foo' });
}
1;
";
    let producer_path = PathBuf::from("/tmp/composition_producer.pm");
    let consumer_path = PathBuf::from("/tmp/composition_consumer.pm");

    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(producer_path.clone(), Arc::new(parse(producer_src)));

    let mut consumer_fa = parse(consumer_src);
    consumer_fa.enrich_imported_types_with_keys(Some(&idx));

    let store = OpenDocs::new();
    idx.insert_workspace_for_test(producer_path.clone(), parse(producer_src));
    idx.insert_workspace_for_test(consumer_path.clone(), consumer_fa);

    let target = TargetRef {
        names: crate::model::conventions::PERL_SPELLINGS,
        name: "name".to_string(),
        kind: TargetKind::HashKeyOfBridged("Schema::Result::Sner".to_string()),
        method_classes: Default::default(), scope: crate::index::resolve::OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
    };
    let refs = refs_to(&store, Some(&idx), &target, RoleMask::WORKSPACE);
    let consumer_hit = refs
        .iter()
        .any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&consumer_path)));
    assert!(
        consumer_hit,
        "Mojo helper returning Parametric ResultSet must compose \
         cross-file via the namespace bridge + edge-back-pointer + \
         enrichment. hits: {:?}",
        refs.iter().map(|r| (&r.key, r.span.start.row)).collect::<Vec<_>>(),
    );
}

/// **Composition: cross-file `\&Foo::bar` reference as helper
/// callback.** The helper plugin synthesizes a Method whose return
/// edges to `Member{package: "Producer", name: "build_rs"}`.
/// The bag's existing edge-chase resolves it through `module_index`
/// — no consumer-side branching on whether the named sub lives
/// in this file or another. If column-key resolution still works,
/// the whole `\&foo`-as-callable + cross-file return-type chase
/// composes end-to-end.
#[test]
fn mojo_helper_with_named_sub_reference_composes_cross_file() {
    let producer_src = "
package Schema::Result::Sner;
use base 'DBIx::Class::Core';
__PACKAGE__->add_columns(
    name => { data_type => 'varchar' },
);

package Producer;
my $schema;
sub build_rs {
    my $sner = 'Schema::Result::Sner';
    return $schema->resultset($sner);
}

package MyApp;
use Mojo::Base 'Mojolicious';
my $app;
$app->helper(sner_r => \\&Producer::build_rs);
1;
";
    let consumer_src = "
package MyApp::Controller::X;
use Mojo::Base 'Mojolicious::Controller';
sub action {
    my $c = shift;
    $c->sner_r->search({ name => 'foo' });
}
1;
";
    let producer_path = PathBuf::from("/tmp/named_ref_producer.pm");
    let consumer_path = PathBuf::from("/tmp/named_ref_consumer.pm");

    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(producer_path.clone(), Arc::new(parse(producer_src)));

    let mut consumer_fa = parse(consumer_src);
    consumer_fa.enrich_imported_types_with_keys(Some(&idx));

    let store = OpenDocs::new();
    idx.insert_workspace_for_test(producer_path.clone(), parse(producer_src));
    idx.insert_workspace_for_test(consumer_path.clone(), consumer_fa);

    let target = TargetRef {
        names: crate::model::conventions::PERL_SPELLINGS,
        name: "name".to_string(),
        kind: TargetKind::HashKeyOfBridged("Schema::Result::Sner".to_string()),
        method_classes: Default::default(), scope: crate::index::resolve::OverrideScope::Dispatch, def_paths: Default::default(), constructed_classes: Default::default(), main_of: None, bare_constant: false, member_kind: None,
    };
    let refs = refs_to(&store, Some(&idx), &target, RoleMask::WORKSPACE);
    let consumer_hit = refs
        .iter()
        .any(|r| matches!(&r.key, FileKey::Path(p) if *p == crate::util::canonical_path::CanonicalPath::resolve(&consumer_path)));
    assert!(
        consumer_hit,
        "Mojo helper with `\\&Foo::bar` named-sub reference must compose \
         cross-file: the helper's return edge points at \
         Member{{class: Producer, name: build_rs}}, the bag \
         chases that through module_index to find the row class, and \
         column-key resolution finds the call site. hits: {:?}",
        refs.iter().map(|r| (&r.key, r.span.start.row)).collect::<Vec<_>>(),
    );
}

/// **CROSS-FILE fluent accessor inherited from a CPAN parent.** This
/// is the real crm gap, not reproducible single-file: the fluent
/// `app` accessor lives on CPAN `Minion` (a *workspace/dependency*
/// module here), `GenericCo::Minion` inherits it, and the open file does
/// `my $minion = GenericCo::Minion->new->app($app)`. The `->app(...)` hop
/// must resolve the inherited fluent-writer return THROUGH the
/// cross-file parent so the chain keeps ClassName(GenericCo::Minion).
/// When this fails, `$minion` is untyped and the helper closure that
/// returns it produces no type, so `$c->minion->enqueue` never
/// dispatches.
#[test]
fn cross_file_inherited_fluent_chain_types_lexical() {
    let parent_src = "
package Minion;
use Mojo::Base 'Mojo::EventEmitter';
has app => sub { 1 }, weak => 1;
has 'backend';
sub enqueue { my $self = shift; return 1; }
1;
";
    let child_src = "
package GenericCo::Minion;
use Mojo::Base 'Minion';
sub class_for_task { my $self = shift; return 'X'; }
1;
";
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(
        PathBuf::from("/tmp/cf_minion.pm"),
        Arc::new(parse(parent_src)),
    );
    idx.register_workspace_module(
        PathBuf::from("/tmp/cf_clove_minion.pm"),
        Arc::new(parse(child_src)),
    );

    let consumer_src = "
package MyApp::Plugin;
use Mojo::Base 'Mojolicious::Plugin';
sub register {
    my ($self, $app) = @_;
    my $minion = GenericCo::Minion->new(Pg => 1)->app($app);
    my $after = 1;
}
1;
";
    let mut fa = parse(consumer_src);
    fa.enrich_imported_types_with_keys(Some(&idx));
    let pt = point_at(consumer_src, "$after");
    let minion_t = fa.inferred_type_via_bag_ctx("$minion", crate::model::witnesses::ReadPoint::position(pt), Some(&idx));
    assert_eq!(
        minion_t,
        Some(InferredType::ClassName(ObjectOf::exactly("GenericCo::Minion"))),
        "`my $$minion = GenericCo::Minion->new->app($$app)` must type $$minion as \
         GenericCo::Minion — the inherited fluent `app` writer (on the cross-file \
         parent Minion) returns the invocant class. got: {:?}",
        minion_t,
    );
}

/// In-file baseline for the cross-file pin above: a fluent Mojo::Base
/// `has` accessor called with an arg (`->configured(1)`) returns the
/// invocant class, so the chain `LocalThing->new->configured(1)` types
/// `$thing` as LocalThing.
#[test]
fn fluent_chain_lexical_is_typed() {
    let src = "
package LocalThing;
use Mojo::Base -base;
has 'configured';
sub greet { my $self = shift; return 'hi'; }

package Main;
my $thing = LocalThing->new->configured(1);
my $after = 1;
";
    let fa = parse(src);
    let pt = point_at(src, "$after");
    assert_eq!(
        fa.inferred_type_via_bag("$thing", pt),
        Some(InferredType::ClassName(ObjectOf::exactly("LocalThing"))),
        "`my $$thing = LocalThing->new->configured(1)` must type \
         $$thing as LocalThing — the fluent `has` accessor returns \
         ClassName(current_package). raw: {:?}",
        fa.inferred_type_via_bag("$thing", pt),
    );
}

/// **End-to-end: Mojo helper whose closure returns a closed-over
/// fluent-chain lexical.** This is the crm `minion` shape, made
/// self-contained: `my $thing = LocalThing->new->configure(...);
/// $app->helper(thing => sub {{ $thing }})`. A controller's
/// `$c->thing->greet` must reach `LocalThing::greet`. The helper's
/// synthesized Method edges to the anon-sub body; the body's last
/// (and only) expr is the closed-over `$thing`; so `$c->thing`
/// resolves to LocalThing and `->greet` goto-defs into it. The
/// load-bearing hop is the implicit-return Variable lookup
/// scope-walking OUT of the anon-sub body to the enclosing `my
/// $thing`.
#[test]
fn mojo_helper_returning_closed_over_lexical_composes() {
    let src = "
package LocalThing;
use Mojo::Base -base;
has 'configured';
sub greet { my $self = shift; return 'hi'; }

package MyApp;
use Mojo::Base 'Mojolicious';
my $app;
my $thing = LocalThing->new->configured(1);
$app->helper(thing => sub { $thing });

package MyApp::Controller::X;
use Mojo::Base 'Mojolicious::Controller';
sub action {
    my $c = shift;
    $c->thing->greet;
}
1;
";
    let (fa, _tree) = parse_with_tree(src);
    let pt = point_at(src, "greet;");
    let def = fa.find_definition(pt, None);
    assert!(
        def.is_some(),
        "`$$c->thing->greet` must resolve to LocalThing::greet — the \
         helper's closure returns the closed-over fluent-chain lexical \
         $$thing (typed LocalThing). got: {:?}",
        def,
    );
    // `greet` is declared on `sub greet` (row 4, 0-based).
    assert_eq!(def.unwrap().start.row, 4);
}

/// H7-8 probe: `->search({...})->first->col` — the RowOf projection
/// must compose on a fluent-verb result INLINE (no intermediate var).
#[test]
fn probe_inline_search_first_to_row_method() {
    let src = format!(
        "{}
package main;
my $schema;
my $n = $schema->resultset('Schema::Result::Users')->search({{ name => 'x' }})->first->name;
",
        USERS_RESULT,
    );
    let (mut fa, _tree) = parse_with_tree(&src);
    let idx = crate::index::module_index::stub_index::with_dbic_stubs();
    // An open document is enriched with the index its chain reads through.
    fa.enrich_imported_types_with_keys(Some(&idx));
    let pt = point_at(&src, "->name");
    let pt = Point::new(pt.row, pt.column + 2);
    let def = fa.find_definition(pt, Some(&idx));
    assert_eq!(
        def.map(|s| s.start.row),
        Some(NAME_COL_DEF_ROW),
        "inline search->first->name must dispatch against the row class. got: {:?}",
        def,
    );
}

/// H7-8 probe: `->create({...})->col` inline.
#[test]
fn probe_inline_create_to_row_method() {
    let src = format!(
        "{}
package main;
my $schema;
my $n = $schema->resultset('Schema::Result::Users')->create({{ name => 'x' }})->name;
",
        USERS_RESULT,
    );
    let (fa, _tree) = parse_with_tree(&src);
    let pt = point_at(&src, "->name");
    let pt = Point::new(pt.row, pt.column + 2);
    let def = fa.find_definition(pt, None);
    assert_eq!(
        def.map(|s| s.start.row),
        Some(NAME_COL_DEF_ROW),
        "inline create->name must dispatch against the row class. got: {:?}",
        def,
    );
}

/// H7-15: a DBIC source moniker (`Artist`) resolves cross-file to the FQ
/// result class (`MyApp::Schema::Result::Artist`) so method dispatch on a
/// projected row (`$schema->resultset('Artist')->first->cds`) reaches the
/// row class's synthesized relationship accessor.
#[test]
fn source_moniker_resolves_to_fq_result_class_cross_file() {
    let artist_src = "package MyApp::Schema::Result::Artist;
use base 'DBIx::Class::Core';
__PACKAGE__->add_columns(name => { data_type => 'varchar' });
__PACKAGE__->has_many(cds => 'MyApp::Schema::Result::CD');
1;
";
    let consumer_src = "package main;
my $schema;
my $x = $schema->resultset('Artist')->first->cds;
";
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(
        PathBuf::from("/tmp/h15_artist.pm"),
        Arc::new(parse(artist_src)),
    );
    let mut consumer = parse(consumer_src);
    consumer.enrich_imported_types_with_keys(Some(&idx));

    // The `->cds` MethodCall ref's invocant resolves to the FQ result class,
    // NOT the short moniker `Artist` (which names no class).
    let cds_ref = consumer
        .refs
        .iter()
        .find(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "cds")
        .expect("->cds ref");
    let cn = consumer.receiver_classes(cds_ref, Some(&idx), ReceiverPolicy::Navigate).single().map(str::to_string);
    assert_eq!(
        cn.as_deref(),
        Some("MyApp::Schema::Result::Artist"),
        "resultset('Artist')->first->cds must resolve the row invocant to the \
         FQ result class, got {:?}",
        cn,
    );
}

/// H7-15: a `__PACKAGE__->source_name('X')` override registers the moniker
/// `X` for a class whose basename differs — `resultset('SourceNameArtists')`
/// must find `...::ArtistSourceName`.
#[test]
fn source_name_override_resolves_moniker() {
    let src = "package MyApp::Schema::Result::ArtistSourceName;
use base 'DBIx::Class::Core';
__PACKAGE__->source_name('SourceNameArtists');
__PACKAGE__->add_columns(name => { data_type => 'varchar' });
__PACKAGE__->has_many(cds => 'MyApp::Schema::Result::CD');
1;
";
    let fa = parse(src);
    assert_eq!(
        fa.dbic_source_name.as_deref(),
        Some("SourceNameArtists"),
        "source_name('X') must be captured",
    );
    let consumer_src = "package main;
my $schema;
my $x = $schema->resultset('SourceNameArtists')->first->cds;
";
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(PathBuf::from("/tmp/h15_sn.pm"), Arc::new(parse(src)));
    let mut consumer = parse(consumer_src);
    consumer.enrich_imported_types_with_keys(Some(&idx));
    let cds_ref = consumer
        .refs
        .iter()
        .find(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "cds")
        .expect("->cds ref");
    let cn = consumer.receiver_classes(cds_ref, Some(&idx), ReceiverPolicy::Navigate).single().map(str::to_string);
    assert_eq!(
        cn.as_deref(),
        Some("MyApp::Schema::Result::ArtistSourceName"),
        "resultset('SourceNameArtists') must resolve via source_name to the \
         result class, got {:?}",
        cn,
    );
}

/// H7-8: list-context row extraction — `my ($a, $b) = $rs->search(...)` /
/// `->all` binds each scalar to the ROW class, so `$a->name` dispatches to
/// the column accessor.
#[test]
fn list_context_row_extraction_types_each_scalar() {
    let src = format!(
        "{}
package main;
my $schema;
my ($a, $b) = $schema->resultset('Schema::Result::Users')->search({{ name => 'x' }});
my $n = $a->name;
my ($c) = $schema->resultset('Schema::Result::Users')->all;
my $m = $c->name;
",
        USERS_RESULT,
    );
    let (mut fa, _tree) = parse_with_tree(&src);
    let idx = crate::index::module_index::stub_index::with_dbic_stubs();
    // An open document is enriched with the index its chain reads through.
    fa.enrich_imported_types_with_keys(Some(&idx));
    for needle in ["$a->name", "$c->name"] {
        let pt = point_at(&src, needle);
        let pt = Point::new(pt.row, pt.column + 4); // onto the method token
        let def = fa.find_definition(pt, Some(&idx));
        assert_eq!(
            def.map(|s| s.start.row),
            Some(NAME_COL_DEF_ROW),
            "{needle}: list-context row var must dispatch to the column accessor. got: {:?}",
            def,
        );
    }
}

// ---- Tier 1 nested-hashkey: direct `$row->{col}` deref ----

/// `$row->{name}` on a DBIC row does NOT resolve to the column: a column is a
/// `Bridged` key (accessor + condition-arg), not a hash slot — `$row->{name}`
/// is `undef` in real DBIC (columns live behind `_column_data`). So the deref
/// is a plain (unresolved) hash access; only `$row->name` reaches the column.
/// Guards against re-conflating the column with a literal instance hash key.
#[test]
fn row_hashref_deref_does_not_resolve_column() {
    let src = format!(
        "{}{}",
        USERS_RESULT,
        "package main;
my $rs = $schema->resultset('Schema::Result::Users');
my $row = $rs->find(1);
my $n = $row->{name};
"
    );
    let (fa, _tree) = parse_with_tree(&src);
    let key = point_at(&src, "name};");
    let def = fa.find_definition(key, None);
    assert!(
        def.is_none(),
        "$row->{{name}} is NOT the column (a column isn't a hash slot); got: {:?}",
        def,
    );
}

/// The negative space of tier 1: a key that isn't a column resolves to
/// nothing (no wrong-owner latch), and an untyped variable's deref keeps
/// its lexical grouping (plain `%config` hashes are untouched by the
/// post-fold owner upgrade).
#[test]
fn row_hashref_deref_negative_space() {
    let src = format!(
        "{}{}",
        USERS_RESULT,
        "package main;
my $rs = $schema->resultset('Schema::Result::Users');
my $row = $rs->find(1);
my $x = $row->{not_a_column};
my $plain = { adhoc => 1 };
my $y = $plain->{adhoc};
"
    );
    let (fa, _tree) = parse_with_tree(&src);
    let bad = point_at(&src, "not_a_column}");
    assert!(
        fa.find_definition(bad, None).is_none(),
        "non-column key stays unresolved",
    );
    // The plain hashref's key still resolves through its own literal
    // (Variable/Sub-owned path untouched by the upgrade).
    let adhoc = point_at(&src, "adhoc};");
    let r = fa.ref_at(adhoc).expect("adhoc key ref");
    assert!(
        !matches!(
            r.hash_key_owner(),
            Some(crate::model::file_analysis::HashKeyOwner::Class(_))
        ),
        "untyped hashref deref not promoted to a class owner: {:?}",
        r.hash_key_owner(),
    );
}

// ---- ParametricType::Instance (the template-instance flavor) ----
// Shape pins per the parametric-types ADR test discipline: one pin per
// load-bearing variant so a refactor to a single-class encoding can't
// silently drop the carried args (slice (c)'s substitution witness) or
// the exact-spelling dispatch key.

#[test]
fn instance_peel_carries_base_and_args() {
    use crate::model::file_analysis::InferredType;
    let p = ParametricType::instance_from_spelling("Box<Widget>").expect("peels");
    let ParametricType::Instance { ref base, ref args } = p else {
        panic!("expected Instance, got {p:?}");
    };
    assert_eq!(base, "Box");
    assert_eq!(args, &[InferredType::ClassName("Widget".into())]);
    // dispatch axis = the base; presentation keeps the args
    assert_eq!(p.class_name(), Some("Box"));
    assert_eq!(p.exact_spelling().as_deref(), Some("Box<Widget>"));
}

#[test]
fn instance_peel_recurses_and_canonicalizes() {
    use crate::model::file_analysis::InferredType;
    let p = ParametricType::instance_from_spelling(
        "std::map< std::string ,  Buf<unsigned long> >",
    )
    .expect("peels");
    // base keys unqualified (annot_type's last-`::`-segment discipline);
    // arg spellings stay verbatim, whitespace-canonical
    assert_eq!(p.class_name(), Some("map"));
    assert_eq!(
        p.exact_spelling().as_deref(),
        Some("map<std::string, Buf<unsigned long>>")
    );
    let ParametricType::Instance { ref args, .. } = p else { unreachable!() };
    assert!(
        matches!(&args[1], InferredType::Parametric(ParametricType::Instance { base, .. }) if base == "Buf"),
        "template-shaped arg recurses into its own Instance: {:?}",
        args[1],
    );
    // leaf args stay UNINTERPRETED spellings (`int` is not folded to
    // Numeric): substitution is the instantiation-typing slice's job, and
    // the exact-spelling dispatch key needs the source text back.
    let q = ParametricType::instance_from_spelling("vec<int>").unwrap();
    let ParametricType::Instance { ref args, .. } = q else { unreachable!() };
    assert_eq!(args, &[InferredType::ClassName("int".into())]);
}

#[test]
fn instance_peel_rejects_non_template_spellings() {
    for s in ["Widget", "unsigned long", "Box<", "Box<>", "a<b", "operator<<", "1<2>"] {
        assert!(
            ParametricType::instance_from_spelling(s).is_none(),
            "must not peel {s:?}",
        );
    }
}

#[test]
fn resultset_flavor_has_no_exact_spelling() {
    // The exact-spelling dispatch key is an Instance policy; ResultSet's
    // dual identity dispatches through `base` unconditionally.
    let p = ParametricType::ResultSet { base: "RS".into(), row: crate::model::file_analysis::RowSource::Class("Row".into()) };
    assert_eq!(p.exact_spelling(), None);
}

// ---- slice (c): pattern matching + substitution (Model layer) ----

#[test]
fn match_template_pattern_binds_scores_and_rejects() {
    use crate::model::file_analysis::{match_template_pattern, InferredType};
    let peel = |s: &str| ParametricType::instance_from_spelling(s).unwrap();
    let params = vec!["T".to_string()];

    // bare-param arg binds the whole concrete arg
    let (b, s_bare) =
        match_template_pattern(&peel("c<T, char>"), &params, &peel("c<int, char>")).unwrap();
    assert_eq!(b, vec![InferredType::ClassName("int".into())]);

    // embedded param (`T*`) anchors on the literal suffix
    let (b, s_ptr) =
        match_template_pattern(&peel("c<T*, char>"), &params, &peel("c<int*, char>")).unwrap();
    assert_eq!(b, vec![InferredType::ClassName("int".into())]);
    assert!(s_ptr > s_bare, "structure around the hole is more specific");

    // nested instance recurses (the formatter<vector<T>> shape)
    let (b, _) = match_template_pattern(
        &peel("c<vector<T>, char>"),
        &params,
        &peel("c<vector<Widget>, char>"),
    )
    .unwrap();
    assert_eq!(b, vec![InferredType::ClassName("Widget".into())]);

    // literal mismatch / arity mismatch / unbound param all reject
    assert!(match_template_pattern(&peel("c<T, char>"), &params, &peel("c<int, wchar>")).is_none());
    assert!(match_template_pattern(&peel("c<T>"), &params, &peel("c<int, char>")).is_none());
    assert!(match_template_pattern(&peel("c<int, char>"), &params, &peel("c<int, char>")).is_none(),
        "param never bound -> no substitution basis");

    // inconsistent re-binding rejects (`c<T, T>` vs `c<int, char>`)
    assert!(match_template_pattern(&peel("c<T, T>"), &params, &peel("c<int, char>")).is_none());
    // …and a consistent one binds once
    let (b, _) =
        match_template_pattern(&peel("c<T, T>"), &params, &peel("c<int, int>")).unwrap();
    assert_eq!(b, vec![InferredType::ClassName("int".into())]);
}

#[test]
fn substitute_type_params_walks_structure() {
    use crate::model::file_analysis::{substitute_type_params, InferredType};
    let params = vec!["T".to_string()];
    let args = vec![InferredType::ClassName("int".into())];
    let t = InferredType::ClassName("T".into());
    assert_eq!(
        substitute_type_params(&t, &params, &args),
        InferredType::ClassName("int".into())
    );
    let nested = InferredType::Parametric(
        ParametricType::instance_from_spelling("vector<T>").unwrap(),
    );
    assert_eq!(
        substitute_type_params(&nested, &params, &args),
        InferredType::Parametric(ParametricType::instance_from_spelling("vector<int>").unwrap())
    );
    // non-param leaves and unrelated shapes pass through untouched
    let plain = InferredType::ClassName("Widget".into());
    assert_eq!(substitute_type_params(&plain, &params, &args), plain);
    let rs = InferredType::Parametric(ParametricType::ResultSet {
        base: "RS".into(),
        row: crate::model::file_analysis::RowSource::Class("T".into()),
    });
    assert_eq!(substitute_type_params(&rs, &params, &args), rs, "ResultSet fields are not param sites");
}

/// The producer decides what a `resultset` argument names: a package name
/// is the row class, anything else a source moniker. A moniker row is no
/// class until the index resolves it, so without an index its receiver has
/// no class to dispatch on (never the moniker posing as one).
#[test]
fn resultset_argument_mints_class_or_moniker() {
    use crate::model::file_analysis::{ParametricType, RowSource};
    let src = "package main;
my $schema;
my $by_class = $schema->resultset('MyApp::Schema::Result::Artist');
my $by_moniker = $schema->resultset('Artist');
my $n = $by_moniker->first->name;
";
    let fa = parse(src);
    let row_of = |var: &str| match fa.inferred_type_via_bag(var, point_at(src, "my $n")) {
        Some(InferredType::Parametric(ParametricType::ResultSet { row, .. })) => row,
        other => panic!("{var} is a resultset, got {other:?}"),
    };
    assert_eq!(row_of("$by_class"), RowSource::Class("MyApp::Schema::Result::Artist".into()));
    assert!(matches!(row_of("$by_moniker"), RowSource::Moniker { ref moniker, .. } if moniker == "Artist"));

    let name_ref = fa
        .refs
        .iter()
        .find(|r| matches!(r.kind, RefKind::MethodCall { .. }) && r.target_name == "name")
        .expect("->name ref");
    assert!(
        fa.receiver_classes(name_ref, None, ReceiverPolicy::Navigate).is_empty(),
        "a moniker row has no class without the index",
    );
}

/// A parameterised type in a hover's prose survives a Markdown client,
/// which would otherwise read `<Product>` as an HTML tag and drop it.
#[test]
fn a_parameterised_type_is_markdown_prose_in_hover() {
    use crate::model::file_analysis::{markdown_prose, Shown};
    let row = Shown::from(InferredType::Parametric(ParametricType::Row { moniker: "Product".into(), schema: None }));
    let fa = parse("1;\n");
    assert_eq!(markdown_prose("Shop::Cart"), "Shop::Cart");
    assert_eq!(markdown_prose("Row<Product>"), "Row&lt;Product>");
    assert_eq!(markdown_prose("Box<int&>"), "Box&lt;int&amp;>");
    assert_eq!(
        fa.callable_hover_tail(Some(("class", "Box<int>")), Some(&row), None, None),
        "\n\n*class Box&lt;int>*\n\n*returns: Row&lt;Product>*"
    );
}

/// A `has_many` accessor answers the related rows' resultset, so a row taken
/// off it (`$self->cds->first`) dispatches on the related result class.
#[test]
fn has_many_accessor_returns_resultset_of_related_rows() {
    let src = "package MyApp::Schema::Result::CD;
use base 'DBIx::Class::Core';
__PACKAGE__->add_columns(title => { data_type => 'varchar' });
package MyApp::Schema::Result::Artist;
use base 'DBIx::Class::Core';
__PACKAGE__->has_many(cds => 'MyApp::Schema::Result::CD');
sub latest {
    my ($self) = @_;
    return $self->cds->first->title;
}
1;
";
    let (fa, _tree) = parse_with_tree(src);
    let pt = point_at(src, "->title");
    let def = fa.find_definition(Point::new(pt.row, pt.column + 2), None);
    assert_eq!(
        def.map(|s| s.start.row),
        Some(2),
        "`->title` on a row off `has_many` must reach CD's column, got {:?}",
        def,
    );
}

/// A row a source moniker names (`resultset('Review')->find(1)`) reaches its
/// result class's relationship accessor for the value too, not only for
/// navigation: `$review->product` is the Product row.
#[test]
fn moniker_row_method_returns_through_result_class() {
    let review_src = "package MyApp::Schema::Result::Review;
use base 'DBIx::Class::Core';
__PACKAGE__->belongs_to(product => 'MyApp::Schema::Result::Product', 'product_id');
1;
";
    let consumer_src = "package main;
my $schema;
my $review = $schema->resultset('Review')->find(1);
my $p = $review->product;
";
    let idx = ModuleIndex::new_for_test();
    idx.register_workspace_module(PathBuf::from("/tmp/moniker_review.pm"), Arc::new(parse(review_src)));
    let consumer = parse(consumer_src);
    let at = point_at(consumer_src, "my $p");
    let t = consumer.inferred_type_via_bag_ctx(
        "$p",
        crate::model::witnesses::ReadPoint::position(Point::new(at.row + 1, 0)),
        Some(&idx),
    );
    assert_eq!(
        t.as_ref().and_then(|t| t.class_name()),
        Some("MyApp::Schema::Result::Product"),
        "got {:?}",
        t,
    );
}

// ---- Demand arms: what the resultset's verbs return, by caller demand ----

fn demand_fixture(body: &str) -> (String, FileAnalysis) {
    let src = format!("{USERS_RESULT}package main;\nmy $schema;\nmy $rs = $schema->resultset('Schema::Result::Users');\n{body}");
    let fa = parse(&src);
    (src, fa)
}

/// The type `var` holds on the line after `needle`, asked through an index
/// of DBIC stubs: the arms live in `DBIx::Class::ResultSet`'s own file.
fn type_after(src: &str, fa: &FileAnalysis, needle: &str, var: &str) -> Option<InferredType> {
    let idx = crate::index::module_index::stub_index::with_dbic_stubs();
    let at = point_at(src, needle);
    fa.inferred_type_via_bag_ctx(var, crate::model::witnesses::ReadPoint::position(Point::new(at.row + 1, 0)), Some(&idx))
}

fn users_row() -> Option<InferredType> {
    Some(InferredType::ClassName("Schema::Result::Users".into()))
}

/// A row read off a list of rows of unknown length: present only if the
/// list reaches that far.
fn hoped_users_row() -> Option<InferredType> {
    users_row().map(InferredType::hoped)
}

fn users_rs() -> Option<InferredType> {
    Some(InferredType::Parametric(ParametricType::ResultSet {
        base: "DBIx::Class::ResultSet".into(),
        row: crate::model::file_analysis::RowSource::Class("Schema::Result::Users".into()),
    }))
}

#[test]
fn all_in_list_demand_yields_rows() {
    let (src, fa) = demand_fixture("my ($a, $b) = $rs->all;\n1;\n");
    assert_eq!(type_after(&src, &fa, "my ($a, $b)", "$a"), hoped_users_row());
    assert_eq!(type_after(&src, &fa, "my ($a, $b)", "$b"), hoped_users_row());
}

#[test]
fn all_in_scalar_demand_is_a_count() {
    let (src, fa) = demand_fixture("my $n = $rs->all;\n1;\n");
    assert_eq!(type_after(&src, &fa, "my $n", "$n"), Some(InferredType::Numeric));
}

#[test]
fn search_is_the_resultset_in_scalar_demand_and_rows_in_list_demand() {
    let (src, fa) = demand_fixture("my $r = $rs->search({ name => 'x' });\nmy ($r1) = $rs->search({ name => 'x' });\n1;\n");
    assert_eq!(type_after(&src, &fa, "my $r =", "$r"), users_rs());
    assert_eq!(type_after(&src, &fa, "my ($r1)", "$r1"), hoped_users_row());
}

#[test]
fn search_rs_is_the_resultset() {
    let (src, fa) = demand_fixture("my $r = $rs->search_rs({ name => 'x' });\n1;\n");
    assert_eq!(type_after(&src, &fa, "my $r =", "$r"), users_rs());
}

/// The one-row verbs answer a row, `count` a number, and `page` / `slice`
/// a resultset like the receiver: declared, never solved from the body.
#[test]
fn one_row_verbs_count_and_paging_are_declared() {
    let body = "my $f = $rs->find(1);\nmy $o = $rs->first;\nmy $one = $rs->single;\nmy $x = $rs->next;\n\
                my $c = $rs->create({ name => 'x' });\nmy $n = $rs->count;\nmy $p = $rs->page(2);\nmy $l = $rs->slice(0, 9);\n1;\n";
    let (src, fa) = demand_fixture(body);
    for (needle, var) in [("my $f", "$f"), ("my $o", "$o"), ("my $one", "$one"), ("my $x", "$x"), ("my $c", "$c")] {
        assert_eq!(type_after(&src, &fa, needle, var), users_row(), "{var}");
    }
    assert_eq!(type_after(&src, &fa, "my $n", "$n"), Some(InferredType::Numeric));
    assert_eq!(type_after(&src, &fa, "my $p", "$p"), users_rs());
    assert_eq!(type_after(&src, &fa, "my $l", "$l"), users_rs());
}

/// The rest of the common verbs: row makers answer a row, the resultset
/// rewrites a same-row resultset, columns and pagers their own classes.
#[test]
fn the_common_resultset_verbs_are_declared() {
    let body = "my $sub = $rs->as_subselect_rs;\nmy $lit = $rs->search_literal('1 = 1');\nmy $rew = $rs->reset;\n\
                my $nr = $rs->new_result({});\nmy $fon = $rs->find_or_new({});\nmy $foc = $rs->find_or_create({});\n\
                my $uoc = $rs->update_or_create({});\nmy $uon = $rs->update_or_new({});\n\
                my $col = $rs->get_column('name');\nmy $cnt = $rs->count_rs;\nmy $pg = $rs->pager;\nmy $all = $rs->delete_all;\n1;\n";
    let (src, fa) = demand_fixture(body);
    for (needle, var) in [("my $sub", "$sub"), ("my $lit", "$lit"), ("my $rew", "$rew")] {
        assert_eq!(type_after(&src, &fa, needle, var), users_rs(), "{var}");
    }
    for (needle, var) in [("my $nr", "$nr"), ("my $fon", "$fon"), ("my $foc", "$foc"), ("my $uoc", "$uoc"), ("my $uon", "$uon")] {
        assert_eq!(type_after(&src, &fa, needle, var), users_row(), "{var}");
    }
    let column = Some(InferredType::ClassName("DBIx::Class::ResultSetColumn".into()));
    assert_eq!(type_after(&src, &fa, "my $col", "$col"), column);
    assert_eq!(type_after(&src, &fa, "my $cnt", "$cnt"), column);
    assert_eq!(type_after(&src, &fa, "my $pg", "$pg"), Some(InferredType::ClassName("DBIx::Class::ResultSet::Pager".into())));
    assert_eq!(type_after(&src, &fa, "my $all", "$all"), Some(InferredType::Numeric));
}

/// A row's writes answer the row, through the result class's MRO
/// (`DBIx::Class::Core` loads `DBIx::Class::Row`).
#[test]
fn a_rows_writes_answer_the_row() {
    let body = "my $r = $rs->find(1);\nmy $ins = $r->insert;\nmy $upd = $r->update({ name => 'y' });\n\
                my $del = $r->delete;\nmy $cp = $r->copy;\nmy $set = $r->set_columns({});\n1;\n";
    let (src, fa) = demand_fixture(body);
    for (needle, var) in [("my $ins", "$ins"), ("my $upd", "$upd"), ("my $del", "$del"), ("my $cp", "$cp"), ("my $set", "$set")] {
        assert_eq!(type_after(&src, &fa, needle, var), users_row(), "{var}");
    }
}

/// A class installed nowhere states nothing: without `DBIx::Class::ResultSet`
/// indexed, the verbs' arms have no home.
#[test]
fn arms_need_their_class_indexed() {
    let (src, fa) = demand_fixture("my ($a) = $rs->all;\n1;\n");
    let at = point_at(&src, "my ($a)");
    let read = crate::model::witnesses::ReadPoint::position(Point::new(at.row + 1, 0));
    let idx = ModuleIndex::new_for_test();
    assert_eq!(fa.inferred_type_via_bag_ctx("$a", read, Some(&idx)), None);
}

/// A list destructure reads one value of the list a CALL yields: a
/// resultset assigned whole is not its rows.
#[test]
fn a_resultset_destructured_is_not_a_row() {
    let (src, fa) = demand_fixture("my ($x) = $rs;\n1;\n");
    assert_ne!(type_after(&src, &fa, "my ($x)", "$x"), users_row());
}

/// The arms key `DBIx::Class::ResultSet`'s members: another class's `all`
/// answers for itself, in either demand; its one value is a one-value list.
#[test]
fn another_classes_all_is_not_a_resultsets() {
    let src = "package Bag;
sub new { bless {}, shift }
sub all { my $self = shift; return 'items' }
package main;
my $bag = Bag->new;
my $n = $bag->all;
my ($a) = $bag->all;
1;
";
    let fa = parse(src);
    assert_eq!(type_after(src, &fa, "my $n", "$n"), Some(InferredType::String));
    assert_eq!(type_after(src, &fa, "my ($a)", "$a"), Some(InferredType::String));
}


/// The resultset's own file answers its declared verbs from the contract:
/// asked of the symbol (as its Surface asks, with no call's demand or
/// receiver), a verb never solves its body, however long it is.
#[test]
fn declared_resultset_verbs_never_solve_their_bodies() {
    let body: String =
        (0..30usize).map(|i| format!("    my $v{i} = $self->m{i}($v{});\n", i.saturating_sub(1))).collect();
    let mut src = String::from("package DBIx::Class::ResultSet;\nuse base 'DBIx::Class';\n");
    for verb in ["search", "search_rs", "all", "populate", "find", "first", "single", "next", "create", "count", "page", "slice"] {
        src.push_str(&format!("sub {verb} {{\n    my $self = shift;\n{body}    return $v29;\n}}\n"));
    }
    src.push_str("sub undeclared {\n    my $self = shift;\n");
    src.push_str(&body);
    src.push_str("    return $v29;\n}\n1;\n");
    let tree = crate::build::builder::create_parser().parse(&src, None).unwrap();
    let fa = crate::build::builder::build_with_plugins(&tree, src.as_bytes(), crate::build::plugin::plugin_registry(crate::model::conventions::PERL_LANGUAGE));
    let subs = fa.symbols().iter().filter(|s| matches!(s.kind, crate::model::file_analysis::SymKind::Sub | crate::model::file_analysis::SymKind::Method));
    for s in subs {
        let before = crate::model::witnesses::query_rec_bodies();
        let _ = fa.symbol_return_type_stated(s.id, None);
        let work = crate::model::witnesses::query_rec_bodies() - before;
        if s.name == "undeclared" {
            assert!(work > 30, "an undeclared verb's body is what the cut saves; got {work}");
        } else {
            assert!(work <= 5, "{} solved its body: {work}", s.name);
        }
    }
}
