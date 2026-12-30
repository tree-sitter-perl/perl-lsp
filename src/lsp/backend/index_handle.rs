//! The index as the message loop holds it.
//!
//! Every handler future runs on the one task that also reads the editor's
//! messages (see `query`), and most questions put to the index can solve
//! types, for seconds on a big file. So nothing that runs on that task holds
//! a `ModuleIndex`: it holds an `IndexHandle`, which hands the index over
//! only on the blocking pool (`read`) and passes on by name the few calls
//! that set a mark or queue an ask and return.

use std::future::Future;
use std::sync::Arc;

use tokio::task::JoinHandle;
use tower_lsp::Client;

use crate::index::module_index::{ModuleIndex, SurfaceDirty};
use crate::model::file_analysis::FileAnalysis;
use crate::util::canonical_path::WorkspaceRoot;

/// The field stays private to this module: that is what makes a question
/// asked on the message loop a compile error.
#[derive(Clone)]
pub(super) struct IndexHandle(Arc<ModuleIndex>);

impl IndexHandle {
    pub(super) fn new(client: Client, on_refresh: impl Fn() + Send + Sync + 'static) -> Self {
        IndexHandle(Arc::new(ModuleIndex::new(client, on_refresh)))
    }

    /// Run `f` with the index on the blocking pool. It starts at once, so a
    /// caller with nothing to do afterwards may drop what this returns.
    pub(super) fn read<T: Send + 'static>(
        &self,
        f: impl FnOnce(&ModuleIndex) -> T + Send + 'static,
    ) -> JoinHandle<T> {
        let index = Arc::clone(&self.0);
        tokio::task::spawn_blocking(move || f(&index))
    }

    pub(super) fn workspace_root(&self) -> Option<WorkspaceRoot> {
        self.0.workspace_root()
    }

    pub(super) fn set_workspace_root(&self, root: Option<&WorkspaceRoot>) {
        self.0.set_workspace_root(root);
    }

    pub(super) fn mark_long_lived(&self) {
        self.0.mark_long_lived();
    }

    /// Queue what the file names for the resolver thread.
    pub(super) fn request_demand_of(&self, analysis: &FileAnalysis) {
        self.0.request_demand_of(analysis);
    }

    pub(super) fn note_map_input_changed(&self, path: &std::path::Path) -> bool {
        self.0.note_map_input_changed(path)
    }

    pub(super) fn mark_doc_open(&self, path: &std::path::Path) {
        self.0.mark_doc_open(path);
    }

    /// The document closed. Its mark is gone when this returns, so a reopen
    /// that comes next is not undone; whom the close dirtied is worked out on
    /// the blocking pool.
    pub(super) fn doc_closed(
        &self,
        path: &std::path::Path,
    ) -> impl Future<Output = Option<SurfaceDirty>> + Send + 'static {
        let closed = self.0.mark_doc_closed(path);
        let reconciled = self.read(move |index| closed.reconcile(index));
        async move { reconciled.await.ok().flatten() }
    }
}

#[cfg(test)]
mod tests {
    use crate::lsp::backend::Backend;
    use tower_lsp::lsp_types::*;
    use tower_lsp::{LanguageServer, LspService};

    /// Every question to the index goes through `read`, and `read` never
    /// answers on the thread that reads the editor's messages.
    #[tokio::test]
    async fn the_index_answers_off_the_message_loop() {
        let (service, _socket) = LspService::new(Backend::new);
        let message_loop = std::thread::current().id();
        let answered_on = service.inner().module_index.read(|_| std::thread::current().id()).await.unwrap();
        assert_ne!(answered_on, message_loop);
    }

    #[tokio::test]
    async fn signature_help_answers_from_the_open_buffer() {
        let (service, _socket) = LspService::new(Backend::new);
        let backend = service.inner();
        let uri = Url::from_file_path("/w/shop.pl").unwrap();
        let text = "sub total { my ($price, $count) = @_; }\ntotal(1, 2);\n";
        backend
            .did_open(DidOpenTextDocumentParams {
                text_document: TextDocumentItem::new(uri.clone(), "perl".into(), 1, text.into()),
            })
            .await;
        let help = backend
            .signature_help(SignatureHelpParams {
                context: None,
                text_document_position_params: TextDocumentPositionParams::new(
                    TextDocumentIdentifier::new(uri),
                    Position::new(1, 9),
                ),
                work_done_progress_params: Default::default(),
            })
            .await
            .unwrap()
            .expect("the cursor is in a call");
        assert_eq!((help.signatures[0].label.as_str(), help.active_parameter), ("total($price, $count)", Some(1)));
    }
}
