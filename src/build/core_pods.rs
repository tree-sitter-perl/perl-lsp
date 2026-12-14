//! Perl's core POD pages: the running perl's, or the bundled copy where it
//! ships none (Debian and Ubuntu keep them in the separate `perl-doc`
//! package; stripped images have none at all).
//!
//! `vendored/syntax/` holds only the sections keyword hover reads
//! (`queries/perl/syntax-docs.json`), each with its heading line, cut from
//! one pinned perl by `scripts/vendor-syntax-pods.pl`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

/// The running perl and the directory holding its pods.
pub struct RuntimePods {
    /// `5.40.0`.
    pub version: String,
    pub dir: PathBuf,
}

/// The running perl's pods, asked of `perl` once per process. `None`
/// when there is no perl, or it ships no pod directory.
pub fn runtime() -> Option<&'static RuntimePods> {
    static RUNTIME: OnceLock<Option<RuntimePods>> = OnceLock::new();
    RUNTIME
        .get_or_init(|| {
            let version = run_perl(&["-e", r#"printf "%vd", $^V"#]).filter(|v| !v.is_empty())?;
            let priv_lib = run_perl(&["-MConfig", "-e", "print $Config{privlibexp}"]).filter(|l| !l.is_empty())?;
            let dir = ["pods", "pod"].iter().map(|d| PathBuf::from(&priv_lib).join(d)).find(|d| d.is_dir())?;
            Some(RuntimePods { version, dir })
        })
        .as_ref()
}

fn run_perl(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("perl")
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// The pinned perl the bundled sections were cut from.
const BUNDLED_VERSION: &str = include_str!("../../vendored/syntax/version");

/// The bundled pages, each holding only the sections keyword hover reads.
const BUNDLED: &[(&str, &str)] = &[
    ("perlclass", include_str!("../../vendored/syntax/perlclass.pod")),
    ("perldata", include_str!("../../vendored/syntax/perldata.pod")),
    ("perlmod", include_str!("../../vendored/syntax/perlmod.pod")),
    ("perlobj", include_str!("../../vendored/syntax/perlobj.pod")),
    ("perlop", include_str!("../../vendored/syntax/perlop.pod")),
    ("perlsub", include_str!("../../vendored/syntax/perlsub.pod")),
    ("perlsyn", include_str!("../../vendored/syntax/perlsyn.pod")),
];

/// `page`'s bundled copy.
pub fn bundled_page(page: &str) -> Option<&'static str> {
    BUNDLED.iter().find(|(p, _)| *p == page).map(|(_, pod)| *pod)
}

/// The section `heading` of core page `page` as hover markdown, footed
/// with the page and the perl it came from: the running perl's, else the
/// bundled copy. Rendered once per process per section.
pub fn syntax_section(page: &str, heading: &str) -> Option<String> {
    type Rendered = HashMap<(String, String), Option<String>>;
    static RENDERED: OnceLock<Mutex<Rendered>> = OnceLock::new();
    let cache = RENDERED.get_or_init(Default::default);
    let key = (page.to_string(), heading.to_string());
    if let Some(hit) = cache.lock().unwrap().get(&key) {
        return hit.clone();
    }
    let rendered = section_from(page, heading, runtime().and_then(|r| {
        let pod = crate::util::text::read_source(r.dir.join(format!("{page}.pod"))).ok()?;
        Some((pod, format!("{} (runtime)", r.version)))
    }));
    cache.lock().unwrap().insert(key, rendered.clone());
    rendered
}

/// The section from `runtime`'s page (its text and perl tag) where that
/// page holds it, else from the bundled one.
fn section_from(page: &str, heading: &str, runtime: Option<(String, String)>) -> Option<String> {
    let from_runtime = runtime.and_then(|(pod, tag)| Some((crate::build::pod::extract_heading_section(heading, &pod)?, tag)));
    let (body, tag) = from_runtime.or_else(|| {
        let body = crate::build::pod::extract_heading_section(heading, bundled_page(page)?)?;
        Some((body, format!("{} (bundled)", BUNDLED_VERSION.trim())))
    })?;
    Some(format!("### {heading}\n\n{body}\n\n*from {page}.pod (perl {tag})*"))
}

#[cfg(test)]
#[path = "core_pods_tests.rs"]
mod tests;
