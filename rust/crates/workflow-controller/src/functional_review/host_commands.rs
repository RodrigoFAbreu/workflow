//! The commands that a checklist declares for the host: the lines of one `host-rerun` block of a flow
//! and of one `host-setup` block of the section. Nothing is read from prose, and a block that is not
//! well formed gives no command.

use workflow_core::pyfmt::{py_lower, py_strip};

use super::checklist::{section_of, Flow, ReadFile};
use super::matchers::{self, Fence};
use super::Result;

pub const HOST_RERUN_AREA: &str = "host-rerun";
pub const HOST_SETUP_AREA: &str = "host-setup";
/// What ends a line that would swallow the next one.
const LINE_ENDINGS: [&str; 5] = ["&&", "||", "|", "&", "\\"];

/// The blocks of one kind in a text.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct HostBlocks {
    pub blocks: Vec<Vec<String>>,
    /// A fence, of any kind, is still open at the end.
    pub unclosed: bool,
    /// A fence names the kind but does not open a block of it.
    pub near_miss: bool,
}

impl HostBlocks {
    pub(super) fn well_formed(&self) -> bool {
        !self.unclosed && !self.near_miss
    }
}

/// The blocks of `kind`: opened at the top level by a backtick fence with exactly `kind` after it, and
/// closed by a fence at least as long. A fence inside another block is an example, unless its own
/// closer would close the outer block too: then the outer one was left open.
pub(super) fn host_blocks<'a>(lines: impl IntoIterator<Item = &'a str>, kind: &str) -> HostBlocks {
    let names_kind = |info: &str| py_lower(info).contains(kind);
    let mut found = HostBlocks::default();
    let mut open: Option<Fence> = None;
    let mut body: Option<Vec<String>> = None;
    for line in lines {
        let fence = matchers::fence(line);
        let Some(outer) = open else {
            if let Some(fence) = fence {
                if fence.mark == b'`' && py_strip(fence.info) == kind {
                    body = Some(Vec::new());
                } else if names_kind(py_strip(fence.info)) {
                    found.near_miss = true;
                }
                open = Some(fence);
            } else if matchers::loose_fence(line).is_some_and(|loose| names_kind(loose.info)) {
                found.near_miss = true;
            }
            continue;
        };
        if fence.is_some_and(|fence| fence.closes(&outer)) {
            found.blocks.extend(body.take());
            open = None;
        } else if let Some(body) = &mut body {
            body.push(line.to_owned());
        } else if fence.is_some_and(|inner| {
            outer.mark == b'`'
                && inner.mark == b'`'
                && inner.length >= outer.length
                && py_strip(inner.info) == kind
        }) {
            found.near_miss = true;
        }
    }
    found.unclosed = open.is_some();
    found
}

/// The commands of a block, without blank lines and comments. `None` when a line could swallow or
/// skip what runs after it.
pub(super) fn command_lines(body: &[String]) -> Option<Vec<String>> {
    let lines = body.iter().map(|raw| py_strip(raw));
    lines
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(|line| {
            let refused = line.contains('#')
                || line.contains("<<")
                || LINE_ENDINGS.iter().any(|end| line.ends_with(end))
                || matchers::starts_with_exit(line)
                || matchers::is_only_fence(line);
            (!refused).then(|| line.to_owned())
        })
        .collect()
}

/// The commands of a flow's one `host-rerun` block; none when it has no such block or the block is
/// not well formed.
pub fn host_commands(flow: &Flow) -> Vec<String> {
    let found = host_blocks(flow.text.split('\n'), HOST_RERUN_AREA);
    match found.blocks.as_slice() {
        [block] if found.well_formed() => command_lines(block).unwrap_or_default(),
        _ => Vec::new(),
    }
}

/// The commands of the section's one `host-setup` block, which run before every command. Empty when
/// there is none, and `None` when it is not well formed.
pub fn host_setup(checklist: &str, read_file: Option<ReadFile>) -> Result<Option<Vec<String>>> {
    let section = section_of(checklist, read_file)?;
    let found = host_blocks(section.lines.iter().map(String::as_str), HOST_SETUP_AREA);
    Ok(match found.blocks.as_slice() {
        _ if !found.well_formed() => None,
        [] => Some(Vec::new()),
        [block] => command_lines(block),
        _ => None,
    })
}

/// What runs for a declared command: the command without one last `; echo rc=$?`, whose status would
/// hide the command's own. `None` when nothing is left or `rc=$?` stands elsewhere.
pub fn host_command_body(command: &str) -> Option<&str> {
    let body = py_strip(matchers::without_echo(py_strip(command)));
    (!body.is_empty() && !body.contains("rc=$?")).then_some(body)
}
