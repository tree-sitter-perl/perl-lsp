//! Perl's pack: the query-engine path measured against the native builder.

use crate::build::query_extract::*;

pub fn perl_pack() -> LangPack {
    LangPack {
        id: "perl",
        // The control document is the builder's too: an observation holds
        // only within the `@ctl` arm around it.
        query_source: concat!(include_str!("../../../queries/perl/skeleton.scm"), include_str!("../../../queries/perl/ctl.scm")),
        names: crate::model::conventions::PERL_SPELLINGS,
        free_names: FreeNameLookup::Global,
        construction: crate::model::file_analysis::ConstructionKey::Constructor,
        member_spaces: crate::model::conventions::PERL_CONVENTIONS.member_spaces.clone(),
        family_reach: crate::model::conventions::PERL_CONVENTIONS.family_reach,
        file_identity: crate::model::conventions::PERL_CONVENTIONS.file_identity,
        root: crate::model::conventions::PERL_CONVENTIONS.root,
        iteration_source: "",
        comments_source: include_str!("../../../queries/perl/comments.scm"),
        paths_source: "",
        imports_source: "",
        lattice: crate::model::conventions::PERL_CONVENTIONS.lattice.clone(),
        type_display: |_| None,
        carrier_display: crate::model::conventions::perl_carriers,
        // The builder stores variable symbols WITH sigil. Nothing to
        // re-attach: def.var captures the whole `(scalar)` node, so the
        // raw text already carries it.
        shape_name: |raw| raw.to_string(),
        default_name: |kind, _| match kind {
            DefCap::Anon => Some(crate::model::conventions::ANONYMOUS_SUB.to_string()),
            _ => None,
        },
        literal_text: |_| None,
        annot_type: |_| None,
        annot_enforcement: crate::model::witnesses::Enforcement::Advisory,
        doc: |_, _| Doc::default(),
        module_paths: |m| vec![crate::model::conventions::perl_module_rel_path(m)],
        narrow_guard: |_| None,
        entrypoint_symbols: &[],
        brace_scoped_members: false,
        // Nothing reads them: Perl's trigger characters come from
        // `PerlDriver::caps`, and this pack is never registered.
        trigger_chars: &[],
        recv_peel: &[],
        simple_var_kinds: &[],
        skip_kinds: &[],
        domain_compare_kinds: &[],
        domain_compare_ops: &[],
    }
}
