//! The parsed command line, and the combinations that the parser cannot refuse itself.

use std::path::PathBuf;

use workflow_core::pyargparse::{os_args, ArgValue, Namespace};

use crate::value::Value;

/// The arguments of one invocation, by the names that Python's namespace has.
pub(super) struct Args(pub(super) Namespace);

impl Args {
    /// The value of an option, or `None` when it was not given or the command has no such option.
    /// A byte that is not UTF-8 is spelt as [`os_args`] spells it.
    pub(super) fn text(&self, dest: &str) -> Option<&str> {
        self.0.get(dest).and_then(ArgValue::as_str)
    }

    /// The same as the path that the user typed.
    pub(super) fn path(&self, dest: &str) -> Option<PathBuf> {
        self.text(dest)
            .map(|text| PathBuf::from(os_args::decode(text)))
    }

    pub(super) fn flag(&self, dest: &str) -> bool {
        matches!(self.0.get(dest), Some(ArgValue::Bool(true)))
    }

    /// The text or the number of an option as a value; `Value::None` when it was not given.
    pub(super) fn value(&self, dest: &str) -> Value {
        match self.0.get(dest) {
            Some(ArgValue::Str(text)) => Value::Str(text.clone()),
            Some(ArgValue::Int(n)) => {
                Value::Int(format!("{}{}", if n.neg { "-" } else { "" }, n.digits))
            }
            _ => Value::None,
        }
    }

    pub(super) fn command(&self) -> &str {
        self.text("command").unwrap_or_default()
    }

    /// The usage error of a combination that is refused after the parse.
    pub(super) fn wrong_combination(&self) -> Option<&'static str> {
        let given = |dest| self.text(dest).is_some();
        match self.command() {
            "resume" if self.flag("acknowledge_unverifiable_worker") && !given("abandon") => {
                Some("--acknowledge-unverifiable-worker is accepted only with --abandon JOB_ID")
            }
            "milestone-binding" if !given("work_item") => {
                Some("milestone-binding requires --work-item <id>")
            }
            "usage" => self.wrong_usage(),
            _ => None,
        }
    }

    /// `_validate_usage_args`
    fn wrong_usage(&self) -> Option<&'static str> {
        let given = |dest| self.text(dest).is_some();
        let (renew, release, stream) = (given("renew"), given("release"), given("stream"));
        let one_shot = self.flag("check") || self.flag("wait");
        let gate = one_shot || self.flag("reserve");
        // `--outcome ok` alone says the default.
        let outcome = self.text("outcome").is_some_and(|outcome| outcome != "ok");
        if renew && release {
            Some("usage: --renew and --release are mutually exclusive")
        } else if (renew || release) && gate {
            Some("usage: --renew/--release cannot be combined with --check, --wait or --reserve")
        } else if self.flag("reserve") && !one_shot {
            Some("usage: --reserve needs --check or --wait")
        } else if self.flag("refresh") && (gate || renew || release || stream || given("outcome")) {
            Some(
                "usage: --refresh cannot be combined with --check, --wait, --reserve, --renew, --release, \
                 --stream or --outcome",
            )
        } else if (stream || outcome) && !release {
            Some("usage: --stream and --outcome are accepted only with --release")
        } else if gate && self.text("provider") == Some("all") {
            Some("usage: --check/--wait gate one provider; pass --provider claude or codex")
        } else {
            None
        }
    }
}
