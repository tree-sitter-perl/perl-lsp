//! What plugins find: the warnings their patterns gave when the file was
//! built, and those their own checks give from the answers they asked for.

use super::*;
use crate::build::plugin::{AnsweredCapture, CheckAnswers, FrameworkPlugin, PluginCheck, PluginRegistry};
use crate::model::file_analysis::CheckSite;

/// Deciding which of a plugin's patterns hold is charged here; answering and
/// asking a check is charged to that check.
const GATES: &str = "plugin-conditions";

pub(super) fn run(file: &File<'_>, plugins: &PluginRegistry) -> Vec<Finding> {
    let File { analysis, module_index, .. } = *file;
    let found = {
        let _part = timings::check_part(GATES);
        analysis.plugin_findings(Some(module_index))
    };
    let mut out: Vec<Finding> = found.settled.into_iter().map(Finding::of_plugin).collect();
    if found.sites.is_empty() {
        return out;
    }
    for plugin in plugins.all() {
        for check in plugin.checks() {
            let sites: Vec<&CheckSite> =
                found.sites.iter().copied().filter(|s| s.plugin_id == plugin.id() && s.check == check.name).collect();
            if sites.is_empty() {
                continue;
            }
            let _part = timings::check_part(timings::part_name(&format!("{}/{}", plugin.id(), check.name)));
            out.extend(sites.into_iter().flat_map(|site| judged(file, plugin, check, site)));
        }
    }
    out
}

/// What `check` says of one match, once its questions are answered.
fn judged(file: &File<'_>, plugin: &dyn FrameworkPlugin, check: &PluginCheck, site: &CheckSite) -> Vec<Finding> {
    let answer = |at, asks| file.analysis.answers(at, asks, Some(file.module_index));
    let answered: CheckAnswers = site
        .asked
        .iter()
        .map(|c| {
            let asks = check.asks.get(&c.name).map_or(&[][..], Vec::as_slice);
            let mut each: Vec<_> = c.at.iter().map(|at| answer(*at, asks)).collect();
            let answers = match (c.repeats, each.pop()) {
                (false, Some(last)) => AnsweredCapture::One(Box::new(last)),
                (_, last) => {
                    each.extend(last);
                    AnsweredCapture::Many(each)
                }
            };
            (c.name.clone(), answers)
        })
        .collect();
    plugin.on_check(&check.name, &answered).iter().map(Finding::of_plugin).collect()
}
