//! What a Codex launch is pinned to: the constants of the command line, of the private home and of the
//! effective configuration. All of them are the reference's own.

use crate::anchor::OWNERSHIP_VAR;

/// The version of Codex that the constants were taken from.
pub const PINNED_VERSION: &str = "codex-cli 0.163.0";
/// Whether the check of the pinned version was recorded; without it no harness is registered.
pub const PRE_STEP_CAPTURED: bool = true;
pub const DEFAULT_MODEL: &str = "gpt-6.1-sol";
pub const DEFAULT_EFFORT: &str = "high";
/// The service tier that is not the fast one.
pub const SERVICE_TIER: &str = "default";

/// The features that may be on during a review: the shell and file tools, and what is inert.
pub const TOOL_ALLOWLIST: [&str; 27] = [
    "api_key_model_discovery",
    "auth_elicitation",
    "bedrock_setup_wizard",
    "code_mode_host",
    "collaboration_modes",
    "compaction_image_budget",
    "content_item_kinds",
    "deferred_tool_world_state",
    "enable_request_compression",
    "incremental_tools",
    "item_ids",
    "mcp_oauth_refresh_coordination",
    "mentions_v2",
    "plugin_discovery_prefetch",
    "prediction_preserve_parent_tools",
    "reasoning_effort_override",
    "resize_all_images",
    "shell_tool",
    "sqlite",
    "steer",
    "terminal_resize_reflow",
    "tool_search_always_defer_mcp_tools",
    "tui_app_server",
    "unified_exec",
    "unified_exec_tty",
    "unified_exec_zsh_fork",
    "view_image",
];

/// Every other feature that Codex turns on by itself. The command line turns each one off.
pub const DISABLED_FEATURES: [&str; 40] = [
    "api_key_cyber_access_programs",
    "apps",
    "browser_annotation_api",
    "browser_use",
    "browser_use_external",
    "browser_use_full_cdp_access",
    "cli_daybreak",
    "code_mode_interrupt",
    "computer_use",
    "daemon_auto_start",
    "fast_mode",
    "goals",
    "guardian_approval",
    "guardian_reuse_parent_compaction",
    "hooks",
    "image_generation",
    "in_app_browser",
    "in_app_chat",
    "in_app_dictation",
    "in_app_local_automation",
    "in_app_updates",
    "in_app_voice",
    "instant_interrupt",
    "multi_agent",
    "plugin_sharing",
    "plugins",
    "realtime_conversation",
    "remote_plugin",
    "shell_snapshot",
    "skill_mcp_dependency_install",
    "skill_search",
    "sleep_tool",
    "system_proxy_fallback",
    "tool_call_mcp_elicitation",
    "tool_suggest",
    "ultrafast_mode",
    "unbounded_connection_retries",
    "workspace_dependencies",
    "worktrees",
    "write_stdin_approval",
];

/// The `config.toml` of the private home.
pub const HOME_CONFIG_TOML: &str = "\
# Written by the Controller for one review job; never edited.
model_provider = \"openai\"
project_root_markers = [\".git\"]
";

/// The entries of a home that Codex reads as configuration.
pub const STARTUP_LOADED: [&str; 12] = [
    "config.toml",
    "hooks",
    "hooks.json",
    "rules",
    "skills",
    "plugins",
    "prompts",
    "instructions.md",
    "AGENTS.md",
    "AGENTS.override.md",
    "managed_config.toml",
    "requirements.toml",
];

/// The entries that Codex itself writes into a home and does not read as configuration.
pub const CODEX_STATE_ENTRIES: [&str; 8] = [
    ".sqlite-maintenance.lock",
    "auth.json",
    "auth.json.lock",
    "installation_id",
    "models_cache.json",
    "sessions",
    "thread-writer-locks",
    "tmp",
];

/// The entries below `skills` and `plugins` that Codex makes in an empty home: none.
pub const CODEX_STARTUP_SUBENTRIES: [&str; 0] = [];
/// The ends of the names of the state databases.
pub const STATE_DB_SUFFIXES: [&str; 6] = [
    ".sqlite",
    ".sqlite-wal",
    ".sqlite-shm",
    ".sqlite3",
    "-wal",
    "-shm",
];

/// The files of the system folder that must be absent or empty.
pub const SYSTEM_LAYER_FILES: [&str; 3] =
    ["config.toml", "managed_config.toml", "requirements.toml"];
pub const SYSTEM_LAYER_DIR: &str = "/etc/codex";

/// What a layer of the composed configuration may be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Disposition {
    /// The values and origins of the composed configuration judge it.
    Composed,
    /// It may carry only what [`MANAGED_APPROVED_LEAVES`] names.
    Managed,
    /// It must carry nothing.
    Absent,
    /// The private home, or a layer that is turned off.
    Excluded,
    /// The overrides of the command line.
    Own,
}

/// Every type of layer that is known; another one refuses.
pub const CONFIG_SOURCES: [(&str, Disposition); 9] = [
    ("packagedDefaults", Disposition::Composed),
    ("mdm", Disposition::Managed),
    ("system", Disposition::Absent),
    ("enterpriseManaged", Disposition::Managed),
    ("user", Disposition::Excluded),
    ("project", Disposition::Excluded),
    ("sessionFlags", Disposition::Own),
    ("legacyManagedConfigTomlFromFile", Disposition::Absent),
    ("legacyManagedConfigTomlFromMdm", Disposition::Managed),
];
/// What Codex reads that is no layer of `config/read`, each with what covers it.
pub const NON_LAYER_SOURCES: [(&str, &str); 6] = [
    ("execpolicy rules", "--ignore-rules (exec only)"),
    ("AGENTS*.md", "thread/start instructionSources is empty"),
    (
        "skills",
        "skills.bundled.enabled=false and STRIPPED_COPY_PATHS",
    ),
    (
        "plugins",
        "the plugins feature is disabled and the home has no plugins/",
    ),
    (
        "hooks",
        "the hooks feature is disabled and the home has no hooks.json",
    ),
    (
        "requirements.toml",
        "control (a): absent or empty under /etc/codex",
    ),
];
/// The keys that a managed layer may set, each with its value: none.
pub const MANAGED_APPROVED_LEAVES: [(&str, &str); 0] = [];
/// The types of layer that a value of the composed configuration may come from.
pub const ORIGIN_ALLOWED: [&str; 3] = ["packagedDefaults", "sessionFlags", "user"];

/// The top-level keys that only the packaged defaults may set.
pub const FORBIDDEN_EFFECTIVE_KEYS: [&str; 17] = [
    "model_providers",
    "openai_base_url",
    "chatgpt_base_url",
    "auto_review",
    "permissions",
    "default_permissions",
    "profiles",
    "profile",
    "model_instructions_file",
    "developer_instructions",
    "instructions",
    "base_instructions",
    "user_instructions",
    "experimental_instructions_file",
    "compact_prompt",
    "experimental_compact_prompt_file",
    "model_catalog_json",
];
/// The keys that hold instructions; one that is set needs an origin that can be judged.
pub const INSTRUCTION_KEYS: [&str; 9] = [
    "model_instructions_file",
    "developer_instructions",
    "instructions",
    "base_instructions",
    "user_instructions",
    "experimental_instructions_file",
    "compact_prompt",
    "experimental_compact_prompt_file",
    "model_catalog_json",
];

/// The names of the environment of a review, and no other.
pub const ENV_ALLOWLIST: [&str; 8] = [
    "PATH",
    "HOME",
    "TMPDIR",
    "CODEX_HOME",
    "GIT_CEILING_DIRECTORIES",
    "LANG",
    "LC_ALL",
    OWNERSHIP_VAR,
];
pub use crate::functional_review::SYSTEM_PATH;

/// What Codex would load from the copy of the worktree; it is removed there.
pub const STRIPPED_COPY_PATHS: [&str; 4] = [
    ".codex",
    ".agents/skills",
    ".agents/plugins",
    "AGENTS.override.md",
];
/// What Claude Code would load from it. `CLAUDE.md` stays: a reviewer may read it.
pub const CLAUDE_STRIPPED_COPY_PATHS: [&str; 2] = [".claude", ".mcp.json"];
/// The names that are never copied.
pub const COPY_EXCLUDED_NAMES: [&str; 10] = [
    ".controller",
    ".git",
    ".gradle",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    ".venv",
    "__pycache__",
    "build",
    "node_modules",
];
