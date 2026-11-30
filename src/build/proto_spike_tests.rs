use super::*;

fn parser() -> Parser {
    let mut p = Parser::new();
    p.set_language(&ts_parser_perl::LANGUAGE.into()).unwrap();
    p
}

fn preorder<'t>(tree: &'t Tree) -> Vec<tree_sitter::Node<'t>> {
    let mut out = Vec::new();
    crate::build::builder::survey_for_spike(tree.root_node(), |n| out.push(n));
    out
}

/// Every node of the edited-back tree sits where the transformed tree's
/// node sits once the inserted bytes are taken out.
#[test]
fn edited_back_tree_reads_in_original_coordinates() {
    let src = "use Moo;\nhas tags => ( isa => ArrayRef[Str], default => sub { [] } );\nmy @a = (first_of $x, 1);\nmy $after = 1;\n";
    let a = src.find("ArrayRef").unwrap() + "ArrayRef".len();
    let b = src.find("[Str]").unwrap() + "[Str]".len();
    let c = src.find("first_of").unwrap() + "first_of".len();
    let d = src.find("$x").unwrap() + 2;
    let ins: Insertions = vec![(a, "("), (b, ")"), (c, "("), (d, ")")];
    let mut p = parser();
    let first = p.parse(src, None).unwrap();
    let text = transformed(src, &ins);
    let plain = p.parse(&text, None).unwrap();
    let to_orig = |t: usize| {
        let mut shift = 0;
        for (at, s) in &ins {
            let start = at + shift;
            if t >= start + s.len() {
                shift += s.len();
            } else if t >= start {
                return *at;
            }
        }
        t - shift
    };
    for old in [None, Some(&first)] {
        let back = parse_with_insertions(&mut p, src, &ins, old).unwrap();
        let (x, y) = (preorder(&plain), preorder(&back));
        assert_eq!(x.len(), y.len());
        for (n, m) in x.iter().zip(&y) {
            assert_eq!(n.kind(), m.kind());
            assert_eq!((to_orig(n.start_byte()), to_orig(n.end_byte())), (m.start_byte(), m.end_byte()), "{} {:?}", n.kind(), n.utf8_text(text.as_bytes()));
            assert_eq!(point_at(src, m.start_byte()), m.start_position(), "{} start point", m.kind());
            assert_eq!(point_at(src, m.end_byte()), m.end_position(), "{} end point", m.kind());
        }
        // The corrected shape, read over the original bytes.
        let sexp = back.root_node().to_sexp();
        assert!(!sexp.contains("ERROR"), "{sexp}");
        let after = y.iter().find(|n| n.kind() == "scalar" && n.utf8_text(src.as_bytes()) == Ok("$after"));
        assert!(after.is_some(), "a node past every insertion reads its own text");
    }
}
