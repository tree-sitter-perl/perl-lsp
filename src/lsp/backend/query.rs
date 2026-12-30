//! The single blocking hop for query verbs (`run_query`) and the context
//! (`QueryCx`) a blocking closure resolves through.
//!
//! Set construction/projection, the relational row search, and the
//! rehydration readers all do real I/O (SQLite + zstd decode on LRU miss,
//! `fs` reads) — so the blocking decision rides THIS API, not per-handler
//! memory: a `QueryCx` is minted only inside `run_query`'s hop, so
//! holding one proves the code is off the reactor.
//! `layering_tests::query_verbs_route_through_run_query` pins the raw
//! spellings out of the handler file.
//!
//! WHY THE DISCIPLINE IS ABSOLUTE: tower-lsp 0.20's `serve()` polls the
//! stdin reader and EVERY handler future inside ONE `join!`ed task —
//! `buffer_unordered(4)` gives concurrency within that single task, not
//! across threads. Synchronous CPU inside any handler future therefore
//! stalls every other in-flight verb AND the message reader until it
//! yields (measured: one inline open-doc enrichment against a 138k-file
//! workspace took 344 s and made every hover/definition/completion time
//! out behind it — the post-cold-index availability hole). The rule this
//! implies: NO synchronous CPU in a handler future, ever — heavy work
//! goes through `run_query` or `IndexHandle::read` (diagnostics derivation:
//! `DiagCtx::publish`). The backend holds the index as an `IndexHandle`, so
//! code that needs it has no other way to it.

use super::*;
use crate::util::slow_files::Work;
use crate::util::timings::current_file_scope;

/// The request being answered and the file it is about.
pub(super) struct Question {
    request: &'static str,
    file: Option<std::path::PathBuf>,
}

impl Question {
    pub(super) fn about(request: &'static str, uri: &Url) -> Self {
        Question { request, file: uri.to_file_path().ok() }
    }

    pub(super) fn of_the_workspace(request: &'static str) -> Self {
        Question { request, file: None }
    }
}

impl Backend {
    /// The one blocking hop for query verbs: moves the store + hub handles
    /// onto the blocking pool and runs `f` there. Handlers snapshot their
    /// open-doc state (`Arc<FileAnalysis>`, text, language) BEFORE calling —
    /// the guard discipline on `Document::analysis` is unchanged.
    ///
    /// `question` is what the slow-file report says of a verb that takes
    /// seconds.
    ///
    /// `policy` is what the verb owes its reader. All but an `Interactive`
    /// verb's reads wait for each dependency they miss, up to the policy's
    /// limit: a call whose type comes through a class still loading would
    /// otherwise drop out of the answer without a word.
    pub(super) async fn run_query<T, F>(&self, question: Question, policy: WaitPolicy, f: F) -> Result<T>
    where
        F: FnOnce(&QueryCx) -> T + Send + 'static,
        T: Send + 'static,
    {
        let limit = std::time::Duration::from_millis(self.wait_cap(policy));
        let open_docs = Arc::clone(&self.open_docs);
        let (answer, missed) = self.module_index.read(move |module_index| {
            let cx = QueryCx { open_docs, module_index };
            let _file = current_file_scope(Work::Answering(question.request.into()), question.file.as_deref());
            // One answer memo per request: every reader the verb runs asks
            // the same cross-file key owners (`docs/adr/answer-memo.md`).
            let _answers = crate::model::witnesses::FoldMemoScope::for_request(cx.lookup());
            if policy == WaitPolicy::Interactive {
                (f(&cx), Vec::new())
            } else {
                cx.index().waiting_for(limit, || f(&cx))
            }
        })
        .await
        .map_err(|_| tower_lsp::jsonrpc::Error::internal_error())?;
        if !missed.is_empty() {
            log::debug!("answered without {}", missed.join(", "));
            self.fell_short(policy, Missing::Dependencies).await?;
        }
        Ok(answer)
    }

    /// The one way a verb answers on the handler's own thread, from the open
    /// document. Every other request waits meanwhile (see the module doc), so
    /// this is for what a walk of the one document answers. It has no index,
    /// so a verb that types anything or reads another file is a `run_query`.
    pub(super) fn answer_open<T>(
        &self,
        request: &'static str,
        uri: &Url,
        f: impl FnOnce(&crate::index::document::Document) -> Option<T>,
    ) -> Result<Option<T>> {
        let Some(doc) = self.open_docs.get_open(uri) else { return self.not_ready_or_null(uri) };
        let _file = current_file_scope(Work::Answering(request.into()), doc.path.as_deref());
        Ok(f(&doc))
    }
}

/// What a blocking query closure reaches the stores through. Only
/// `run_query` constructs one.
pub(super) struct QueryCx<'i> {
    open_docs: Arc<OpenDocs>,
    module_index: &'i ModuleIndex,
}

impl QueryCx<'_> {
    pub(super) fn open_docs(&self) -> &OpenDocs {
        &self.open_docs
    }

    pub(super) fn index(&self) -> &ModuleIndex {
        self.module_index
    }

    /// The process index as the lookup trait `set()` and the slot-shaped
    /// pre-set lanes (include tokens, raw-word fallbacks) consume.
    pub(super) fn lookup(&self) -> &dyn crate::model::file_analysis::CrossFileLookup {
        self.module_index
    }

    /// The one set-construction spelling behind the blocking hop.
    pub(super) fn set<'a>(
        &'a self,
        lookup: &'a dyn crate::model::file_analysis::CrossFileLookup,
        analysis: &'a crate::model::file_analysis::FileAnalysis,
        uri: &Url,
        point: tree_sitter::Point,
        scope: crate::index::resolve::OverrideScope,
    ) -> crate::index::resolve::CandidateSet<'a> {
        crate::index::resolve::resolve(
            &self.open_docs,
            analysis,
            self.open_docs.key_of(uri),
            point,
            Some(lookup),
            scope,
        )
    }

    /// `set()` for a caller that already holds a `FileKey` — the hierarchy
    /// handlers re-anchor at an ITEM's file, which is Path-keyed when closed.
    pub(super) fn set_at<'a>(
        &'a self,
        lookup: &'a dyn crate::model::file_analysis::CrossFileLookup,
        analysis: &'a crate::model::file_analysis::FileAnalysis,
        key: FileKey,
        point: tree_sitter::Point,
        scope: crate::index::resolve::OverrideScope,
    ) -> crate::index::resolve::CandidateSet<'a> {
        crate::index::resolve::resolve(&self.open_docs, analysis, key, point, Some(lookup), scope)
    }

    /// The analysis + key a hierarchy ITEM re-anchors at.
    /// Hierarchy requests (supertypes/subtypes/incoming/outgoing) hand back
    /// an item pointing at a file that need not be open; this resolves it
    /// across the same tiers the reference walk sweeps (open doc, workspace
    /// entry, cached registration — rehydrated when evicted). Closed files
    /// key by Path so tier attribution matches the CLI mirrors.
    pub(super) fn item_anchor(
        &self,
        uri: &Url,
    ) -> Option<(Arc<crate::model::file_analysis::FileAnalysis>, FileKey)> {
        if let Some(doc) = self.open_docs.get_open(uri) {
            return Some((Arc::clone(&doc.analysis), FileKey::Url(uri.clone(), doc.canonical_path.clone())));
        }
        let path = uri.to_file_path().ok()?;
        let key = FileKey::Path(crate::util::canonical_path::CanonicalPath::resolve(path));
        let analysis =
            crate::index::resolve::analysis_for_key(&self.open_docs, Some(self.module_index), &key)?;
        Some((analysis, key))
    }

    /// workspace/symbol's hits, of those `wanted`.
    pub(super) fn search_symbols(
        &self,
        query: &str,
        wanted: impl Fn(&crate::index::symbol_search::SymbolHit) -> bool,
    ) -> crate::index::symbol_search::SymbolSearch {
        crate::index::symbol_search::search(query, &self.open_docs, self.module_index, wanted)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::timings::current_file;
    use tower_lsp::{LanguageServer, LspService};

    /// Both ways a verb answers name the file it is about, for the slow-file
    /// report.
    #[tokio::test]
    async fn a_verb_names_the_file_it_is_about() {
        let (service, _socket) = LspService::new(Backend::new);
        let backend = service.inner();
        let uri = Url::from_file_path("/w/shop.pl").unwrap();
        backend
            .did_open(DidOpenTextDocumentParams {
                text_document: TextDocumentItem::new(uri.clone(), "perl".into(), 1, "sub total { 1 }\n".into()),
            })
            .await;
        let hopped = backend.run_query(Question::about("hover", &uri), WaitPolicy::Interactive, |_| current_file()).await;
        assert_eq!(hopped.unwrap().as_deref(), Some("/w/shop.pl"));
        let inline = backend.answer_open("foldingRange", &uri, |_| current_file());
        assert_eq!(inline.unwrap().as_deref(), Some("/w/shop.pl"));
    }
}
