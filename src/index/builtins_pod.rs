//! Locate + parse `perlfunc.pod` for builtin hover docs.
//!
//! All actual POD walking is delegated to [`crate::build::pod`] — the
//! tree-sitter-pod-backed renderer that already handles interior
//! sequences (C<>/B<>/L<>/E<>/…), nested formatting, verbatim
//! paragraphs, and multi-angle-bracket variants. This module is just
//! discovery (runtime perl → bundled fallback) + the perl-version
//! footer that gets appended to each rendered entry.
//!
//! Storage and lookup live in [`crate::index::module_cache`] /
//! [`crate::index::module_index`]: at startup the resolver thread writes
//! the parsed entries to SQLite (keyed by perl version, same
//! invalidation pattern as the dependency map's generation / `plugin_fingerprint`) and
//! hydrates an in-memory mirror. The rows are
//! rewritten when what they were written from changes ([`ParsedBuiltins::stamp`]).

use std::collections::HashMap;
use std::sync::LazyLock;

use crate::model::builtins::{builtin_kind, BuiltinKind};
use crate::model::file_analysis::{Invocant, ParamInfo, ParamPass};

/// Parsed entries: builtin name → markdown body (already rendered,
/// with the per-perl-version footer appended).
pub struct ParsedBuiltins {
    /// `"5.42.0 (runtime)"` / `"5.42.0 (bundled)"`, part of the
    /// SQLite invalidation key. The source suffix distinguishes
    /// runtime-parsed entries from bundled-fallback ones so we
    /// re-parse if the user installs `perl-doc` on what was
    /// previously a stripped image.
    pub perl_version: String,
    pub entries: HashMap<String, String>,
}

impl ParsedBuiltins {
    /// What the stored rows were written from: the perl, and the entries as
    /// this build reads them, so rows an older reading wrote are replaced.
    pub fn stamp(&self) -> String {
        use std::hash::{Hash, Hasher};
        let mut entries: Vec<_> = self.entries.iter().collect();
        entries.sort_unstable();
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        entries.hash(&mut hasher);
        format!("{} {:016x}", self.perl_version, hasher.finish())
    }
}

/// Bundled snapshot from the build host's perl. Only consulted when
/// the running perl doesn't ship `perlfunc.pod` (stripped Alpine
/// `perl-base` is the canonical case).
const BUNDLED_POD: &str = include_str!("../../vendored/perlfunc.pod");
const BUNDLED_VERSION: &str = include_str!("../../vendored/perlfunc.version");

/// Locate and parse `perlfunc.pod`. Prefers the running perl's copy
/// (so hover docs match the perl the user is targeting); falls back
/// to the bundled snapshot when the runtime POD isn't on disk.
pub fn parse_perlfunc() -> Option<ParsedBuiltins> {
    parse_runtime_perlfunc().or_else(parse_bundled_perlfunc)
}

fn parse_runtime_perlfunc() -> Option<ParsedBuiltins> {
    let runtime = crate::build::core_pods::runtime()?;
    let pod = std::fs::read_to_string(runtime.dir.join("perlfunc.pod")).ok()?;
    let tag = format!("{} (runtime)", runtime.version);
    Some(ParsedBuiltins {
        entries: render_entries(&pod, &tag),
        perl_version: tag,
    })
}

fn parse_bundled_perlfunc() -> Option<ParsedBuiltins> {
    let version = BUNDLED_VERSION.trim();
    let tag = format!("{} (bundled)", version);
    Some(ParsedBuiltins {
        entries: render_entries(BUNDLED_POD, &tag),
        perl_version: tag,
    })
}

/// Walk perlfunc.pod via the shared POD parser and decorate each
/// entry with the source-perl footer. The footer tells hover panels
/// whether the docs came from the user's perl or the bundled
/// fallback, which is the only piece of metadata that needs to ride
/// alongside the rendered body.
fn render_entries(pod: &str, perl_version_tag: &str) -> HashMap<String, String> {
    let mut entries = crate::build::pod::extract_perlfunc_items(pod);
    let footer = format!("\n\n*from perlfunc.pod (perl {})*", perl_version_tag);
    for body in entries.values_mut() {
        body.push_str(&footer);
    }
    entries
}

/// How perlfunc writes a call of a builtin.
#[derive(Debug, Default)]
pub struct BuiltinUsage {
    /// Each way to call it, in perlfunc's order, less the ones that only
    /// leave out another's last arguments.
    pub forms: Vec<BuiltinForm>,
    /// What it does, in perlfunc's one line.
    pub summary: &'static str,
}

/// One way to call a builtin (`splice ARRAY,OFFSET,LENGTH,LIST`).
#[derive(Debug, Clone)]
pub struct BuiltinForm {
    pub params: Vec<ParamInfo>,
    /// Whether no comma follows the first argument (`print FILEHANDLE LIST`).
    pub leads: bool,
}

impl BuiltinForm {
    /// Off what follows the name on an `=item` line.
    fn read(written: &str) -> BuiltinForm {
        let written = written.trim().trim_start_matches('(').trim_end_matches(')').trim();
        // perlfunc puts a comma between arguments wherever Perl does, so a
        // space alone is the one place Perl takes none.
        let (first, rest) = written.split_once(',').map_or((written, None), |(f, r)| (f, Some(r)));
        let lead = first.trim().split_once(char::is_whitespace);
        let names = match lead {
            Some((lead, next)) => vec![lead, next],
            None => vec![first],
        };
        let params = names.into_iter().chain(rest.into_iter().flat_map(|r| r.split(',')));
        BuiltinForm { params: params.map(str::trim).filter(|n| !n.is_empty()).map(param).collect(), leads: lead.is_some() }
    }

    /// Whether `self` is `other` with arguments left off the end.
    fn shortens(&self, other: &BuiltinForm) -> bool {
        // One argument alone has none after it to take a comma or not.
        let same_lead = self.leads == other.leads || self.params.len() < 2;
        let names = |form: &BuiltinForm| form.params.iter().map(|p| p.name.clone()).collect::<Vec<_>>();
        self.params.len() < other.params.len() && same_lead && names(other).starts_with(&names(self))
    }
}

fn param(name: &str) -> ParamInfo {
    // perlfunc's word for every argument left.
    let pass = if name == "LIST" { ParamPass::RestPositional } else { ParamPass::Positional };
    ParamInfo { name: name.to_string(), default: None, pass, key: None, invocant: Invocant::No, binding_site: None }
}

/// How the builtin function `name` is called. Off the bundled perlfunc,
/// whichever perl runs the project: a form is a line of it, so there is
/// nothing to keep, and every mode has it.
pub fn builtin_usage(name: &str) -> Option<&'static BuiltinUsage> {
    static USAGES: LazyLock<HashMap<&str, BuiltinUsage>> = LazyLock::new(|| read_usages(BUNDLED_POD));
    USAGES.get(name)
}

fn read_usages(pod: &'static str) -> HashMap<&'static str, BuiltinUsage> {
    let mut usages: HashMap<&str, BuiltinUsage> = HashMap::new();
    let mut last = None;
    for line in pod.lines() {
        if let Some(item) = line.strip_prefix("=item ") {
            let end = item.find(|c: char| !c.is_ascii_alphanumeric() && c != '_').unwrap_or(item.len());
            let (name, written) = item.split_at(end);
            last = (builtin_kind(name) == Some(BuiltinKind::Function)).then_some(name);
            if let Some(name) = last {
                usages.entry(name).or_default().forms.push(BuiltinForm::read(written));
            }
        } else if let Some((summary, name)) = line.strip_prefix("=for Pod::Functions ").zip(last) {
            usages.entry(name).or_default().summary = summary;
        }
    }
    for usage in usages.values_mut() {
        let all = usage.forms.clone();
        usage.forms.retain(|f| !all.iter().any(|other| f.shortens(other)));
    }
    usages
}

#[cfg(test)]
#[path = "builtins_pod_tests.rs"]
mod tests;
