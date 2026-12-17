//! Alias groups (`builder/aliases.rs`): names that hold one container share
//! its keys, whichever name writes them.

use super::*;
use crate::model::file_analysis::format_type_shape;

fn at(fa: &FileAnalysis, var: &str, row: usize) -> String {
    fa.inferred_type_via_bag(var, Point::new(row, 0)).as_ref().map_or_else(|| "-".into(), format_type_shape)
}

#[test]
fn a_copy_of_a_hash_shares_the_keys_written_through_it() {
    let src = "\
sub f {
my $h = { a => 1 };
my $r = $h;
$r->{k} = 'x';
my $done = 1;
return }
";
    let fa = build_fa(src);
    assert_eq!(at(&fa, "$h", 4), "{ a: Numeric, k: Hopefully<String> }");
}

#[test]
fn a_name_holding_a_part_shares_its_keys_with_the_part() {
    let src = "\
sub f {
my %args = (options => { a => 1 });
my $o = $args{options};
$o->{verbose} = 1;
$args{options}{quiet} = 'y';
my $done = 1;
return }
";
    let fa = build_fa(src);
    let args = at(&fa, "%args", 5);
    assert!(args.contains("verbose"), "write through $o reaches $args{{options}}: {args}");
    let o = at(&fa, "$o", 5);
    assert!(o.contains("quiet") && o.contains("verbose"), "write through %args reaches $o: {o}");
}

#[test]
fn a_part_handed_on_keeps_its_group_open() {
    let src = "\
sub f {
my %args = (options => { a => 1 });
my $o = $args{options};
g($args{options});
my $done = 1;
return }
";
    let fa = build_fa(src);
    // `g` may write anything into what `$o` holds.
    assert!(at(&fa, "$o", 4).contains('…'), "{}", at(&fa, "$o", 4));
}
