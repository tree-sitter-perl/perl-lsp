//! The walk driver: CST descent costs heap, not native stack.
//!
//! `visit_node` dispatches one node and *queues* whatever it wants walked
//! next; `drive_walk` pops that queue until it drains. Depth therefore grows
//! a `Vec`, not the call stack — which matters because a stack overflow is a
//! fatal abort no `catch_unwind` can net, so a single deeply-nested generated
//! file would otherwise take the whole server down (see `MAX_CST_DEPTH`).
//!
//! **Tasks pop in reverse push order.** Push the work that must run LAST
//! first. The `*_then` combinators encode that inversion so visitors don't
//! have to: they read top-to-bottom as "walk this subtree, then do that".

use super::*;

/// One unit of pending walk work.
pub(super) enum WalkTask<'a> {
    /// Dispatch a node through `visit_node`.
    Visit(Node<'a>),
    /// Work a visitor deferred until its subtree finished. Captures owned
    /// data only (`Node` is `Copy`) — never a borrow of the builder.
    Then(Box<dyn FnOnce(&mut Builder<'a>) + 'a>),
}

impl<'a> Builder<'a> {
    /// Walk `root`'s subtree to completion.
    pub(super) fn drive_walk(&mut self, root: Node<'a>) {
        self.queue_children(root);
        while let Some(task) = self.walk_stack.pop() {
            match task {
                WalkTask::Visit(node) => self.visit_node(node),
                WalkTask::Then(work) => work(self),
            }
        }
    }

    // ---- Queueing primitives ----

    /// Walk `node`'s children, in source order.
    pub(super) fn queue_children(&mut self, node: Node<'a>) {
        // Reversed: the driver pops from the end, so child 0 must go on last.
        for i in (0..node.child_count()).rev() {
            if let Some(child) = node.child(i) {
                self.walk_stack.push(WalkTask::Visit(child));
            }
        }
    }

    /// Walk one node.
    pub(super) fn queue_node(&mut self, node: Node<'a>) {
        self.walk_stack.push(WalkTask::Visit(node));
    }

    /// Run `work` when the walk reaches this point.
    ///
    /// Raw primitive: it pushes, so it runs AFTER everything queued after it.
    /// Reach for `queue_children_then` / `queue_node_then` unless the shape is
    /// genuinely descend-work-descend (`visit_assignment`).
    pub(super) fn queue_then(&mut self, work: impl FnOnce(&mut Builder<'a>) + 'a) {
        self.walk_stack.push(WalkTask::Then(Box::new(work)));
    }

    /// Run `steps` in order, each to completion before the next starts.
    ///
    /// For a visitor that dispatches several children from a loop: collect
    /// the steps in source order and hand them over, rather than queueing
    /// inside the loop (which would need reversing, and would then read
    /// backwards).
    pub(super) fn queue_sequence(&mut self, steps: Vec<Box<dyn FnOnce(&mut Builder<'a>) + 'a>>) {
        for step in steps.into_iter().rev() {
            self.walk_stack.push(WalkTask::Then(step));
        }
    }

    // ---- Combinators ----

    /// Walk `node`'s children, then run `work`.
    ///
    /// The reason this exists: a visitor that closed a scope, restored a
    /// package, or published a witness *after* `visit_children` returned
    /// cannot just call `queue_children` and fall through — the children
    /// have not run yet at that point.
    pub(super) fn queue_children_then(
        &mut self,
        node: Node<'a>,
        work: impl FnOnce(&mut Builder<'a>) + 'a,
    ) {
        self.queue_then(work);
        self.queue_children(node);
    }

    /// Walk `node`, then run `work`.
    pub(super) fn queue_node_then(
        &mut self,
        node: Node<'a>,
        work: impl FnOnce(&mut Builder<'a>) + 'a,
    ) {
        self.queue_then(work);
        self.queue_node(node);
    }
}
