//! A Codex that is a shell script, for the tests of a run of the tester and of the worker.
#![allow(dead_code)] // each test file uses a part

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use workflow_controller::codex_build;
use workflow_controller::codex_sandbox::Launch;
use workflow_controller::review::SYSTEM_PATH;
use workflow_controller::value::{dumps, loads, Value};

use crate::program::write_program;

const PACKAGE: &str = "p/lib/node_modules/@openai/codex";
pub const OLD: &str = r#"{"token": "old"}"#;
pub const NEW: &str = r#"{"token": "new"}"#;

/// The start of a Codex with nothing configured; `composed` in its folder is its answer to
/// `config/read`, and `run` there is its turn.
const CODEX: &str = r#"#!/bin/sh
here="${0%/p/bin/codex}"
case "$1" in
  mcp) echo 'No MCP servers configured yet.' ;;
  features) echo 'shell_tool    stable    true' ;;
  app-server)
    while read -r line; do case "$line" in *config/read*) break ;; esac; done
    cat "$here/composed"; cat > /dev/null ;;
  exec) cat > /dev/null; . "$here/run" ;;
esac
"#;

/// Adds each value that is set, with the layer that set it.
fn add_origins(name: &str, value: &Value, origins: &mut Vec<(String, Value)>, layers: [&Value; 2]) {
    let mut each = |key: &str, item: &Value| {
        let name = match name {
            "" => key.to_owned(),
            _ => format!("{name}.{key}"),
        };
        add_origins(&name, item, origins, layers);
    };
    match value {
        Value::Dict(items) => items.iter().for_each(|(key, item)| each(key, item)),
        Value::List(items) => {
            let items = items.iter().enumerate();
            items.for_each(|(place, item)| each(&place.to_string(), item));
        }
        Value::None => {}
        _ => {
            let layer = layers[usize::from(name.starts_with("permissions."))];
            origins.push((name.to_owned(), layer.clone()));
        }
    }
}

/// The answer to `config/read` of a Codex that took over everything that it was given.
fn composed(dir: &Path, base: &Path, role: &str, program: &Path, system: &[&str]) -> String {
    // The folder of a job has its name.
    let job = base.file_name().unwrap().display();
    let (dir, base) = (dir.display(), base.display());
    // What only the worker has: it writes in its clone, and its Git asks for nothing.
    let (tree, git) = match role {
        "worker" => (
            format!(
                r#""{base}/tree": "write", "{base}/tree/.git": "write",
                "{base}/tree/.git/hooks": "read", "{base}/tree/.git/config": "read""#
            ),
            r#", "GIT_CONFIG_NOSYSTEM": "1", "GIT_TERMINAL_PROMPT": "0""#,
        ),
        _ => (format!(r#""{base}/tree": "read""#), ""),
    };
    let mut roots: BTreeSet<String> = [
        "/bin".to_owned(),
        program.display().to_string(),
        format!("{dir}/p/bin"),
        format!("{dir}/{PACKAGE}"),
        format!("{dir}/{PACKAGE}/bin"),
        format!("{base}/bin"),
    ]
    .into();
    roots.extend(system.iter().map(|&root| root.to_owned()));
    let roots = roots.iter().map(|root| format!(r#""{root}": "read", "#));
    let roots: String = roots.collect();
    let config = format!(
        r#"{{"model_provider": "openai", "approval_policy": "never", "web_search": "disabled",
        "notify": [], "mcp_servers": {{}}, "project_root_markers": [".git"],
        "model": "{model}", "model_reasoning_effort": "{effort}", "service_tier": "default",
        "projects": {{"{base}/tree": {{"trust_level": "untrusted"}}}}, "default_permissions": "{role}",
        "shell_environment_policy": {{"inherit": "none", "set": {{
            "PATH": "{base}/bin:/usr/local/bin:/usr/bin:/bin", "HOME": "{base}/home",
            "TMPDIR": "{base}/scratch/tmp", "LANG": "C.UTF-8", "LC_ALL": "C.UTF-8"{git},
            "WORKFLOW_CONTROLLER_OWNERSHIP": "{job}"}}}},
        "permissions": {{"{role}": {{
            "filesystem": {{":minimal": "read", {roots}{tree}, "{base}/scratch": "write"}},
            "network": {{"enabled": false}}}}}},
        "skills": {{"bundled": {{"enabled": false}}}},
        "features": {{"hooks": false, "apps": false}}}}"#,
        model = Launch::default().model,
        effort = Launch::default().effort,
    );
    let config = loads(&config).unwrap();
    let flags = loads(r#"{"name": {"type": "sessionFlags"}, "version": "0"}"#).unwrap();
    let user = format!(r#"{{"type": "user", "file": "{base}/codex-home/config.toml"}}"#);
    let mut origins = Vec::new();
    add_origins("", &config, &mut origins, [&flags, &loads(&user).unwrap()]);
    format!(
        r#"{{"id": 2, "result": {{"config": {}, "origins": {}, "layers": [
            {{"name": {{"type": "sessionFlags"}}, "config": {{"notify": []}}}},
            {{"name": {user}, "config": {{"default_permissions": "{role}"}}}}]}}}}"#,
        dumps(&config).unwrap(),
        dumps(&Value::Dict(origins)).unwrap(),
    )
    .replace('\n', " ")
        + "\n"
}

/// Makes in `dir` a Codex at `p/bin/codex` that is recorded as verified and whose turn is the script
/// `turn`, the operator's home, and the other folders that a launch gets. `base` is the folder of the job.
pub fn make_codex(dir: &Path, base: &Path, role: &str, turn: &str) {
    let program = dir.join("program");
    fs::create_dir_all(&program).unwrap();
    fs::write(program.join("workflow-controller"), "").unwrap();
    make_codex_for(dir, base, role, turn, (&program, &["/usr"]));
}

/// The same for a Controller whose program is in the folder `program`, with these folders of the system.
pub fn make_codex_for(
    dir: &Path,
    base: &Path,
    role: &str,
    turn: &str,
    (program, system): (&Path, &[&str]),
) {
    let package = dir.join(PACKAGE);
    for folder in ["rt", "etc", "home", "operator", "p/bin"] {
        fs::create_dir_all(dir.join(folder)).unwrap();
    }
    fs::create_dir_all(package.join("bin")).unwrap();
    fs::write(package.join("package.json"), r#"{"name": "@openai/codex"}"#).unwrap();
    write_program(&package.join("bin/codex.js"), CODEX);
    let launcher = "../lib/node_modules/@openai/codex/bin/codex.js";
    symlink(launcher, dir.join("p/bin/codex")).unwrap();
    fs::write(
        dir.join("composed"),
        composed(dir, base, role, program, system),
    )
    .unwrap();
    fs::write(dir.join("run"), turn).unwrap();
    fs::write(dir.join("operator/auth.json"), OLD).unwrap();
    let build = codex_build::is_verified(&dir.join("rt"), &dir.join("p/bin/codex"), SYSTEM_PATH);
    let digest = build.unwrap().digest.unwrap();
    codex_build::record_verified(&dir.join("rt"), &digest, vec![]).unwrap();
}
