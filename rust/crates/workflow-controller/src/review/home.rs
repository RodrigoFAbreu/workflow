//! The environment and the private home of a Codex run, and the checks of what Codex would load.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use workflow_core::pyfmt::digest::sha256_hex;
use workflow_core::pyfmt::os::{
    is_not_found, mkdir_parents_exist_ok, path_text, py_is_file, py_is_symlink, py_join,
    py_normalize, py_parent, read_bytes, str_units,
};
use workflow_core::pyfmt::{py_repr_code_points, py_repr_str, py_split_ws, py_strip, splitlines};

use super::policy::{
    CODEX_STARTUP_SUBENTRIES, CODEX_STATE_ENTRIES, DISABLED_FEATURES, HOME_CONFIG_TOML,
    STARTUP_LOADED, STATE_DB_SUFFIXES, SYSTEM_LAYER_FILES, SYSTEM_PATH, TOOL_ALLOWLIST,
};
use super::snapshot::sha256_file;
use super::{interpreter_dir, refuse, JobLayout, Result};
use crate::anchor::OWNERSHIP_VAR;
use crate::functional_review::cut;
use crate::gitrepo::subprocess::Environment;
use crate::runtime::{raw_text, scandir, write_private_bytes};
use crate::value::Value;

fn string(value: impl Into<String>) -> Value {
    Value::Str(value.into())
}

/// The whole environment of a Codex run: the names of [`ENV_ALLOWLIST`](super::ENV_ALLOWLIST). `PATH`
/// has the folders of the binary and of its interpreter. `ownership_tag` is added to a tag that
/// `inherited`, the environment of this process, has.
pub fn child_environment(
    layout: &JobLayout,
    binary: &Path,
    ownership_tag: &OsStr,
    inherited: &Environment,
) -> Environment {
    let folder = py_parent(&py_normalize(binary));
    let mut path = folder.clone().into_os_string();
    if let Some(interpreter) = interpreter_dir(binary).filter(|found| *found != folder) {
        path.push(":");
        path.push(interpreter);
    }
    path.push(":");
    path.push(SYSTEM_PATH);
    let mut tag = OsString::new();
    let inherited_tag = inherited.get(OsStr::new(OWNERSHIP_VAR));
    if let Some(tags) = inherited_tag.filter(|tags| !tags.is_empty()) {
        tag.push(tags);
        tag.push(":");
    }
    tag.push(ownership_tag);
    let text = |path: PathBuf| py_normalize(&path).into_os_string();
    let variables = [
        ("PATH", path),
        ("HOME", text(layout.home())),
        ("TMPDIR", text(layout.tmp())),
        ("CODEX_HOME", text(layout.codex_home())),
        ("GIT_CEILING_DIRECTORIES", text(layout.base())),
        ("LANG", "C.UTF-8".into()),
        ("LC_ALL", "C.UTF-8".into()),
        (OWNERSHIP_VAR, tag),
    ];
    variables.map(|(name, value)| (name.into(), value)).into()
}

/// Makes the private home: the pinned `config.toml`, a private copy of the operator's credentials,
/// which Codex may refresh, and `sessions`. Gives the digest of the credentials.
pub fn build_home(layout: &JobLayout, operator_home: &Path) -> Result<String> {
    let source = py_join(operator_home, Path::new("auth.json"));
    let data = match read_bytes(&source) {
        Ok(data) => data,
        Err(error) => {
            let raised = error.exception(&source);
            if !raised.is_a("OSError") {
                return Err(raised.into());
            }
            let message = "the operator's Codex home has no credential file";
            let evidence = vec![
                ("check", string("credentials")),
                ("source", string(path_text(&source))),
            ];
            return Err(refuse(message, evidence));
        }
    };
    let root = &layout.runtime_root;
    let config = layout.rel(&["codex-home", "config.toml"]);
    write_private_bytes(root, config, HOME_CONFIG_TOML.as_bytes())?;
    write_private_bytes(root, layout.rel(&["codex-home", "auth.json"]), &data)?;
    for folder in [
        layout.codex_home().join("sessions"),
        layout.home(),
        layout.tmp(),
    ] {
        mkdir_parents_exist_ok(&folder)?;
    }
    Ok(sha256_hex(&data))
}

/// `sorted(folder.iterdir(), key=lambda p: p.name)`
fn sorted_names(folder: &Path) -> Result<Vec<OsString>> {
    let mut names: Vec<OsString> = scandir(folder)?.into_iter().map(|(name, _)| name).collect();
    names.sort_by_cached_key(|name| str_units(name.as_bytes()));
    Ok(names)
}

fn is_one_of(name: &OsStr, names: &[&str]) -> bool {
    names.iter().any(|known| name == *known)
}

/// Refuses a home in which Codex would load anything that the Controller did not write. It runs before
/// every invocation. What Codex itself writes is known by name; any other entry refuses.
pub fn check_home(layout: &JobLayout) -> Result<()> {
    let home = py_normalize(&layout.codex_home());
    let config = home.join("config.toml");
    if sha256_file(&config) != Some(sha256_hex(HOME_CONFIG_TOML.as_bytes())) {
        let message = "the minimal Codex home's config.toml differs from the pinned file";
        let evidence = vec![
            ("check", string("home")),
            ("entry", string("config.toml")),
            ("source", string(path_text(&config))),
        ];
        return Err(refuse(message, evidence));
    }
    let refused = |kind: &str, entry: &OsStr| {
        let shown = py_repr_code_points(&str_units(entry.as_bytes()));
        let message = format!("the minimal Codex home holds the {kind} entry {shown}");
        let mut evidence = vec![
            ("check", string("home")),
            ("entry", string(raw_text(Path::new(entry)))),
        ];
        if kind == "unexpected" {
            // The launch may remove this entry and try again, and no other.
            evidence.push(("unexpected", Value::Bool(true)));
        }
        refuse(message, evidence)
    };
    for name in sorted_names(&home)? {
        let bytes = name.as_bytes();
        if name == "config.toml" {
            continue;
        }
        if name == "skills" || name == "plugins" {
            for child in sorted_names(&home.join(&name))? {
                let mut entry = name.clone();
                entry.push("/");
                entry.push(child);
                if !is_one_of(&entry, &CODEX_STARTUP_SUBENTRIES) {
                    return Err(refused("startup-loaded", &entry));
                }
            }
            continue;
        }
        if is_one_of(&name, &STARTUP_LOADED)
            || bytes.starts_with(b"hooks")
            || bytes.ends_with(b".toml")
        {
            return Err(refused("startup-loaded", &name));
        }
        let is_database = STATE_DB_SUFFIXES
            .iter()
            .any(|suffix| bytes.ends_with(suffix.as_bytes()));
        if !is_one_of(&name, &CODEX_STATE_ENTRIES) && !is_database {
            return Err(refused("unexpected", &name));
        }
    }
    Ok(())
}

/// The file that the launch may remove before its second try: `evidence` is that of an unexpected entry
/// of [`check_home`], and the entry is a regular file of the home.
pub fn transient_home_file(evidence: &[(String, Value)], layout: &JobLayout) -> Option<PathBuf> {
    let fact = |name: &str| evidence.iter().find(|(key, _)| key == name).map(|(_, v)| v);
    let is_home = matches!(fact("check"), Some(Value::Str(check)) if check == "home");
    let Some(Value::Str(name)) = fact("entry") else {
        return None;
    };
    if !is_home || !matches!(fact("unexpected"), Some(Value::Bool(true))) {
        return None;
    }
    if name.is_empty() || name.contains('/') || name == "." || name == ".." {
        return None;
    }
    let path = py_join(&layout.codex_home(), Path::new(name));
    (!py_is_symlink(&path) && py_is_file(&path)).then_some(path)
}

/// Refuses a configuration file of the system that has content or cannot be read.
pub fn check_outside_layers(system_dir: &Path) -> Result<()> {
    for name in SYSTEM_LAYER_FILES {
        let path = py_join(system_dir, Path::new(name));
        let shown = path_text(&path);
        let problem = match read_bytes(&path) {
            Ok(data) if data.iter().all(|b| b.is_ascii_whitespace() || *b == 0x0b) => continue,
            Ok(_) => "carries content".to_owned(),
            Err(error) if is_not_found(&error.err) => continue,
            Err(error) => {
                let raised = error.exception(&path);
                if !raised.is_a("OSError") {
                    return Err(raised.into());
                }
                format!("cannot be read: {raised}")
            }
        };
        let message = format!("the configuration layer {shown} {problem}");
        let evidence = vec![("check", string("layer")), ("source", string(shown))];
        return Err(refuse(message, evidence));
    }
    Ok(())
}

/// One line of `codex features list`: the name, the words after it and whether it is on.
fn feature_lines(listing: &str) -> impl Iterator<Item = (&str, &str, bool)> {
    let lines = splitlines(listing, false).into_iter();
    lines.filter_map(|line| match py_split_ws(line)[..] {
        [name, stage, .., on @ ("true" | "false")] => Some((name, stage, on == "true")),
        _ => None,
    })
}

/// The features of a listing, each with whether it is on, by name; the last line of a name counts.
pub fn parse_features(listing: &str) -> std::collections::BTreeMap<&str, bool> {
    feature_lines(listing)
        .map(|(name, _, on)| (name, on))
        .collect()
}

/// The features that a listing calls `removed`: they do nothing and cannot be turned off.
pub fn removed_features(listing: &str) -> std::collections::BTreeSet<&str> {
    feature_lines(listing)
        .filter(|(_, stage, _)| *stage == "removed")
        .map(|(name, ..)| name)
        .collect()
}

/// Refuses a feature that is on and not allowed, such as one that a new version of Codex added.
pub fn check_features(listing: &str) -> Result<()> {
    let removed = removed_features(listing);
    for (name, on) in parse_features(listing) {
        let inert = removed.contains(name) && DISABLED_FEATURES.contains(&name);
        if on && !TOOL_ALLOWLIST.contains(&name) && !inert {
            let shown = py_repr_str(name);
            let message = format!("the feature {shown} is enabled and is not allowlisted");
            let evidence = vec![("check", string("features")), ("entry", string(name))];
            return Err(refuse(message, evidence));
        }
    }
    Ok(())
}

/// Refuses an output of `codex mcp list` that does not say that there is no server.
pub fn check_mcp_list(output: &str) -> Result<()> {
    if output.contains("No MCP servers configured") {
        return Ok(());
    }
    let message = "`mcp list` reports configured servers";
    let shown = cut(py_strip(output), 400);
    let evidence = vec![("check", string("mcp")), ("value", string(shown))];
    Err(refuse(message, evidence))
}
