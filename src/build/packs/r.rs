//! R's pack.

use crate::build::query_extract::*;
use crate::model::file_analysis::NameSpellings;

pub fn r_pack() -> LangPack {
    LangPack {
        id: "r",
        query_source: include_str!("../../../queries/r/skeleton.scm"),
        names: NameSpellings::NONE,
        free_names: FreeNameLookup::Global,
        construction: crate::model::file_analysis::ConstructionKey::Constructor,
        member_spaces: crate::model::file_analysis::MemberSpaces::PER_FAMILY,
        family_reach: crate::model::file_analysis::FamilyReach::Descendants,
        file_identity: FileIdentity::Classes,
        root: crate::model::roots::RootSurface::NONE,
        iteration_source: "",
        comments_source: include_str!("../../../queries/r/comments.scm"),
        paths_source: "",
        imports_source: "",
        // A logical is a number in arithmetic (`TRUE + 1` is 2).
        lattice: crate::model::file_analysis::LatticeRules::new(&[crate::model::file_analysis::Subsumption::BoolIntoNumeric]),
        type_display: |tag| (tag == "Undef").then_some("NULL"),
        carrier_display: crate::model::conventions::engine_carriers,
        shape_name: |raw| raw.to_string(),
        default_name: |_, _| None,
        literal_text: |_| None,
        annot_type: |_| None,
        annot_enforcement: crate::model::witnesses::Enforcement::Advisory,
        doc: |_, _| Doc::default(),
        // No reliable lexical ctor convention in R (S4/R5 exist but
        // rare); class typing arrives via shapes and S3 later.
        // source("util.R") hands us the path verbatim; library(pkg)
        // resolves into the installed-library tree (a real install
        // would consult .libPaths() — not modeled here).
        module_paths: |m| vec![m.to_string()],
        narrow_guard: |_| None,
        entrypoint_symbols: &[],
        brace_scoped_members: false,
        trigger_chars: &["$", "@", ":"],
        recv_peel: &[],
        simple_var_kinds: &[],
        skip_kinds: &[],
        domain_compare_kinds: &[],
        domain_compare_ops: &[],
    }
}
