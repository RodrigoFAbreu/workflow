//! The permissions profile, the private home that holds it, and the checks before a launch.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use workflow_core::errors::WorkflowError;
use workflow_core::pyfmt::os::{path_text, py_join, py_normalize, read_bytes, str_units};

use super::{quoted_path, string, Role, Run, SandboxLayout};
use crate::functional_review::cut;
use crate::gitrepo::Environment;
use crate::review::{
    self, check_features, check_mcp_list, check_outside_layers, refuse, Bounds, Kind, Result,
    ReviewError, CODEX_STARTUP_SUBENTRIES, CODEX_STATE_ENTRIES, HOME_CONFIG_TOML, STARTUP_LOADED,
    STATE_DB_SUFFIXES,
};
use crate::runtime::{path_repr, raw_text, scandir};

/// The check of what a list printed.
type Check = fn(&str) -> Result<()>;

/// The permissions profile: the smallest set of Codex and `roots` to read, the scratch folder to
/// write, what the role may do with the tree, and no network.
pub fn profile_toml<R: Role>(layout: &SandboxLayout<R>, roots: &[PathBuf]) -> Result<String> {
    let name = R::NAME;
    let mut entries: BTreeMap<Vec<u32>, (PathBuf, &str)> = BTreeMap::new();
    let mut allow = |path: PathBuf, access| {
        entries.insert(str_units(path.as_os_str().as_bytes()), (path, access));
    };
    for root in roots {
        allow(py_normalize(root), "read");
    }
    allow(layout.scratch(), "write");
    for (path, access) in R::TREE_ACCESS {
        allow(py_join(&layout.tree(), Path::new(path)), access);
    }
    let mut text = format!(
        "default_permissions = \"{name}\"\n[permissions.{name}.filesystem]\n\":minimal\" = \"read\"\n"
    );
    for (path, access) in entries.values() {
        text.push_str(&format!("{} = \"{access}\"\n", quoted_path(path)?));
    }
    text.push_str(&format!("[permissions.{name}.network]\nenabled = false\n"));
    Ok(text)
}

/// The `config.toml` of the job: the pinned lines of a reviewer's, and the profile. The same inputs
/// give the same bytes.
pub fn config_toml<R: Role>(layout: &SandboxLayout<R>, roots: &[PathBuf]) -> Result<String> {
    let pinned = HOME_CONFIG_TOML.split_once('\n');
    let pinned = pinned.map_or("", |(_, lines)| lines);
    Ok(R::header() + pinned + &profile_toml(layout, roots)?)
}

/// The entries of a folder by name, in Python's order.
fn sorted_names(folder: &Path) -> Result<Vec<OsString>, WorkflowError> {
    let mut names: Vec<OsString> = scandir(folder)?.into_iter().map(|(name, _)| name).collect();
    names.sort_by_cached_key(|name| str_units(name.as_bytes()));
    Ok(names)
}

fn is_one_of(name: &OsStr, names: &[&str]) -> bool {
    names.iter().any(|known| name == *known)
}

fn refused_entry<R: Role>(kind: &str, shown: &str, entry: &OsStr) -> ReviewError {
    let message = format!(
        "the {}'s Codex home holds the {kind} entry {shown}",
        R::NAME
    );
    let entry = string(raw_text(Path::new(entry)));
    refuse(message, vec![("check", string("home")), ("entry", entry)])
}

/// Refuses a private home whose `config.toml` is not `config_text`, or that holds anything else than
/// what Codex itself writes.
pub fn check_home<R: Role>(layout: &SandboxLayout<R>, config_text: &str) -> Result<()> {
    let home = layout.codex_home();
    let config = home.join("config.toml");
    let written = match read_bytes(&config) {
        Ok(data) => data == config_text.as_bytes(),
        Err(error) => {
            let raised = error.exception(&config);
            if !raised.is_a("OSError") {
                return Err(raised.into());
            }
            false
        }
    };
    if !written {
        let message = format!(
            "the {}'s Codex home config.toml differs from the one written",
            R::NAME
        );
        let evidence = vec![
            ("check", string("home")),
            ("entry", string("config.toml")),
            ("source", string(path_text(&config))),
        ];
        return Err(refuse(message, evidence));
    }
    for name in sorted_names(&home)? {
        let bytes = name.as_bytes();
        if name == "config.toml" {
            continue;
        }
        if name == "skills" || name == "plugins" {
            for child in sorted_names(&home.join(&name))? {
                let mut entry = name.clone();
                entry.push("/");
                entry.push(&child);
                if !is_one_of(&entry, &CODEX_STARTUP_SUBENTRIES) {
                    // Only the name below the folder is quoted.
                    let shown = format!("{}/{}", raw_text(Path::new(&name)), path_repr(&child));
                    return Err(refused_entry::<R>("startup-loaded", &shown, &entry));
                }
            }
            continue;
        }
        if is_one_of(&name, &STARTUP_LOADED)
            || bytes.starts_with(b"hooks")
            || bytes.ends_with(b".toml")
        {
            return Err(refused_entry::<R>(
                "startup-loaded",
                &path_repr(&name),
                &name,
            ));
        }
        let mut ends = STATE_DB_SUFFIXES.iter();
        let is_database = ends.any(|end| bytes.ends_with(end.as_bytes()));
        if !is_one_of(&name, &CODEX_STATE_ENTRIES) && !is_database {
            return Err(refused_entry::<R>("unexpected", &path_repr(&name), &name));
        }
    }
    Ok(())
}

/// The checks before every start of Codex or of its sandbox: the configuration of the system, then
/// that no MCP server and no other feature is on. The home is checked before each list and after both,
/// because Codex writes into it. The first refusal ends them. What Codex composes is checked apart, by
/// [`super::check_composed`].
pub fn check_launch<R: Role>(
    layout: &SandboxLayout<R>,
    config_text: &str,
    binary: &Path,
    env: &Environment,
    system_dir: &Path,
    run: Run,
    timeout: Duration,
) -> Result<()> {
    check_outside_layers(system_dir)?;
    let launch = review::Launch::default();
    let tree = layout.tree();
    let bounds = Bounds {
        cwd: &tree,
        env,
        timeout,
        stdin_text: None,
    };
    let lists: [(Kind, Check); 2] = [
        (Kind::Mcp, check_mcp_list),
        (Kind::Features, check_features),
    ];
    for (kind, check) in lists {
        check_home(layout, config_text)?;
        let command = review::argv(kind, binary, &launch, None)?;
        review::check_argv(kind, &command, &launch)?;
        let result = run(&command, &bounds)?;
        if result.exit_code != Some(0) || result.timed_out {
            let name = kind.name();
            let stderr = String::from_utf8_lossy(&result.stderr);
            let evidence = vec![
                ("check", string(name)),
                ("value", string(cut(&stderr, 400))),
            ];
            return Err(refuse(format!("`{name} list` did not run"), evidence));
        }
        check(&String::from_utf8_lossy(&result.stdout))?;
    }
    check_home(layout, config_text)
}
