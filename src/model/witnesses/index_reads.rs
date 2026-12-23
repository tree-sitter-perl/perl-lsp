//! The one way a chase reaches the module index. Every question it puts
//! to the index is logged as the [`Exit`] it is — where the answer would
//! leave the file — and the effect frames drain the log
//! (`QueryState::drain_index_reads`), so no reader can forget to record.
//!
//! A bake withholds the index (a stored answer must not freeze another
//! file's answer) but keeps asking: a [`IndexReads::withheld`] handle
//! answers as an index that holds nothing and logs each question, so the
//! bake's chase takes the branches the live chase takes and its exits are
//! the questions the live chase asks.

use crate::model::file_analysis::Acquire;
use std::sync::Arc;

use super::Exit;
use crate::model::file_analysis::{
    CachedModule, CandidateVerdict, CrossFileLookup, FileAnalysis, FileRole, InferredType, MemberEnds, Symbol,
};
use crate::util::canonical_path::CanonicalPath;

enum Reach<'a> {
    Live(&'a dyn CrossFileLookup),
    Withheld,
    /// Withheld, and each exit is held as an unknown of the answer's
    /// system: a question the reader's own index answers (`holds_exits`).
    Residual,
    Absent,
}

pub struct IndexReads<'a> {
    reach: Reach<'a>,
    log: std::cell::RefCell<Vec<Exit>>,
}

impl<'a> IndexReads<'a> {
    /// The index a chase reads, or none for a question with no index in
    /// reach (a build-time fold, a test).
    pub fn new(index: Option<&'a dyn CrossFileLookup>) -> Self {
        Self { reach: index.map_or(Reach::Absent, Reach::Live), log: Default::default() }
    }

    /// An index that holds nothing and logs every question: the bake's.
    pub fn withheld() -> Self {
        Self { reach: Reach::Withheld, log: Default::default() }
    }

    /// An index that holds nothing, under which each exit of the chase is
    /// held as a question (`AuxOp::Ask`) the reader answers with its own
    /// index: what a dependency's stored answer leaves open.
    pub fn residual() -> Self {
        Self { reach: Reach::Residual, log: Default::default() }
    }

    /// Is each exit held as a question rather than left unanswered?
    pub fn holds_exits(&self) -> bool {
        matches!(self.reach, Reach::Residual)
    }

    /// The index, read through this handle; `None` only when no index is in
    /// reach at all.
    pub fn lookup(&self) -> Option<&dyn CrossFileLookup> {
        match self.reach {
            Reach::Absent => None,
            _ => Some(self),
        }
    }

    /// The index, when one answers: `None` for a withheld one as for none at
    /// all. For a branch that does a bake's work differently (a consult, a
    /// budget, a memo stamp), not for a question about a file: a question
    /// asked here is still logged.
    pub fn answering(&self) -> Option<&dyn CrossFileLookup> {
        match self.reach {
            Reach::Live(_) => Some(self),
            _ => None,
        }
    }

    /// The exits logged since the last drain.
    pub(super) fn drain(&self) -> Vec<Exit> {
        std::mem::take(&mut *self.log.borrow_mut())
    }

    fn log(&self, exit: Exit) {
        if !matches!(self.reach, Reach::Absent) {
            let mut log = self.log.borrow_mut();
            if !log.contains(&exit) {
                log.push(exit);
            }
        }
    }

    /// A question about `name` answered from a memo of the index's answers
    /// is still a question the answer stands on: the memo skips the index,
    /// not the exit.
    pub(super) fn asked_of(&self, name: &str) {
        self.named(name);
    }

    fn named(&self, name: &str) {
        self.log(Exit::Named(name.to_string()));
    }

    fn free(&self, name: &str) {
        self.log(Exit::Free { name: name.to_string(), fallback: None });
    }

    fn whole(&self) {
        self.log(Exit::Whole);
    }

    fn inner(&self) -> Option<&'a dyn CrossFileLookup> {
        match self.reach {
            Reach::Live(idx) => Some(idx),
            _ => None,
        }
    }
}

/// Every method is spelled out, never left to the trait's default: a default
/// re-enters through another method of this handle and logs a question the
/// index was not asked, or answers from the trait's stand-in instead of the
/// index's own.
impl CrossFileLookup for IndexReads<'_> {
    // Mechanics: when and how the index answers, no fact of a file.
    fn identity(&self) -> usize {
        match self.reach {
            Reach::Live(idx) => idx.identity(),
            _ => self as *const Self as *const () as usize,
        }
    }
    fn resolution_epoch(&self) -> u64 {
        self.inner().map_or(0, |i| i.resolution_epoch())
    }
    fn serves_enriched(&self) -> bool {
        self.inner().is_some_and(|i| i.serves_enriched())
    }
    fn search_roots(&self) -> Arc<Vec<std::path::PathBuf>> {
        self.inner().map_or_else(|| Arc::new(Vec::new()), |i| i.search_roots())
    }
    fn workspace_root_path(&self) -> Option<std::path::PathBuf> {
        self.inner().and_then(|i| i.workspace_root_path())
    }
    fn is_scoped(&self) -> bool {
        self.inner().is_some_and(|i| i.is_scoped())
    }
    fn visibility_scope(&self) -> Option<(&std::path::Path, &std::collections::HashSet<String>)> {
        self.inner().and_then(|i| i.visibility_scope())
    }
    fn flat_scope(&self) -> bool {
        self.inner().is_some_and(|i| i.flat_scope())
    }
    fn prefetch_refs(&self, paths: &[CanonicalPath]) {
        if let Some(i) = self.inner() {
            i.prefetch_refs(paths)
        }
    }
    fn remember_sweep_consult(
        &self,
        path: &std::path::Path,
        key: &crate::model::witnesses::ConsultVerdictKey,
        value: &crate::model::witnesses::ReducedValue,
        read: crate::model::witnesses::Binders,
        cost: crate::util::query_budget::Charge,
    ) {
        if let Some(i) = self.inner() {
            i.remember_sweep_consult(path, key, value, read, cost)
        }
    }

    fn stored_row(
        &self,
        path: &std::path::Path,
        stamp: u64,
        key: &crate::model::witnesses::solver::stored::StoredKey,
    ) -> Option<Arc<crate::model::witnesses::solver::stored::StoredRow>> {
        self.inner().and_then(|i| i.stored_row(path, stamp, key))
    }
    fn reserve_stored_row(&self, path: &std::path::Path, stamp: u64, key: &crate::model::witnesses::solver::stored::StoredKey) -> bool {
        self.inner().is_some_and(|i| i.reserve_stored_row(path, stamp, key))
    }
    fn record_stored_row(
        &self,
        path: &std::path::Path,
        stamp: u64,
        key: &crate::model::witnesses::solver::stored::StoredKey,
        row: crate::model::witnesses::solver::stored::StoredRow,
    ) {
        if let Some(i) = self.inner() {
            i.record_stored_row(path, stamp, key, row)
        }
    }
    fn bag_present(&self, cached: &Arc<CachedModule>) -> Arc<FileAnalysis> {
        self.inner().map_or_else(|| cached.analysis.clone(), |i| i.bag_present(cached))
    }
    fn enriched_present(&self, cached: &Arc<CachedModule>) -> Arc<FileAnalysis> {
        self.inner().map_or_else(|| cached.analysis.clone(), |i| i.enriched_present(cached))
    }
    fn whole_present(&self, cached: &Arc<CachedModule>) -> Arc<FileAnalysis> {
        self.inner().map_or_else(|| cached.analysis.clone(), |i| i.whole_present(cached))
    }
    fn symbols_present(&self, cached: &Arc<CachedModule>) -> Arc<FileAnalysis> {
        self.inner().map_or_else(|| cached.analysis.clone(), |i| i.symbols_present(cached))
    }
    fn refs_present(&self, cached: &Arc<CachedModule>) -> Arc<FileAnalysis> {
        self.inner().map_or_else(|| cached.analysis.clone(), |i| i.refs_present(cached))
    }
    fn sweep_consult_answer(
        &self,
        path: &std::path::Path,
        key: &crate::model::witnesses::ConsultVerdictKey,
    ) -> Option<(Arc<crate::model::witnesses::ReducedValue>, crate::model::witnesses::Binders, crate::util::query_budget::Charge)> {
        self.inner().and_then(|i| i.sweep_consult_answer(path, key))
    }
    fn candidate_may_declare(&self, cached: &Arc<CachedModule>, name: &str, class: &str) -> bool {
        self.inner().is_none_or(|i| i.candidate_may_declare(cached, name, class))
    }
    fn candidate_bag_may_answer(&self, cached: &Arc<CachedModule>, name: &str, class: &str, attributed: bool) -> bool {
        self.inner().is_none_or(|i| i.candidate_bag_may_answer(cached, name, class, attributed))
    }
    fn file_role(&self, path: &CanonicalPath) -> Option<FileRole> {
        self.inner().and_then(|i| i.file_role(path))
    }
    fn cached_by_path(&self, path: &CanonicalPath) -> Option<Arc<CachedModule>> {
        self.inner().and_then(|i| i.cached_by_path(path))
    }

    fn member_ends(&self, class: &str, name: &str) -> MemberEnds {
        self.named(class);
        self.inner().map_or(MemberEnds::Unknown, |i| i.member_ends(class, name))
    }
    fn get_cached(&self, module_name: &str, acquire: Acquire) -> Option<Arc<CachedModule>> {
        self.named(module_name);
        self.inner().and_then(|i| i.get_cached(module_name, acquire))
    }
    fn get_cached_scoped(&self, module_name: &str, visible: &std::collections::HashSet<String>, acquire: Acquire) -> Option<Arc<CachedModule>> {
        self.named(module_name);
        self.inner().and_then(|i| i.get_cached_scoped(module_name, visible, acquire))
    }
    fn def_candidates(&self, name: &str, acquire: Acquire) -> Vec<Arc<CachedModule>> {
        self.named(name);
        self.inner().map_or_else(Vec::new, |i| i.def_candidates(name, acquire))
    }
    fn def_candidates_split(&self, name: &str, acquire: Acquire) -> crate::model::file_analysis::SplitCandidates {
        self.named(name);
        self.inner().map_or_else(Default::default, |i| i.def_candidates_split(name, acquire))
    }
    fn leaf_def_candidates(&self, leaf: &str) -> Vec<Arc<CachedModule>> {
        self.named(leaf);
        self.inner().map_or_else(Vec::new, |i| i.leaf_def_candidates(leaf))
    }
    fn module_member_target(&self, member: &str) -> Option<String> {
        self.named(member);
        self.inner().and_then(|i| i.module_member_target(member))
    }
    fn visible_def_candidates(&self, name: &str, acquire: Acquire) -> Vec<Arc<CachedModule>> {
        self.named(name);
        self.inner().map_or_else(Vec::new, |i| i.visible_def_candidates(name, acquire))
    }
    fn visible_def_candidates_widening(&self, name: &str, acquire: Acquire) -> (Vec<Arc<CachedModule>>, CandidateVerdict) {
        self.named(name);
        self.inner().map_or_else(|| (Vec::new(), CandidateVerdict::Exact), |i| i.visible_def_candidates_widening(name, acquire))
    }
    fn declaring_files(&self, package: &str, name: &str) -> Vec<Arc<CachedModule>> {
        self.named(package);
        self.inner().map_or_else(Vec::new, |i| i.declaring_files(package, name))
    }
    fn files_computing_subs(&self, package: &str) -> Vec<Arc<CachedModule>> {
        self.named(package);
        self.inner().map_or_else(Vec::new, |i| i.files_computing_subs(package))
    }
    fn project_file_at(&self, module: &str) -> bool {
        self.named(module);
        self.inner().is_some_and(|i| i.project_file_at(module))
    }
    fn exports_of(&self, module: &str) -> Option<Arc<crate::model::file_analysis::ModuleExports>> {
        self.named(module);
        self.inner().and_then(|i| i.exports_of(module))
    }
    fn program_of(&self, origin: &FileAnalysis, path: &CanonicalPath) -> Option<Arc<dyn crate::model::file_analysis::Program>> {
        self.inner().and_then(|i| i.program_of(origin, path))
    }
    fn imported_elsewhere(&self, package: &str, name: &str) -> Option<crate::model::file_analysis::SharedImport> {
        self.named(package);
        self.inner().and_then(|i| i.imported_elsewhere(package, name))
    }
    fn candidate_defining_sub(&self, pkg: &str, member: &str) -> Option<Arc<CachedModule>> {
        self.named(pkg);
        self.inner().and_then(|i| i.candidate_defining_sub(pkg, member))
    }
    fn candidate_defining_sub_in_package(&self, module_key: &str, pkg: &str, member: &str) -> Option<Arc<CachedModule>> {
        self.named(module_key);
        self.named(pkg);
        self.inner().and_then(|i| i.candidate_defining_sub_in_package(module_key, pkg, member))
    }
    fn parents_cached(&self, module_name: &str) -> Vec<String> {
        self.named(module_name);
        self.inner().map_or_else(Vec::new, |i| i.parents_cached(module_name))
    }
    fn defining_module_cached(&self, entry: &str, name: &str) -> Option<Arc<CachedModule>> {
        self.named(entry);
        self.inner().and_then(|i| i.defining_module_cached(entry, name))
    }
    fn module_declaring_method_in_package(&self, name: &str, class: &str) -> Option<String> {
        self.named(class);
        self.inner().and_then(|i| i.module_declaring_method_in_package(name, class))
    }
    fn module_path_cached(&self, module_name: &str) -> Option<CanonicalPath> {
        self.named(module_name);
        self.inner().and_then(|i| i.module_path_cached(module_name))
    }
    fn for_each_reexport_module(
        &self,
        start: Vec<String>,
        visit: &mut dyn FnMut(&Arc<CachedModule>) -> std::ops::ControlFlow<()>,
    ) {
        for s in &start {
            self.named(s);
        }
        if let Some(i) = self.inner() {
            i.for_each_reexport_module(start, visit)
        }
    }
    fn for_each_entity_bridged_to(
        &self,
        class_name: &str,
        f: &mut dyn FnMut(&str, &Arc<CachedModule>, &Symbol) -> std::ops::ControlFlow<()>,
    ) {
        self.named(class_name);
        if let Some(i) = self.inner() {
            i.for_each_entity_bridged_to(class_name, f)
        }
    }
    fn for_each_entity_bridged_to_named(
        &self,
        class_name: &str,
        name: &str,
        f: &mut dyn FnMut(&str, &Arc<CachedModule>, &Symbol) -> std::ops::ControlFlow<()>,
    ) {
        self.named(class_name);
        if let Some(i) = self.inner() {
            i.for_each_entity_bridged_to_named(class_name, name, f)
        }
    }
    fn for_each_handler_bridged_to(
        &self,
        class_name: &str,
        f: &mut dyn FnMut(&str, &Arc<CachedModule>, &Symbol) -> std::ops::ControlFlow<()>,
    ) {
        self.named(class_name);
        if let Some(i) = self.inner() {
            i.for_each_handler_bridged_to(class_name, f)
        }
    }
    fn direct_children_of(&self, class: &str) -> Vec<(String, String)> {
        self.named(class);
        self.inner().map_or_else(Vec::new, |i| i.direct_children_of(class))
    }
    fn direct_specializations_of(&self, primary: &str) -> Vec<(String, String)> {
        self.named(primary);
        self.inner().map_or_else(Vec::new, |i| i.direct_specializations_of(primary))
    }
    fn includers_of(&self, header: &str) -> Vec<Arc<CachedModule>> {
        self.named(header);
        self.inner().map_or_else(Vec::new, |i| i.includers_of(header))
    }

    // A plain function or free value by name.
    fn callable_ends(&self, name: &str) -> Option<crate::model::witnesses::Ends> {
        self.free(name);
        self.inner().and_then(|i| i.callable_ends(name))
    }
    fn callable_never_completes(&self, name: &str) -> bool {
        self.free(name);
        self.inner().is_some_and(|i| i.callable_never_completes(name))
    }
    fn modules_with_symbol(&self, name: &str) -> Vec<String> {
        self.free(name);
        self.inner().map_or_else(Vec::new, |i| i.modules_with_symbol(name))
    }
    fn module_has_symbol(&self, name: &str, module: &str) -> bool {
        self.free(name);
        self.inner().is_some_and(|i| i.module_has_symbol(name, module))
    }
    fn find_exporters(&self, func_name: &str) -> Vec<String> {
        self.free(func_name);
        self.inner().map_or_else(Vec::new, |i| i.find_exporters(func_name))
    }
    fn ref_candidate_paths(&self, keys: &[String]) -> Vec<CanonicalPath> {
        for k in keys {
            self.free(k);
        }
        self.inner().map_or_else(Vec::new, |i| i.ref_candidate_paths(keys))
    }

    // The whole index.
    fn ref_indexed_paths(&self) -> std::collections::HashSet<CanonicalPath> {
        self.whole();
        self.inner().map_or_else(Default::default, |i| i.ref_indexed_paths())
    }
    fn for_each_cached(&self, f: &mut dyn FnMut(&str, &Arc<CachedModule>)) {
        self.whole();
        if let Some(i) = self.inner() {
            i.for_each_cached(f)
        }
    }
    fn for_each_cached_file(&self, f: &mut dyn FnMut(&Arc<CachedModule>)) {
        self.whole();
        if let Some(i) = self.inner() {
            i.for_each_cached_file(f)
        }
    }
    fn for_each_workspace_file(&self, f: &mut dyn FnMut(&Arc<CachedModule>)) {
        self.whole();
        if let Some(i) = self.inner() {
            i.for_each_workspace_file(f)
        }
    }
    fn for_each_loader_shape(&self, f: &mut dyn FnMut(&str, &InferredType)) {
        self.whole();
        if let Some(i) = self.inner() {
            i.for_each_loader_shape(f)
        }
    }
    fn complete_module_names(&self, prefix: &str) -> Vec<(String, Option<crate::model::file_analysis::FileRole>)> {
        self.whole();
        self.inner().map_or_else(Vec::new, |i| i.complete_module_names(prefix))
    }
    fn visible_defs_with_prefix(
        &self,
        prefix: &str,
        visible: &std::collections::HashSet<String>,
    ) -> Vec<(String, Arc<CachedModule>)> {
        self.whole();
        self.inner().map_or_else(Vec::new, |i| i.visible_defs_with_prefix(prefix, visible))
    }
    fn defs_with_prefix(&self, prefix: &str) -> Vec<(String, Vec<Arc<CachedModule>>)> {
        self.whole();
        self.inner().map_or_else(Vec::new, |i| i.defs_with_prefix(prefix))
    }
}
