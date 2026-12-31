//! Plugin callback contracts (`callback_contracts()`): what a callable
//! passes to a callback it is handed. The build records two syntax facts
//! and types nothing: each argument a call writes in a contract's slot
//! (`CallableArgs`), and each callable parameter's position (`Receives`).
//! Which callable an argument holds, and whether a member call's receiver
//! is the contract's class, are read where a parameter is asked, with the
//! index in hand (`ReducerRegistry::received`).

use super::*;
use crate::build::plugin::OverrideTarget;
use crate::cst::NodeExt;
use crate::model::witnesses::{PassedIn, Witness, WitnessAttachment, WitnessPayload, WitnessSource};

impl<'a> Builder<'a> {
    pub(super) fn bind_callback_contracts(&mut self) {
        if self.callback_contracts.is_empty() {
            return;
        }
        let calls: Vec<Node<'a>> = self
            .syntax
            .file_nodes_of_kind(&[Kind::FunctionCallExpression, Kind::AmbiguousFunctionCallExpression, Kind::MethodCallExpression])
            .into_iter()
            .map(|n| n.ts())
            .collect();
        let mut passed = false;
        for call in calls {
            passed |= self.note_callable_args(call);
        }
        // A parameter is read against this file's sites alone, so a file
        // with none states no positions.
        if passed {
            self.note_callable_params();
        }
    }

    /// File each argument `call` writes in a slot some contract names.
    fn note_callable_args(&mut self, call: Node<'a>) -> bool {
        let Some((name, callee)) = self.contract_callee(call) else { return false };
        let Some(contracts) = self.callback_contracts.get(&name) else { return false };
        let Some(args) = call.field(Field::Arguments) else { return false };
        let elements = crate::cst::list_elements_or_self(args);
        let places = crate::cst::arg_places(self.syntax, &elements);
        let mut sites: Vec<(Node<'a>, String, PassedIn)> = Vec::new();
        let mut now: Vec<RunsNow<'a>> = Vec::new();
        for (plugin_id, contract) in contracts {
            let receiver = match (&contract.slot.target, &callee) {
                (OverrideTarget::Method { class, .. }, ContractCallee::Member(receiver)) => {
                    Some((WitnessAttachment::Expr(node_to_span(*receiver)), class.to_string()))
                }
                (OverrideTarget::Sub { package, .. }, ContractCallee::Free(called)) if package.as_deref() == called.as_deref() => None,
                _ => continue,
            };
            if let Some(when) = &contract.when {
                let written = elements
                    .iter()
                    .zip(&places)
                    .any(|(el, place)| when.place.admits(place) && self.arg_text(*el).as_deref() == Some(when.is.as_str()));
                if !written {
                    continue;
                }
            }
            let slot = contract.slot.place;
            for (el, place) in elements.iter().zip(&places) {
                if !slot.admits(place) && !slot.reads_counted_calls(place) {
                    continue;
                }
                // A key or a path (`$cache->get('k')`) holds no callable.
                if !crate::cst::may_yield_code(crate::cst::ungrouped(*el)) {
                    continue;
                }
                // Only a body written here runs here: a callable held by a
                // name may be any callable, and a named sub's body (`\&f`)
                // runs at every other call of it too.
                let written = crate::cst::ungrouped(*el);
                if contract.runs != crate::build::plugin::Runs::Later
                    && crate::cst::is_written_callable(written)
                    && written.field(Field::Body).is_some()
                    && !now.iter().any(|n| n.sub.id() == written.id())
                {
                    now.push(RunsNow { call, sub: written, runs: contract.runs, catches: contract.catches });
                }
                sites.push((
                    *el,
                    plugin_id.clone(),
                    PassedIn {
                        value: WitnessAttachment::Expr(node_to_span(*el)),
                        receiver: receiver.clone(),
                        slot,
                        place: place.clone(),
                        args: Vec::new(),
                        passes: contract.passes.iter().map(|p| p.as_ref().map(|c| self.plugin_code.value(c, None))).collect(),
                    },
                ));
            }
        }
        if let ContractCallee::Member(receiver) = callee {
            if !sites.is_empty() {
                self.emit_expr_witness(receiver);
            }
        }
        for rn in &now {
            self.control_roles().runs_now(self.syntax, rn.call, rn.sub, rn.runs, rn.catches);
        }
        self.runs_now.extend(now);
        if sites.is_empty() {
            return false;
        }
        let args = self.passed_to_sub(call);
        for (el, plugin_id, mut site) in sites {
            site.args = args.clone();
            self.emit_expr_witness(el);
            // The callable the argument IS, where the build names its symbol.
            let callable = match self.coderef_return_edge_for(el) {
                Some(WitnessAttachment::Symbol(sid)) => Some(sid),
                Some(WitnessAttachment::Member { owner, name, .. }) => self.symbols.qualified_callables(&name, &owner).next().map(|s| s.id),
                _ => None,
            };
            self.push_witness(Witness {
                attachment: WitnessAttachment::CallableArgs { callable },
                source: WitnessSource::Plugin(plugin_id),
                payload: WitnessPayload::PassedIn(Box::new(site)),
                span: node_to_span(el),
            });
        }
        true
    }

    /// The name a contract addresses `call` by, and what the build knows
    /// of its callee: a member call's receiver, or the package a free
    /// call's name is bound to (its qualifier, this file's sub, else the
    /// `use` that names it, under the name the module declares).
    fn contract_callee(&self, call: Node<'a>) -> Option<(String, ContractCallee<'a>)> {
        let spellings = &crate::model::conventions::PERL_SPELLINGS;
        if let Some(member) = crate::cst::MethodCall::cast(call) {
            let method = member.method()?.text(self.source)?;
            let name = split_qualified(method, spellings).1;
            return Some((name.to_string(), ContractCallee::Member(member.invocant()?)));
        }
        let called = self.called_sub_name(call)?;
        let (qualifier, leaf) = split_qualified(&called, spellings);
        if let Some(package) = qualifier {
            return Some((leaf.to_string(), ContractCallee::Free(Some(package.to_string()))));
        }
        let imported = self.import_bound_callee(call, &called);
        // The symbol table is scanned only for a name a contract addresses.
        let addressed = self.callback_contracts.contains_key(leaf)
            || imported.as_ref().is_some_and(|(_, remote)| self.callback_contracts.contains_key(remote));
        if !addressed {
            return None;
        }
        if let Some(sid) = self.find_callee_symbol(&called, call.start_position()) {
            return Some((leaf.to_string(), ContractCallee::Free(self.symbols[sid.0 as usize].package.clone())));
        }
        if let Some((package, remote)) = imported {
            return Some((remote, ContractCallee::Free(Some(package))));
        }
        // A bare `use` binds what its module exports, which the build does
        // not read; a contract naming that module states it exports `leaf`.
        let scope = self.import_scope_at(call.start_position());
        let used: Vec<String> = self.imports.in_scope(scope).filter(|i| i.needs_surface()).map(|i| i.module_name.clone()).collect();
        let package = self.callback_contracts.get(leaf)?.iter().find_map(|(_, c)| match &c.slot.target {
            OverrideTarget::Sub { package: Some(p), .. } if used.iter().any(|u| u == p) => Some(p.to_string()),
            _ => None,
        })?;
        Some((leaf.to_string(), ContractCallee::Free(Some(package))))
    }

    /// The callables of this file its code takes as a value: written in place,
    /// named by `\&name`, or taking themselves (`__SUB__`). No argument holds
    /// another. A sub only another file takes is not among them.
    fn callables_taken(&self) -> std::collections::HashSet<SymbolId> {
        let mut taken: std::collections::HashSet<SymbolId> = self.anon_sub_symbols.values().copied().collect();
        let mut names: std::collections::HashSet<String> = self.taken_subs.values().map(|(_, name)| name.clone()).collect();
        for node in self.syntax.file_nodes_of_kind(&[Kind::RefgenExpression, Kind::Func0opCallExpression]) {
            let node = node.ts();
            if node.is(Kind::RefgenExpression) {
                let leaf = |name: String| split_qualified(&name, &crate::model::conventions::PERL_SPELLINGS).1.to_string();
                names.extend(self.extract_names_from_refgen(node).into_iter().map(leaf));
            } else if let Some(WitnessAttachment::Symbol(own)) = self.coderef_return_edge_for(node) {
                taken.insert(own);
            }
        }
        taken.extend(self.owner_scope.keys().filter(|sid| names.contains(&self.symbols[sid.0 as usize].name)));
        taken
    }

    /// Say of each parameter a callable that may be handed on binds which
    /// position it is. Each reads every argument no callable is known for, so
    /// a file of many methods and many `$cache->get($key)` must not have them
    /// all ask.
    fn note_callable_params(&mut self) {
        let taken = self.callables_taken();
        // Symbol order, so the bag does not depend on the map's.
        let mut callables: Vec<(SymbolId, ScopeId)> =
            self.owner_scope.iter().map(|(sym, (scope, _))| (*sym, *scope)).filter(|(sym, _)| taken.contains(sym)).collect();
        callables.sort_unstable_by_key(|(sym, _)| sym.0);
        for (callable, scope) in callables {
            let SymbolDetail::Sub { params, .. } = &self.symbols[callable.0 as usize].detail else { continue };
            let bound: Vec<(u32, String, Point)> = params
                .iter()
                .enumerate()
                .filter(|(_, p)| !p.pass.is_rest())
                .filter_map(|(i, p)| Some((i as u32, p.name.clone(), p.binding_site?)))
                .collect();
            for (index, name, at) in bound {
                self.push_witness(Witness {
                    attachment: WitnessAttachment::Variable { name, scope },
                    source: WitnessSource::Builder("callable_param".into()),
                    payload: WitnessPayload::Receives { callable, index },
                    span: Span { start: at, end: at },
                });
            }
        }
    }
}

/// A `sub {…}` written in a contract's slot that the callee runs before
/// the call returns: its body runs in place, as a block, a branch or a loop
/// at the call (`ViewWalk::runs_now`), not as a later-running body.
#[derive(Debug, Clone, Copy)]
pub(super) struct RunsNow<'a> {
    pub call: Node<'a>,
    pub sub: Node<'a>,
    pub runs: crate::build::plugin::Runs,
    pub catches: bool,
}

/// What the build knows of the callee a contract may address.
enum ContractCallee<'a> {
    /// A member call, by its receiver.
    Member(Node<'a>),
    /// A free call bound to this package's sub; `None` for a sub declared
    /// outside any package.
    Free(Option<String>),
}
