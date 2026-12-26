#!/bin/bash
# The start of every fake worker: the events that the real one writes, one per line.
say() { printf '%s\n' "$1"; }
stamp() { date -u +%FT%T.%3NZ; }
init() { say '{"type":"system","subtype":"init","session_id":"s","cwd":"/","model":"m","tools":[]}'; }
# result [more fields]: the end of a turn.
result() { say '{"type":"result","subtype":"success","is_error":false,"session_id":"s","terminal_reason":"completed","stop_reason":"end_turn","result":"done","num_turns":1,"permission_denials":[],"total_cost_usd":0.5,"duration_ms":1,"queued_turn_count":0'"$1"'}'; }
words() { say '{"type":"assistant","session_id":"s","parent_tool_use_id":null,"timestamp":"'"$(stamp)"'","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}'; }
# turn [command ...]: a turn that runs the command.
turn() { init; words; "$@"; result; }
# continuation [command ...]: the turn that the end of a task starts.
continuation() { init; words; "$@"; result ',"origin":{"kind":"task-notification"}'; }
tool() { say '{"type":"assistant","session_id":"s","parent_tool_use_id":null,"timestamp":"'"$(stamp)"'","message":{"role":"assistant","content":[{"type":"tool_use","id":"'"$1"'","name":"'"$2"'","input":'"$3"'}]}}'; }
answer() { say '{"type":"user","session_id":"s","parent_tool_use_id":null,"timestamp":"'"$(stamp)"'","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"'"$1"'","content":"'"$2"'","is_error":false}]}'"$3"'}'; }
# tasks [id ...]: the background tasks that are open now.
tasks() {
    local list= id
    for id; do list="$list${list:+,}"'{"task_id":"'$id'","task_type":"local_bash","description":"suite"}'; done
    say '{"type":"system","subtype":"background_tasks_changed","session_id":"s","tasks":['"$list"']}'
}
# begun id: a task started in the background, the only open one.
begun() {
    tool "t_$1" Bash '{"command":"x","run_in_background":true}'
    tasks "$1"
    say '{"type":"system","subtype":"task_started","session_id":"s","task_id":"'$1'","tool_use_id":"t_'$1'","description":"suite","is_backgrounded":true,"task_type":"local_bash"}'
    answer "t_$1" running
}
# ended id [open id ...]: it is done, and these are still open.
ended() {
    local id=$1; shift
    tasks "$@"
    say '{"type":"system","subtype":"task_updated","session_id":"s","task_id":"'$id'","patch":{"status":"completed","end_time":1}}'
    say '{"type":"system","subtype":"task_notification","session_id":"s","task_id":"'$id'","tool_use_id":"t_'$id'","status":"completed","summary":"x"}'
}
# notified id: the end of a task and the turn that it starts.
notified() { ended "$@"; continuation; }
# wakeup id seconds
wakeup() {
    tool "$1" ScheduleWakeup '{"delaySeconds":'$2',"reason":"r","prompt":"p"}'
    answer "$1" "Next wakeup scheduled for 00:00:00 (in $2s)." ',"tool_use_result":{"scheduledFor":'$(($(date +%s%3N) + $2 * 1000))',"clampedDelaySeconds":'$2',"wasClamped":false}'
}
# stop id cancelled
stop() {
    tool "$1" ScheduleWakeup '{"stop":true}'
    answer "$1" "Loop stopped" ',"tool_use_result":{"scheduledFor":0,"clampedDelaySeconds":0,"wasClamped":false,"stopped":true,"cancelledWakeups":'$2'}'
}
# bracket uuid state
bracket() { say '{"type":"command_lifecycle","session_id":"s","command_uuid":"'$1'","state":"'$2'"}'; }
# fire uuid [command ...]: a wakeup fires, with a turn.
fire() { local uuid=$1; shift; bracket $uuid started; turn "$@"; bracket $uuid completed; }
# Wait for a file that the test makes.
file() { until [ -e "$1" ]; do sleep 0.01; done; }
# Wait for the end of the input.
eof() { while read -r line; do echo "$line" >> more; done; date +%s.%N > eof; }
IFS= read -r task
