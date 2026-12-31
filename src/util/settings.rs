//! The one place the process environment is read. Every variable is a variant
//! of one enum per role, and a role's methods return only what that role may
//! decide: a size, a limit, a trace, a host path. A setting with no role is a
//! switch that takes the binary off its production path, and there is no enum
//! for one. `layering_tests::the_environment_is_read_only_in_settings` keeps
//! every other read out of the tree.

use std::ffi::OsString;

macro_rules! settings {
    ($(#[$doc:meta])* $role:ident { $($(#[$vdoc:meta])* $variant:ident = $name:literal,)* }) => {
        $(#[$doc])*
        #[derive(Clone, Copy)]
        #[deny(dead_code)] // a setting nothing reads goes
        pub enum $role { $($(#[$vdoc])* $variant,)* }

        impl $role {
            pub fn name(self) -> &'static str {
                match self { $($role::$variant => $name,)* }
            }

            #[allow(dead_code)] // not every role is read raw
            fn os(self) -> Option<OsString> {
                std::env::var_os(self.name())
            }

            #[allow(dead_code)] // not every role is read as text
            fn text(self) -> Option<String> {
                std::env::var(self.name()).ok()
            }
        }
    };
}

settings! {
    /// How much one cache or queue may hold.
    Cap {
        /// MiB of rehydrated analyses, the server's LRU.
        MaxCache = "PERL_LSP_MAX_CACHE_MB",
        /// MiB of rehydrated analyses, the Perl hub's LRU. Set, it pins the cap.
        BagCache = "PERL_LSP_BAG_CACHE_MB",
        /// MiB of source a batch sweep holds in flight.
        SweepInflightSource = "PERL_LSP_SWEEP_INFLIGHT_SOURCE_MB",
        /// Entries in the sweep's row-probe store.
        SweepProbes = "PERL_LSP_SWEEP_PROBE_MEMO_ENTRIES",
        /// MiB in the sweep's shared provider cache.
        SweepProviders = "PERL_LSP_SWEEP_PROVIDER_CACHE_MB",
        /// Copies in the enrichment overlay.
        EnrichedEntries = "PERL_LSP_ENRICHED_CAP",
        /// MiB in the enrichment overlay.
        EnrichedBytes = "PERL_LSP_ENRICHED_MB",
        /// Entries queued for the persist writer.
        WriteQueue = "PERL_LSP_WRITE_QUEUE_DEPTH",
        /// MiB in each C/C++ gather cache.
        GatherCache = "PERL_LSP_GATHER_CACHE_MB",
    }
}

/// A cap may be turned down to this share of its stock size. Below that a
/// cache holds too little to be one, and `0` would be a switch.
const SMALLEST_SHARE: usize = 16;

impl Cap {
    /// The cap in force, in the setting's own unit: `stock` unless set, and
    /// never under the floor. The only way to read a cap.
    pub fn or_stock(self, stock: usize) -> usize {
        self.set().map_or(stock, |asked| Self::floored(asked, stock))
    }

    /// `or_stock` for a cap whose unit is MiB, in bytes.
    pub fn bytes_or_stock(self, stock_mib: usize) -> usize {
        self.or_stock(stock_mib).saturating_mul(1024 * 1024)
    }

    /// `asked`, from wherever a cap was asked for, raised to the floor of a
    /// cap whose stock size is `stock`.
    pub fn floored(asked: usize, stock: usize) -> usize {
        asked.max((stock / SMALLEST_SHARE).max(1))
    }

    /// Whether the user chose the size, so a derived one must not replace it.
    pub fn is_pinned(self) -> bool {
        self.set().is_some()
    }

    fn set(self) -> Option<usize> {
        self.text()?.parse().ok()
    }
}

settings! {
    /// How much work, time or memory a query or the process may spend before
    /// it stops. What a build records must not depend on one: that is a
    /// `BuildBudget`.
    Budget {
        /// Consults one resolution walk may make.
        ResolveFuel = "PERL_LSP_RESOLVE_FUEL",
        /// Wall time one resolution walk may take.
        ResolveMilliseconds = "PERL_LSP_RESOLVE_BUDGET_MILLISECONDS",
        /// The CLI's query work budget: a count or `unbounded`.
        QueryWork = "PERL_LSP_QUERY_WORK",
        /// The CLI's query byte budget: a count or `unbounded`.
        QueryBytes = "PERL_LSP_QUERY_BYTES",
        /// RSS at which the watchdog stops the process.
        MaxRss = "PERL_LSP_MAX_RSS_MB",
        /// Wall time at which the watchdog stops the process.
        MaxSeconds = "PERL_LSP_MAX_SECONDS",
        /// Depth at which no new enriched copy is built.
        EnrichDepth = "PERL_LSP_ENRICH_DEPTH",
        /// Times the bench verb re-analyzes its file.
        BenchIterations = "PERL_LSP_BENCH_ITERS",
    }
}

impl Budget {
    pub fn number(self) -> Option<u64> {
        self.text()?.parse().ok()
    }

    /// The value as written, for a budget whose parser also takes a word.
    pub fn spelled(self) -> Option<String> {
        self.text()
    }
}

/// Each row carries its stock limit, and the list of every row is generated
/// with them, so a new build budget cannot miss the store's key.
macro_rules! build_budgets {
    ($($(#[$vdoc:meta])* $variant:ident = $name:literal, stock $stock:literal;)*) => {
        settings! {
            /// How much work a build may spend on one step. A step that runs
            /// out leaves its facts out of the stored analysis, so the limits
            /// in force are part of the store's key (`build_budgets_in_force`).
            BuildBudget { $($(#[$vdoc])* $variant = $name,)* }
        }

        impl BuildBudget {
            const ALL: &'static [BuildBudget] = &[$(BuildBudget::$variant,)*];

            const fn stock(self) -> u64 {
                match self { $(BuildBudget::$variant => $stock,)* }
            }
        }
    };
}

build_budgets! {
    /// Operations one plugin call may take. Stock is comfortably more than any
    /// sensible hook needs (emit hooks top out in the hundreds), and well
    /// under a second of work.
    PluginOperations = "PERL_LSP_RHAI_MAX_OPS", stock 1_000_000;
}

impl BuildBudget {
    /// The limit in force. A setting only raises it: below stock a build
    /// would drop facts the shipped one records.
    pub fn in_force(self) -> u64 {
        Self::raised(self.text().and_then(|v| v.parse().ok()), self.stock())
    }

    fn raised(asked: Option<u64>, stock: u64) -> u64 {
        asked.map_or(stock, |asked| asked.max(stock))
    }
}

/// Every build budget and its limit, for the key of a store of analyses.
pub fn build_budgets_in_force() -> Vec<(&'static str, u64)> {
    BuildBudget::ALL.iter().map(|b| (b.name(), b.in_force())).collect()
}

settings! {
    /// What a run prints or writes about itself. Never an answer.
    Instrument {
        Timings = "PERL_LSP_TIMINGS",
        PluginStats = "PERL_LSP_PLUGIN_STATS",
        PhaseTiming = "PERL_LSP_PHASE_TIMING",
        /// Name each file on stderr before analyzing it.
        TraceFile = "PERL_LSP_TRACE_FILE",
        /// Seconds one pass over a file may take before it is named.
        StallWarnSeconds = "PERL_LSP_STALL_WARN_SECONDS",
        QualDump = "PERL_LSP_QUAL_DUMP",
        BudgetTrace = "PERL_LSP_BUDGET_TRACE",
        GhostStats = "PERL_LSP_GHOST_STATS",
        GhostReemitMilliseconds = "PERL_LSP_GHOST_REEMIT_MILLISECONDS",
        Probes = "PERL_LSP_PROBES",
        GhostTrace = "PERL_LSP_GHOST_TRACE",
        /// `<prefix>=<n>[,<prefix>=<n>…]`: stop the run, its counters
        /// written, once the counters under any prefix pass its n.
        GhostLimit = "PERL_LSP_GHOST_LIMIT",
        GhostJson = "PERL_LSP_GHOST_JSON",
        GhostJsonDir = "PERL_LSP_GHOST_JSON_DIR",
        TimingsJson = "PERL_LSP_TIMINGS_JSON",
        TimingsJsonDir = "PERL_LSP_TIMINGS_JSON_DIR",
        HeapJson = "PERL_LSP_HEAP_JSON",
        HeapJsonDir = "PERL_LSP_HEAP_JSON_DIR",
        HeapDump = "PERL_LSP_HEAP_DUMP",
        MemReport = "PERL_LSP_MEM_REPORT",
        /// Per-module landing times.
        Bench = "PERL_LSP_BENCH",
        EquivDumpDir = "PERL_LSP_EQUIV_DUMP_DIR",
        SkeletonDumpDir = "PERL_LSP_SKEL_DUMP_DIR",
        SalvageDebug = "PERL_LSP_SALVAGE_DEBUG",
        SalvageDump = "PERL_LSP_SALVAGE_DUMP",
        RefsDebug = "PERL_LSP_REFS_DEBUG",
        RehydrateTrace = "PERL_LSP_REHYDRATE_TRACE",
        RehydrateTraceEvery = "PERL_LSP_REHYDRATE_TRACE_EVERY",
    }
}

impl Instrument {
    /// Set in this process, before anything reads it: each test has its own.
    #[cfg(test)]
    pub fn turn_on(self) {
        std::env::set_var(self.name(), "1");
    }

    pub fn on(self) -> bool {
        self.os().is_some()
    }

    pub fn number(self) -> Option<u64> {
        self.text()?.parse().ok()
    }

    /// The file or directory the instrument writes to.
    pub fn path(self) -> Option<std::path::PathBuf> {
        self.os().map(Into::into)
    }

    /// The value as written, for an instrument that takes names.
    pub fn spelled(self) -> Option<String> {
        self.text()
    }
}

settings! {
    /// Where things are on this machine.
    Host {
        PluginDir = "PERL_LSP_PLUGIN_DIR",
        Home = "HOME",
        XdgCacheHome = "XDG_CACHE_HOME",
        Path = "PATH",
        Cc = "CC",
        Cxx = "CXX",
    }
}

impl Host {
    /// The value, if set and not empty.
    pub fn value(self) -> Option<String> {
        self.text().filter(|v| !v.is_empty())
    }

    /// The value as a `PATH`-style list.
    pub fn paths(self) -> Vec<std::path::PathBuf> {
        self.os().map(|v| std::env::split_paths(&v).collect()).unwrap_or_default()
    }
}

settings! {
    /// What the test harnesses set, and no user should. One makes a check
    /// stricter or changes a debug dump; none may change an answer.
    TestNet {
        /// `reverse`: `--equiv-dump` asks its questions last first.
        EquivAskOrder = "PERL_LSP_EQUIV_ASK_ORDER",
        /// `1`: a broken residency invariant panics instead of degrading.
        StrictResidency = "PERL_LSP_STRICT_RESIDENCY",
    }
}

impl TestNet {
    pub fn is(self, word: &str) -> bool {
        self.text().as_deref() == Some(word)
    }
}

/// The one folder everything kept between runs lives under; `None` when the
/// environment names no home.
pub fn cache_base_dir() -> Option<std::path::PathBuf> {
    let xdg = Host::XdgCacheHome.value().map(std::path::PathBuf::from);
    let cache = xdg.or_else(|| Some(std::path::PathBuf::from(Host::Home.value()?).join(".cache")))?;
    Some(cache.join("perl-lsp"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_cap_can_be_set_to_nothing() {
        assert_eq!(Cap::floored(0, 128), 8);
        assert_eq!(Cap::floored(0, 8), 1, "a small stock still floors above zero");
        assert_eq!(Cap::floored(20, 128), 20, "a smaller cap is allowed");
        assert_eq!(Cap::floored(4096, 128), 4096, "so is a larger one");
    }

    #[test]
    fn a_build_budget_is_only_ever_raised() {
        assert_eq!(BuildBudget::raised(None, 100), 100);
        assert_eq!(BuildBudget::raised(Some(1), 100), 100);
        assert_eq!(BuildBudget::raised(Some(0), 100), 100, "and 0 is not unlimited");
        assert_eq!(BuildBudget::raised(Some(500), 100), 500);
    }

    #[test]
    fn a_cap_read_from_the_environment_is_floored() {
        std::env::set_var(Cap::SweepProviders.name(), "0");
        assert_eq!(Cap::SweepProviders.bytes_or_stock(1024), 64 * 1024 * 1024);
        std::env::remove_var(Cap::SweepProviders.name());
        assert_eq!(Cap::SweepProviders.or_stock(1024), 1024);
    }
}
