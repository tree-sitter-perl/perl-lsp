//! `use overload '-' => \&minus`: the class gets a method the operator runs.
//! Perl keeps it as a method named `(-`, inherited and overridden like any
//! other, and that is how it is recorded: one hidden method a handler, looked
//! up under `conventions::overload_method` where an operand is an object.

use super::*;
use crate::model::conventions;
use crate::model::witnesses::{Callee, Witness, WitnessAttachment, WitnessPayload, WitnessSource};

impl<'a> Builder<'a> {
    /// The handlers a `use overload` line's list pairs with their operators.
    pub(super) fn record_overloads(&mut self, args: &[plugin::ArgInfo]) {
        for pair in args.chunks_exact(2) {
            let [key, handler] = pair else { continue };
            let Some(op) = key.string_value.as_ref().map(|k| k.to_string()) else { continue };
            // What Perl does with no overload; it is no handler.
            if op == conventions::OVERLOAD_FALLBACK {
                continue;
            }
            self.record_overload(&op, key.span, handler);
        }
    }

    fn record_overload(&mut self, op: &str, at: Span, handler: &plugin::ArgInfo) {
        let detail = SymbolDetail::Sub {
            params: Vec::new(),
            is_method: true,
            doc: None,
            opaque_return: false,
            is_constant: false,
            lexical: false,
            returns_own_keys: false,
            installs: None,
            prototype: None,
        };
        let sid = self.add_symbol(conventions::overload_method(op), SymKind::Method, at, at, detail);
        self.symbols.edit(sid, |s| s.presentation.hide_in_outline = true);
        // A string names a method of the object, so a child's own runs.
        let payload = match &handler.string_value {
            Some(name) if !handler.is_callable => match plugin::Code::calls_method(name) {
                Some(code) => self.plugin_code.value(&code, self.current_package.as_deref()).into(),
                None => return,
            },
            _ => {
                let written = self.callable_at(handler.span);
                let input = HashKeyOwner::named_input(self.current_package.clone(), self.symbols[sid.0 as usize].name.clone());
                self.register_callable(written.as_ref(), input);
                WitnessPayload::Invoke {
                    callee: Callee::Runs(WitnessAttachment::Expr(handler.span)),
                    receiver: None,
                    args: None,
                    demand: None,
                }
            }
        };
        self.push_witness(Witness {
            attachment: WitnessAttachment::Symbol(sid),
            source: WitnessSource::Builder("overload".into()),
            payload,
            span: at,
        });
    }
}
