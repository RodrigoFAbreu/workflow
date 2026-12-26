//! The command `telemetry`: the recorded jobs' cost, tokens and time. It writes nothing.

use workflow_core::pyfmt::os::path_text;

use super::{Invocation, Result, EXIT_OK};
use crate::managed_repo::resolve_repository_root;
use crate::observe;
use crate::runtime::evidence;
use crate::telemetry::{groups, parse_since, render_text, rows, RowFilters};
use crate::value::{DumpOptions, Value};

impl Invocation<'_> {
    pub(super) fn telemetry(&mut self) -> Result<u8> {
        let given = |dest| Some(self.args.value(dest)).filter(|value| *value != Value::None);
        let runtime_root = self.runtime_root_to_read()?;
        let target_repo = match self.args.path("repo") {
            Some(repo) => Some(Value::Str(path_text(&resolve_repository_root(&repo)?))),
            None => None,
        };
        let (work_item, run) = (given("work_item"), given("run"));
        let since = given("since")
            .map(|since| parse_since(&since))
            .transpose()?;
        let filters = RowFilters {
            work_item: work_item.as_ref(),
            run: run.as_ref(),
            since,
            target_repo: target_repo.as_ref(),
        };
        let selected = rows(&observe::list_jobs(&runtime_root)?, filters)?;
        let by = self.args.value("by");
        let grouped = groups(&selected, &by)?;
        if self.args.flag("json") {
            let answer = evidence(vec![
                ("by", by),
                ("rows", Value::List(selected)),
                ("groups", Value::List(grouped)),
            ]);
            self.out.json(&Value::Dict(answer), &DumpOptions::SORTED)?;
        } else {
            let count = Value::int(selected.len() as i64);
            let lines = render_text(&grouped, &by, &count)?;
            self.out.line(&lines.join("\n"));
        }
        Ok(EXIT_OK)
    }
}
