//! The kill switch for three rules that cut a pass's rounds short
//! (`docs/adr/cfg-tier.md` §Safe cuts): `PERL_LSP_SAFE_CUTS` unset or `1`
//! keeps every one, `0` none, otherwise a comma list of `splat`,
//! `callbacks`, `append` keeps those named. An A/B control, not a setting.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SafeCut {
    /// Whether a call's argument holds a callable is asked free of the
    /// parameter reader's binders.
    Splat,
    /// A part a closure writes opens the captured variable past the closure.
    Callbacks,
    /// An append onto a loop head's own value is the head's closed form.
    Append,
}

const ALL: [SafeCut; 3] = [SafeCut::Splat, SafeCut::Callbacks, SafeCut::Append];

fn name(cut: SafeCut) -> &'static str {
    match cut {
        SafeCut::Splat => "splat",
        SafeCut::Callbacks => "callbacks",
        SafeCut::Append => "append",
    }
}

pub fn safe_cut(cut: SafeCut) -> bool {
    #[cfg(test)]
    if let Some(forced) = FORCED.with(|f| f.get()) {
        return forced[cut as usize];
    }
    static ON: std::sync::OnceLock<[bool; 3]> = std::sync::OnceLock::new();
    ON.get_or_init(|| match std::env::var("PERL_LSP_SAFE_CUTS").as_deref() {
        Ok("0") => [false; 3],
        Ok("1") | Err(_) => [true; 3],
        Ok(list) => ALL.map(|c| list.split(',').any(|x| x.trim() == name(c))),
    })[cut as usize]
}

#[cfg(test)]
thread_local! {
    static FORCED: std::cell::Cell<Option<[bool; 3]>> = const { std::cell::Cell::new(None) };
}

/// Run `f` with `cut` forced on or off on this thread (the others on).
#[cfg(test)]
pub(crate) fn with_safe_cut<T>(cut: SafeCut, on: bool, f: impl FnOnce() -> T) -> T {
    let mut set = [true; 3];
    set[cut as usize] = on;
    let outer = FORCED.with(|c| c.replace(Some(set)));
    let out = f();
    FORCED.with(|c| c.set(outer));
    out
}
