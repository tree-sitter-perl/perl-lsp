//! Cursor → identity: `resolve_symbol_scoped`'s Target/Group/Local verdict,
//! the inherited-attr group walk, and the pack class-content gate.
use crate::model::file_analysis::Acquire;
use super::*;

/// Resolve an attribute-group spelling on `start_class` to the group minted from
/// the class that DECLARES the attr — walking up the inheritance chain when
/// `start_class` only inherits it. A subclass use of an inherited attr
/// (`$dog->name`, `Dog->new(name => …)`, `$dog->{name}` where `Dog` inherits
/// `name` from `Animal`) thus reaches the base's full group; the `class_isa`-
/// widened ctor-key/slot members + the override-family accessor then span the
/// whole subtree. `require_reader` gates the method-call entry (only an
/// accessor-bearing group claims a `$x->attr` cursor).
pub(super) fn attr_group_via_ancestors(
    start_class: &str,
    bare: &str,
    origin: &FileAnalysis,
    idx: &dyn CrossFileLookup,
    require_reader: bool,
    require_internal: bool,
    scope: OverrideScope,
) -> Option<ResolvedTarget> {
    let proj = |c: &str| -> Option<crate::model::file_analysis::FieldProjections> {
        let ok = |p: &crate::model::file_analysis::FieldProjections| {
            (!require_reader || p.has_reader) && (!require_internal || p.has_internal)
        };
        origin
            .field_projections_named(bare, c)
            .filter(ok)
            .or_else(|| {
                // Whichever candidate file declaring `c` mints the group.
                idx.visible_def_candidates(c, Acquire::Land)
                    .iter()
                    .find_map(|cc| {
                        idx.whole_present(cc).field_projections_named(bare, c).filter(&ok)
                    })
            })
    };
    // A `has`/column group is SHARED storage: under Hierarchy mint from the
    // ROOT-most declarer so the `class_isa`-widened ctor-key/slot members span
    // the whole subtree (an overriding subclass and the base resolve to one
    // family group, both directions); under Dispatch, the nearest. But a Corinna
    // `field` is per-class PRIVATE storage — never widen it, mint from the
    // nearest declarer so a subclass's field doesn't capture an ancestor's.
    let mut defining: Option<String> = None;
    let mut nearest_private = false;
    origin.for_each_ancestor_class(start_class, Some(idx), |c| {
        if let Some(p) = proj(c) {
            if defining.is_none() {
                nearest_private = p.private;
            }
            defining = Some(c.to_string());
            if nearest_private || scope == OverrideScope::Dispatch {
                return std::ops::ControlFlow::Break(());
            }
        }
        std::ops::ControlFlow::Continue(())
    });
    let defining = defining?;
    // Mint from the defining class's analysis (origin file if it's local, else
    // the indexed module — its decl/variable spans pin to the class file).
    let ok = |p: &crate::model::file_analysis::FieldProjections| {
        (!require_reader || p.has_reader) && (!require_internal || p.has_internal)
    };
    if let Some(p) = origin.field_projections_named(bare, &defining) {
        if ok(&p) {
            return Some(group_from_projections(p, origin, None, Some(idx)));
        }
    }
    // The defining class's declaring file is whichever candidate mints the
    // projection group, not the name-slot winner.
    idx.visible_def_candidates(&defining, Acquire::Land).iter().find_map(|cached| {
        let whole = idx.whole_present(cached);
        let p = whole.field_projections_named(bare, &defining).filter(&ok)?;
        Some(group_from_projections(p, &whole, Some(cached.path.clone()), Some(idx)))
    })
}

/// The parameter group of the callable a call key's owner names, minted
/// from the file that declares the callable the call dispatches to — an
/// inherited method's keys are its declaring class's. `None` (no group)
/// lets the key fall through to its plain owner target.
fn input_group_of_callee(
    owner: &crate::model::file_analysis::HashKeyOwner,
    bare: &str,
    origin: &FileAnalysis,
    idx: &dyn CrossFileLookup,
) -> Option<ResolvedTarget> {
    use crate::model::file_analysis::HashKeyOwner;
    let HashKeyOwner::Input { package, name, slot } = owner else {
        return None;
    };
    let declaring = package.as_deref().map(|package| {
        origin
            .resolve_method_in_ancestors(package, name, Some(idx))
            .map_or_else(|| package.to_string(), |m| m.class().to_string())
    });
    let declared = HashKeyOwner::Input { package: declaring.as_deref().map(Into::into), name: name.clone(), slot: *slot };
    if let Some(p) = origin.input_projections_named(bare, &declared) {
        return Some(group_from_projections(p, origin, None, Some(idx)));
    }
    let declaring = declaring?;
    idx.visible_def_candidates(&declaring, Acquire::Land).iter().find_map(|cached| {
        let whole = idx.whole_present(cached);
        let p = whole.input_projections_named(bare, &declared)?;
        Some(group_from_projections(p, &whole, Some(cached.path.clone()), Some(idx)))
    })
}

/// Cursor → cross-file target with the default override scope. Production
/// callers go through `resolve()`/`CandidateSet` (which forces identity via
/// `resolve_symbol_scoped`); this wrapper serves tests probing identity
/// directly.
#[cfg_attr(not(test), allow(dead_code))]
pub fn resolve_symbol(
    analysis: &FileAnalysis,
    point: tree_sitter::Point,
    module_index: Option<&dyn CrossFileLookup>,
) -> Option<ResolvedTarget> {
    resolve_symbol_scoped(analysis, point, module_index, OverrideScope::default())
}

/// `resolve_symbol` with an explicit override scope — the rename/references
/// handlers pass the configured `rename.overrideScope` so a callable target's
/// `method_classes` is built as the override family (Hierarchy, default) or the
/// dispatch chain (Dispatch). Other callers use `resolve_symbol` (Hierarchy).
pub fn resolve_symbol_scoped(
    analysis: &FileAnalysis,
    point: tree_sitter::Point,
    module_index: Option<&dyn CrossFileLookup>,
    scope: OverrideScope,
) -> Option<ResolvedTarget> {
    use crate::model::file_analysis::{HashKeyOwner, RenameKind};
    // Field projections claim first: from any spelling of a field group,
    // the answer is the whole group — every projection (references, rename,
    // highlights, linked editing) then reads the same group by construction.
    if let Some(p) = analysis.field_projections_at(point) {
        // A cursor on an OVERRIDING subclass's own decl should resolve to the
        // same family group as the base under Hierarchy — bridge to the
        // root-most declaring ancestor (no-op for a non-overridden attr).
        if let (Some(idx), true) = (module_index, p.attr) {
            if let Some(g) =
                attr_group_via_ancestors(&p.class, &p.bare, analysis, idx, false, false, scope)
            {
                return Some(g);
            }
        }
        return Some(group_from_projections(p, analysis, None, module_index));
    }
    // Consumer-side: the class lives elsewhere. The owner edge the
    // deferred key (or the accessor call's invocant) already carries
    // reaches the class NAME at query time; one more hop through the
    // index reaches the class's analysis, which holds the group facts
    // the cursor file can't see. Its variable/decl spans pin to the
    // class file.
    if let (Some(idx), Some(r)) = (module_index, analysis.ref_at(point)) {
        use crate::model::file_analysis::HashKeyOwner;
        match &r.kind {
            RefKind::HashKeyAccess { .. } => {
                // Reach the owning class's group from a consumer-side cursor. The
                // `bool` is `require_internal`: a `$obj->{attr}` deref carries a
                // generic `Class` lookup and is a real reference ONLY to an
                // internal-slot attr (Moo/bless `InternalKey`) — a bridged key
                // (DBIC column) isn't a hash slot, so a deref onto one resolves to
                // nothing. A bridged condition-arg (`search({col})`) resolves to
                // the column group with no slot requirement.
                // An attr's keys are one owner's: a key several reach is a
                // hash's, never a field's.
                let owners = analysis.key_owner(r, module_index);
                let target: Option<(String, bool)> = match owners.single() {
                    Some(o @ HashKeyOwner::Input { .. }) => {
                        if let Some(g) = input_group_of_callee(o, &r.target_name, analysis, idx) {
                            return Some(g);
                        }
                        o.constructor_class().map(|c| (c.to_string(), false))
                    }
                    Some(HashKeyOwner::Bridged { class: c }) => Some((c.clone(), false)),
                    Some(HashKeyOwner::Class(c)) => Some((c.clone(), true)),
                    _ => None,
                };
                if let Some((class, require_internal)) = target {
                    if let Some(g) = attr_group_via_ancestors(
                        &class, &r.target_name, analysis, idx, false, require_internal, scope,
                    ) {
                        return Some(g);
                    }
                }
            }
            _ => {}
        }
    }
    // An `our` package global is a cross-file rename (`$Pkg::var` reaches it
    // from anywhere) — claim it before the lexical `Variable => Local` path.
    if let Some((package, name)) = analysis.package_var_at(point) {
        if package == "main" {
            // `main` is the catch-all namespace every package-less entry script
            // shares, so two *unrelated* scripts' `our $x` both land in
            // `main::x`. Without program-boundary (entrypoint) analysis we can't
            // tell those apart, so a cross-file fan-out would rename one script's
            // global from another's. Stay file-local here (a real package fans
            // out): collect this file's spellings (decl + bare reads + `$main::x`
            // / `$::x`) as a flat group. Lift this once entrypoint analysis can
            // group a program's files (docs/prompt-entrypoint-analysis.md — the
            // same root as multi-app Mojo instance brands).
            let mut locs = Vec::new();
            collect_package_var(&FileKey::Path(CanonicalPath::default()), analysis, &package, &name, &mut locs);
            // A group's spans are all rewritten, so a site with no name
            // token of its own (`${$n}`) is represented by its literal.
            let mut spans: Vec<Span> = locs.into_iter().filter(|l| l.rewrite.rewrites()).map(|l| l.span).collect();
            // The decl token is both a symbol and a self-ref; dedup so a span
            // isn't rewritten twice.
            spans.sort_by_key(|s| (s.start.row, s.start.column, s.end.row, s.end.column));
            spans.dedup();
            return Some(ResolvedTarget::Group {
                local_spans: spans,
                pinned_spans: Vec::new(),
                // The `our` decl is in the origin file, where goto-def's
                // local path already lands — no group-level decl to add.
                decl_spans: Vec::new(),
                members: Vec::new(),
            });
        }
        return Some(ResolvedTarget::Target(TargetRef::new(
            name,
            TargetKind::PackageVar { package },
            analysis,
        )));
    }
    // Pack-language backward lanes: def→uses mirrors of resolutions goto-def
    // already does forward, on the SAME key. All gates are structural facts
    // Perl analyses never exhibit (sigil-less Variable/Field symbols,
    // `macro_defs`), so Perl cursors fall through untouched.
    if let Some(sym) = analysis.symbol_at(point) {
        // A `#define`'s own def site (its symbol's selection span IS a
        // MacroDef). The forward macro lane keys on the bare word
        // (`pack_macro_definition`); the backward target carries the same
        // name-keyed identity — object-like AND function-like.
        if analysis.names_macro_def(&sym.name, Some(sym.selection_span)) {
            let mut t = TargetRef::new(sym.name.clone(), TargetKind::FileScopeValue, analysis);
            t.def_paths = pack_def_paths(&sym.name, true, module_index);
            return Some(ResolvedTarget::Target(t));
        }
        // A struct/role member (`op_type` in the `BASEOP` block) and an enum
        // constant (`OP_SCOPE`, carrying its enum as `package`) are BOTH
        // package-tagged sigil-less Variable/Field defs — the DEF can't tell
        // them apart; only the USE shape differs (a member is a member-access
        // `MethodCall`, an enum constant a bare `Variable` value read). Both
        // resolve to the SAME `Method{class}` target their uses resolve to;
        // `collect_from_analysis` matches both shapes. The structural
        // class-content gate keeps a lexical local out — a pack local inside
        // an inline method carries the class as sticky `package` too, so the
        // package tag alone would over-claim.
        if analysis.symbol_is_class_content(sym) {
            // The class tag normally rides class-content symbols by construction;
            // a malformed/adversarial FileAnalysis without it has no target to
            // mint here, so fall through to the remaining lanes rather than assert.
            if let Some(class) = sym.package.clone() {
                let mut t = TargetRef::method(
                    sym.name.clone(),
                    class,
                    Some(MemberKind::of_symbol(sym)),
                    analysis,
                    module_index,
                    scope,
                );
                t.def_paths = pack_class_def_paths(&t, analysis, module_index);
                t.bare_constant = analysis.class_content_is_bare_constant(sym);
                return Some(ResolvedTarget::Target(t));
            }
        }
        // A file-scope global / anonymous-enum constant: bare-name-keyed,
        // like the generic cross-file goto-def tail that resolves its uses.
        if analysis.symbol_is_file_scope_value(sym) {
            let mut t = TargetRef::new(sym.name.clone(), TargetKind::FileScopeValue, analysis);
            t.def_paths = pack_def_paths(&sym.name, true, module_index);
            return Some(ResolvedTarget::Target(t));
        }
        // An unexpanded function-like macro use in DECLARATION position
        // parses as a Sub/Method decl (`int x ABSL_GUARDED_BY(mu);` — the
        // attribute macro reads as a function declarator) or a Variable decl
        // (`string_view s ABSL_ATTRIBUTE_LIFETIME_BOUND` — a phantom second
        // parameter). The token IS the macro: mint the same canonical
        // `FileScopeValue` identity the `#define` site and the erased-use
        // re-mints carry, so gr agrees from any spelling (the two-lane split
        // was the gr-undercount root). Class content and file-scope values
        // claimed above, so a Variable reaching here is the artifact shape.
        if matches!(sym.kind, SymKind::Sub | SymKind::Method | SymKind::Variable)
            && names_visible_macro(&sym.name, analysis, module_index)
        {
            let mut t = TargetRef::new(sym.name.clone(), TargetKind::FileScopeValue, analysis);
            t.def_paths = pack_def_paths(
                &sym.name,
                analysis.names_macro_def(&sym.name, None),
                module_index,
            );
            return Some(ResolvedTarget::Target(t));
        }
    }
    // The same lanes from a USE site, so gr from a use equals gr from the
    // def: a bare read / type token that resolves (locally or by name
    // cross-file) to a macro, class content, or file-scope value mints the
    // identical target the def site does.
    if let Some(r) = analysis.ref_at(point) {
        // A left-unexpanded function-like macro CALL (`ABSL_PREDICT_TRUE(x)`)
        // is call-shaped, never a per-package Sub — same canonical macro
        // identity as the def site.
        if matches!(r.kind, RefKind::FunctionCall { .. }) {
            let name = r.unqualified_target_name(analysis.names());
            if names_visible_macro(name, analysis, module_index) {
                let mut t = TargetRef::new(name.to_string(), TargetKind::FileScopeValue, analysis);
                t.def_paths =
                    pack_def_paths(name, analysis.names_macro_def(name, None), module_index);
                return Some(ResolvedTarget::Target(t));
            }
        }
        if matches!(r.kind, RefKind::Variable | RefKind::PackageRef) {
            let class_or_value = |a: &FileAnalysis, s: &crate::model::file_analysis::Symbol| {
                if a.names_macro_def(&s.name, Some(s.selection_span))
                    || a.symbol_is_file_scope_value(s)
                {
                    Some(None)
                } else if a.symbol_is_class_content(s) {
                    s.package
                        .clone()
                        .map(|p| Some((p, a.class_content_is_bare_constant(s))))
                } else {
                    None
                }
            };
            let resolved: Option<Option<(String, bool)>> = match r.resolved_symbol() {
                // A read that resolved to an unexpanded-use artifact (the
                // phantom Variable a decl-position macro mints) still keys
                // the macro identity — the class-content/file-scope shapes
                // claim first.
                Some(id) => class_or_value(analysis, analysis.symbol(id)).or_else(|| {
                    names_visible_macro(&r.target_name, analysis, module_index).then_some(None)
                }),
                // Any-candidate macro check (not the one-winner `get_cached`
                // view): a macro whose name loses the name tie to a same-named
                // function's file still keys the macro identity.
                None if names_visible_macro(&r.target_name, analysis, module_index) => {
                    Some(None)
                }
                None => module_index.and_then(|idx| {
                    // Whole view: the class-content / file-scope shape tests
                    // walk symbols, which the resident copy may have evicted.
                    // Any candidate file declaring the name may claim.
                    idx.visible_def_candidates(&r.target_name, Acquire::Land).iter().find_map(|cached| {
                        let whole = idx.whole_present(cached);
                        whole
                            .symbols()
                            .iter()
                            .filter(|s| s.name == r.target_name)
                            .find_map(|s| class_or_value(&whole, s))
                    })
                }),
            };
            match resolved {
                Some(Some((class, bare))) => {
                    let mut t = TargetRef::method(
                        r.target_name.clone(),
                        class,
                        // a bare read of a member reads its value
                        Some(MemberKind::VALUE),
                        analysis,
                        module_index,
                        scope,
                    );
                    t.def_paths = pack_class_def_paths(&t, analysis, module_index);
                    t.bare_constant = bare;
                    return Some(ResolvedTarget::Target(t));
                }
                Some(None) => {
                    let mut t =
                        TargetRef::new(r.target_name.clone(), TargetKind::FileScopeValue, analysis);
                    let origin_defines = analysis.names_macro_def(&r.target_name, None)
                        || r.resolved_symbol().is_some();
                    t.def_paths =
                        pack_def_paths(&r.target_name, origin_defines, module_index);
                    return Some(ResolvedTarget::Target(t));
                }
                None => {}
            }
        }
    }
    // A member access names the member on every class its receiver may be.
    if let Some(r) = analysis.member_token_at(point) {
        let classes = analysis.receiver_classes(r, module_index, ReceiverPolicy::Navigate);
        if let Some(t) = member_access_target(r, &classes, analysis, module_index, scope) {
            return Some(t);
        }
    }
    Some(match analysis.rename_kind_at(point, module_index)? {
        RenameKind::Variable => ResolvedTarget::Local,
        RenameKind::HashKey(name) => {
            let owners = analysis.hash_key_owner_at(point, module_index);
            match owners.single() {
                Some(owner) => match key_target(&name, owner, analysis) {
                    Some(t) => ResolvedTarget::Target(t),
                    // `Class` here is a `$obj->{key}` deref onto a real hash
                    // slot. If a field group (Moo/bless `InternalKey`) didn't
                    // already claim it, it's a plain deref — single-file. A
                    // bridged key is NEVER a `Class` owner, so a deref can't
                    // reach one. Variable-owned (lexical `my %h`) falls here
                    // too; the `Local` path handles both.
                    None => ResolvedTarget::Local,
                },
                None if owners.is_empty() => ResolvedTarget::Local,
                // A value several owners hold: one member per owner another
                // file can reach, and this file's sites of the owners only
                // it can (a lexical's group, a deref onto a class's slot).
                None => {
                    let members: Vec<GroupMember> = owners
                        .iter()
                        .filter_map(|o| key_target(&name, o, analysis))
                        .map(|target| GroupMember { target, rename: MemberRename::Bare })
                        .collect();
                    let local: Vec<&HashKeyOwner> = owners.iter().filter(|o| key_target(&name, o, analysis).is_none()).collect();
                    let mut local_spans: Vec<Span> = if local.is_empty() {
                        Vec::new()
                    } else {
                        analysis
                            .refs()
                            .iter()
                            .filter(|r| r.target_name == name && matches!(r.kind, RefKind::HashKeyAccess { .. }))
                            .filter(|r| analysis.key_owner(r, module_index).any(|o| local.contains(&o)))
                            .map(|r| r.span)
                            .collect()
                    };
                    local_spans.sort_by_key(|s| (s.start.row, s.start.column));
                    local_spans.dedup();
                    ResolvedTarget::Group { local_spans, pinned_spans: Vec::new(), decl_spans: Vec::new(), members }
                }
            }
        }
        kind => {
            // A kind that doesn't map to a target (malformed input reaching a
            // rename kind the constructor doesn't cover) has no resolution here.
            let Some(mut t) = TargetRef::from_rename_kind(kind, analysis, module_index, scope)
            else {
                return None;
            };
            stamp_class_content(&mut t, analysis, module_index);
            ResolvedTarget::Target(t)
        }
    })
}

/// The target a key named `name` of `owner` is, when another file can
/// reach the owner: a callable's returned or taken keys, a handler's, a
/// bridged column's. A lexical's group and a deref onto a class's slot are
/// this file's alone.
pub(super) fn key_target(name: &str, owner: &crate::model::file_analysis::HashKeyOwner, analysis: &FileAnalysis) -> Option<TargetRef> {
    key_target_kind(owner).map(|kind| TargetRef::new(name.to_string(), kind, analysis))
}

/// `key_target`'s kind: the owners another file can reach.
pub(super) fn key_target_kind(owner: &crate::model::file_analysis::HashKeyOwner) -> Option<TargetKind> {
    use crate::model::file_analysis::HashKeyOwner;
    Some(match owner.clone() {
        HashKeyOwner::Sub { package, name: sub_name } => TargetKind::HashKeyOfSub { package, name: sub_name },
        HashKeyOwner::Input { package, name: sub_name, slot } => {
            TargetKind::HashKeyOfInput { package: package.map(String::from), name: sub_name.into(), slot }
        }
        HashKeyOwner::Handler { owner, name: handler, slot } => TargetKind::HashKeyOfHandler { owner: *owner, name: handler.into(), slot },
        // A bridged key (DBIC column condition-arg / accessor): the fallback
        // when no field-group path caught it (e.g. single-file, no index).
        HashKeyOwner::Bridged { class } => TargetKind::HashKeyOfBridged(class),
        // A level is as reachable as the owner it hangs from.
        held @ HashKeyOwner::Held { .. } => {
            key_target_kind(held.root())?;
            TargetKind::HashKeyOfHeld(held)
        }
        HashKeyOwner::Class(_) | HashKeyOwner::Variable { .. } | HashKeyOwner::AnonInput { .. } => return None,
    })
}

/// The bare-constant verdict for class member `class::name`, as the origin
/// sees it (the origin file first, then the class's candidate files):
/// `Some(true)` when the member's name hoists into the enclosing scope, so
/// a bare unresolved read of it is a use; `Some(false)` when it is class
/// content (`symbol_is_class_content` — a field, a member-block role
/// member, an enumerator) reached only through a receiver; `None` when
/// `name` is not class content of `class` at all. A shape test, not a
/// language one — a Method target whose member is a sub declines on kind.
pub(super) fn class_member_bare_constant(
    name: &str,
    class: &str,
    origin: &FileAnalysis,
    idx: Option<&dyn CrossFileLookup>,
    memo: Option<&WalkMemo>,
) -> Option<bool> {
    let check = |a: &FileAnalysis| {
        a.symbols()
            .iter()
            .find(|s| {
                s.name == name
                    && s.package.as_deref() == Some(class)
                    && a.symbol_is_class_content(s)
            })
            .map(|s| a.class_content_is_bare_constant(s))
    };
    check(origin).or_else(|| {
        idx.and_then(|i| {
            // Whichever candidate file declaring `class` holds the member.
            // A candidate's verdict is a whole-copy fetch plus a scan of
            // THAT file; under a walk memo each candidate pays it once
            // however many askers (scoped or not) reach it.
            i.visible_def_candidates(class, Acquire::Land).iter().find_map(|c| {
                let Some(memo) = memo else {
                    return check(&i.whole_present(c));
                };
                if let Some(v) = memo.bare_constant_by_candidate.borrow().get(c.path.as_path()) {
                    return *v;
                }
                let v = check(&i.whole_present(c));
                memo.bare_constant_by_candidate
                    .borrow_mut()
                    .insert(c.path.to_path_buf(), v);
                v
            })
        })
    })
}

/// A Method target on pack class content is the same one its DEF site
/// mints, so it carries the same visibility identity. Perl methods are
/// Sub/Method symbols — never class content — and keep empty `def_paths`
/// (no gate).
fn stamp_class_content(t: &mut TargetRef, analysis: &FileAnalysis, module_index: Option<&dyn CrossFileLookup>) {
    if let TargetKind::Method { class } = &t.kind {
        if let Some(bare) = class_member_bare_constant(&t.name, class, analysis, module_index, None) {
            t.def_paths = pack_class_def_paths(t, analysis, module_index);
            t.bare_constant = bare;
        }
    }
}

/// What a member access (`$o->m`, `obj.f`) resolves to: on each class its
/// receiver may be, the accessor group an attribute mints (constructor keys
/// and slots included — only an accessor-bearing group may claim a member
/// cursor), else the member's target through the one `RenameKind::Method`
/// pipeline. One class answers itself; several answer one group, so
/// goto-def, references and rename reach every arm. `None` when nothing
/// pins the receiver.
fn member_access_target(
    r: &crate::model::file_analysis::Ref,
    classes: &crate::model::file_analysis::ReceiverClasses,
    analysis: &FileAnalysis,
    module_index: Option<&dyn CrossFileLookup>,
    scope: OverrideScope,
) -> Option<ResolvedTarget> {
    let bare = r.unqualified_target_name(analysis.names()).to_string();
    let mut per_class = classes.iter().filter_map(|class| {
        let attr = module_index
            .and_then(|idx| attr_group_via_ancestors(class, &bare, analysis, idx, true, false, scope));
        attr.or_else(|| {
            let kind = crate::model::file_analysis::RenameKind::Method {
                name: bare.clone(),
                class: class.to_string(),
                member: MemberKind::of_ref(&r.kind),
            };
            let mut t = TargetRef::from_rename_kind(kind, analysis, module_index, scope)?;
            stamp_class_content(&mut t, analysis, module_index);
            Some(ResolvedTarget::Target(t))
        })
    });
    let first = per_class.next()?;
    let Some(second) = per_class.next() else { return Some(first) };
    let (mut local, mut pinned, mut decls, mut members) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for arm in [first, second].into_iter().chain(per_class) {
        match arm {
            ResolvedTarget::Group { local_spans, pinned_spans, decl_spans, members: m } => {
                local.extend(local_spans);
                pinned.extend(pinned_spans);
                decls.extend(decl_spans);
                members.extend(m);
            }
            ResolvedTarget::Target(target) => members.push(GroupMember { target, rename: MemberRename::Bare }),
            ResolvedTarget::Local => {}
        }
    }
    Some(ResolvedTarget::Group { local_spans: local, pinned_spans: pinned, decl_spans: decls, members })
}
