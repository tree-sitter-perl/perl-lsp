//! The checks on a name: does anything declare it, and is what declares it
//! there.

use super::inputs::{Calls, MethodCalls, MissingModules, Reaches, Seen, Undeclared};
use super::Findings;
use std::collections::{BTreeMap, BTreeSet, HashSet};

/// An unknown call is often to a sub made at run time, so it stays a hint.
/// The quick fix reads the module back.
pub(super) fn unresolved_function(calls: &Calls, out: &mut Findings) {
    for call in calls.iter() {
        let name = call.name;
        let (message, data) = match &call.reaches {
            Reaches::MaybeMissingModule => continue,
            Reaches::NotImported { module, maybe_by } => (
                match super::values::named_files(maybe_by) {
                    None => format!("'{name}' is exported by {module} but not imported"),
                    Some(files) => format!("'{name}' is exported by {module} but not imported here, only in {files}, which may not be loaded"),
                },
                Some(serde_json::json!({ "module": module, "function": name })),
            ),
            Reaches::Nothing { exporters } => (
                match &exporters[..] {
                    [] => format!("'{name}' is not defined in this file"),
                    [one] => format!("'{name}' is exported by {one} (not yet imported)"),
                    [first, others @ ..] => format!("'{name}' is exported by {first} and {} other module(s)", others.len()),
                },
                (!exporters.is_empty()).then(|| serde_json::json!({ "modules": exporters, "function": name })),
            ),
        };
        out.with(call.span, message, |f| f.with_data(data));
    }
}

/// What `use strict 'vars'` rejects.
pub(super) fn missing_declaration(undeclared: &Undeclared, out: &mut Findings) {
    for v in undeclared.iter().filter(|v| !v.maybe_missing_module) {
        out.at(v.span, format!("'{}' is not declared (add `my` or `our`)", v.name));
    }
}

/// Said once per module, at its `use` line, in place of a warning at each
/// name it may bring. A missing module that explains no name is not said:
/// `use DBI;` brings methods, which are asked of the class.
pub(super) fn module_not_installed(calls: &Calls, undeclared: &Undeclared, missing: &MissingModules, out: &mut Findings) {
    let mut names: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for call in calls.iter().filter(|c| matches!(c.reaches, Reaches::MaybeMissingModule)) {
        names.entry(call.package).or_default().insert(call.name);
    }
    for v in undeclared.iter().filter(|v| v.maybe_missing_module) {
        names.entry(v.package).or_default().insert(v.name);
    }
    for (package, names) in names {
        let first = names.first().copied().unwrap_or_default();
        let others = match names.len() - 1 {
            0 => String::new(),
            n => format!(" (and {n} more)"),
        };
        for (module, span) in missing.of(package) {
            out.at(span, format!("'{module}' isn't installed; '{first}'{others} may come from it"));
        }
    }
}

pub(super) fn unresolved_method(calls: &MethodCalls, out: &mut Findings) {
    missing_methods(calls, Seen::Here, out);
}

pub(super) fn unresolved_method_anywhere(calls: &MethodCalls, out: &mut Findings) {
    missing_methods(calls, Seen::Anywhere, out);
}

fn missing_methods(calls: &MethodCalls, seen: Seen, out: &mut Findings) {
    for call in calls.iter() {
        let missing = call.missing_in(seen);
        if missing.is_empty() {
            continue;
        }
        let (method, classes) = (call.method, missing.join(" or "));
        let message = match call.classes.is_one_value() {
            true => format!("'{method}' is not defined in {classes}"),
            false => format!("'{method}' is not defined in {classes}, which {} may be", call.receiver()),
        };
        // The call may still run on something that has it.
        let sure = || !call.classes.is_open() && call.classes.anywhere().all(|c| missing.contains(&c)) && !call.may_reach_another(&missing);
        out.with(call.span, message, |f| f.hint_unless(sure));
    }
}

/// Said once per class and method: the fix is one `plugin` line, not one per
/// call.
pub(super) fn helper_not_loaded(calls: &MethodCalls, out: &mut Findings) {
    let mut seen: HashSet<(&str, &str)> = HashSet::new();
    let calls: Vec<_> = calls.iter().collect();
    for call in &calls {
        let fresh: Vec<&str> = call.classes.anywhere().filter(|c| seen.insert((*c, call.method))).collect();
        if let Some(provider) = call.unloaded_helper(&fresh) {
            out.at(call.span, format!("'{}' is provided by {provider}, which no workspace entrypoint loads", call.method));
        }
    }
}
