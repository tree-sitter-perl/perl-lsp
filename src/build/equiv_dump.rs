//! The across-build equivalence dump: every analysis this process builds,
//! written as its canonical projection (`FileAnalysis::equivalence_dump`), so
//! a base binary and a head binary run over the same inputs can be diffed.
//!
//! On under `PERL_LSP_EQUIV_DUMP_DIR=<dir>` (so `cargo test` dumps every input
//! the suite builds) or `--equiv-dump <dir>`. `scripts/equiv/` drives it; the
//! protocol is in its README.
//!
//! Files are named `<input>.<content>.json`. `<input>` hashes what the build
//! is a function of (language, source, the module a path-named file is), never
//! the path itself, so a test's temp dir pairs up across runs. One input built
//! two ways in one run (a test's own plugin set, a pack with and without its
//! include context) leaves one file per distinct result rather than a
//! last-write-wins race, so the SET of names per input is what compares.

use std::path::PathBuf;
use std::sync::OnceLock;

use crate::model::file_analysis::FileAnalysis;

static DIR: OnceLock<Option<PathBuf>> = OnceLock::new();

/// Turn the dump on for this process (the `--equiv-dump` verb). Must run
/// before the first build; a later call, or one after the env var already
/// chose, is refused.
pub fn enable(dir: PathBuf) -> Result<(), String> {
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    DIR.set(Some(dir)).map_err(|_| "equivalence dump already configured".to_string())
}

fn dir() -> Option<&'static PathBuf> {
    DIR.get_or_init(|| {
        let d = crate::util::settings::Instrument::EquivDumpDir.path()?;
        std::fs::create_dir_all(&d).ok()?;
        Some(d)
    })
    .as_ref()
}

/// FNV-1a: stable across processes and toolchains, unlike `DefaultHasher`.
fn fnv(parts: &[&[u8]]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for p in parts {
        for &b in *p {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        // Separator so ("ab","c") and ("a","bc") differ.
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    }
    h
}

/// Record `fa`, the analysis of `source`. `module` is the module a
/// path-named file is (packs), the one path-derived build input.
pub(crate) fn record(source: &[u8], module: Option<&str>, fa: &FileAnalysis) {
    let Some(dir) = dir() else { return };
    let input = fnv(&[fa.language.as_bytes(), source, module.unwrap_or("").as_bytes()]);
    // Compact: the dumps of a substrate run are ~1 GB pretty-printed; the
    // differ re-indents only the inputs it explains.
    let body = serde_json::to_string(&fa.equivalence_dump()).expect("dump serializes");
    let content = fnv(&[body.as_bytes()]);
    let name = format!("{input:016x}.{content:016x}");
    let json = dir.join(format!("{name}.json"));
    if json.exists() {
        return;
    }
    // The source rides beside its dumps so a changed input can be read and
    // re-run without knowing which test or file produced it.
    let src = dir.join(format!("{input:016x}.src"));
    if !src.exists() {
        write_atomic(&src, source);
    }
    // Where it came from, when the caller said: never part of the name.
    if let Some(file) = crate::util::timings::current_file() {
        write_atomic(&dir.join(format!("{input:016x}.where")), file.as_bytes());
    }
    write_atomic(&json, body.as_bytes());
}

/// Concurrent writers of one name write identical bytes; rename makes the
/// file appear whole or not at all.
fn write_atomic(path: &std::path::Path, bytes: &[u8]) {
    static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = path.with_extension(format!("tmp.{}.{n}", std::process::id()));
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

#[cfg(test)]
mod tests {
    use crate::build::language_driver::LanguageRegistry;
    use crate::model::file_analysis::FileAnalysis;

    /// The dump must not depend on hash order. A bincode round trip gives
    /// every `HashSet` a fresh `RandomState`; read back, a set field still
    /// dumps as its sorted members.
    #[test]
    fn canonical_dump_survives_a_rehash() {
        let src = "package P;\nmy $b = 1; $b = 2;\nmy $a = 1; $a = 3;\nmy $m = 0; $m = 1;\n1;\n";
        let path = std::path::Path::new("P.pm");
        let fa = LanguageRegistry::compiled().for_path(path).unwrap().analyze_with_path(src, Some(path));
        let back: FileAnalysis = bincode::deserialize(&bincode::serialize(&fa).expect("serialize")).expect("deserialize");
        let dump = back.canonical_value();
        assert_eq!(dump["reassigned_vars"], serde_json::json!([1, 2, 3]));
        assert_eq!(
            dump["column_keyed_verbs"],
            serde_json::json!(["count", "create", "find", "find_or_create", "find_or_new", "new", "new_result", "populate", "search", "search_rs", "single", "update", "update_or_create"])
        );
    }

    /// A list equal to one already written dumps as a `Ref` to it, whether
    /// the two are one allocation or were built apart:
    /// `{ outer => { a => {n=>1}, b => {n=>1} } }` dumps the same both ways,
    /// and a list that differs is written out.
    #[test]
    fn a_dump_does_not_say_which_lists_are_one_allocation() {
        use crate::model::file_analysis::InferredType as T;
        use crate::solver::{shared::shared_walk::by_value, value::Held};
        let hash = |keys: Vec<(&str, T)>| T::HashWithKeys {
            keys: keys.into_iter().map(|(k, v)| (k.to_string(), Some(Held::new(v)))).collect(),
            rest: None,
            form: Default::default(),
        };
        let inner = || hash(vec![("n", T::Numeric)]);
        let one = inner();
        let shared = hash(vec![("outer", hash(vec![("a", one.clone()), ("b", one)]))]);
        let apart = hash(vec![("outer", hash(vec![("a", inner()), ("b", inner())]))]);
        let dump = |t: &T| by_value(|| serde_json::to_value(t)).unwrap();
        let written = serde_json::json!({ "HashWithKeys": { "form": 0, "rest": null, "keys": { "Def": [["outer", { "HashWithKeys": { "form": 0, "rest": null, "keys": { "Def": [
            ["a", { "HashWithKeys": { "form": 0, "rest": null, "keys": { "Def": [["n", "Numeric"]] } } }],
            ["b", { "HashWithKeys": { "form": 0, "rest": null, "keys": { "Ref": 0 } } }],
        ] } } }]] } } });
        assert_eq!(dump(&shared), written);
        assert_eq!(dump(&apart), written);
        let other = hash(vec![("outer", hash(vec![("a", inner()), ("b", hash(vec![("n", T::String)]))]))]);
        assert_eq!(
            dump(&other).pointer("/HashWithKeys/keys/Def/0/1/HashWithKeys/keys/Def/1/1/HashWithKeys/keys"),
            Some(&serde_json::json!({ "Def": [["n", "String"]] }))
        );
    }
}
