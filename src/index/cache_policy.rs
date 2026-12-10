//! Cache sizing derivations — the one home for "how big should this pool
//! be", so each pool's scale signal is named in one place and none of them
//! share a summed budget (independent caps fail independently; a shared
//! budget forces an exchange rate between incommensurable miss costs).
//!
//! Sizing adapts to the PROJECT baseline in bytes, never to box RAM: the
//! project only grows within a session, so derived caps are monotone and the
//! shrink-below-one-entry collapse never arises. RAM is a ceiling here, not
//! a signal. The stock caps stay as floors.

/// Resident footprint of a decoded analysis per byte of its source, the
/// a-priori estimator the `--check` sweep's admission budget also relies on
/// (measured on the estimator probe; whole copies, bag included — a
/// rows-lane copy is roughly half, so a cap derived from this is a ceiling
/// with headroom, which is the safe direction for a cap).
pub const SOURCE_TO_ANALYSIS_EXPANSION: u64 = 65;

/// Share of physical RAM a single derived cap may reach. Per POOL: each
/// derives independently (no summed budget, by design), and one process per
/// language means a mixed-language corpus runs several processes whose
/// ceilings can sum past RAM — the ceiling bounds one runaway derivation,
/// it is not a global budget.
const RAM_CEILING_SHARE: u64 = 2;

/// Physical RAM in bytes. POSIX `sysconf` on unix (Linux and mac alike),
/// `GlobalMemoryStatusEx` on Windows — kernel32 is linked by every Windows
/// target, so no crate. `None` only on a platform with neither, or when the
/// call itself fails; the ceiling is then skipped, never guessed.
pub fn physical_ram_bytes() -> Option<u64> {
    #[cfg(unix)]
    {
        // SAFETY: `sysconf` reads a constant and touches nothing else.
        let pages = unsafe { libc::sysconf(libc::_SC_PHYS_PAGES) };
        let page = unsafe { libc::sysconf(libc::_SC_PAGE_SIZE) };
        if pages <= 0 || page <= 0 {
            return None;
        }
        return (pages as u64).checked_mul(page as u64);
    }
    #[cfg(windows)]
    {
        // MEMORYSTATUSEX, field for field.
        #[repr(C)]
        struct MemoryStatusEx {
            length: u32,
            memory_load: u32,
            total_phys: u64,
            avail_phys: u64,
            total_page_file: u64,
            avail_page_file: u64,
            total_virtual: u64,
            avail_virtual: u64,
            avail_extended_virtual: u64,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
        }
        let mut status = MemoryStatusEx {
            length: std::mem::size_of::<MemoryStatusEx>() as u32,
            memory_load: 0,
            total_phys: 0,
            avail_phys: 0,
            total_page_file: 0,
            avail_page_file: 0,
            total_virtual: 0,
            avail_virtual: 0,
            avail_extended_virtual: 0,
        };
        // SAFETY: the struct is `repr(C)` in the documented layout with
        // `length` set, which is the API's whole contract.
        let ok = unsafe { GlobalMemoryStatusEx(&mut status) };
        return (ok != 0).then_some(status.total_phys);
    }
    #[allow(unreachable_code)]
    None
}

/// The rehydration-LRU cap for a BATCH SWEEP over the whole index (one
/// backward walk per declaration — `--heatmap`): the sweep's working set is
/// the corpus by construction, and an LRU smaller than a cyclically scanned
/// working set evicts every entry just before its next use (measured on BMO:
/// 274 MB working set under the stock 128 MiB — a 12% miss rate that cost
/// 3× the wall AND doubled peak RSS through decode churn). Derived from the
/// persisted source bytes × the expansion estimator, floored at `stock`
/// (never shrinks), ceilinged at half of physical RAM.
pub fn sweep_bag_cache_cap(persisted_source_bytes: u64, stock: usize) -> usize {
    let derived = persisted_source_bytes.saturating_mul(SOURCE_TO_ANALYSIS_EXPANSION);
    let ceiling = physical_ram_bytes()
        .map(|ram| ram / RAM_CEILING_SHARE)
        .unwrap_or(u64::MAX);
    let capped = derived.min(ceiling);
    usize::try_from(capped).unwrap_or(usize::MAX).max(stock)
}

/// Stock floor of `prepare_ahead_cap`.
pub const PREPARE_AHEAD_STOCK: usize = 16 * 1024 * 1024;

/// Bytes of finished dependency parses the resolver may hold ahead of its
/// landing cursor (`module_resolver::Prepared`). The parse-ahead exists to
/// keep the pool's workers busy, so the window needs room for one analysis
/// per worker at the batch's mean size, estimated from its source bytes;
/// more only holds whole copies longer. Floored at `stock`, ceilinged at
/// half of physical RAM.
pub fn prepare_ahead_cap(workers: usize, batch_source_bytes: u64, files: usize, stock: usize) -> usize {
    let mean = batch_source_bytes / files.max(1) as u64;
    let derived = mean.saturating_mul(SOURCE_TO_ANALYSIS_EXPANSION).saturating_mul(workers as u64);
    let ceiling = physical_ram_bytes().map(|ram| ram / RAM_CEILING_SHARE).unwrap_or(u64::MAX);
    usize::try_from(derived.min(ceiling)).unwrap_or(usize::MAX).max(stock)
}

/// The live bytes a process gives its solver: what a server can hold beside
/// an editor, and less for a one-shot run.
pub const SERVER_SOLVER_BYTES: u64 = 2 << 30;
pub const CLI_SOLVER_BYTES: u64 = 1 << 30;

/// The work and byte budgets of one top-level query
/// (`docs/adr/answer-memo.md` §Query budgets). The byte budget is the
/// process's solver bytes split across the workers that run queries at once,
/// times 3 because a query's bytes are counted as allocated and never freed
/// (about 3x its live bytes on the blowup that sized it), floored at
/// `BYTE_FLOOR`. `work` / `bytes`: a value the caller was given, which wins.
pub fn query_budgets(server: bool, workers: usize, work: Option<u64>, bytes: Option<u64>) -> crate::util::query_budget::Budgets {
    use crate::util::query_budget::{Budgets, BYTE_FLOOR, DEFAULT_WORK};
    let process = if server { SERVER_SOLVER_BYTES } else { CLI_SOLVER_BYTES };
    let split = process.saturating_mul(3) / workers.max(1) as u64;
    Budgets { work: work.unwrap_or(DEFAULT_WORK), bytes: bytes.unwrap_or(split.max(BYTE_FLOOR)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_bytes_split_across_workers_floor_at_one_gib() {
        use crate::util::query_budget::{BYTE_FLOOR, DEFAULT_WORK, UNBOUNDED};
        assert_eq!(query_budgets(false, 4, None, None).bytes, BYTE_FLOOR);
        assert_eq!(query_budgets(false, 2, None, None).bytes, 3 * CLI_SOLVER_BYTES / 2);
        assert_eq!(query_budgets(true, 4, None, None).bytes, 3 * SERVER_SOLVER_BYTES / 4);
        assert_eq!(query_budgets(true, 64, None, None).bytes, BYTE_FLOOR);
        assert_eq!(query_budgets(true, 4, None, None).work, DEFAULT_WORK);
        let tuned = query_budgets(false, 4, Some(UNBOUNDED), Some(7));
        assert_eq!((tuned.work, tuned.bytes), (UNBOUNDED, 7));
    }

    #[test]
    fn sweep_cap_floors_at_stock_and_scales_with_source_bytes() {
        let stock = 128 * 1024 * 1024;
        assert_eq!(sweep_bag_cache_cap(0, stock), stock);
        assert_eq!(sweep_bag_cache_cap(1, stock), stock);
        // 10 MB of source (BMO-sized) derives well above the stock floor.
        let ten_mb = 10 * 1024 * 1024;
        let cap = sweep_bag_cache_cap(ten_mb, stock);
        assert!(cap > stock);
        assert!(cap as u64 <= ten_mb * SOURCE_TO_ANALYSIS_EXPANSION);
    }

    /// The ceiling must not vanish silently on a shipped platform: a
    /// `None` here would make the bound test below pass empty.
    #[test]
    fn physical_ram_is_readable_on_shipped_platforms() {
        if cfg!(any(unix, windows)) {
            assert!(physical_ram_bytes().is_some_and(|b| b > 0));
        }
    }

    #[test]
    fn prepare_cap_floors_at_stock_and_scales_with_workers_and_file_size() {
        let stock = PREPARE_AHEAD_STOCK;
        assert_eq!(prepare_ahead_cap(4, 0, 0, stock), stock);
        assert_eq!(prepare_ahead_cap(4, 100 * 10_000, 100, stock), stock, "small files stay at the floor");
        let big = prepare_ahead_cap(4, 10 * 200_000, 10, stock);
        assert_eq!(big as u64, 4 * 200_000 * SOURCE_TO_ANALYSIS_EXPANSION);
        assert_eq!(prepare_ahead_cap(8, 10 * 200_000, 10, stock), 2 * big);
    }

    #[test]
    fn sweep_cap_never_exceeds_half_of_ram() {
        if let Some(ram) = physical_ram_bytes() {
            let cap = sweep_bag_cache_cap(u64::MAX / 100, 0);
            assert!(cap as u64 <= ram / RAM_CEILING_SHARE);
        }
    }
}
