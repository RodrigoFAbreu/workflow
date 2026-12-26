use super::*;

/// Reads all lines and then applies the supervisor's settlements.
pub fn read_stream(data: &[u8], facts: Option<&SupervisorFacts>) -> Result<WorkerStream> {
    let mut stream = WorkerStream::new();
    stream.feed(data)?;
    stream.finish()?;
    if let Some(facts) = facts {
        stream.settle_wakeups(&facts.settlement_ids()?)?;
    }
    Ok(stream)
}

/// Classifies the exited worker and returns its terminal event and diagnosis.
pub fn classify(
    data: &[u8],
    mode: &Value,
    facts: Option<&SupervisorFacts>,
    returncode: &Value,
) -> Result<(&'static str, Option<Value>, Value)> {
    let stream_mode = match as_str(mode) {
        Some(mode) if MODES.contains(&mode) => mode,
        _ => {
            return Err(WorkflowError::builtin(
                "ValueError",
                format!("unknown stream mode {}", mode.py_repr()?),
            ))
        }
    };
    let default;
    let facts = if let Some(facts) = facts {
        facts
    } else {
        default = SupervisorFacts::default();
        &default
    };
    let stream = read_stream(data, Some(facts))?;
    let last = stream.results.last();
    let terminal = last.map(|result| &result.event);
    let known = !matches!(returncode, Value::None);
    let ending = if stream_mode == STREAMING && !matches!(facts.ending_offset, Value::None) {
        facts.ending_offset.clone()
    } else {
        index(last.map_or(0, |result| result.end_offset))
    };
    let mut killed_after_end = Vec::new();
    for task in stream.tasks.entries.iter().filter(|task| {
        task.status
            .is_some_and(|status| KILL_TASK_STATUSES.contains(&status))
    }) {
        if let Some(offset) = task.status_offset {
            if after_end(offset, &ending)? {
                killed_after_end.push(string(&task.task_id));
            }
        }
    }

    let mut matched = Vec::new();
    if facts.timed_out.truthy() {
        matched.push((INTERRUPTED, REASON_TIMEOUT));
    } else if known && compare_numbers(returncode, &Value::int(0), "<")? == Some(Ordering::Less) {
        matched.push((INTERRUPTED, REASON_SIGNAL));
    }
    if stream.usage_limit().is_some() {
        matched.push((FAILURE, REASON_USAGE_LIMIT));
    }
    if known && returncode != &Value::int(0) {
        matched.push((FAILURE, REASON_EXIT_STATUS));
    }
    if !stream.malformed_lines.is_empty() {
        matched.push((AMBIGUOUS, REASON_MALFORMED_LINE));
    }
    if last.is_none() {
        matched.push((AMBIGUOUS, REASON_NO_RESULT));
    }
    if !stream.anomalies.is_empty() {
        matched.push((AMBIGUOUS, REASON_LIFECYCLE_IRREGULAR));
    }
    if !matches!(facts.wakeup_overdue_declared_at, Value::None) {
        matched.push((AMBIGUOUS, REASON_WAKEUP_NOT_DELIVERED));
    }
    if !matches!(facts.command_lifecycle_overdue_declared_at, Value::None) {
        matched.push((AMBIGUOUS, REASON_LIFECYCLE_UNTERMINATED));
    }
    if stream_mode == STREAMING && matches!(facts.ending_offset, Value::None) {
        matched.push((AMBIGUOUS, REASON_STDIN_CLOSED_WHILE_WAITING));
    }
    if stream.turn_open {
        matched.push((AMBIGUOUS, REASON_EXITED_MID_TURN));
    }
    if !killed_after_end.is_empty() || stream.has_owned_work() {
        matched.push((AMBIGUOUS, REASON_OWNED_WORK_KILLED));
    }
    if let Some(terminal) = terminal {
        if REQUIRED_RESULT_FIELDS
            .iter()
            .any(|key| terminal.get(key).is_none())
        {
            matched.push((AMBIGUOUS, REASON_RESULT_INCOMPLETE));
        } else if field(terminal, "is_error").truthy() {
            matched.push((FAILURE, REASON_RESULT_IS_ERROR));
        }
    }
    let (outcome, reason) = matched
        .first()
        .copied()
        .unwrap_or((SUCCESS, REASON_QUIESCENT));
    let mut diagnosis = vec![
        ("mode".into(), string(stream_mode)),
        ("reason".into(), string(reason)),
        (
            "secondary_reasons".into(),
            strings(matched.iter().skip(1).map(|&(_, reason)| reason)),
        ),
        ("exit_status_known".into(), Value::Bool(known)),
        ("exit_status".into(), returncode.clone()),
        ("supervisor_facts".into(), facts.to_dict()?),
        ("ending_point".into(), ending.clone()),
        (
            "tasks_killed_after_end".into(),
            Value::List(killed_after_end),
        ),
    ];
    diagnosis.extend(stream.diagnosis_fields(&ending)?);
    Ok((outcome, terminal.cloned(), Value::Dict(diagnosis)))
}
