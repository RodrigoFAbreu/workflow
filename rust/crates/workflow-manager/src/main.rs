//! The `workflow-manager` binary: [`cli`] with the pins and the version compiled into it.

#![deny(unsafe_code)]
#![deny(clippy::undocumented_unsafe_blocks)]

use std::path::Path;
use std::process::ExitCode;

use workflow_manager::cli;
use workflow_manager::source::{Pins, SourceError, PUBLISHED_RELEASES};
use workflow_platform::process::start_launcher_if_asked;

/// The trust root: the pins compiled into this binary, and nothing else. No option, variable or
/// file adds to them.
fn published_pins() -> Result<Pins, SourceError> {
    Pins::parse(PUBLISHED_RELEASES, Path::new("published_releases.json"))
}

fn main() -> ExitCode {
    start_launcher_if_asked();
    match published_pins() {
        Ok(pins) => {
            let argv = std::env::args_os().skip(1).collect();
            cli::main_with(argv, &pins, option_env!("WORKFLOW_MANAGER_VERSION"))
        }
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::process::Command;

    use workflow_manager::source::{pinned_only, ReleaseCache, ReleaseSource};
    use workflow_manager::transport::UrlTransport;
    use workflow_pyvalue::value::{dumps, Value};

    use super::*;

    const CHILD: &str = "WM_TEST_PLANTED_CHILD";

    fn fixture(name: &str) -> PathBuf {
        let fixtures = "../../parity/components/manager/fixtures";
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join(fixtures)
            .join(name)
    }

    /// The `source` record of the fixture 90.1.0, taken from a directory.
    fn record(pins: &Pins, cache: &str) -> String {
        let source = fixture("releases");
        let web = UrlTransport::new(std::env::vars_os());
        let source = ReleaseSource::new(source.to_str().unwrap(), &web).unwrap();
        let mut cache = ReleaseCache::new(Path::new(cache), Some(source), pins);
        cache.discover = !pinned_only(false, &|name| std::env::var_os(name));
        let version = Value::Str("90.1.0".to_owned());
        dumps(&cache.resolve(&version, None, false).unwrap().source).unwrap()
    }

    /// What `a_planted_pin_changes_nothing` runs in a directory and an environment of its own.
    #[test]
    fn planted_child() {
        if std::env::var_os(CHILD).is_none() {
            return;
        }
        // The planted file would make a pin of it if anything read it.
        let planted = fs::read_to_string("pins.json").unwrap();
        let planted = Pins::parse(&planted, Path::new("pins.json")).unwrap();
        assert!(!record(&planted, "control").contains("trust"));

        let pins = published_pins().unwrap();
        assert!(pins.get("90.1.0").is_none());
        assert!(record(&pins, "cache").contains(r#""trust": "discovered""#));
    }

    #[test]
    fn a_planted_pin_changes_nothing() {
        let dir = std::env::temp_dir().join(format!("wm-planted-{}", std::process::id()));
        let names = ["published_releases.json", "pins.json", "PINS"];
        let folders = [
            "",
            "workflow_manager",
            "src/workflow_manager",
            ".config/workflow-manager",
            ".cache/workflow-manager",
            ".local/share/workflow-manager",
            "cache",
        ];
        for folder in folders {
            fs::create_dir_all(dir.join(folder)).unwrap();
            for name in names {
                fs::copy(fixture("pins.json"), dir.join(folder).join(name)).unwrap();
            }
        }
        let mut child = Command::new(std::env::current_exe().unwrap());
        child
            .args(["--exact", "tests::planted_child"])
            .current_dir(&dir);
        child.env(CHILD, "1").env("TMPDIR", &dir).env("HOME", &dir);
        for name in ["CONFIG_HOME", "CACHE_HOME", "DATA_HOME"] {
            child.env(format!("XDG_{name}"), &dir);
        }
        let prefixes = ["WORKFLOW_MANAGER_", "WORKFLOW_", ""];
        for name in ["PINS", "PINS_FILE", "PIN_FILE", "PUBLISHED_RELEASES"] {
            for prefix in prefixes {
                child.env(format!("{prefix}{name}"), dir.join("pins.json"));
            }
        }
        let done = child.output().unwrap();
        fs::remove_dir_all(&dir).unwrap();
        let shown = String::from_utf8_lossy(&done.stdout).into_owned();
        assert!(
            done.status.success() && shown.contains("1 passed"),
            "{shown}"
        );
    }

    /// Library code takes its pins as an argument.
    #[test]
    fn only_main_names_the_pins_of_the_binary() {
        let mut folders = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src")];
        let mut found = Vec::new();
        while let Some(folder) = folders.pop() {
            for entry in fs::read_dir(folder).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    folders.push(path);
                } else if path.extension().is_some_and(|extension| extension == "rs") {
                    let text = fs::read_to_string(&path).unwrap();
                    let constant = text.matches("PUBLISHED_RELEASES").count();
                    let file = text.matches("published_releases").count();
                    if constant + file > 0 {
                        let name = path.file_name().unwrap().to_str().unwrap();
                        found.push((name.to_owned(), constant, file));
                    }
                }
            }
        }
        found.retain(|(name, ..)| name != "main.rs");
        found.sort();
        // The definition in `source.rs`, the parity operation that compares it with Python, and
        // the help text, which names the file.
        let expected = [
            ("parity_source.rs", 1, 1),
            ("parser.rs", 0, 1),
            ("source.rs", 1, 1),
        ];
        assert_eq!(found, expected.map(|(name, c, f)| (name.to_owned(), c, f)));
    }
}
