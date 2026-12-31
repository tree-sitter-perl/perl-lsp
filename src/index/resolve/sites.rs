//! What each site of a name says, worked out from the site alone.
//!
//! A backward walk used to ask every site of a name whether it reached one
//! target, and each such ask resolved the site's receiver, its package or
//! its keys again. Asked from N declarations of the name that is N times all
//! its uses. Here a site is read once, by [`SiteReader`], which is never
//! handed a target; what it reads (`Fact`) is judged against a target by
//! [`Site::reached_by`], which is never handed an analysis. Sites are filed
//! under the classes, packages and key owners they name ([`Under`]), so a
//! target meets only the sites that could be its own.
use super::*;
use crate::model::file_analysis::{
    name_match_key, split_qualified, CachedModule, HashKeyOwner, KeyOwners, MemberKey, NameSpellings, Ref, Symbol,
    SymbolDetail,
};
use crate::model::witnesses::RefIdx;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

/// The reading a target needs of its name's sites: all a site is told of
/// who is asking. Two targets of one lane read a site alike.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Lane {
    /// Subs, methods and members, asked for as this kind.
    Member(MemberKind),
    Class,
    Constant,
    FileValue,
    Key,
}

impl Lane {
    /// `None` for the two kinds only a cursor asks for, one target at a
    /// time (`collect_direct`).
    pub(super) fn of(target: &TargetRef) -> Option<Lane> {
        Some(match &target.kind {
            // The chain walks the target's family; the scanned file's
            // namespace decides which uses that family reaches.
            TargetKind::Sub { .. } | TargetKind::Method { .. } => {
                Lane::Member(target.member_kind.unwrap_or(MemberKind::CALLABLE))
            }
            TargetKind::Package => Lane::Class,
            TargetKind::Constant { .. } => Lane::Constant,
            TargetKind::FileScopeValue => Lane::FileValue,
            TargetKind::HashKeyOfSub { .. }
            | TargetKind::HashKeyOfInput { .. }
            | TargetKind::HashKeyOfHandler { .. }
            | TargetKind::HashKeyOfBridged(_)
            | TargetKind::HashKeyOfHeld(_)
            | TargetKind::InternalHashKey { .. } => Lane::Key,
            TargetKind::Handler { .. } | TargetKind::PackageVar { .. } => return None,
        })
    }
}

/// One name read in one lane. `key` is the row key its sites sit under
/// (`Ref::match_key`); `name` is the target's own spelling, which a class
/// target leaves out: classes of one leaf name share every reading.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) struct Asked {
    pub(super) key: String,
    pub(super) name: Option<String>,
    pub(super) lane: Lane,
}

impl Asked {
    /// Every name `target`'s sites sit under. The first also holds its
    /// declarations.
    pub(super) fn by(target: &TargetRef, lane: Lane) -> Vec<Asked> {
        let name = (lane != Lane::Class).then(|| target.name.clone());
        target.retrieval_keys(&target.names).into_iter().map(|key| Asked { key, name: name.clone(), lane }).collect()
    }

    /// Whether the name's declarations sit under this key too. A
    /// constructor's other keys are the classes it constructs.
    fn declares(&self, names: &NameSpellings) -> bool {
        self.name.as_ref().is_none_or(|n| name_match_key(n, names) == self.key)
    }

    /// Whether reading these sites of `view` asks its witness bag: a member
    /// access or a hash key whose verdict the build did not bake, or a class
    /// passed to a method, which the receiver decides. A receiver the source
    /// spells as a class (`receiver_is_spelled`) reads no bag.
    pub(super) fn needs_bag(&self, view: &FileAnalysis) -> bool {
        let mut refs = view.refs().found(view.ref_indices_keyed(&self.key)).filter(|r| !r.match_verdict_baked());
        match self.lane {
            Lane::Member(_) => refs.any(|r| {
                r.member_site().is_some()
                    && (r.constructs() || self.name.as_deref() == Some(r.unqualified_target_name(view.names())))
                    && !view.receiver_is_spelled(r)
            }),
            Lane::Key => refs.any(|r| matches!(r.kind, RefKind::HashKeyAccess { .. }) && self.name.as_deref() == Some(&r.target_name)),
            Lane::Class => refs.any(|r| r.class_arg().is_some_and(|(RefIdx(call), _)| !view.receiver_is_spelled(&view.refs()[call as usize]))),
            _ => false,
        }
    }
}

/// What a site is filed under, and what a target looks up.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Under {
    /// A class, package or namespace (`""` for none).
    Named(String),
    /// Hash keys of this owner.
    Keys(HashKeyOwner),
    /// The site names no owner a lookup could spell; every target reads it.
    Any,
    /// A bare word naming no class: a member's only where the member's name
    /// hoists out of its class, so filed apart, by file.
    Bare,
}

/// A class a site may dispatch on, with the classes the member is looked
/// for in from there, down to the one defining it.
#[derive(Debug, Clone)]
struct Reached {
    class: String,
    chain: Arc<Vec<String>>,
}

impl Reached {
    /// Whether a use on this class reaches `target`. Under Hierarchy the
    /// override family is precomputed and a call matches iff its class is
    /// in it, so `$child->m` and `$base->m` rename together. The family walk
    /// runs INVERSE edges from the origin file, which can miss aliases
    /// declared elsewhere (perl5's `typedef struct op OP` lives in perl.h);
    /// the UPWARD chain needs no inverse index, so a class whose chain
    /// reaches the family is admitted too. Under Dispatch the call matches
    /// only if it dispatches to THIS def.
    fn reaches(&self, target: &TargetRef, class: &str) -> bool {
        let wanted = |c: &str| match target.scope {
            OverrideScope::Hierarchy => target.method_classes.contains(c),
            OverrideScope::Dispatch => c == class,
        };
        wanted(&self.class) || self.chain.iter().any(|c| wanted(c))
    }
}

/// Which namespaces a file's spelling of one agrees with.
#[derive(Debug, Clone)]
enum Space {
    /// Exactly this one, or another opened inline within or around it.
    Exact(Option<String>),
    /// A closure-carrying file's (`pkg_agrees`): only the last segment
    /// compares, and a side without one agrees with any.
    Relative(Option<String>),
}

#[derive(Debug, Clone)]
struct CallSite {
    space: Space,
    /// Every namespace the call's own reaches through inline ones, both
    /// ways, and the others a module's import may have the name from. Empty
    /// when that is only itself.
    also: Vec<String>,
    /// The namespaces a use-map language's lookup lands the bare name in:
    /// the whole answer when there are any.
    landed: Vec<String>,
    /// `resolved_package` was known: a file-scope value's call has none.
    pinned: bool,
}

/// The facts a site states. No variant depends on who asks.
#[derive(Debug, Clone)]
enum Fact {
    Declares(Declared),
    /// A member access or a construction, on every class its receiver may be.
    Member { on: Vec<Reached>, admits: bool, constructs: bool },
    /// A free call. `constructs`: the class it runs the constructor of, where
    /// calling a class does that. `class`: the class identity it may name.
    Call { named: bool, call: CallSite, constructs: Option<Reached>, class: Option<String> },
    ClassToken { identity: String },
    Constant { landed: Option<String> },
    /// A bare read: what it resolved to in its file.
    Read { of: Option<ReadOf> },
    Key { owners: KeyOwners, above: Vec<(HashKeyOwner, Vec<String>)> },
    /// Spelled through a macro delegating to the name.
    ThroughMacro,
}

#[derive(Debug, Clone)]
struct ReadOf {
    class_content_of: Option<String>,
    file_value: bool,
}

#[derive(Debug, Clone)]
struct Declared {
    kind: SymKind,
    name: Option<String>,
    package: Option<String>,
    space: Space,
    class_content: bool,
    admitted: bool,
    constant: bool,
    file_value: bool,
    owner: Option<HashKeyOwner>,
}

/// One site of a name in one file.
#[derive(Debug, Clone)]
pub(super) struct Site {
    /// Position in its file: 0 for a declaration, else the use's in ref
    /// order. Two sites starting at one point (a chain's outer call and its
    /// receiver) are listed in this order.
    order: u32,
    span: Span,
    access: AccessKind,
    /// The token at `span` spells the name, not a variable it was folded from.
    literal: bool,
    /// The token is there for the name without spelling it.
    spells_no_name: bool,
    /// The string literal a folded name came from, and whether rename may
    /// write it (rule #9).
    folded_from: Option<(Span, bool)>,
    fact: Fact,
}

/// A namespace as [`Under::Named`] files it.
fn space_name(package: Option<&str>) -> String {
    package.unwrap_or_default().to_string()
}

impl Space {
    fn of(package: Option<&str>, relative: bool) -> Space {
        let package = package.map(str::to_string);
        if relative { Space::Relative(package) } else { Space::Exact(package) }
    }

    fn agrees(&self, names: &NameSpellings, wanted: Option<&str>) -> bool {
        match self {
            Space::Exact(p) => pkg_agrees(names, false, p.as_deref(), wanted),
            Space::Relative(p) => pkg_agrees(names, true, p.as_deref(), wanted),
        }
    }

    fn under(&self, names: &NameSpellings, out: &mut Vec<Under>) {
        match self {
            Space::Exact(p) => out.push(Under::Named(space_name(p.as_deref()))),
            Space::Relative(None) => out.push(Under::Any),
            // An unattributed target agrees with every one, so it is filed
            // for that ask too.
            Space::Relative(Some(p)) => {
                out.push(Under::Named(p.clone()));
                out.push(Under::Named(split_qualified(p, names).1.to_string()));
                out.push(Under::Named(String::new()));
            }
        }
    }
}

impl Fact {
    /// What this site is filed under: everything `reached_by` could compare
    /// it by. The other half is `TargetRef::looks_under`.
    fn under(&self, names: &NameSpellings, lane: Lane) -> Vec<Under> {
        let mut out = Vec::new();
        let named = |r: &Reached, out: &mut Vec<Under>| {
            out.push(Under::Named(r.class.clone()));
            out.extend(r.chain.iter().cloned().map(Under::Named));
        };
        match self {
            Fact::Declares(d) => {
                match &d.name {
                    Some(class) => out.push(Under::Named(class.clone())),
                    None => d.space.under(names, &mut out),
                }
                out.extend(d.owner.iter().flat_map(|o| std::iter::once(o.clone()).chain(o.wider())).map(Under::Keys));
                if d.file_value {
                    out.push(Under::Any);
                }
            }
            Fact::Member { on, .. } => on.iter().for_each(|r| named(r, &mut out)),
            Fact::Call { call, constructs, class, .. } => {
                match call.landed.is_empty() {
                    false => out.extend(call.landed.iter().cloned().map(Under::Named)),
                    true => call.space.under(names, &mut out),
                }
                out.extend(call.also.iter().cloned().map(Under::Named));
                constructs.iter().for_each(|r| named(r, &mut out));
                out.extend(class.clone().map(Under::Named));
                if lane == Lane::FileValue && !call.pinned {
                    out.push(Under::Any);
                }
            }
            Fact::ClassToken { identity } => out.push(match lane {
                Lane::Class => Under::Named(identity.clone()),
                Lane::FileValue => Under::Any,
                _ => Under::Bare,
            }),
            Fact::Constant { landed } => out.extend(landed.clone().map(Under::Named)),
            Fact::Read { of } => match of {
                _ if lane == Lane::FileValue => out.push(Under::Any),
                None => out.push(Under::Bare),
                Some(of) => out.extend(of.class_content_of.clone().map(Under::Named)),
            },
            Fact::Key { owners, above } => {
                out.extend(owners.iter().flat_map(|o| std::iter::once(o.clone()).chain(o.wider())).map(Under::Keys));
                out.extend(above.iter().flat_map(|(o, classes)| classes.iter().filter_map(|c| on_class(o, c))).map(Under::Keys));
            }
            Fact::ThroughMacro => out.push(Under::Any),
        }
        out
    }
}

/// The same keys, owned on `class`: what an inheriting class's owner reaches.
fn on_class(owner: &HashKeyOwner, class: &str) -> Option<HashKeyOwner> {
    Some(match owner {
        HashKeyOwner::Sub { name, .. } => HashKeyOwner::Sub { package: Some(class.to_string()), name: name.clone() },
        HashKeyOwner::Input { name, slot, .. } => {
            HashKeyOwner::Input { package: Some(class.into()), name: name.clone(), slot: *slot }
        }
        HashKeyOwner::Class(_) => HashKeyOwner::Class(class.to_string()),
        _ => return None,
    })
}

impl TargetRef {
    /// The keys of the one owner a hash-key target names.
    fn key_owner(&self) -> Option<HashKeyOwner> {
        Some(match &self.kind {
            TargetKind::HashKeyOfSub { package, name } => HashKeyOwner::Sub { package: package.clone(), name: name.clone() },
            TargetKind::HashKeyOfInput { package, name, slot } => {
                HashKeyOwner::Input { package: package.as_deref().map(Into::into), name: name.as_str().into(), slot: *slot }
            }
            TargetKind::HashKeyOfHandler { owner, name, slot } => {
                HashKeyOwner::Handler { owner: Box::new(owner.clone()), name: name.as_str().into(), slot: *slot }
            }
            TargetKind::HashKeyOfBridged(class) => HashKeyOwner::Bridged { class: class.clone() },
            TargetKind::HashKeyOfHeld(owner) => owner.clone(),
            TargetKind::InternalHashKey { class } => HashKeyOwner::Class(class.clone()),
            _ => return None,
        })
    }

    /// What to look this target's sites up under; the other half of
    /// `Fact::under`.
    fn looks_under(&self) -> Vec<Under> {
        let mut out = vec![Under::Any];
        let class_like = |c: &str| Under::Named(c.to_string());
        match &self.kind {
            TargetKind::Sub { package } | TargetKind::Constant { package } => {
                out.push(Under::Named(space_name(package.as_deref())));
                out.extend(package.as_deref().map(|p| class_like(split_qualified(p, &self.names).1)));
            }
            TargetKind::Method { class } => out.push(class_like(class)),
            TargetKind::Package => out.push(class_like(&self.name)),
            _ => {}
        }
        out.extend(self.method_classes.iter().map(|c| class_like(c)));
        out.extend(self.key_owner().map(Under::Keys));
        out
    }
}

impl Declared {
    fn declares(&self, target: &TargetRef) -> bool {
        // A sub and a method in one package are the same callable: Perl's
        // only distinction between them is call shape.
        let callable = matches!(self.kind, SymKind::Sub | SymKind::Method);
        let recovered = match &self.space {
            Space::Exact(p) | Space::Relative(p) => p.as_deref(),
        };
        match &target.kind {
            // Exact scope, OR, under Hierarchy, any class in the override
            // family (so a base-`sub` rename also rewrites every override's
            // decl).
            TargetKind::Sub { package } => {
                callable
                    && (self.space.agrees(&target.names, package.as_deref())
                        || (target.scope == OverrideScope::Hierarchy
                            && recovered.is_some_and(|p| target.method_classes.contains(p))))
            }
            // Any class on the rename chain: the parent that defines an
            // inherited method, not only the cursor's static class. A data
            // member or enum constant mints the same by-name uses a method
            // does, so its decl is one too, gated by the class-content check:
            // a pack LOCAL inside an inline method also carries the class as
            // its sticky package.
            TargetKind::Method { class } => {
                (callable || self.class_content)
                    && self.package.as_deref().is_some_and(|p| p == class || target.method_classes.contains(p))
                    && (target.member_kind.is_none() || self.admitted)
            }
            TargetKind::Package => {
                matches!(self.kind, SymKind::Package | SymKind::Class | SymKind::Module)
                    && self.name.as_deref() == Some(target.name.as_str())
            }
            TargetKind::Constant { package } => self.constant && self.package == *package,
            TargetKind::HashKeyOfHeld(wanted) => self.owner.as_ref().is_some_and(|o| o.found_by(wanted)),
            TargetKind::HashKeyOfSub { .. }
            | TargetKind::HashKeyOfInput { .. }
            | TargetKind::HashKeyOfHandler { .. }
            | TargetKind::HashKeyOfBridged(_) => self.owner.is_some() && self.owner == target.key_owner(),
            // The slot's def is the group decl (the Method/HashKeyDef pair
            // already collect it).
            TargetKind::InternalHashKey { .. } => false,
            TargetKind::FileScopeValue => self.file_value,
            TargetKind::Handler { .. } | TargetKind::PackageVar { .. } => false,
        }
    }
}

impl CallSite {
    fn in_scope(&self, target: &TargetRef, scope: Option<&str>) -> bool {
        // A free name lands in a namespace. One that lands on a method's local
        // carries the method's class, and is no use of a member of it.
        if !self.landed.is_empty() {
            let member = |landed: &str| matches!(target.kind, TargetKind::Method { .. }) || target.method_classes.contains(landed);
            return self.landed.iter().any(|landed| !member(landed) && landed == scope.unwrap_or_default());
        }
        // Under Hierarchy a call into ANY family class matches; Dispatch
        // keeps the strict single scope.
        let in_family = |c: &str| target.scope == OverrideScope::Hierarchy && target.method_classes.contains(c);
        // Relative lookup is for namespace-scoped subs only: a Method
        // target's scope is a CLASS, which an unqualified call can't look
        // into from outside.
        let space = match (&self.space, &target.kind) {
            (Space::Relative(p), TargetKind::Method { .. }) => &Space::Exact(p.clone()),
            (space, _) => space,
        };
        let (Space::Exact(package) | Space::Relative(package)) = space;
        space.agrees(&target.names, scope)
            || self.also.iter().any(|i| scope == Some(i) || in_family(i))
            || package.as_deref().is_some_and(in_family)
    }
}

/// A key site one of whose owners is the target's, and the other sources of
/// that value: hashes the target is not, whose own sites of the key a rename
/// from the target alone may leave behind (`SiteRewrite::KeyShared`). A
/// holder of the target's value is reached through it, so only sources are
/// listed. `site` is the file the site is in, the home of a lexical's group
/// the value names there.
fn key_site_reached(
    owners: &KeyOwners,
    above: &[(HashKeyOwner, Vec<String>)],
    target: &TargetRef,
    site: &FileKey,
) -> Option<SiteRewrite> {
    let wanted = target.key_owner()?;
    // Widened across inheritance: a method's keys reach the subclass calls
    // that dispatch to it, and a constructor's reach every subclass (a base
    // attr's key is also passed by `Dog->new(name => …)`).
    let inherited = |o: &HashKeyOwner| {
        above.iter().any(|(held, classes)| held == o && classes.iter().any(|c| on_class(o, c).as_ref() == Some(&wanted)))
    };
    let matches = |o: &HashKeyOwner| match &target.kind {
        TargetKind::HashKeyOfSub { .. } | TargetKind::HashKeyOfInput { .. } => *o == wanted || inherited(o),
        // STRICT Class-owner shape (see the kind's doc), widened only by
        // ancestry; never `found_by` (Sub-owned arg keys stay out).
        TargetKind::InternalHashKey { .. } => matches!(o, HashKeyOwner::Class(_)) && (*o == wanted || inherited(o)),
        TargetKind::HashKeyOfHandler { .. } => *o == wanted,
        _ => o.found_by(&wanted),
    };
    if !owners.any(matches) {
        return None;
    }
    let sources: Vec<KeySource> = owners
        .sources_homed()
        .filter(|(o, _)| !matches(o))
        .map(|(o, home)| KeySource {
            owner: o.clone(),
            home: match o.root() {
                HashKeyOwner::Variable { .. } | HashKeyOwner::AnonInput { .. } => home.or(site.canonical_path()).cloned(),
                _ => None,
            },
            left: None,
        })
        .collect();
    Some(if sources.is_empty() { SiteRewrite::Yes } else { SiteRewrite::KeyShared { sources } })
}

impl Site {
    /// Whether this site is one of `target`'s, and then what rename does
    /// there. `hoists`: the target's name is an unscoped constant in this
    /// site's file (`class_member_bare_constant`).
    fn reached_by(&self, target: &TargetRef, site: &FileKey, hoists: bool) -> Option<SiteRewrite> {
        use TargetKind as T;
        let plain = || {
            Some(if self.spells_no_name { SiteRewrite::Skip } else { SiteRewrite::literal_if(self.literal) })
        };
        match (&target.kind, &self.fact) {
            (_, Fact::Declares(d)) => d.declares(target).then(|| match self.spells_no_name {
                true => SiteRewrite::NamedByLanguage,
                false => SiteRewrite::literal_if(self.literal),
            }),
            // The delegation edge already pinned the identity; the token
            // spells the MACRO's name.
            (T::Sub { .. } | T::Method { .. } | T::FileScopeValue, Fact::ThroughMacro) => Some(SiteRewrite::ThroughMacro),
            (T::Method { class }, Fact::Member { on, admits, constructs, .. }) => {
                if *constructs && target.constructed_classes.is_empty() || target.member_kind.is_some() && !admits {
                    return None;
                }
                // A union receiver dispatches on every arm, so the site
                // references each arm's member; a class the site may be and
                // the target is not stays listed.
                let (hit, missed): (Vec<&Reached>, Vec<&Reached>) = on.iter().partition(|r| r.reaches(target, class));
                match (hit.is_empty(), *constructs, missed.is_empty()) {
                    (true, _, _) => None,
                    // A construction's token spells the class, not the member.
                    (_, true, _) => Some(SiteRewrite::Construction),
                    (_, _, true) => plain(),
                    _ => Some(SiteRewrite::Shared { also_on: missed.into_iter().map(|r| r.class.clone()).collect() }),
                }
            }
            (T::Sub { package: Some(class) }, Fact::Member { on, admits, constructs: false, .. }) => {
                if target.member_kind.is_some() && !admits {
                    return None;
                }
                let (hit, missed): (Vec<&Reached>, Vec<&Reached>) = on.iter().partition(|r| r.reaches(target, class));
                match (hit.is_empty(), missed.is_empty()) {
                    (true, _) => None,
                    (_, true) => plain(),
                    _ => Some(SiteRewrite::Shared { also_on: missed.into_iter().map(|r| r.class.clone()).collect() }),
                }
            }
            (T::Method { class }, Fact::Call { constructs: Some(built), .. }) if !target.constructed_classes.is_empty() => {
                built.reaches(target, class).then_some(SiteRewrite::Construction)
            }
            (T::Method { class }, Fact::Call { named: true, call, .. }) => {
                call.in_scope(target, Some(class)).then(plain).flatten()
            }
            (T::Sub { package }, Fact::Call { named: true, call, .. }) => {
                call.in_scope(target, package.as_deref()).then(plain).flatten()
            }
            (T::Package, Fact::Call { class: Some(identity), .. } | Fact::ClassToken { identity }) => {
                (*identity == target.name).then(plain).flatten()
            }
            (T::Constant { package }, Fact::Constant { landed }) => {
                (landed.as_deref() == Some(package.as_deref().unwrap_or_default())).then(plain).flatten()
            }
            // A class member read by BARE name counts only when the member's
            // name hoists into the enclosing scope (an enumerator's does):
            // receiver-reached members never match bare tokens, or every
            // stray `format` in the workspace joins the set.
            (T::Method { .. }, Fact::Read { of: None }) => hoists.then(plain).flatten(),
            (T::Method { class }, Fact::Read { of: Some(of) }) => {
                let read = of.class_content_of.as_deref();
                read.is_some_and(|c| c == class || target.method_classes.contains(c)).then(plain).flatten()
            }
            // The same gate for a TYPE-guessed token: a pack grammar parses a
            // value in a type/value-ambiguous slot as a type.
            (T::Method { .. }, Fact::ClassToken { identity }) if *identity == target.name => hoists.then(plain).flatten(),
            // A file-scope value's uses are bare-name-keyed: a value read, a
            // type-position token, or an unresolved call (a package-pinned
            // call belongs to that package's sub).
            (T::FileScopeValue, Fact::Read { of }) => of.as_ref().is_none_or(|of| of.file_value).then(plain).flatten(),
            (T::FileScopeValue, Fact::ClassToken { identity }) if *identity == target.name => plain(),
            (T::FileScopeValue, Fact::Call { named: true, call, .. }) => (!call.pinned).then(plain).flatten(),
            (_, Fact::Key { owners, above }) => match key_site_reached(owners, above, target, site)? {
                SiteRewrite::Yes => plain(),
                shared => Some(shared),
            },
            _ => None,
        }
    }

    fn push(&self, key: &FileKey, rewrite: SiteRewrite, out: &mut Vec<Hit>) {
        out.push((self.order, RefLocation::at(key.clone(), self.span, self.access).with_rewrite(rewrite)));
        // A call folded from a variable (`my $m = 'process'; $self->$m()`)
        // has a non-rewritable name token above; the rewrite belongs on the
        // literal the fold came from.
        if let Some((literal, writable)) = self.folded_from {
            out.push((self.order, RefLocation::at(key.clone(), literal, self.access).with_rewrite(SiteRewrite::literal_if(writable))));
        }
    }
}

/// Reads one file's sites of one name. It is given the name and the lane,
/// never a target.
struct SiteReader<'a> {
    analysis: &'a FileAnalysis,
    index: Option<&'a dyn CrossFileLookup>,
    callees: &'a CalleeScope<'a>,
    asked: &'a Asked,
    /// The rename chain of each class a receiver may be, for the name and
    /// for the constructor: a file calls one method on one class many times.
    chains: HashMap<(String, bool), Arc<Vec<String>>>,
    above: HashMap<String, Vec<String>>,
    /// Pack (closure-carrying) files speak C++'s relative name lookup.
    relative: bool,
    macro_visible: Option<bool>,
}

impl<'a> SiteReader<'a> {
    fn new(analysis: &'a FileAnalysis, callees: &'a CalleeScope<'a>, asked: &'a Asked) -> Self {
        SiteReader {
            analysis,
            index: callees.index,
            callees,
            asked,
            chains: HashMap::new(),
            above: HashMap::new(),
            relative: !analysis.pack.include_closure.is_empty(),
            macro_visible: None,
        }
    }

    fn named(&self, spelled: &str) -> bool {
        self.asked.name.as_deref() == Some(spelled)
    }

    fn reached(&mut self, class: &str, member: MemberKey<'_>) -> Reached {
        let want = match self.asked.lane {
            Lane::Member(kind) => kind,
            _ => MemberKind::CALLABLE,
        };
        let (analysis, index) = (self.analysis, self.index);
        let chain = self
            .chains
            .entry((class.to_string(), matches!(member, MemberKey::Constructor)))
            .or_insert_with(|| Arc::new(analysis.member_rename_chain(class, member, want, index)));
        Reached { class: class.to_string(), chain: Arc::clone(chain) }
    }

    /// `class` and every class above it.
    fn lineage(&mut self, class: &str) -> &[String] {
        let (analysis, index) = (self.analysis, self.index);
        self.above.entry(class.to_string()).or_insert_with(|| {
            let mut classes = Vec::new();
            analysis.for_each_ancestor_class(class, index, |c| {
                classes.push(c.to_string());
                std::ops::ControlFlow::Continue(())
            });
            classes
        })
    }

    /// A file that sees a macro of the name reads every same-named token as
    /// a use of it (the preprocessor would have expanded it).
    fn macro_visible(&mut self) -> bool {
        let (name, analysis, index) = (&self.asked.name, self.analysis, self.index);
        *self.macro_visible.get_or_insert_with(|| name.as_deref().is_some_and(|n| names_visible_macro(n, analysis, index)))
    }

    /// A callable's name can be FOLDED from another identifier
    /// (`$self->$m()`): the site is a reference to that variable, not a
    /// literal name token, so rename must skip it.
    fn literal(&self, span: Span) -> bool {
        match (&self.asked.name, self.asked.lane) {
            (Some(name), Lane::Member(_)) => !span_is_folded_name(self.analysis, span, false, name),
            _ => true,
        }
    }

    fn declarations(&mut self, out: &mut Vec<Site>) {
        let table = self.analysis.symbols();
        let mut named: Vec<&Symbol> = match &self.asked.name {
            Some(name) => table.named(name).collect(),
            None => table.types_with_leaf(&self.asked.key, self.analysis.names()).collect(),
        };
        named.sort_unstable_by_key(|s| s.id);
        for sym in named {
            let declared = self.declared(sym);
            self.site(out, 0, sym.selection_span, AccessKind::Declaration, Fact::Declares(declared));
            if let Some(site) = out.last_mut() {
                site.spells_no_name = sym.flags.contains(crate::model::file_analysis::SymbolFlags::NAMED_BY_LANGUAGE);
            }
        }
    }

    fn declared(&self, sym: &Symbol) -> Declared {
        let analysis = self.analysis;
        // An unattributed def's namespace is recovered positionally, so a
        // `detail::` def still declares its `detail`-scoped target.
        let recovered = match (sym.package.as_deref(), self.relative) {
            (None, true) => analysis.enclosing_package_of(&sym.span),
            _ => None,
        };
        let member = matches!(self.asked.lane, Lane::Member(_));
        Declared {
            kind: sym.kind,
            name: self.asked.name.is_none().then(|| sym.name.clone()),
            package: sym.package.clone(),
            space: Space::of(sym.package.as_deref().or(recovered.as_deref()), self.relative),
            class_content: member && analysis.symbol_is_class_content(sym),
            // The declaring file's member namespace decides whether a member
            // of the other family declares this name.
            admitted: match self.asked.lane {
                Lane::Member(kind) => kind.admits_decl(sym.kind, sym.member_space, analysis.member_spaces()),
                _ => true,
            },
            constant: sym.is_free_constant(),
            // Every `#define` of the name is a declaration (config variants
            // in different headers all surface), as is a file-scope global's
            // def. A Sub/Method symbol elsewhere is an unexpanded
            // function-like macro USE parsed as a declaration
            // (`int x ABSL_GUARDED_BY(mu);`).
            file_value: self.asked.lane == Lane::FileValue
                && (analysis.names_macro_def(&sym.name, Some(sym.selection_span))
                    || analysis.symbol_is_file_scope_value(sym)
                    || ((!analysis.pack.include_closure.is_empty() || !analysis.pack.macro_defs.is_empty())
                        && matches!(sym.kind, SymKind::Sub | SymKind::Method))),
            owner: match &sym.detail {
                SymbolDetail::HashKeyDef { owner, .. } => Some(owner.clone()),
                _ => None,
            },
        }
    }

    fn site(&mut self, out: &mut Vec<Site>, order: u32, span: Span, access: AccessKind, fact: Fact) {
        let literal = self.literal(span);
        out.push(Site { order, span, access, literal, spells_no_name: false, folded_from: None, fact });
    }

    fn uses(&mut self, out: &mut Vec<Site>) {
        let analysis = self.analysis;
        // A use spelled through a delegating macro is bucketed under the
        // delegate's key too (`RefTable::delegations`).
        let keyed = analysis.ref_indices_keyed(&self.asked.key);
        for (&i, r) in keyed.iter().zip(analysis.refs().found(keyed)) {
            let Some(fact) = self.fact(i, r) else { continue };
            // A member access's span covers the whole expression; callers
            // want just the member-name token.
            self.site(out, i as u32 + 1, r.member_site().map_or(r.span, |m| m.name_span), r.access, fact);
            let folded_from = r.folded_from.map(|literal| (literal, self.literal(literal)));
            if let Some(site) = out.last_mut() {
                site.spells_no_name = r.spells_no_name();
                site.folded_from = folded_from;
            }
        }
    }

    /// What the use `r` says, or `None` when nothing asked for in this lane
    /// could be there.
    fn fact(&mut self, i: usize, r: &Ref) -> Option<Fact> {
        let (analysis, index, lane) = (self.analysis, self.index, self.asked.lane);
        let member = matches!(lane, Lane::Member(_));
        let fact = match analysis.resolved_kind(r, index) {
            RefKind::MethodCall { .. } | RefKind::FieldAccess { .. } if member => {
                if !r.constructs() && !self.named(r.unqualified_target_name(analysis.names())) {
                    None
                } else {
                    // The build-time-frozen dispatch edge when there is one;
                    // else re-resolved here, where the index is in hand.
                    let key = r.member_key(analysis.names());
                    let classes = analysis.receiver_classes(r, index, ReceiverPolicy::Edge);
                    let kind = MemberKind::of_ref(&r.kind);
                    let admits = matches!(lane, Lane::Member(want) if want.admits_ref(kind, analysis.member_spaces()));
                    let on = analysis.classes_answering(r, &classes, index).into_iter().map(|c| self.reached(c, key)).collect();
                    Some(Fact::Member { on, admits, constructs: r.constructs() })
                }
            }
            RefKind::FunctionCall | RefKind::ImportedName
                if matches!(lane, Lane::Member(_) | Lane::Class)
                    || lane == Lane::FileValue && analysis.names().values_share_function_names() =>
            {
                self.call(r)
            }
            RefKind::PackageRef if !matches!(lane, Lane::Constant | Lane::Key) => {
                // A class token names the class its file's use-map says it
                // does.
                let identity = analysis.spelled_identity(r);
                (lane == Lane::Class || self.named(&identity)).then_some(Fact::ClassToken { identity })
            }
            RefKind::Constant if lane == Lane::Constant && self.named(r.unqualified_target_name(analysis.names())) => {
                Some(Fact::Constant { landed: analysis.free_name_declared(r, index).map(|q| q.namespace) })
            }
            RefKind::Variable if (member || lane == Lane::FileValue) && self.named(&r.target_name) => {
                let of = r.resolved_symbol().map(|id| {
                    let s = analysis.symbol(id);
                    ReadOf {
                        class_content_of: s.package.clone().filter(|_| analysis.symbol_is_class_content(s)),
                        file_value: lane == Lane::FileValue
                            && (self.macro_visible()
                                || analysis.names_macro_def(&s.name, Some(s.selection_span))
                                || analysis.symbol_is_file_scope_value(s)),
                    }
                });
                Some(Fact::Read { of })
            }
            RefKind::HashKeyAccess { .. } if lane == Lane::Key && self.named(&r.target_name) => {
                // Bound to its call, or a variable holding a call's value:
                // the owners are read with the index, so a producer-origin
                // rename reaches the consumer's `$c->{key}`.
                let owners = analysis.key_owner(r, index);
                let above = owners.iter().filter_map(|o| Some((o.clone(), self.owners_above(o)?))).collect();
                Some(Fact::Key { owners, above })
            }
            _ => None,
        };
        let delegable = member || lane == Lane::FileValue;
        fact.or_else(|| {
            let through = delegable && analysis.ref_delegates(i).iter().any(|d| self.named(d));
            through.then_some(Fact::ThroughMacro)
        })
    }

    /// The classes whose keys `owner`'s also are: a constructor's and an
    /// object's own reach every class above; any other call's reach the
    /// class it dispatches to.
    fn owners_above(&mut self, owner: &HashKeyOwner) -> Option<Vec<String>> {
        let (class, callable) = match owner {
            HashKeyOwner::Class(c) => (c.as_str(), None),
            HashKeyOwner::Sub { package: Some(p), name } => (p.as_str(), Some(name.as_str())),
            HashKeyOwner::Input { package: Some(p), name, .. } => (&**p, Some(&**name)),
            _ => return None,
        };
        match callable {
            Some(name) if !crate::model::conventions::is_constructor_name(name) => self
                .analysis
                .resolve_method_in_ancestors(class, name, self.index)
                .map(|m| vec![m.class().to_string()]),
            _ => Some(self.lineage(class).to_vec()),
        }
    }

    fn call(&mut self, r: &Ref) -> Option<Fact> {
        let (analysis, index) = (self.analysis, self.index);
        // Where calling a class constructs it (python's `Foo()`), a
        // call-shaped token can name a class, and a call of one runs its
        // constructor. An `ImportedName` names the class and runs nothing.
        let class_calls = analysis.pack.names.class_call_sep().is_some();
        let class = (class_calls && self.asked.lane == Lane::Class).then(|| analysis.spelled_identity(r));
        let constructs = (matches!(self.asked.lane, Lane::Member(_)) && matches!(r.kind, RefKind::FunctionCall))
            .then(|| analysis.class_named_by_call(r, index))
            .flatten()
            .map(|c| self.reached(&c, MemberKey::Constructor));
        // A qualified call keeps its whole path; match it on the bare tail.
        let named = self.named(r.unqualified_target_name(analysis.names()));
        if !named && class.is_none() && constructs.is_none() {
            return None;
        }
        let is_pinned = r.resolved_package().is_some();
        let callees = || self.callees.of(analysis);
        // A use-map language's bare name resolves by the one ladder goto-def
        // walks: the namespace it lands in, not the one it is written in. An
        // import that names one may name a module that re-exports it.
        let declared: Vec<String> = match named && analysis.names().use_map_sep().is_some() {
            true => analysis.free_names_declared(r, index).into_iter().map(|q| q.namespace).collect(),
            false => Vec::new(),
        };
        let (landed, reexported) = if is_pinned { (Vec::new(), declared) } else { (declared, Vec::new()) };
        let mut reexported = reexported.into_iter();
        // A bare imported call the single-file walk couldn't pin
        // (`use Bank;` auto-imports `@EXPORT`) is re-derived here; a plain
        // call inside `namespace fmt` looks up fmt's.
        let package = reexported
            .next()
            .or_else(|| (is_pinned || named && landed.is_empty()).then(|| analysis.call_package(r, callees()).map(std::borrow::Cow::into_owned)).flatten())
            .or_else(|| (!is_pinned && named && landed.is_empty() && self.relative).then(|| analysis.enclosing_package_of(&r.span)).flatten());
        // Inline-namespace transparency, BOTH directions: `absl::X` keys on
        // the transparent parent while the def sits under an inline child,
        // and an unqualified use in the child names a def attributed to the
        // parent.
        let mut also = package.as_deref().map_or_else(Vec::new, |p| inline_neighbours(analysis, p));
        also.extend(reexported);
        let call = CallSite { space: Space::of(package.as_deref(), self.relative), also, landed, pinned: is_pinned };
        Some(Fact::Call { named, call, constructs, class })
    }
}

/// The namespaces that share an inline-owner set member with `package`,
/// `package` left out: its inline children, and whatever they or it are
/// opened inline within.
fn inline_neighbours(analysis: &FileAnalysis, package: &str) -> Vec<String> {
    let own = pack_inline_owner_set(analysis, package);
    let mut out: HashSet<String> = own.iter().cloned().collect();
    let mut asked = own;
    while let Some(name) = asked.pop() {
        for parent in analysis.symbols().inline_parents_of(&name) {
            if out.insert(parent.to_string()) {
                asked.push(parent.to_string());
            }
        }
    }
    out.remove(package);
    out.into_iter().collect()
}

/// What says whose sub a file's calls name: that depends on what the file
/// runs with (its `main`, the packages it joins, what they import), so it is
/// asked in the file's own scope, made for the first call that asks.
struct CalleeScope<'a> {
    index: Option<&'a dyn CrossFileLookup>,
    /// The file, where `index` is not in its scope already.
    unscoped: Option<&'a CanonicalPath>,
    scope: std::cell::OnceCell<Option<crate::model::file_analysis::ScopedLookup<'a>>>,
}

impl<'a> CalleeScope<'a> {
    fn new(index: Option<&'a dyn CrossFileLookup>, unscoped: Option<&'a CanonicalPath>) -> Self {
        CalleeScope { index, unscoped, scope: Default::default() }
    }

    fn of(&self, analysis: &FileAnalysis) -> Option<&dyn CrossFileLookup> {
        let scope = self.scope.get_or_init(|| Some(super::matching_scope(self.index?, analysis, self.unscoped?)));
        scope.as_ref().map(|s| s as &dyn CrossFileLookup).or(self.index)
    }
}

/// The scope a pack file's names are matched under (`matching_scope`), or its
/// `o->op_type` types against a globally arbitrary same-named candidate and
/// the site silently drops out.
/// TODO(perl-scanned-scope): a scanned Perl file stays on the plain index
/// although the set scopes a Perl ORIGIN by its search path, except for whose
/// sub its calls name ([`CalleeScope`]); aligning the rest changes Perl
/// reference answers, so it lands as its own measured change.
pub(super) fn scanned_file_scope<'a>(
    module_index: Option<&'a dyn CrossFileLookup>,
    analysis: &FileAnalysis,
    path: &CanonicalPath,
) -> Option<crate::model::file_analysis::ScopedLookup<'a>> {
    module_index
        .filter(|_| crate::build::language_driver::LanguageRegistry::is_pack_language(&analysis.language))
        .map(|idx| super::matching_scope(idx, analysis, path))
}

/// The copy a walk read a file from: the one the index or the open document
/// holds anyway, so keeping it holds nothing more.
#[derive(Clone)]
pub(super) enum HeldFile {
    Open(Arc<FileAnalysis>),
    Indexed(Arc<CachedModule>),
}

impl HeldFile {
    /// The resident copy: its pinned lanes, never a promise of symbols.
    pub(super) fn resident(&self) -> &FileAnalysis {
        match self {
            HeldFile::Open(fa) => fa,
            HeldFile::Indexed(cached) => &cached.analysis,
        }
    }

    pub(super) fn with_symbols(&self, idx: Option<&dyn CrossFileLookup>) -> Arc<FileAnalysis> {
        match (self, idx) {
            (HeldFile::Open(fa), _) => Arc::clone(fa),
            (HeldFile::Indexed(cached), Some(idx)) => idx.symbols_present(cached),
            (HeldFile::Indexed(cached), None) => Arc::clone(&cached.analysis),
        }
    }
}

/// Where a file's sites were read, for the questions a target asks of the
/// file: whether it sees the target, and where to list a site.
pub(super) struct SiteFile {
    pub(super) key: FileKey,
    pub(super) path: CanonicalPath,
    pub(super) held: Option<HeldFile>,
}

/// One file's sites, each with what it is filed under. The file has no number
/// until its sites are filed.
pub(super) struct FileSites {
    file: SiteFile,
    sites: Vec<(Site, Vec<Under>)>,
}

impl FileSites {
    /// `view`'s sites of every name in `asked`.
    pub(super) fn read(file: SiteFile, view: &FileAnalysis, module_index: Option<&dyn CrossFileLookup>, asked: &[Asked]) -> FileSites {
        let scoped = scanned_file_scope(module_index, view, &file.path);
        let index = scoped.as_ref().map(|s| s as &dyn CrossFileLookup).or(module_index);
        // The sites of one file share most of what types their receivers.
        let _pass = view.query_pass(index);
        let callees = CalleeScope::new(index, scoped.is_none().then_some(&file.path));
        let mut out = Vec::new();
        for asked in asked {
            let mut reader = SiteReader::new(view, &callees, asked);
            let mut sites = Vec::new();
            if asked.declares(view.names()) {
                reader.declarations(&mut sites);
            }
            reader.uses(&mut sites);
            out.extend(sites.into_iter().map(|site| {
                let under = site.fact.under(view.names(), asked.lane);
                (site, under)
            }));
        }
        FileSites { file, sites: out }
    }
}

/// Every site of some names in a set of files, filed by what each names.
#[derive(Default)]
pub(super) struct NameSites {
    files: Vec<SiteFile>,
    /// Each with the number of its file.
    sites: Vec<(u32, Site)>,
    under: HashMap<Under, Vec<u32>>,
    /// The bare words of each file.
    bare: HashMap<u32, Vec<u32>>,
}

/// What a target asks of a file its sites are in.
pub(super) trait AsksOfFile {
    /// The target's visibility gate.
    fn sees(&self, file: &SiteFile) -> bool;
    /// Whether the target's name is an unscoped constant there.
    fn hoists(&self, file: &SiteFile) -> bool;
}

/// A site a target reaches: its file, its place in it, and the location.
pub(super) type Hit = (u32, RefLocation);

impl NameSites {
    /// File what one file's reading found.
    pub(super) fn add(&mut self, FileSites { file, sites }: FileSites) {
        if sites.is_empty() {
            return;
        }
        let id = self.files.len() as u32;
        crate::util::ghost_stats::add_n("rows.sites", sites.len() as u64);
        for (site, under) in sites {
            let at = self.sites.len() as u32;
            for under in under {
                let filed = match under {
                    Under::Bare => self.bare.entry(id).or_default(),
                    under => self.under.entry(under).or_default(),
                };
                if filed.last() != Some(&at) {
                    filed.push(at);
                }
            }
            self.sites.push((id, site));
        }
        self.files.push(file);
    }

    /// `target`'s sites among these.
    pub(super) fn reached_by(&self, target: &TargetRef, asks: &dyn AsksOfFile, out: &mut Vec<Hit>) {
        let is_bare = |s: &Site| matches!(s.fact, Fact::Read { of: None }) || matches!(s.fact, Fact::ClassToken { .. });
        let member = matches!(target.kind, TargetKind::Method { .. });
        let mut found: Vec<u32> = if target.method_classes.len() > self.sites.len() {
            (0..self.sites.len() as u32).collect()
        } else {
            target.looks_under().iter().filter_map(|u| self.under.get(u)).flatten().copied().collect()
        };
        let mut hoisting: HashSet<u32> = HashSet::new();
        if member {
            for (at, file) in self.files.iter().enumerate() {
                let at = at as u32;
                if let Some(bare) = self.bare.get(&at) {
                    if asks.sees(file) && asks.hoists(file) {
                        hoisting.insert(at);
                        found.extend_from_slice(bare);
                    }
                }
            }
        }
        found.sort_unstable();
        found.dedup();
        crate::util::ghost_stats::add_n("rows.sites", found.len() as u64);
        let mut gate: Option<(u32, bool)> = None;
        for (in_file, site) in found.into_iter().map(|i| &self.sites[i as usize]) {
            let hoists = member && hoisting.contains(in_file);
            if member && is_bare(site) && !hoists {
                continue;
            }
            let file = &self.files[*in_file as usize];
            let seen = match gate {
                Some((f, seen)) if f == *in_file => seen,
                _ => asks.sees(file),
            };
            gate = Some((*in_file, seen));
            if !seen {
                continue;
            }
            let Some(rewrite) = site.reached_by(target, &file.key, hoists) else { continue };
            site.push(&file.key, rewrite, out);
        }
    }
}

/// Whether `analysis` declares `target`, a target of `lane`.
pub(super) fn declares(target: &TargetRef, lane: Lane, analysis: &FileAnalysis, module_index: Option<&dyn CrossFileLookup>) -> bool {
    let asked = Asked {
        key: name_match_key(&target.name, analysis.names()),
        name: (lane != Lane::Class).then(|| target.name.clone()),
        lane,
    };
    let mut sites = Vec::new();
    SiteReader::new(analysis, &CalleeScope::new(module_index, None), &asked).declarations(&mut sites);
    sites.iter().any(|s| matches!(&s.fact, Fact::Declares(d) if d.declares(target)))
}
