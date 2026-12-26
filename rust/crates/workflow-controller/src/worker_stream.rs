//! Reads incremental worker stdout, classifies exits, and reduces session telemetry.

mod reader;
mod telemetry;

pub use reader::{
    classify, read_stream, Bracket, SupervisorFacts, Task, Turn, Wakeup, WorkerStream,
};
pub(crate) use reader::{iso, replace_lone_surrogates};
pub use telemetry::*;

/// The worker reached a terminal result.
pub const SUCCESS: &str = "SUCCESS";
/// The worker reported an error or failed to exit cleanly.
pub const FAILURE: &str = "FAILURE";
/// The stream did not establish a clean termination.
pub const AMBIGUOUS: &str = "AMBIGUOUS";
/// The worker was interrupted.
pub const INTERRUPTED: &str = "INTERRUPTED";
/// The mode for a print session.
pub const PRINT: &str = "print";
/// The mode for a session ended by the supervisor.
pub const STREAMING: &str = "streaming";
/// The accepted classification modes.
pub const MODES: [&str; 2] = [PRINT, STREAMING];

/// How early a bracketed turn may open and still match a wakeup.
pub const WAKEUP_SKEW_SECONDS: i64 = 5;
/// The minimum requested delay when the harness states none.
pub const WAKEUP_MIN_DELAY_SECONDS: i64 = 60;
/// The maximum requested delay when the harness states none.
pub const WAKEUP_MAX_DELAY_SECONDS: i64 = 3600;
/// A wakeup awaits a matching turn.
pub const PENDING: &str = "pending";
/// A wakeup matched a turn and awaits settlement.
pub const FIRE_MATCHED: &str = "fire_matched";
/// A wakeup no longer holds the session open.
pub const SETTLED: &str = "settled";
/// The command bracket has started.
pub const OPEN: &str = "open";
/// The command bracket closed and matched a wakeup.
pub const CLOSED_REGULAR: &str = "closed_regular";
/// The command bracket closed with an anomaly.
pub const IRREGULAR: &str = "irregular";

/// Task statuses that end ownership.
pub const TERMINAL_TASK_STATUSES: [&str; 4] = ["completed", "killed", "stopped", "failed"];
/// Task statuses that count as a kill.
pub const KILL_TASK_STATUSES: [&str; 2] = ["killed", "stopped"];
/// Events that do not affect turn or unknown-event tracking.
pub const NON_STRUCTURAL_EVENTS: [(&str, Option<&str>); 6] = [
    ("system", Some("thinking_tokens")),
    ("rate_limit_event", None),
    ("system", Some("task_progress")),
    ("tool_progress", None),
    ("system", Some("commands_changed")),
    ("system", Some("vcs_state_changed")),
];

const KNOWN_SYSTEM_SUBTYPES: [&str; 5] = [
    "init",
    "background_tasks_changed",
    "task_started",
    "task_updated",
    "task_notification",
];
const REQUIRED_RESULT_FIELDS: [&str; 2] = ["session_id", "is_error"];
const HARNESS_STATED_DELAY: (&str, &str) = ("(in ", "s)");

/// Classification for timeout.
pub const REASON_TIMEOUT: &str = "timeout";
/// Classification for signal.
pub const REASON_SIGNAL: &str = "signal";
/// Classification for usage limit.
pub const REASON_USAGE_LIMIT: &str = "usage_limit";
/// Classification for exit status.
pub const REASON_EXIT_STATUS: &str = "exit_status";
/// Classification for malformed line.
pub const REASON_MALFORMED_LINE: &str = "malformed_line";
/// Classification for no result.
pub const REASON_NO_RESULT: &str = "no_result";
/// Classification for lifecycle irregular.
pub const REASON_LIFECYCLE_IRREGULAR: &str = "command_lifecycle_irregular";
/// Classification for wakeup not delivered.
pub const REASON_WAKEUP_NOT_DELIVERED: &str = "wakeup_not_delivered";
/// Classification for lifecycle unterminated.
pub const REASON_LIFECYCLE_UNTERMINATED: &str = "command_lifecycle_unterminated";
/// Classification for stdin closed while waiting.
pub const REASON_STDIN_CLOSED_WHILE_WAITING: &str = "stdin_closed_while_waiting";
/// Classification for exited mid turn.
pub const REASON_EXITED_MID_TURN: &str = "exited_mid_turn";
/// Classification for owned work killed.
pub const REASON_OWNED_WORK_KILLED: &str = "owned_work_killed_at_exit";
/// Classification for result is error.
pub const REASON_RESULT_IS_ERROR: &str = "result_is_error";
/// Classification for result incomplete.
pub const REASON_RESULT_INCOMPLETE: &str = "result_incomplete";
/// Classification for quiescent.
pub const REASON_QUIESCENT: &str = "quiescent_terminal_turn";
/// Anomaly for duplicate started.
pub const DUPLICATE_STARTED: &str = "duplicate_started";
/// Anomaly for started mid turn.
pub const STARTED_MID_TURN: &str = "started_mid_turn";
/// Anomaly for overlapping brackets.
pub const OVERLAPPING_BRACKETS: &str = "overlapping_brackets";
/// Anomaly for no bracketed turn.
pub const NO_BRACKETED_TURN: &str = "no_bracketed_turn";
/// Anomaly for multiple bracketed turns.
pub const MULTIPLE_BRACKETED_TURNS: &str = "multiple_bracketed_turns";
/// Anomaly for bracketed first turn.
pub const BRACKETED_FIRST_TURN: &str = "bracketed_first_turn";
/// Anomaly for bracketed turn open time unknown.
pub const BRACKETED_TURN_OPEN_TIME_UNKNOWN: &str = "bracketed_turn_open_time_unknown";
/// Anomaly for a bracket with no eligible wakeup.
pub const UNMATCHED_BRACKET: &str = "unmatched_bracket";
/// Anomaly for completing a bracket that is not open.
pub const COMPLETED_WITHOUT_STARTED: &str = "completed_without_started";
/// Anomaly for an invalid lifecycle event.
pub const MALFORMED_LIFECYCLE_EVENT: &str = "malformed_lifecycle_event";
/// Anomaly for an unexpected wakeup cancellation count.
pub const WAKEUP_COUNT_MISMATCH: &str = "wakeup_count_mismatch";
