//! The one way a chase reaches the module index. A chase over a file whose
//! answers another file will read withholds the index (a stored answer must
//! not freeze another file's answer) and holds each question it would have
//! put to it as an unknown (`IndexReads::residual`).

use crate::model::file_analysis::Acquire;
use std::collections::HashMap;
use std::sync::Arc;

use super::WitnessAttachment;
use crate::model::file_analysis::{
    CachedModule, CandidateVerdict, CrossFileLookup, FileAnalysis, FileRole, InferredType, MemberEnds, SymKind, SymbolTable, Symbol, SymbolId, Wrote, Unseen,
};
use crate::util::canonical_path::CanonicalPath;

enum Reach<'a> {
    Live(&'a dyn CrossFileLookup),
    /// Withheld, and each exit is held as an unknown of the answer's
    /// system: a question the reader's own index answers (`holds_exits`).
    /// The file's own other keys are exits too: the system of the one key
    /// named stops at every question something else already answers.
    /// No key is named where the chase reads code, which has none.
    Residual(Option<WitnessAttachment>),
    /// `Residual`, for a reader that takes every key of the file together.
    OneKey(WitnessAttachment, &'a EdgeReads),
    Absent,
}

/// What answering a file's keys one at a time (`IndexReads::residual_of`)
/// left for something else to say, over all of them.
#[derive(Default)]
pub struct EdgeReads {
    /// The keys of the file held as questions.
    pub keys: std::cell::RefCell<Vec<WitnessAttachment>>,
    /// Each fact of another file an answer went on without, by what was
    /// asked: a chase that finds none takes the branch an absent one takes,
    /// so an edit that asks another is an edit of what the file answers.
    pub asked: std::cell::RefCell<std::collections::BTreeSet<String>>,
    /// The calls whose ends this file does not say, each once: what a value
    /// that stands or falls with one is held under
    /// (`Question::HoldsIf`, by its index here).
    waits: std::cell::RefCell<(Vec<Wait>, HashMap<Wait, u32>)>,
    /// How a callable of the file ends, where a call decides it: the arm of
    /// the callable, and the call.
    pub ends: std::cell::RefCell<std::collections::BTreeSet<(String, u32)>>,
    /// Something stood or fell with a call and no term says which: only the
    /// file's equations say what it answers.
    pub unsaid: std::cell::Cell<bool>,
    /// What each part of the ways out waits on: one list, however many
    /// values are held under it.
    pub(super) parts: std::cell::RefCell<HashMap<crate::model::file_analysis::WayPart, super::solver::listed::Calls>>,
    /// The subs an earlier one of their package and name hides, each with
    /// how many do.
    hidden: std::cell::OnceCell<HashMap<SymbolId, u32>>,
}

/// A call whose ends wait on another file, named by what an edit elsewhere in
/// this one leaves alone.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Wait {
    pub what: String,
    /// The receiver that picks the callee, and where it is read: its own
    /// system says what it is.
    pub receiver: Option<(WitnessAttachment, tree_sitter::Point)>,
}

impl EdgeReads {
    /// What tells `sub` apart where its package and name ask for another: the
    /// sub that answers for a name takes it (`write_back_sub_return_types`), so all
    /// but one of a package's unnamed subs are told by their place among them.
    pub(crate) fn told_apart(&self, symbols: &SymbolTable, sub: &Symbol) -> Option<String> {
        let hidden = self.hidden.get_or_init(|| {
            let mut met: HashMap<(Option<&str>, &str), u32> = HashMap::new();
            let mut hidden = HashMap::new();
            let subs = |behind: bool| {
                symbols.every().filter(move |s| matches!(s.kind, SymKind::Sub | SymKind::Method) && s.flags.stands_behind() == behind)
            };
            for s in subs(false).chain(subs(true)) {
                let before = met.entry((s.package.as_deref(), &s.name)).or_default();
                if *before > 0 {
                    hidden.insert(s.id, *before);
                }
                *before += 1;
            }
            hidden
        });
        let nth = hidden.get(&sub.id)?;
        Some(format!("{} {} {nth}", sub.package.as_deref().unwrap_or(""), sub.name))
    }

    pub(super) fn wait(&self, wait: Wait) -> u32 {
        let (list, at) = &mut *self.waits.borrow_mut();
        *at.entry(wait).or_insert_with_key(|w| {
            list.push(w.clone());
            list.len() as u32 - 1
        })
    }

    pub fn nth_wait(&self, n: usize) -> Option<Wait> {
        self.waits.borrow().0.get(n).cloned()
    }
}

pub struct IndexReads<'a> {
    reach: Reach<'a>,
    /// The file the chase reads through this handle (`within`).
    home: Option<&'a FileAnalysis>,
}

impl<'a> IndexReads<'a> {
    /// The index a chase reads, or none for a question with no index in
    /// reach (a build-time fold, a test).
    pub fn new(index: Option<&'a dyn CrossFileLookup>) -> Self {
        Self { reach: index.map_or(Reach::Absent, Reach::Live), home: None }
    }

    /// An index that holds nothing, under which each exit of the chase is
    /// held as a question (`AuxOp::Ask`) the reader answers with its own
    /// index: what a stored answer leaves open. What the file itself answers
    /// under a key other than `of` is held as a question too, so each system
    /// says its own part once, however the file's subs call each other.
    pub fn residual(of: WitnessAttachment) -> Self {
        Self { reach: Reach::Residual(Some(of)), home: None }
    }

    /// [`IndexReads::residual`] with no key to stop at: the file answers all it
    /// can, and only what it asks other files is held.
    pub fn outside_held() -> Self {
        Self { reach: Reach::Residual(None), home: None }
    }

    /// [`IndexReads::residual`] for a reader that takes every key of the file
    /// together.
    /// `reads` takes what the run left to them and to other files.
    pub fn residual_of(of: WitnessAttachment, reads: &'a EdgeReads) -> Self {
        Self { reach: Reach::OneKey(of, reads), home: None }
    }

    /// This handle, held by a chase of `file`. A chase that steps into
    /// another file hands it this one as its index, so every file on the way
    /// is found by the values it wrote (`file_of_source`).
    pub(crate) fn within(self, file: &'a FileAnalysis) -> Self {
        IndexReads { home: Some(file), ..self }
    }

    /// How a plugin's code this chase reads reaches the index: as the chase
    /// does. The code has no keys of its own to stop at, so a one-key chase
    /// holds only what it asks other files.
    pub(super) fn for_code(&self) -> IndexReads<'_> {
        let reach = match self.reach {
            Reach::Live(_) => Reach::Live(self),
            Reach::Residual(..) | Reach::OneKey(..) => Reach::Residual(None),
            Reach::Absent => Reach::Absent,
        };
        IndexReads { reach, home: None }
    }

    /// The one key this chase answers, when every other is held.
    pub(super) fn one_key(&self) -> Option<&WitnessAttachment> {
        match &self.reach {
            Reach::OneKey(of, _) => Some(of),
            Reach::Residual(of) => of.as_ref(),
            _ => None,
        }
    }

    /// The key whose stored row this chase makes.
    pub(super) fn row_of(&self) -> Option<&WitnessAttachment> {
        match &self.reach {
            Reach::Residual(of) => of.as_ref(),
            _ => None,
        }
    }

    /// Is each exit held as a question rather than left unanswered?
    pub fn holds_exits(&self) -> bool {
        matches!(self.reach, Reach::Residual(..) | Reach::OneKey(..))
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
    /// all.
    pub fn answering(&self) -> Option<&dyn CrossFileLookup> {
        match self.reach {
            Reach::Live(_) => Some(self),
            _ => None,
        }
    }

    /// Where a one-key run records what it leaves open.
    pub(super) fn left_open(&self) -> Option<&'a EdgeReads> {
        match self.reach {
            Reach::OneKey(_, reads) => Some(reads),
            _ => None,
        }
    }

    fn asked(&self, what: &str, of: &[&str]) {
        if let Some(reads) = self.left_open() {
            reads.asked.borrow_mut().insert(format!("{what} {}", of.join(" ")));
        }
    }

    fn inner(&self) -> Option<&'a dyn CrossFileLookup> {
        match self.reach {
            Reach::Live(idx) => Some(idx),
            _ => None,
        }
    }
}

/// Every method is spelled out, never left to the trait's default, which
/// answers from the trait's stand-in instead of the index's own.
impl CrossFileLookup for IndexReads<'_> {
    // Mechanics: when and how the index answers, no fact of a file.
    fn identity(&self) -> usize {
        match self.reach {
            Reach::Live(idx) => idx.identity(),
            _ => self as *const Self as *const () as usize,
        }
    }
    fn ancestry_identity(&self, class: &str) -> usize {
        match self.reach {
            Reach::Live(idx) => idx.ancestry_identity(class),
            _ => self.identity(),
        }
    }
    fn from_any_thread(&self) -> Option<&(dyn CrossFileLookup + Sync)> {
        None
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
    fn include_scope(&self) -> Option<(&std::path::Path, &std::collections::HashSet<String>)> {
        self.inner().and_then(|i| i.include_scope())
    }
    fn flat_scope(&self) -> bool {
        self.inner().is_some_and(|i| i.flat_scope())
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
    fn file_of_source(&self, source: super::SourceMark) -> Option<Wrote<'_>> {
        let home = self.home.filter(|fa| !fa.bag_is_evicted() && fa.witnesses.source() == Some(source));
        home.map(Wrote::OnTheWay).or_else(|| self.inner()?.file_of_source(source))
    }

    fn member_ends(&self, class: &str, name: &str) -> MemberEnds {
        self.asked("member_ends", &[class, name]);
        self.inner().map_or(MemberEnds::Unknown, |i| i.member_ends(class, name))
    }
    fn get_cached(&self, module_name: &str, acquire: Acquire) -> Option<Arc<CachedModule>> {
        self.asked("get_cached", &[module_name]);
        self.inner().and_then(|i| i.get_cached(module_name, acquire))
    }
    fn get_cached_scoped(&self, module_name: &str, visible: &std::collections::HashSet<String>, acquire: Acquire) -> Option<Arc<CachedModule>> {
        self.asked("get_cached_scoped", &[module_name]);
        self.inner().and_then(|i| i.get_cached_scoped(module_name, visible, acquire))
    }
    fn def_candidates(&self, name: &str, acquire: Acquire) -> Vec<Arc<CachedModule>> {
        self.asked("def_candidates", &[name]);
        self.inner().map_or_else(Vec::new, |i| i.def_candidates(name, acquire))
    }
    fn def_candidates_split(&self, name: &str, acquire: Acquire) -> crate::model::file_analysis::SplitCandidates {
        self.asked("def_candidates_split", &[name]);
        self.inner().map_or_else(Default::default, |i| i.def_candidates_split(name, acquire))
    }
    fn leaf_def_candidates(&self, leaf: &str) -> Vec<Arc<CachedModule>> {
        self.asked("leaf_def_candidates", &[leaf]);
        self.inner().map_or_else(Vec::new, |i| i.leaf_def_candidates(leaf))
    }
    fn module_member_targets(&self, module: &str, leaf: &str, names: &crate::model::file_analysis::NameSpellings) -> crate::model::file_analysis::MemberNames {
        self.asked("module_member_targets", &[module, leaf]);
        self.inner().map_or_else(Default::default, |i| i.module_member_targets(module, leaf, names))
    }
    fn visible_def_candidates(&self, name: &str, acquire: Acquire) -> Vec<Arc<CachedModule>> {
        self.asked("visible_def_candidates", &[name]);
        self.inner().map_or_else(Vec::new, |i| i.visible_def_candidates(name, acquire))
    }
    fn visible_declarers(&self, name: &str, acquire: Acquire) -> crate::model::file_analysis::Declarers {
        self.asked("visible_declarers", &[name]);
        self.inner().map_or_else(Default::default, |i| i.visible_declarers(name, acquire))
    }
    fn by_program(&self, files: Vec<Arc<CachedModule>>) -> Vec<Vec<Arc<CachedModule>>> {
        match self.inner() {
            Some(i) => i.by_program(files),
            None => vec![files],
        }
    }
    fn always_runs_one_of(&self, asker: &std::path::Path, files: &[Arc<CachedModule>], unseen: Unseen) -> bool {
        self.inner().is_none_or(|i| i.always_runs_one_of(asker, files, unseen))
    }
    fn programs_of(&self, asker: &std::path::Path) -> Option<u64> {
        self.inner().and_then(|i| i.programs_of(asker))
    }
    fn visible_def_candidates_widening(&self, name: &str, acquire: Acquire) -> (Vec<Arc<CachedModule>>, CandidateVerdict) {
        self.asked("visible_def_candidates_widening", &[name]);
        self.inner().map_or_else(|| (Vec::new(), CandidateVerdict::Exact), |i| i.visible_def_candidates_widening(name, acquire))
    }
    fn declaring_files(&self, package: &str, name: &str) -> Vec<Arc<CachedModule>> {
        self.asked("declaring_files", &[package, name]);
        self.inner().map_or_else(Vec::new, |i| i.declaring_files(package, name))
    }
    fn bodiless_files(&self, package: &str, name: &str) -> Vec<Arc<CachedModule>> {
        self.asked("bodiless_files", &[package, name]);
        self.inner().map_or_else(Vec::new, |i| i.bodiless_files(package, name))
    }
    fn looked_for_in_vain(&self, module: &str) -> bool {
        self.asked("looked_for_in_vain", &[module]);
        self.inner().is_some_and(|i| i.looked_for_in_vain(module))
    }
    fn files_computing_subs(&self, package: &str) -> Vec<Arc<CachedModule>> {
        self.asked("files_computing_subs", &[package]);
        self.inner().map_or_else(Vec::new, |i| i.files_computing_subs(package))
    }
    fn unplaced_installs(&self, name: &str) -> Vec<crate::model::file_analysis::NamedClasses> {
        self.asked("unplaced_installs", &[name]);
        self.inner().map_or_else(Vec::new, |i| i.unplaced_installs(name))
    }
    fn project_file_at(&self, module: &str) -> bool {
        self.asked("project_file_at", &[module]);
        self.inner().is_some_and(|i| i.project_file_at(module))
    }
    fn exports_of(&self, module: &str) -> Option<Arc<crate::model::file_analysis::ModuleExports>> {
        self.asked("exports_of", &[module]);
        self.inner().and_then(|i| i.exports_of(module))
    }
    fn program_of(&self, origin: &FileAnalysis, path: &CanonicalPath) -> Option<Arc<dyn crate::model::file_analysis::Program>> {
        self.inner().and_then(|i| i.program_of(origin, path))
    }
    fn imported_elsewhere(&self, package: &str, name: &str) -> Option<crate::model::file_analysis::SharedImport> {
        self.asked("imported_elsewhere", &[package, name]);
        self.inner().and_then(|i| i.imported_elsewhere(package, name))
    }
    fn above_cached(&self, module_name: &str) -> crate::model::file_analysis::Above {
        self.asked("above_cached", &[module_name]);
        self.inner().map_or_else(Default::default, |i| i.above_cached(module_name))
    }
    fn module_path_cached(&self, module_name: &str) -> Option<CanonicalPath> {
        self.asked("module_path_cached", &[module_name]);
        self.inner().and_then(|i| i.module_path_cached(module_name))
    }
    fn for_each_entity_bridged_to(
        &self,
        class_name: &str,
        f: &mut dyn FnMut(&str, &Arc<CachedModule>, &Symbol) -> std::ops::ControlFlow<()>,
    ) {
        self.asked("for_each_entity_bridged_to", &[class_name]);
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
        self.asked("for_each_entity_bridged_to_named", &[class_name, name]);
        if let Some(i) = self.inner() {
            i.for_each_entity_bridged_to_named(class_name, name, f)
        }
    }
    fn for_each_handler_bridged_to(
        &self,
        class_name: &str,
        f: &mut dyn FnMut(&str, &Arc<CachedModule>, &Symbol) -> std::ops::ControlFlow<()>,
    ) {
        self.asked("for_each_handler_bridged_to", &[class_name]);
        if let Some(i) = self.inner() {
            i.for_each_handler_bridged_to(class_name, f)
        }
    }
    fn direct_children_of(&self, class: &str) -> Vec<String> {
        self.asked("direct_children_of", &[class]);
        self.inner().map_or_else(Vec::new, |i| i.direct_children_of(class))
    }
    fn direct_specializations_of(&self, primary: &str) -> Vec<(String, String)> {
        self.asked("direct_specializations_of", &[primary]);
        self.inner().map_or_else(Vec::new, |i| i.direct_specializations_of(primary))
    }
    fn includers_of(&self, header: &str) -> Vec<Arc<CachedModule>> {
        self.asked("includers_of", &[header]);
        self.inner().map_or_else(Vec::new, |i| i.includers_of(header))
    }

    // A plain function or free value by name.
    fn callable_ends(&self, name: &str) -> Option<crate::model::witnesses::Ends> {
        self.asked("callable_ends", &[name]);
        self.inner().and_then(|i| i.callable_ends(name))
    }
    fn callable_never_completes(&self, name: &str) -> bool {
        self.asked("callable_never_completes", &[name]);
        self.inner().is_some_and(|i| i.callable_never_completes(name))
    }
    fn callable_declared(&self, name: &str) -> bool {
        self.asked("callable_declared", &[name]);
        self.inner().is_some_and(|i| i.callable_declared(name))
    }
    fn modules_with_symbol(&self, name: &str) -> Vec<String> {
        self.asked("modules_with_symbol", &[name]);
        self.inner().map_or_else(Vec::new, |i| i.modules_with_symbol(name))
    }
    fn module_has_symbol(&self, name: &str, module: &str) -> bool {
        self.asked("module_has_symbol", &[name, module]);
        self.inner().is_some_and(|i| i.module_has_symbol(name, module))
    }
    fn find_exporters(&self, func_name: &str) -> Vec<String> {
        self.asked("find_exporters", &[func_name]);
        self.inner().map_or_else(Vec::new, |i| i.find_exporters(func_name))
    }
    fn ref_candidate_paths(&self, keys: &[String]) -> Vec<CanonicalPath> {
        self.asked("ref_candidate_paths", &keys.iter().map(String::as_str).collect::<Vec<_>>());
        self.inner().map_or_else(Vec::new, |i| i.ref_candidate_paths(keys))
    }

    fn with_callers(&self, name: &str, read: &mut crate::model::file_analysis::ReadCallers) {
        self.asked("with_callers", &[name]);
        if let Some(i) = self.inner() {
            i.with_callers(name, read);
        }
    }

    // The whole index.
    fn ref_indexed_paths(&self) -> std::collections::HashSet<CanonicalPath> {
        self.asked("ref_indexed_paths", &[]);
        self.inner().map_or_else(Default::default, |i| i.ref_indexed_paths())
    }
    fn for_each_cached(&self, f: &mut dyn FnMut(&str, &Arc<CachedModule>)) {
        self.asked("for_each_cached", &[]);
        if let Some(i) = self.inner() {
            i.for_each_cached(f)
        }
    }
    fn for_each_cached_file(&self, f: &mut dyn FnMut(&Arc<CachedModule>)) {
        self.asked("for_each_cached_file", &[]);
        if let Some(i) = self.inner() {
            i.for_each_cached_file(f)
        }
    }
    fn for_each_workspace_file(&self, f: &mut dyn FnMut(&Arc<CachedModule>)) {
        self.asked("for_each_workspace_file", &[]);
        if let Some(i) = self.inner() {
            i.for_each_workspace_file(f)
        }
    }
    fn for_each_loader_shape(&self, f: &mut dyn FnMut(&str, &crate::model::file_analysis::ConfigSlot, &InferredType)) {
        self.asked("for_each_loader_shape", &[]);
        if let Some(i) = self.inner() {
            i.for_each_loader_shape(f)
        }
    }
    fn for_each_class_name(&self, f: &mut dyn FnMut(&str)) {
        self.asked("for_each_class_name", &[]);
        if let Some(i) = self.inner() {
            i.for_each_class_name(f)
        }
    }
    fn for_each_filed_name(
        &self,
        f: &mut dyn FnMut(&str, crate::model::file_analysis::NameTable, Option<crate::model::file_analysis::FileRole>),
    ) {
        self.asked("for_each_filed_name", &[]);
        if let Some(i) = self.inner() {
            i.for_each_filed_name(f)
        }
    }
    fn names_seen(&self) -> crate::model::file_analysis::NamesSeen {
        self.asked("names_seen", &[]);
        self.inner().map_or_else(Default::default, |i| i.names_seen())
    }
    fn complete_module_names(&self, prefix: &str) -> Vec<(String, Option<crate::model::file_analysis::FileRole>)> {
        self.asked("complete_module_names", &[prefix]);
        self.inner().map_or_else(Vec::new, |i| i.complete_module_names(prefix))
    }
    fn visible_defs_with_prefix(
        &self,
        prefix: &str,
        visible: &std::collections::HashSet<String>,
    ) -> Vec<(String, Arc<CachedModule>)> {
        self.asked("visible_defs_with_prefix", &[prefix]);
        self.inner().map_or_else(Vec::new, |i| i.visible_defs_with_prefix(prefix, visible))
    }
}
