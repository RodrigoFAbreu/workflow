use std::sync::LazyLock;

use workflow_controller::value::{loads, Value};

pub const TWO_RESULTS: &str = "job_2857a730_two_results.jsonl";

// Result events from tests/harness_contract, trimmed to the fields the converters read.
static STREAMS: LazyLock<Value> = LazyLock::new(|| loads(CAPTURED_RESULTS).unwrap());

pub fn claude_streams() -> &'static [(String, Value)] {
    let Value::Dict(streams) = &*STREAMS else {
        panic!("expected captured streams");
    };
    streams
}

pub fn claude_results(name: &str) -> &'static [Value] {
    let (_, results) = claude_streams()
        .iter()
        .find(|(file, _)| file == name)
        .unwrap();
    list(results)
}

#[track_caller]
pub fn list(value: &Value) -> &[Value] {
    let Value::List(items) = value else {
        panic!("expected a list, got {value:?}");
    };
    items
}

#[track_caller]
pub fn field<'a>(value: &'a Value, path: &str) -> &'a Value {
    path.split('.').fold(value, |value, key| {
        value.get(key).unwrap_or_else(|| panic!("missing {path}"))
    })
}

const CAPTURED_RESULTS: &str = r#"{
  "stream_bare_not_logged_in_run4.jsonl": [{
      "type": "result", "num_turns": 1, "duration_ms": 19, "duration_api_ms": 0, "total_cost_usd": 0,
      "usage": {"input_tokens": 0, "output_tokens": 0,
                "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0, "output_tokens_details": {"thinking_tokens": 0}},
      "modelUsage": {}
  }],
  "stream_opus_high_run6.jsonl": [{
      "type": "result", "num_turns": 4, "duration_ms": 10076, "duration_api_ms": 10049, "total_cost_usd": 0.0423756,
      "usage": {"input_tokens": 4, "output_tokens": 716,
                "cache_creation_input_tokens": 3300, "cache_read_input_tokens": 8198, "output_tokens_details": {"thinking_tokens": 211}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 4, "outputTokens": 716, "cacheCreationInputTokens": 3300, "cacheReadInputTokens": 8198, "costUSD": 0.0423756}}
  }],
  "stream_recommended_run5.jsonl": [{
      "type": "result", "num_turns": 4, "duration_ms": 17156, "duration_api_ms": 17127, "total_cost_usd": 0.023690999999999997,
      "usage": {"input_tokens": 25, "output_tokens": 1816,
                "cache_creation_input_tokens": 6090, "cache_read_input_tokens": 24060, "output_tokens_details": {"thinking_tokens": 1384}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 25, "outputTokens": 1816, "cacheCreationInputTokens": 6090, "cacheReadInputTokens": 24060, "costUSD": 0.023690999999999997}}
  }],
  "stream_symlink_probe_haiku.jsonl": [{
      "type": "result", "num_turns": 8, "duration_ms": 9159, "duration_api_ms": 9138, "total_cost_usd": 0.0234068,
      "usage": {"input_tokens": 17, "output_tokens": 1237,
                "cache_creation_input_tokens": 8290, "cache_read_input_tokens": 6248, "output_tokens_details": {"thinking_tokens": 530}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 17, "outputTokens": 1237, "cacheCreationInputTokens": 8290, "cacheReadInputTokens": 6248, "costUSD": 0.0234068}}
  }],
  "job_12a9f268_applying_review_feedback.jsonl": [{
      "type": "result", "num_turns": 36, "duration_ms": 233647, "duration_api_ms": 193735, "total_cost_usd": 1.7100273999999998,
      "usage": {"input_tokens": 68, "output_tokens": 20532,
                "cache_creation_input_tokens": 100934, "cache_read_input_tokens": 2458217, "output_tokens_details": {"thinking_tokens": 7578}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 68, "outputTokens": 20532, "cacheCreationInputTokens": 100934, "cacheReadInputTokens": 2458217, "costUSD": 1.7100273999999998}}
  }],
  "job_2857a730_two_results.jsonl": [{
      "type": "result", "num_turns": 127, "duration_ms": 2224988, "duration_api_ms": 2719274, "total_cost_usd": 24.249237599999997,
      "usage": {"input_tokens": 244, "output_tokens": 174346,
                "cache_creation_input_tokens": 454660, "cache_read_input_tokens": 33010876, "output_tokens_details": {"thinking_tokens": 45729}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 516, "outputTokens": 326896, "cacheCreationInputTokens": 958786, "cacheReadInputTokens": 57477103, "costUSD": 24.249237599999997}}
    }, {
      "type": "result", "num_turns": 8, "duration_ms": 288682, "duration_api_ms": 2719274, "total_cost_usd": 24.249237599999997,
      "usage": {"input_tokens": 18, "output_tokens": 10729,
                "cache_creation_input_tokens": 18641, "cache_read_input_tokens": 3800308, "output_tokens_details": {"thinking_tokens": 1426}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 516, "outputTokens": 326896, "cacheCreationInputTokens": 958786, "cacheReadInputTokens": 57477103, "costUSD": 24.249237599999997}}
  }],
  "job_5d4a976a_implementing.jsonl": [{
      "type": "result", "num_turns": 56, "duration_ms": 341102, "duration_api_ms": 294912, "total_cost_usd": 2.282252,
      "usage": {"input_tokens": 108, "output_tokens": 30588,
                "cache_creation_input_tokens": 106579, "cache_read_input_tokens": 4087140, "output_tokens_details": {"thinking_tokens": 4431}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 108, "outputTokens": 30588, "cacheCreationInputTokens": 106579, "cacheReadInputTokens": 4087140, "costUSD": 2.282252}}
    }, {
      "type": "result", "num_turns": 2, "duration_ms": 5189, "duration_api_ms": 298879, "total_cost_usd": 2.339805,
      "usage": {"input_tokens": 6, "output_tokens": 149,
                "cache_creation_input_tokens": 976, "cache_read_input_tokens": 233705, "output_tokens_details": {"thinking_tokens": 0}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 114, "outputTokens": 30737, "cacheCreationInputTokens": 107555, "cacheReadInputTokens": 4320845, "costUSD": 2.339805}}
  }],
  "job_6082a90b_self_reviewing.jsonl": [{
      "type": "result", "num_turns": 30, "duration_ms": 146077, "duration_api_ms": 124918, "total_cost_usd": 2.1995956000000003,
      "usage": {"input_tokens": 56, "output_tokens": 11649,
                "cache_creation_input_tokens": 182020, "cache_read_input_tokens": 2551158, "output_tokens_details": {"thinking_tokens": 5357}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 56, "outputTokens": 11649, "cacheCreationInputTokens": 182020, "cacheReadInputTokens": 2551158, "costUSD": 2.1995956000000003}}
  }],
  "job_66988e17_self_reviewing.jsonl": [{
      "type": "result", "num_turns": 35, "duration_ms": 166644, "duration_api_ms": 135300, "total_cost_usd": 2.4920518,
      "usage": {"input_tokens": 66, "output_tokens": 12596,
                "cache_creation_input_tokens": 191869, "cache_read_input_tokens": 3524579, "output_tokens_details": {"thinking_tokens": 5326}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 66, "outputTokens": 12596, "cacheCreationInputTokens": 191869, "cacheReadInputTokens": 3524579, "costUSD": 2.4920518}}
  }],
  "job_8b244f42_implementing.jsonl": [{
      "type": "result", "num_turns": 56, "duration_ms": 379392, "duration_api_ms": 338106, "total_cost_usd": 2.7548744,
      "usage": {"input_tokens": 92, "output_tokens": 31836,
                "cache_creation_input_tokens": 142701, "cache_read_input_tokens": 4880892, "output_tokens_details": {"thinking_tokens": 6356}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 92, "outputTokens": 31836, "cacheCreationInputTokens": 142701, "cacheReadInputTokens": 4880892, "costUSD": 2.7548744}}
  }],
  "job_cb43fe49_self_reviewing.jsonl": [{
      "type": "result", "num_turns": 44, "duration_ms": 290042, "duration_api_ms": 257504, "total_cost_usd": 3.1868163999999997,
      "usage": {"input_tokens": 78, "output_tokens": 26425,
                "cache_creation_input_tokens": 209666, "cache_read_input_tokens": 4903382, "output_tokens_details": {"thinking_tokens": 12069}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 78, "outputTokens": 26425, "cacheCreationInputTokens": 209666, "cacheReadInputTokens": 4903382, "costUSD": 3.1868163999999997}}
  }],
  "p11_subagent_handback.jsonl": [{
      "type": "result", "num_turns": 2, "duration_ms": 4816, "duration_api_ms": 5961, "total_cost_usd": 0.040199700000000005,
      "usage": {"input_tokens": 18, "output_tokens": 353,
                "cache_creation_input_tokens": 10026, "cache_read_input_tokens": 35722, "output_tokens_details": {"thinking_tokens": 212}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 28, "outputTokens": 414, "cacheCreationInputTokens": 21608, "cacheReadInputTokens": 35722, "costUSD": 0.040199700000000005}}
    }, {
      "type": "result", "num_turns": 1, "duration_ms": 1309, "duration_api_ms": 7262, "total_cost_usd": 0.04377470000000001,
      "usage": {"input_tokens": 10, "output_tokens": 61,
                "cache_creation_input_tokens": 444, "cache_read_input_tokens": 23720, "output_tokens_details": {"thinking_tokens": 51}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 38, "outputTokens": 475, "cacheCreationInputTokens": 22052, "cacheReadInputTokens": 59442, "costUSD": 0.04377470000000001}}
  }],
  "p12_stop_inside_fire_nested.jsonl": [{
      "type": "result", "num_turns": 2, "duration_ms": 4413, "duration_api_ms": 4377, "total_cost_usd": 0.037259900000000006,
      "usage": {"input_tokens": 18, "output_tokens": 393,
                "cache_creation_input_tokens": 16870, "cache_read_input_tokens": 15369, "output_tokens_details": {"thinking_tokens": 262}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 18, "outputTokens": 393, "cacheCreationInputTokens": 16870, "cacheReadInputTokens": 15369, "costUSD": 0.037259900000000006}}
    }, {
      "type": "result", "num_turns": 3, "duration_ms": 4089, "duration_api_ms": 8450, "total_cost_usd": 0.04341020000000001,
      "usage": {"input_tokens": 18, "output_tokens": 332,
                "cache_creation_input_tokens": 546, "cache_read_input_tokens": 33803, "output_tokens_details": {"thinking_tokens": 162}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 36, "outputTokens": 725, "cacheCreationInputTokens": 17416, "cacheReadInputTokens": 49172, "costUSD": 0.04341020000000001}}
  }],
  "p12_stop_inside_fire_single.jsonl": [{
      "type": "result", "num_turns": 2, "duration_ms": 4660, "duration_api_ms": 4623, "total_cost_usd": 0.037236899999999996,
      "usage": {"input_tokens": 18, "output_tokens": 402,
                "cache_creation_input_tokens": 16838, "cache_read_input_tokens": 15329, "output_tokens_details": {"thinking_tokens": 272}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 18, "outputTokens": 402, "cacheCreationInputTokens": 16838, "cacheReadInputTokens": 15329, "costUSD": 0.037236899999999996}}
    }, {
      "type": "result", "num_turns": 2, "duration_ms": 3088, "duration_api_ms": 7695, "total_cost_usd": 0.0423599,
      "usage": {"input_tokens": 18, "output_tokens": 207,
                "cache_creation_input_tokens": 348, "cache_read_input_tokens": 33740, "output_tokens_details": {"thinking_tokens": 138}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 36, "outputTokens": 609, "cacheCreationInputTokens": 17186, "cacheReadInputTokens": 49069, "costUSD": 0.0423599}}
  }],
  "p1_print_mode_background_bash.jsonl": [{
      "type": "result", "num_turns": 2, "duration_ms": 3364, "duration_api_ms": 3076, "total_cost_usd": 0.0488182,
      "usage": {"input_tokens": 4, "output_tokens": 132,
                "cache_creation_input_tokens": 5322, "cache_read_input_tokens": 17931, "output_tokens_details": {"thinking_tokens": 0}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 4, "outputTokens": 132, "cacheCreationInputTokens": 5322, "cacheReadInputTokens": 17931, "costUSD": 0.0488182}}
  }],
  "p2_escaped_descendants.jsonl": [{
      "type": "result", "num_turns": 2, "duration_ms": 6766, "duration_api_ms": 5258, "total_cost_usd": 0.052972399999999996,
      "usage": {"input_tokens": 4, "output_tokens": 259,
                "cache_creation_input_tokens": 5522, "cache_read_input_tokens": 18002, "output_tokens_details": {"thinking_tokens": 51}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 4, "outputTokens": 259, "cacheCreationInputTokens": 5522, "cacheReadInputTokens": 18002, "costUSD": 0.052972399999999996}}
  }],
  "p2_escaped_descendants_subreaper.jsonl": [{
      "type": "result", "num_turns": 2, "duration_ms": 6792, "duration_api_ms": 5287, "total_cost_usd": 0.054192399999999995,
      "usage": {"input_tokens": 4, "output_tokens": 295,
                "cache_creation_input_tokens": 5584, "cache_read_input_tokens": 18022, "output_tokens_details": {"thinking_tokens": 73}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 4, "outputTokens": 295, "cacheCreationInputTokens": 5584, "cacheReadInputTokens": 18022, "costUSD": 0.054192399999999995}}
  }],
  "p3_streaming_background_bash.jsonl": [{
      "type": "result", "num_turns": 2, "duration_ms": 4831, "duration_api_ms": 4533, "total_cost_usd": 0.017649,
      "usage": {"input_tokens": 18, "output_tokens": 228,
                "cache_creation_input_tokens": 7005, "cache_read_input_tokens": 24810, "output_tokens_details": {"thinking_tokens": 134}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 18, "outputTokens": 228, "cacheCreationInputTokens": 7005, "cacheReadInputTokens": 24810, "costUSD": 0.017649}}
    }, {
      "type": "result", "num_turns": 1, "duration_ms": 1591, "duration_api_ms": 6111, "total_cost_usd": 0.020385700000000003,
      "usage": {"input_tokens": 10, "output_tokens": 76,
                "cache_creation_input_tokens": 343, "cache_read_input_tokens": 16607, "output_tokens_details": {"thinking_tokens": 64}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 28, "outputTokens": 304, "cacheCreationInputTokens": 7348, "cacheReadInputTokens": 41417, "costUSD": 0.020385700000000003}}
  }],
  "p4_monitor.jsonl": [{
      "type": "result", "num_turns": 3, "duration_ms": 6126, "duration_api_ms": 4563, "total_cost_usd": 0.08561640000000001,
      "usage": {"input_tokens": 6, "output_tokens": 240,
                "cache_creation_input_tokens": 9298, "cache_read_input_tokens": 32042, "output_tokens_details": {"thinking_tokens": 29}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 6, "outputTokens": 240, "cacheCreationInputTokens": 9298, "cacheReadInputTokens": 32042, "costUSD": 0.08561640000000001}}
    }, {
      "type": "result", "num_turns": 1, "duration_ms": 1475, "duration_api_ms": 6026, "total_cost_usd": 0.09113460000000001,
      "usage": {"input_tokens": 4, "output_tokens": 6,
                "cache_creation_input_tokens": 279, "cache_read_input_tokens": 15751, "output_tokens_details": {"thinking_tokens": 0}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 10, "outputTokens": 246, "cacheCreationInputTokens": 9577, "cacheReadInputTokens": 47793, "costUSD": 0.09113460000000001}}
    }, {
      "type": "result", "num_turns": 1, "duration_ms": 1520, "duration_api_ms": 7538, "total_cost_usd": 0.09671660000000001,
      "usage": {"input_tokens": 4, "output_tokens": 6,
                "cache_creation_input_tokens": 280, "cache_read_input_tokens": 16030, "output_tokens_details": {"thinking_tokens": 0}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 14, "outputTokens": 252, "cacheCreationInputTokens": 9857, "cacheReadInputTokens": 63823, "costUSD": 0.09671660000000001}}
    }, {
      "type": "result", "num_turns": 1, "duration_ms": 5840, "duration_api_ms": 13370, "total_cost_usd": 0.11338660000000002,
      "usage": {"input_tokens": 4, "output_tokens": 502,
                "cache_creation_input_tokens": 419, "cache_read_input_tokens": 16310, "output_tokens_details": {"thinking_tokens": 487}},
      "modelUsage": {"claude-opus-5-5": {"inputTokens": 18, "outputTokens": 754, "cacheCreationInputTokens": 10276, "cacheReadInputTokens": 80133, "costUSD": 0.11338660000000002}}
  }],
  "p5_p11_wakeup_fires.jsonl": [{
      "type": "result", "num_turns": 2, "duration_ms": 4706, "duration_api_ms": 4668, "total_cost_usd": 0.01841,
      "usage": {"input_tokens": 18, "output_tokens": 400,
                "cache_creation_input_tokens": 6962, "cache_read_input_tokens": 24680, "output_tokens_details": {"thinking_tokens": 269}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 18, "outputTokens": 400, "cacheCreationInputTokens": 6962, "cacheReadInputTokens": 24680, "costUSD": 0.01841}}
    }, {
      "type": "result", "num_turns": 2, "duration_ms": 3866, "duration_api_ms": 8519, "total_cost_usd": 0.0240803,
      "usage": {"input_tokens": 18, "output_tokens": 297,
                "cache_creation_input_tokens": 423, "cache_read_input_tokens": 33213, "output_tokens_details": {"thinking_tokens": 162}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 36, "outputTokens": 697, "cacheCreationInputTokens": 7385, "cacheReadInputTokens": 57893, "costUSD": 0.0240803}}
    }, {
      "type": "result", "num_turns": 1, "duration_ms": 1304, "duration_api_ms": 9815, "total_cost_usd": 0.026406,
      "usage": {"input_tokens": 10, "output_tokens": 95,
                "cache_creation_input_tokens": 71, "cache_read_input_tokens": 16987, "output_tokens_details": {"thinking_tokens": 84}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 46, "outputTokens": 792, "cacheCreationInputTokens": 7456, "cacheReadInputTokens": 74880, "costUSD": 0.026406}}
  }],
  "p6_p10_slash_command.jsonl": [{
      "type": "result", "num_turns": 1, "duration_ms": 1501, "duration_api_ms": 1476, "total_cost_usd": 0.0125272,
      "usage": {"input_tokens": 9, "output_tokens": 82,
                "cache_creation_input_tokens": 5574, "cache_read_input_tokens": 9602, "output_tokens_details": {"thinking_tokens": 65}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 9, "outputTokens": 82, "cacheCreationInputTokens": 5574, "cacheReadInputTokens": 9602, "costUSD": 0.0125272}}
  }],
  "p8_monitor_timeout.jsonl": [{
      "type": "result", "num_turns": 3, "duration_ms": 6684, "duration_api_ms": 6398, "total_cost_usd": 0.0254716,
      "usage": {"input_tokens": 28, "output_tokens": 519,
                "cache_creation_input_tokens": 9272, "cache_read_input_tokens": 43046, "output_tokens_details": {"thinking_tokens": 337}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 28, "outputTokens": 519, "cacheCreationInputTokens": 9272, "cacheReadInputTokens": 43046, "costUSD": 0.0254716}}
    }, {
      "type": "result", "num_turns": 1, "duration_ms": 1512, "duration_api_ms": 7899, "total_cost_usd": 0.028412,
      "usage": {"input_tokens": 10, "output_tokens": 107,
                "cache_creation_input_tokens": 254, "cache_read_input_tokens": 18874, "output_tokens_details": {"thinking_tokens": 97}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 38, "outputTokens": 626, "cacheCreationInputTokens": 9526, "cacheReadInputTokens": 61920, "costUSD": 0.028412}}
  }],
  "p8_task_stop.jsonl": [{
      "type": "result", "num_turns": 5, "duration_ms": 9406, "duration_api_ms": 9102, "total_cost_usd": 0.0268967,
      "usage": {"input_tokens": 44, "output_tokens": 710,
                "cache_creation_input_tokens": 7853, "cache_read_input_tokens": 75967, "output_tokens_details": {"thinking_tokens": 340}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 44, "outputTokens": 710, "cacheCreationInputTokens": 7853, "cacheReadInputTokens": 75967, "costUSD": 0.0268967}}
  }],
  "p9_wakeup_cancel.jsonl": [{
      "type": "result", "num_turns": 4, "duration_ms": 11202, "duration_api_ms": 11142, "total_cost_usd": 0.025576800000000004,
      "usage": {"input_tokens": 34, "output_tokens": 858,
                "cache_creation_input_tokens": 7689, "cache_read_input_tokens": 58748, "output_tokens_details": {"thinking_tokens": 568}},
      "modelUsage": {"claude-haiku-4-5-20251001": {"inputTokens": 34, "outputTokens": 858, "cacheCreationInputTokens": 7689, "cacheReadInputTokens": 58748, "costUSD": 0.025576800000000004}}
  }]
}
"#;
