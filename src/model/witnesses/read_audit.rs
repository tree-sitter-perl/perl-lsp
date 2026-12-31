//! The check that every binder an answer turned on is in its recorded reads
//! (`ChaseTrace::reads`), which the memo takes on trust. Test-only
//! (`with_audit`): outside `cargo test` nothing here runs.
//! The index it probes is not its own: every fold-memo answer is filed by
//! the binders it recorded reading (`registry::ReadKeyed`), and a miss is
//! served from it.
//!
//! Two probes. A query dropped holding a mark on a binder it was handed is
//! a read no effect frame collected ([`lost_read`]). And a question that
//! finds an answer in that index by its recorded reads is solved as usual
//! instead of served, and the two answers compared.
//! Counters are `read_audit.*`; each failure is logged at `warn`.

use super::{Binders, WitnessAttachment};

/// Whether the audit runs: only inside a test's `with_audit`.
pub(crate) fn enabled() -> bool {
    #[cfg(test)]
    return FORCED.with(|c| c.get());
    #[cfg(not(test))]
    false
}

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static TALLY: std::cell::RefCell<Tally> = const { std::cell::RefCell::new(Tally { lost: 0, same: 0, differs: 0 }) };
}

/// What an audited run saw (`with_audit`).
#[cfg(test)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Tally {
    /// Reads no effect frame collected.
    pub lost: u32,
    /// Answers found by their recorded reads that agreed with the asker's own.
    pub same: u32,
    /// Those that did not, in value or in effect.
    pub differs: u32,
}

/// Run `f` audited, and return what the audit saw beside its result.
#[cfg(test)]
pub(crate) fn with_audit<T>(f: impl FnOnce() -> T) -> (T, Tally) {
    let _audited = crate::util::hold::hold(&FORCED, true);
    let before = TALLY.with(|t| std::mem::take(&mut *t.borrow_mut()));
    let out = f();
    let tally = TALLY.with(|t| std::mem::replace(&mut *t.borrow_mut(), before));
    (out, tally)
}

/// A query was dropped with `lost` marked on it and no frame to take the
/// marks: the answer it served turned on binders its effect does not name.
#[cold]
#[inline(never)]
pub(super) fn lost_read(att: &WitnessAttachment, lost: Binders) {
    if !enabled() {
        return;
    }
    #[cfg(test)]
    TALLY.with(|t| t.borrow_mut().lost += 1);
    crate::util::ghost_stats::count("read_audit.lost_read");
    // The reader is on the stack; one trace per site is enough to find it.
    static LOGGED: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    if LOGGED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 40 {
        let trace = std::backtrace::Backtrace::force_capture().to_string();
        let frames: Vec<&str> = trace.lines().map(str::trim).filter(|l| l.contains("perl_lsp") && !l.contains("read_audit")).take(8).collect();
        report(format_args!("read audit: {:?} lost a read of {} on {att:?}, dropped at {}", lost, binder_names(lost), frames.join(" < ")));
    }
}

/// One failure, logged; a test's captured output carries it too, so a
/// failing audit names the answers that differ.
pub(super) fn report(what: std::fmt::Arguments<'_>) {
    log::warn!("{what}");
    #[cfg(test)]
    eprintln!("{what}");
}

/// An answer found by its recorded reads was scored against the asker's own.
pub(super) fn scored(same: bool) {
    #[cfg(test)]
    TALLY.with(|t| {
        let mut t = t.borrow_mut();
        if same { t.same += 1 } else { t.differs += 1 }
    });
    #[cfg(not(test))]
    let _ = same;
}

/// The caller-supplied binders of `b`, by name, joined with `+`.
pub(super) fn binder_names(b: Binders) -> String {
    let names: Vec<&str> = names_of(b).collect();
    if names.is_empty() { "none".to_string() } else { names.join("+") }
}

/// The caller-supplied binders of `b`, by name.
pub(super) fn names_of(b: Binders) -> impl Iterator<Item = &'static str> {
    [
        (Binders::RECEIVER, "receiver"),
        (Binders::ARITY, "arity"),
        (Binders::ARGS.without(Binders::ARG_SHAPE), "args"),
        (Binders::ARG_SHAPE, "arg_shape"),
        (Binders::DEMAND, "demand"),
        (Binders::POINT, "point"),
        (Binders::INVOCANT, "invocant"),
    ]
    .into_iter()
    .filter(move |(any_of, _)| !b.intersect(*any_of).is_empty())
    .map(|(_, name)| name)
}
