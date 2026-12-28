# Usage budget test evidence

Each row names the evidence for one test in `tests/test_usage.py` at `v1.35.1`.
Case names refer to Controller parity cases. Rust test names refer to the usage tests or the renewal ticker tests.

## ClaudeReaderTest

| Python test | Evidence |
| --- | --- |
| `test_real_captured_streams` | `captured_claude_streams` |
| `test_a_negative_utilization_is_not_a_reading` | `c12d-claude-events`, `claude_structured_windows` |
| `test_an_oversized_utilization_is_not_a_reading` | `c12d-claude-events`, `claude_structured_windows` |
| `test_rejected_golden_reads_100_for_the_named_window` | `captured_claude_streams` |
| `test_rejected_reads_from_structured_fields_only` | `claude_structured_windows` |
| `test_seven_day_rejection_holds_only_the_weekly_window` | `claude_structured_windows` |
| `test_five_hour_rejection_holds_only_the_five_hour_window` | `c12d-claude-events` |
| `test_an_event_naming_neither_window_leaves_both_to_utilization` | `claude_structured_windows` |
| `test_last_event_wins_and_a_partial_last_line_is_skipped` | `claude_stream_skips_non_events_and_partial_lines` |
| `test_no_event_is_no_reading` | `claude_stream_skips_non_events_and_partial_lines` |
| `test_observed_at_is_the_files_mtime` | `c12d-claude-sources` |
| `test_an_expired_window_is_zero_percent` | `c12d-reading-builders` |

## CodexReaderTest

| Python test | Evidence |
| --- | --- |
| `test_a_negative_used_percent_is_not_a_reading` | `c12d-codex-field-types` |
| `test_an_oversized_used_percent_is_not_a_reading` | `c12d-codex-field-types` |
| `test_primary_and_secondary_by_window_minutes` | `codex_rollout_windows` |
| `test_windows_are_told_apart_by_minutes_not_names` | `codex_rollout_windows` |
| `test_partial_last_line_no_rate_limits_and_empty_home` | `codex_empty_and_incomplete_rollouts` |
| `test_a_file_with_no_rate_limits_is_no_reading` | `codex_empty_and_incomplete_rollouts` |
| `test_an_older_file_holding_the_fresher_timestamp_wins` | `c12d-codex-discovery`, `codex_observation_order` |
| `test_only_the_newest_three_files_are_scanned` | `c12d-codex-discovery` |
| `test_weekly_jitter_pair_is_one_window` | `codex_observation_order` |

## MergeTest

| Python test | Evidence |
| --- | --- |
| `test_codex_jitter_pair_newer_higher_wins_and_resets_never_go_back` | `c12d-merge`, `merge_preserves_window_and_observation_order` |
| `test_a_delayed_claude_stream_with_an_older_window_never_replaces_a_newer_one` | `merge_preserves_window_and_observation_order` |
| `test_a_delayed_same_window_writer_with_a_lower_percent_never_replaces_a_higher_one` | `c12d-merge` |
| `test_a_tie_takes_the_newer_observation` | `c12d-merge`, `merge_preserves_window_and_observation_order` |
| `test_a_stored_reading_without_an_observation_time_yields_to_an_equal_percent_one` | `c12d-merge`, `merge_preserves_window_and_observation_order` |
| `test_a_window_rollover_takes_the_later_window` | `c12d-merge` |
| `test_none_stored` | `c12d-merge` |
| `test_two_concurrent_writers` | `concurrent_reading_writers_preserve_the_higher_value` |
| `test_an_unreadable_record_is_refused_not_replaced` | `c12d-load-version-newer`, `unreadable_record_rejects_reading_update` |

## EvaluateTest

| Python test | Evidence |
| --- | --- |
| `test_go_under_every_threshold` | `c12e-evaluate-windows` |
| `test_five_hour_rule` | `c12e-evaluate-windows`, `evaluation_boundaries` |
| `test_weekly_rule_uses_its_own_forecast_and_threshold` | `c12e-evaluate-windows`, `evaluation_boundaries` |
| `test_reservations_count_per_window` | `evaluation_boundaries` |
| `test_run_cap_is_not_waitable_and_has_no_resume_time` | `c12e-evaluate-caps`, `evaluation_caps_and_provider` |
| `test_a_cap_is_not_evaluated_for_a_scope_the_caller_did_not_name` | `c12e-evaluate-caps`, `evaluation_caps_and_provider` |
| `test_repository_cap_carries_the_reset_for_the_message_only` | `c12e-evaluate-caps` |
| `test_a_cap_dominates_a_timed_hold_and_the_latest_timed_hold_wins` | `c12e-evaluate-caps`, `c12e-evaluate-windows` |
| `test_a_missing_reading_disables_only_its_own_check` | `c12e-evaluate-windows`, `evaluation_caps_and_provider` |
| `test_a_reading_older_than_its_reset_is_zero_percent` | `evaluation_boundaries` |
| `test_a_forecast_that_cannot_fit_even_an_empty_window_is_not_waited_on` | `c12e-evaluate-windows` |
| `test_precedence_is_independent_of_the_provider` | `evaluation_caps_and_provider` |

## LimitsTest

| Python test | Evidence |
| --- | --- |
| `test_defaults_and_providers` | `c12d-limits`, `limits_share_lease_settings` |

## AdmissionTest

| Python test | Evidence |
| --- | --- |
| `test_two_lanes_cannot_both_pass_on_the_same_headroom` | `admission_shares_headroom` |
| `test_a_hold_writes_no_reservation` | `admission_shares_headroom` |
| `test_concurrent_admissions_cannot_both_pass` | `concurrent_admissions_share_headroom` |
| `test_admission_with_no_reading_goes_and_records_a_note` | `admission_writes_notes_and_isolates_providers` |
| `test_admission_merges_supplied_readings_first` | `c12f-holds` |
| `test_the_reservation_carries_start_baseline_and_forecast` | `c12f-lifecycle` |
| `test_weekly_forecast_hold_for_each_provider` | `admission_writes_notes_and_isolates_providers` |
| `test_independent_provider_caps` | `admission_writes_notes_and_isolates_providers` |

## RolloverLapseRenewTest

| Python test | Evidence |
| --- | --- |
| `test_a_five_hour_reset_rolls_the_five_hour_component_only` | `renewal_rolls_the_reset_window_only` |
| `test_a_weekly_reset_rolls_only_the_weekly_component` | `renewal_rolls_the_reset_window_only` |
| `test_a_rollover_without_a_reading_advances_the_old_window` | `c12e-windows`, `rollover_advances_without_a_reading` |
| `test_admit_skips_the_caps_of_an_unnamed_run_and_repository` | `c12e-evaluate-caps`, `unnamed_admission_skips_caps` |
| `test_an_expired_lease_lapses_but_keeps_the_cap_liability` | `expired_lease_keeps_capacity_liability` |
| `test_the_expiry_is_an_event` | `c12f-holds` |
| `test_renew_extends_a_live_lease` | `c12f-lifecycle` |
| `test_renew_revives_a_lapsed_reservation_with_a_fresh_lease` | `c12f-lapse-revive-abandon` |
| `test_renew_on_an_unknown_or_settled_token_revives_nothing` | `c12f-lifecycle`, `renewal_of_a_settled_token_is_unknown` |
| `test_a_job_that_outlives_the_lease_keeps_its_reservation_when_renewed` | `regular_renewal_preserves_a_running_reservation` |
| `test_a_lapsed_reservation_is_abandoned_after_seven_days_at_its_forecast` | `c12f-lapse-revive-abandon`, `abandoned_reservation_is_not_forecast_history` |
| `test_bind_job_writes_the_job_id` | `c12f-lifecycle` |

## RenewalTickerTest

| Python test | Evidence |
| --- | --- |
| `test_renews_once_per_step_survives_errors_and_stops_idempotently` | `stop_wakes_a_long_wait_and_is_idempotent`, `errors_and_panics_are_reported_and_the_thread_can_stop_itself` |
| `test_interval` | `c12f-renewal-interval`, `ticker_interval_examples` |

## CompleteTest

| Python test | Evidence |
| --- | --- |
| `test_measured_delta_and_the_ledger_entry` | `c12f-lifecycle` |
| `test_a_missing_end_reading_is_unknown_and_charged_at_the_forecast` | `c12f-replay` |
| `test_an_end_reading_no_newer_than_the_start_is_unknown` | `c12f-replay`, `completion_ignores_stale_readings` |
| `test_after_reset_is_charged_at_least_the_forecast` | `c12f-reset`, `completion_rolls_and_charges_the_correct_window` |
| `test_a_negative_end_figure_never_makes_a_record_the_reader_refuses` | `completion_rejects_invalid_end_figures` |
| `test_an_oversized_stream_figure_across_a_reset_leaves_a_readable_record` | `completion_rejects_invalid_end_figures` |
| `test_a_manual_worker_spanning_a_reset_is_rolled_over_then_after_reset` | `completion_rolls_and_charges_the_correct_window` |
| `test_an_unknown_delta_that_began_earlier_places_the_forecast_in_the_repository` | `completion_rolls_and_charges_the_correct_window` |
| `test_complete_is_idempotent_by_token` | `c12f-lifecycle`, `repeated_completion_ignores_new_end_readings` |
| `test_an_unknown_token_is_a_recorded_no_op_even_with_a_usage_block` | `completion_noops_ignore_the_job_block` |
| `test_a_settled_token_is_a_silent_no_op_with_its_own_event` | `completion_noops_ignore_the_job_block` |
| `test_the_usage_block_supplies_only_the_end_figures` | `completion_uses_only_end_figures_from_legacy_block` |
| `test_not_started_releases_with_no_ledger_spend_or_settled_entry` | `c12f-lifecycle`, `completion_noops_ignore_the_job_block` |
| `test_complete_on_a_lapsed_token_writes_the_entry_exactly_once` | `c12g-notify-lifecycle`, `repeated_completion_ignores_new_end_readings` |
| `test_stream_start_lowers_the_baseline` | `replay_matches_stream_completion` (reading of 20, stream start of 10, end of 25: charged 15) |
| `test_the_first_job_after_a_reset_is_measured_from_its_first_reading` | `c12f-reset`, `first_stream_reading_after_reset` |
| `test_a_job_admitted_before_the_reset_keeps_the_conservative_accounting` | `c12f-reset`, `first_stream_reading_after_reset` |
| `test_the_repository_total_is_per_window` | `c12e-charges`, `repository_spend_is_per_window` |

## ReplayEquivalenceTest

| Python test | Evidence |
| --- | --- |
| `test_an_unknown_completion_after_a_reset_charges_the_current_window` | `unknown_completion_replaces_current_liability` |
| `test_a_cached_expired_end_reading_charges_the_current_window` | `unknown_completion_replaces_current_liability` |
| `test_replay_keeps_the_streams_lower_starting_reading` | `replay_matches_stream_completion` |
| `test_replay_identifies_an_independent_weekly_reset` | `replay_matches_stream_completion` |
| `test_an_unknown_completion_with_an_expired_shared_reading_keeps_the_window_for_later_charges` | `unknown_charge_accumulates_with_later_measurement` |
| `test_an_unknown_completion_of_a_lapsed_reservation_keeps_the_current_window` | `unknown_charge_accumulates_with_later_measurement` |
| `test_a_replayed_lapsed_reservation_keeps_the_current_window` | `unknown_charge_accumulates_with_later_measurement` |
| `test_a_legacy_block_without_the_weekly_identity_is_not_a_weekly_sample` | `c12f-replay`, `legacy_block_omits_weekly_sample` |

## MalformedRecordTest

| Python test | Evidence |
| --- | --- |
| `test_structurally_corrupt_version_2_records_are_unreadable` | `c12d-validate-reservations-baseline`, `c12d-validate-reservations-five-hour`, `damaged_records_are_refused_without_writes` |
| `test_a_stored_reading_with_a_negative_percent_is_unreadable` | `c12d-validate-reading-percent`, `invalid_persisted_percent_is_refused` |
| `test_a_stored_reading_above_the_percent_limit_is_unreadable` | `c12d-validate-reading-percent`, `invalid_persisted_percent_is_refused` |
| `test_an_unstamped_shared_reading_is_not_shown_newer_so_the_forecast_is_charged` | `untimed_shared_readings_charge_the_forecast` |
| `test_a_shared_reading_claiming_the_job_record_source_is_not_measured_untimed` | `untimed_shared_readings_charge_the_forecast` |
| `test_a_job_record_reading_without_a_time_is_still_measured` | `c12f-replay` |
| `test_a_stored_reading_identity_is_the_keys_it_is_stored_under` | `c12d-validate-reading-provider`, `c12d-validate-reading-window`, `persisted_identity_comes_from_keys` |
| `test_oversized_or_non_finite_figures_are_an_unreadable_record` | `c12d-validate-reading-stamp`, `c12d-validate-reading-reset`, `c12d-validate-reading-percent`, `damaged_records_are_refused_without_writes` |
| `test_negative_accounting_figures_are_an_unreadable_record` | `c12d-validate-reservations-baseline`, `c12d-validate-reservations-five-hour`, `damaged_records_are_refused_without_writes` |
| `test_a_missing_section_or_a_json_null_is_not_an_empty_record` | `c12d-load-missing-readings`, `c12d-load-missing-spend`, `c12d-load-null`, `damaged_records_are_refused_without_writes` |
| `test_a_token_in_two_states_is_an_unreadable_record` | `c12d-validate-overlap-reservations-lapsed`, `c12d-validate-overlap-reservations-settled`, `damaged_records_are_refused_without_writes` |
| `test_a_valid_record_still_loads` | `c12f-lifecycle` |

## ForecastTest

| Python test | Evidence |
| --- | --- |
| `test_default_without_history` | `c12e-forecast`, `forecast_defaults_and_measured_history` |
| `test_mean_of_measured_history_per_role_and_model` | `c12e-forecast`, `forecast_defaults_and_measured_history` |
| `test_unknown_after_reset_and_abandoned_entries_never_enter_the_mean` | `c12e-forecast`, `forecast_ignores_absent_window_measurements` |
| `test_only_the_last_twenty_count` | `c12e-forecast` |
| `test_a_forecast_history_changes_admission` | `forecast_history_changes_admission` |

## OutstandingAndRetentionTest

| Python test | Evidence |
| --- | --- |
| `test_two_manual_workers_share_a_repository_cap` | `shared_caps_use_spend_and_outstanding_liability` |
| `test_two_workers_share_a_run_cap` | `shared_caps_use_spend_and_outstanding_liability` |
| `test_complete_replaces_the_liability_by_the_charge_in_one_write` | `c12f-lifecycle`, `completion_replaces_liability_with_charge` |
| `test_the_run_total_survives_a_reset_and_ledger_eviction` | `run_spend_survives_reset_and_ledger_removal` |
| `test_ledger_retention_by_count_and_age_does_not_move_spend_or_settled` | `c12e-prune-age`, `c12e-prune-count`, `retention_keeps_spend_and_settled_when_a_full_ledger_is_pruned` |
| `test_settled_is_kept_ninety_days` | `c12e-prune-age` |
| `test_idle_run_totals_are_dropped_unless_work_is_outstanding_or_refreshed` | `c12e-prune-age` |
| `test_admission_and_renewal_refresh_a_runs_activity` | `renewal_refreshes_run_activity` |
| `test_a_reused_expired_run_id_starts_at_zero` | `c12e-prune-age`, `c12e-spend` |
| `test_a_new_window_replaces_the_repository_total` | `c12e-charges` |

## SweepTest

| Python test | Evidence |
| --- | --- |
| `test_a_pending_terminal_record_is_charged_once_even_if_swept_twice` | `c12f-sweep` |
| `test_a_crash_during_the_sweep_followed_by_a_second_sweep_charges_once` | `sweep_after_completed_write_leaves_one_charge` |
| `test_a_never_launched_record_is_released_without_a_charge` | `c12f-sweep` |
| `test_an_open_launched_record_is_an_unknown_charge_at_the_forecast` | `c12f-sweep` |
| `test_dispatch_with_an_injected_predicate` | `c12f-sweep` |
| `test_a_done_record_is_left_alone` | `c12f-sweep` |
| `test_a_non_terminal_record_is_left_to_supervision` | `c12f-sweep` |
| `test_a_reservation_bound_to_a_job_with_no_record_is_released_only_once_lapsed` | `c12f-sweep` |
| `test_a_lapsed_reservation_is_served_by_the_sweep_with_the_blocks_end_figures` | `c12f-sweep` |
| `test_token_state_dispatch` | `c12f-lifecycle` |
| `test_a_pruned_settled_entry_falls_to_the_no_op_never_a_second_charge` | `pruned_settled_token_never_charges_twice` |

## SnapshotTest

| Python test | Evidence |
| --- | --- |
| `test_snapshot_does_not_write` | `c12f-sweep-read-only` |
| `test_load_of_an_absent_record_is_empty` | `c12d-load-missing` |

## CodexHomeIsolationTest

| Python test | Evidence |
| --- | --- |
| `test_codex_home_is_the_isolated_directory` | codex_empty_and_incomplete_rollouts (empty explicit home), CLI environment resolution and the Python suite guard are pending |
| `test_a_subprocess_inherits_it` | Python suite environment inheritance is pending |

## Behaviour that no Python test claims

| What | Evidence |
| --- | --- |
| An admission merges its readings before it moves the other reservations to a new window | `c12f-window-moves` |
| A reservation that lapsed before a reset is based on the new window when it is revived | `c12f-window-moves` |
| The state of a lapsed token is `present` | `c12f-window-moves` |
| A first reading of the stream above the baseline changes nothing | `c12f-window-moves` |
| A reservation without a window of its own is charged in the window that follows the one of its baseline | `c12f-window-of-baseline` |
