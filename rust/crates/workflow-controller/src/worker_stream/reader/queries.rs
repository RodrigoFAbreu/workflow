use super::*;

impl WorkerStream {
    /// Returns the sorted IDs of the tasks that are still open.
    pub fn open_tasks(&self) -> Vec<&str> {
        self.listed
            .iter()
            .filter(|&id| self.tasks.entries[self.tasks.indices[id]].status.is_none())
            .map(String::as_str)
            .collect()
    }

    /// Lists the open tasks, wakeups and command brackets.
    pub fn owned_work(&self) -> Value {
        obj([
            ("tasks", strings(self.open_tasks())),
            ("pending_wakeups", strings(self.wakeup_ids(PENDING))),
            (
                "fire_matched_wakeups",
                strings(self.wakeup_ids(FIRE_MATCHED)),
            ),
            (
                "open_brackets",
                strings(
                    self.open_brackets
                        .iter()
                        .map(|&index| self.brackets[index].command_uuid.as_str()),
                ),
            ),
        ])
    }

    /// Returns whether any owned work remains.
    pub fn has_owned_work(&self) -> bool {
        !self.open_brackets.is_empty()
            || self.wakeups.entries.iter().any(|w| w.state != SETTLED)
            || self
                .listed
                .iter()
                .any(|id| self.tasks.entries[self.tasks.indices[id]].status.is_none())
    }

    /// Returns whether a result exists and the stream is idle.
    pub fn quiescent(&self) -> bool {
        if self.turn_open || self.has_owned_work() {
            return false;
        }
        self.results.last().is_some_and(|result| {
            let queued = field(&result.event, "queued_turn_count");
            matches!(queued, Value::None) || queued == &Value::int(0)
        })
    }

    /// Returns a snapshot of the state without byte offsets.
    pub fn snapshot(&self) -> Value {
        obj([
            ("turn_open", Value::Bool(self.turn_open)),
            ("turns", index(self.turns.len())),
            (
                "turn_open_times",
                Value::List(
                    self.turns
                        .iter()
                        .map(|t| opt_num(t.open_time.as_ref()))
                        .collect(),
                ),
            ),
            ("result_count", index(self.results.len())),
            ("owned_work", self.owned_work()),
            ("quiescent", Value::Bool(self.quiescent())),
            (
                "tasks",
                Value::Dict(
                    self.tasks
                        .entries
                        .iter()
                        .map(|task| {
                            (
                                task.task_id.clone(),
                                Value::List(vec![Value::Bool(task.listed), opt_str(task.status)]),
                            )
                        })
                        .collect(),
                ),
            ),
            (
                "wakeups",
                Value::Dict(
                    self.wakeups
                        .entries
                        .iter()
                        .map(|wakeup| {
                            (
                                wakeup.tool_use_id.clone(),
                                Value::List(vec![
                                    string(wakeup.state),
                                    opt_num(wakeup.due.as_ref()),
                                    opt_str(wakeup.due_source),
                                    opt_str(wakeup.matched_by.as_deref()),
                                    opt_str(wakeup.settled_by),
                                ]),
                            )
                        })
                        .collect(),
                ),
            ),
            (
                "brackets",
                Value::List(
                    self.brackets
                        .iter()
                        .map(|bracket| {
                            Value::List(vec![
                                string(&bracket.command_uuid),
                                string(bracket.state),
                                strings(bracket.anomalies.iter().copied()),
                                opt_str(bracket.matched_wakeup.as_deref()),
                                opt_str(bracket.provisional.as_deref()),
                            ])
                        })
                        .collect(),
                ),
            ),
            (
                "anomalies",
                Value::List(
                    self.anomalies
                        .iter()
                        .map(|anomaly| field(anomaly, "kind").clone())
                        .collect(),
                ),
            ),
            ("malformed_lines", index(self.malformed_lines.len())),
        ])
    }

    /// Returns the stream evidence for the given supervisor ending offset.
    pub fn diagnosis(&self, ending: &Value) -> Result<Value> {
        self.diagnosis_fields(ending).map(Value::Dict)
    }

    pub(super) fn diagnosis_fields(&self, ending: &Value) -> Result<Vec<(String, Value)>> {
        let ended = |offset| -> Result<Value> {
            match offset {
                Some(offset) if !matches!(ending, Value::None) => {
                    Ok(string(if after_end(offset, ending)? {
                        "after_end"
                    } else {
                        "before_end"
                    }))
                }
                _ => Ok(Value::None),
            }
        };
        let tasks = self
            .tasks
            .entries
            .iter()
            .map(|task| {
                Ok(obj([
                    ("task_id", string(&task.task_id)),
                    ("task_type", task.task_type.clone()),
                    ("description", task.description.clone()),
                    ("listed", Value::Bool(task.listed)),
                    ("final_status", opt_str(task.status)),
                    ("status_offset", opt_index(task.status_offset)),
                    ("ended", ended(task.status_offset)?),
                ]))
            })
            .collect::<Result<_>>()?;
        let wakeups = self
            .wakeups
            .entries
            .iter()
            .map(|wakeup| {
                let mut fields = vec![
                    ("tool_use_id".into(), string(&wakeup.tool_use_id)),
                    ("scheduled_offset".into(), index(wakeup.scheduled_offset)),
                    ("scheduled_at".into(), iso(wakeup.scheduled_at.as_ref())?),
                    ("delay_seconds".into(), wakeup.delay_seconds.clone()),
                    ("due_at".into(), iso(wakeup.due.as_ref())?),
                    ("due_source".into(), opt_str(wakeup.due_source)),
                    ("scheduled_for".into(), wakeup.scheduled_for.clone()),
                    ("state".into(), string(wakeup.state)),
                    ("matched_by".into(), opt_str(wakeup.matched_by.as_deref())),
                    ("settled_by".into(), opt_str(wakeup.settled_by)),
                ];
                if let Value::Dict(detail) = &wakeup.settle_detail {
                    fields.extend(detail.iter().cloned());
                }
                Ok(Value::Dict(fields))
            })
            .collect::<Result<_>>()?;
        let brackets = self
            .brackets
            .iter()
            .map(|bracket| {
                let turn = match bracket.turns_opened.as_slice() {
                    &[index] => Some(&self.turns[index]),
                    _ => None,
                };
                Ok(obj([
                    ("command_uuid", string(&bracket.command_uuid)),
                    ("started_offset", index(bracket.started_offset)),
                    ("completed_offset", opt_index(bracket.completed_offset)),
                    ("state", string(bracket.state)),
                    ("anomalies", strings(bracket.anomalies.iter().copied())),
                    ("turn_index", opt_index(turn.map(|t| t.index))),
                    (
                        "turn_open_time",
                        iso(turn.and_then(|t| t.open_time.as_ref()))?,
                    ),
                    ("turn_origin", self.turn_origin(bracket)),
                    ("matched_wakeup", opt_str(bracket.matched_wakeup.as_deref())),
                    ("provisional_match", opt_str(bracket.provisional.as_deref())),
                ]))
            })
            .collect::<Result<_>>()?;
        let results = self
            .results
            .iter()
            .map(|result| {
                obj([
                    ("offset", index(result.offset)),
                    (
                        "queued_turn_count",
                        field(&result.event, "queued_turn_count").clone(),
                    ),
                    (
                        "terminal_reason",
                        field(&result.event, "terminal_reason").clone(),
                    ),
                    ("origin", field(&result.event, "origin").clone()),
                ])
            })
            .collect();
        Ok([
            ("turns", index(self.turns.len())),
            ("turn_open_at_exit", Value::Bool(self.turn_open)),
            ("result_count", index(self.results.len())),
            ("results", Value::List(results)),
            ("tasks_seen", Value::List(tasks)),
            ("wakeups_seen", Value::List(wakeups)),
            ("wakeup_stops", Value::List(self.wakeup_stops.clone())),
            ("command_lifecycles", Value::List(brackets)),
            (
                "command_lifecycle_anomalies",
                Value::List(self.anomalies.clone()),
            ),
            ("malformed_lines", Value::List(self.malformed_lines.clone())),
            (
                "unknown_events",
                Value::List(self.unknown_events.entries.clone()),
            ),
            (
                "ignored_settlements",
                Value::List(self.ignored_settlements.clone()),
            ),
            ("owned_work_at_exit", self.owned_work()),
            ("usage_limit", self.usage_limit().unwrap_or(Value::None)),
        ]
        .into_iter()
        .map(|(key, value)| (key.into(), value))
        .collect())
    }

    fn turn_origin(&self, bracket: &Bracket) -> Value {
        let &[turn] = bracket.turns_opened.as_slice() else {
            return Value::None;
        };
        let Some(close) = self.turns[turn].close_offset else {
            return Value::None;
        };
        self.results
            .binary_search_by_key(&close, |result| result.offset)
            .ok()
            .map_or(Value::None, |index| {
                field(&self.results[index].event, "origin").clone()
            })
    }

    fn wakeup_ids(&self, state: &'static str) -> impl Iterator<Item = &str> {
        self.wakeups
            .entries
            .iter()
            .filter(move |w| w.state == state)
            .map(|w| w.tool_use_id.as_str())
    }

    /// Returns the number of bytes consumed so far.
    pub fn offset(&self) -> usize {
        self.offset
    }

    /// Returns the number of lines consumed so far.
    pub fn line_count(&self) -> usize {
        self.line_count
    }

    /// Returns the turns in opening order.
    pub fn turns(&self) -> &[Turn] {
        &self.turns
    }

    /// Returns whether a turn is open.
    pub fn turn_open(&self) -> bool {
        self.turn_open
    }

    /// Returns result events with their start and end byte offsets.
    pub fn results(&self) -> impl Iterator<Item = (&Value, usize, usize)> {
        self.results
            .iter()
            .map(|r| (&r.event, r.offset, r.end_offset))
    }

    /// Returns the malformed line records.
    pub fn malformed_lines(&self) -> &[Value] {
        &self.malformed_lines
    }

    /// Returns unknown events in order of first sighting.
    pub fn unknown_events(&self) -> &[Value] {
        &self.unknown_events.entries
    }

    /// Returns tasks in order of first sighting.
    pub fn tasks(&self) -> &[Task] {
        &self.tasks.entries
    }

    /// Returns wakeups in order of first sighting.
    pub fn wakeups(&self) -> &[Wakeup] {
        &self.wakeups.entries
    }

    /// Returns the wakeup stop records.
    pub fn wakeup_stops(&self) -> &[Value] {
        &self.wakeup_stops
    }

    /// Returns the command brackets in opening order.
    pub fn brackets(&self) -> &[Bracket] {
        &self.brackets
    }

    /// Returns the anomaly records in the order they were recorded.
    pub fn anomalies(&self) -> &[Value] {
        &self.anomalies
    }

    /// Returns the supervisor settlements that changed no wakeup.
    pub fn ignored_settlements(&self) -> &[Value] {
        &self.ignored_settlements
    }

    /// Returns rejected rate limits with finite reset times.
    pub fn rejected_limits(
        &self,
    ) -> impl Iterator<Item = (usize, &Value, Option<&str>, Option<&str>)> {
        self.rejected_limits.iter().map(|r| {
            (
                r.offset,
                &r.resets_at,
                r.rate_limit_type.as_deref(),
                r.window,
            )
        })
    }
}
