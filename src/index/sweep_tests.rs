use super::*;
use crate::model::witnesses::ReadPoint;

fn built(source: &str) -> FileAnalysis {
    let tree = crate::index::module_resolver::create_parser().parse(source, None).unwrap();
    crate::build::builder::build(&tree, source.as_bytes())
}

/// What `Maker->mk` gives is worked out for the first file that calls it;
/// the next file of the sweep reads that answer.
#[test]
fn a_second_file_asks_nothing_the_first_was_told() {
    let (told, worked_out) = crate::util::ghost_stats::counted("moc.provider_fetched", || {
        let idx = ModuleIndex::new_for_test();
        let maker = "package Maker;\nsub mk { return bless {}, 'Made' }\n1;\n";
        idx.register_workspace_module("/sweep/Maker.pm".into(), Arc::new(built(maker)));
        let _sweep = CorpusSweep::open(&idx);
        [(); 2].map(|()| {
            let caller = built("use Maker;\nmy $made = Maker->mk;\n$made;\n");
            let at = ReadPoint::position(tree_sitter::Point::new(2, 0));
            let made = caller.variable_top("$made", at, Some(&idx));
            made.and_then(|t| t.class_name().map(|c| c.to_string()))
        })
    });
    assert_eq!(told, [Some("Made".to_string()), Some("Made".to_string())]);
    assert_eq!(worked_out, 1);
}
