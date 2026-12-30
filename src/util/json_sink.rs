//! Machine-readable sinks for the instrumentation tiers.
//!
//! The human reports (`ghost_stats::emit_all`, `timings::report`) are formatted
//! for a person reading a terminal: rounded, sorted, top-N. A measurement
//! harness needs the opposite — every key, unrounded, and no parsing of prose
//! that a later format tweak silently breaks.
//!
//! Std-only like the rest of `util`, so the JSON is hand-written. That is a
//! deliberate cost: the alternative is `util` importing serde, which the
//! layering test forbids precisely so this tier stays a neutral leaf.
//!
//! **Writes happen after the measured region, never during it.** Emitting
//! per-file lines to a stream inside the region under test once cost a run
//! 3.2M lines and 43 minutes — the instrument became the dominant term. These
//! sinks accumulate in memory and serialize once, at exit.

use std::fmt::Write as _;

use super::settings::Instrument;

/// Escape a string for a JSON scalar. Keys here are counter tags and file
/// paths — both can carry anything a filesystem allows.
pub fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out
}

/// The machine-readable sinks. Each names its file setting, its directory
/// setting and its file prefix.
#[derive(Clone, Copy)]
pub enum Sink {
    Ghost,
    Timings,
    Heap,
}

impl Sink {
    fn file(self) -> Instrument {
        match self {
            Sink::Ghost => Instrument::GhostJson,
            Sink::Timings => Instrument::TimingsJson,
            Sink::Heap => Instrument::HeapJson,
        }
    }

    fn dir(self) -> Instrument {
        match self {
            Sink::Ghost => Instrument::GhostJsonDir,
            Sink::Timings => Instrument::TimingsJsonDir,
            Sink::Heap => Instrument::HeapJsonDir,
        }
    }

    fn prefix(self) -> &'static str {
        match self {
            Sink::Ghost => "ghost",
            Sink::Timings => "timings",
            Sink::Heap => "heap",
        }
    }

    /// Whether either variable is set, so a caller can skip building a body
    /// nobody will read.
    pub fn requested(self) -> bool {
        self.file().on() || self.dir().on()
    }
}

/// Write `body` to the sink's file variable, if set; otherwise, for
/// MULTI-PROCESS harnesses, to `<dir>/<prefix>-<pid>-<nanos>.json` under its
/// directory variable. A single-path sink under N processes is
/// last-write-wins — gold runs one `--batch` per workspace root and e2e runs
/// one server per suite, so every process needs its own file. The file
/// variable wins when both are set, preserving the single-process contract
/// measure.sh already relies on.
///
/// Returns whether it wrote. A failure is reported to stderr and swallowed:
/// an instrument that aborts the run it is measuring is worse than a missing
/// file, and the harness treats an absent sink as a failed run anyway.
pub fn write_if_requested(sink: Sink, body: &str) -> bool {
    if let Some(path) = sink.file().path() {
        return match std::fs::write(&path, body) {
            Ok(()) => true,
            Err(e) => {
                eprintln!(
                    "[{}] could not write {}: {e}",
                    sink.file().name(),
                    path.display()
                );
                false
            }
        };
    }
    let Some(dir) = sink.dir().path() else {
        return false;
    };
    // ONE file per process, stable across flushes: the server flushes at LSP
    // shutdown AND at the exit guard, and a fresh timestamp per flush turned
    // one process into two files — double-counted by any naive sum over the
    // directory. The stamp is minted once, so a re-flush overwrites with the
    // later (superset) snapshot; the nanos half keeps pid reuse across a long
    // harness run from colliding two different processes.
    static STAMP: std::sync::OnceLock<u128> = std::sync::OnceLock::new();
    let stamp = *STAMP.get_or_init(|| {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    });
    let path = std::path::Path::new(&dir)
        .join(format!("{}-{}-{stamp}.json", sink.prefix(), std::process::id()));
    match std::fs::write(&path, body) {
        Ok(()) => true,
        Err(e) => {
            eprintln!("[{}] could not write {}: {e}", sink.dir().name(), path.display());
            false
        }
    }
}
