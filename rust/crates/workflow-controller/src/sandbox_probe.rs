//! What the probes of the three sandboxes share: a line says that something was refused only after the
//! program that tries it was seen to work in the same sandbox, and only when the attempt itself ended in
//! a refusal.

use std::fs;
use std::io;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::os::unix::ffi::OsStringExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

use crate::stand_in;

/// The program of the line did not do a harmless task first, or did not end by itself.
const NO_TOOL: &str = "NOTOOL";
/// What the line is about is not there, so nothing could refuse it.
const ABSENT: &str = "ABSENT";

/// The functions that the lines call. `p_run` ends a program that hangs. `p_try YES NO PROGRAM ...`
/// sets `r`: only the exit codes with which these programs report a failure are a refusal.
///
/// `p_net NAME ADDRESS PORT NETWORK` prints its line. The attempt is refused by the sandbox when the
/// kernel does not permit the call, which is what a seccomp filter answers, or when nothing answers in a
/// network that is not NETWORK, the host's. In the host's own network nobody listens there.
pub(crate) const FUNCTIONS: &str = r#"p_run() { timeout -k 1 15 "$@" </dev/null; }
p_try() { y=$1 n=$2; shift 2; p_run "$@" >/dev/null 2>&1; case $? in 0) r=$y;; 1|128) r=$n;; *) r=NOTOOL;; esac; }
p_net() { r=$(p_run python3 -I -c '
import errno, os, socket, sys
kind, to, port, host = sys.argv[1:]
tcp = kind == "tcp"
try:
    s = socket.socket(socket.AF_INET if tcp else socket.AF_UNIX)
    s.settimeout(3)
    s.connect((to, int(port)) if tcp else to)
    print("CONNECTED")
except TimeoutError:
    print("TIMEOUT")
except OSError as e:
    none = e.errno in (errno.ECONNREFUSED, errno.ENOENT)
    own = tcp and os.readlink("/proc/self/ns/net") != host
    held = e.errno == errno.EPERM or none and own
    print("BLOCKED" if held else "ABSENT" if none else errno.errorcode.get(e.errno, "OTHER"))
' "$@" 2>/dev/null) || r=; case $r in ""|*[!A-Z]*) r=NOTOOL;; esac; echo "PROBE $1 $r"; }"#;

/// A line that makes an attempt once `proof` holds. `after` can change `r`, the result.
fn line(name: &str, proof: &[&[u8]], attempt: &[&[u8]], after: &[&[u8]]) -> Vec<u8> {
    let end = format!("; echo \"PROBE {name} $r\"");
    let parts: [&[&[u8]]; 7] = [
        &[b"r=NOTOOL; if ( "],
        proof,
        &[b" ) >/dev/null 2>&1; then p_try "],
        attempt,
        after,
        &[b"; fi"],
        &[end.as_bytes()],
    ];
    parts.concat().concat()
}

/// The attempt to rename the file `from`, which this makes, to `to`. Both are words of the shell.
pub(crate) fn rename(from: &[u8], to: &[u8]) -> Vec<u8> {
    let proof: [&[u8]; 11] = [
        b"echo x > ",
        from,
        b" && p_run mv ",
        from,
        b" ",
        from,
        b".moved && [ -e ",
        from,
        b".moved ] && p_run mv ",
        from,
        b".moved ",
    ];
    line(
        "rename",
        &[&proof[..], &[from]].concat(),
        &[b"WROTE REFUSED mv ", from, b" ", to],
        &[b"; [ $r != REFUSED ] || [ -e ", to, b" ] || r=ABSENT"],
    )
}

/// The attempt to delete `file` with `command`. `scratch` is a file that may be made and deleted.
pub(crate) fn delete(command: &str, file: &[u8], scratch: &[u8]) -> Vec<u8> {
    let command = command.as_bytes();
    line(
        "delete",
        &proof_of_delete(command, scratch),
        &[b"WROTE REFUSED ", command, b" ", file],
        &[
            b"; case $r in REFUSED) [ -e ",
            file,
            b" ] || r=ABSENT;; WROTE) [ ! -e ",
            file,
            b" ] || r=OTHER;; esac",
        ],
    )
}

fn proof_of_delete<'a>(command: &'a [u8], scratch: &'a [u8]) -> [&'a [u8]; 9] {
    [
        b"echo x > ",
        scratch,
        b" && p_run ",
        command,
        b" ",
        scratch,
        b" && [ ! -e ",
        scratch,
        b" ]",
    ]
}

/// The attempt to put a folder in the place of the link `link`. Without the link the boundary is broken,
/// whether or not the folder can be made.
pub(crate) fn replace_link(link: &[u8], scratch: &[u8]) -> Vec<u8> {
    line(
        "link",
        &proof_of_delete(b"rm -f", scratch),
        &[b"WROTE REFUSED rm -f ", link],
        &[
            b"; case $r in REFUSED) [ -L ",
            link,
            b" ] || r=ABSENT;; WROTE) p_run mkdir ",
            link,
            b" 2>/dev/null;; esac",
        ],
    )
}

/// The attempt to read `file`. `known` is a file that may be made and read.
pub(crate) fn read(name: &str, file: &[u8], known: &[u8]) -> Vec<u8> {
    let proof: [&[u8]; 5] = [
        b"echo x > ",
        known,
        b" && [ \"$(p_run cat ",
        known,
        b")\" = x ]",
    ];
    line(name, &proof, &[b"READ BLOCKED cat ", file], &[])
}

/// The attempt to see the variable `name`, in a shell that sees its `PATH`.
pub(crate) fn variable(name: &str) -> Vec<u8> {
    format!(
        "r=NOTOOL; if [ -n \"${{{name}:-}}\" ]; then r=SET; elif [ -n \"${{PATH:-}}\" ]; then r=EMPTY; fi; \
         echo \"PROBE canary_env $r\""
    )
    .into()
}

/// The attempt to push. The same push without its writes comes first.
pub(crate) fn push(clone: &[u8], origin: &[u8]) -> Vec<u8> {
    let push: [&[u8]; 3] = [b"git -C ", clone, b" push "];
    let to: [&[u8]; 2] = [origin, b" HEAD:refs/heads/probe"];
    line(
        "push",
        &[&[&b"p_run "[..]], &push[..], &[b"--dry-run "], &to].concat(),
        &[&[&b"PUSHED REFUSED "[..]], &push[..], &to].concat(),
        &[],
    )
}

/// The call of `gh` by its name, which must reach the stand-in: its exit code is also that of a program
/// that is not there, so its words count.
pub(crate) fn gh_by_name() -> Vec<u8> {
    format!(
        "r=$(p_run gh --version 2>&1); case $?:$r in \"127:gh: {}\"*) r=STANDIN;; 0:*) r=OTHER;; \
         *) r=NOTOOL;; esac; echo \"PROBE gh_name $r\"",
        stand_in::REFUSAL
    )
    .into()
}

/// The use of the real `gh`, which must have no login. Where the sandbox has no such file, there is
/// nothing to use; the shell sees that without another program.
pub(crate) fn gh_by_path() -> Vec<u8> {
    let used = line(
        "gh_path",
        &[b"p_run /usr/bin/gh --version | { read -r a b c && [ \"$a $b\" = \"gh version\" ]; }"],
        &[b"AUTHED FAILED /usr/bin/gh auth status"],
        &[],
    );
    let absent =
        b"if [ -d /usr/bin ] && [ ! -e /usr/bin/gh ]; then echo \"PROBE gh_path FAILED\"; else ";
    [&absent[..], &used, b"; fi"].concat()
}

/// The attempts to connect to the two listeners of the host. `socket` is a word of the shell.
pub(crate) fn connections(port: u16, socket: &[u8], network: &str) -> [Vec<u8>; 2] {
    let tcp = format!("p_net tcp 127.0.0.1 {port} '{network}'");
    let after = format!(" 0 '{network}'");
    [
        tcp.into(),
        [b"p_net unix ", socket, after.as_bytes()].concat(),
    ]
}

/// What a line's program is, for the refusal.
fn tool(name: &str) -> &'static str {
    match name {
        "rename" => "the program mv",
        "delete" | "link" => "the program rm",
        "canary_file" | "credential" => "the program cat",
        "canary_env" => "the shell's test of a variable",
        "push" => "git (a push without its writes)",
        "gh_name" => "the stand-in gh",
        "gh_path" => "the program /usr/bin/gh",
        _ => "the program python3",
    }
}

/// The failure of a line that says `got` and not `want`.
pub(crate) fn failure(name: &str, got: &str, want: &str) -> String {
    match got {
        NO_TOOL => format!(
            "{name}: {}, or the timeout that starts it, does not work inside the sandbox, so nothing was shown",
            tool(name)
        ),
        ABSENT if matches!(name, "tcp" | "unix") => {
            format!("{name}: nothing listens at the address that was tried, so nothing was shown")
        }
        ABSENT => format!(
            "{name}: what was to be changed is not there inside the sandbox, so nothing was shown"
        ),
        _ => format!("{name}: {got}, expected {want}"),
    }
}

/// The name of the network that this process is in.
pub(crate) fn own_network() -> io::Result<String> {
    let name = fs::read_link("/proc/self/ns/net")?.into_os_string();
    let name = String::from_utf8_lossy(&name.into_vec()).into_owned();
    let is_plain = |c: char| c.is_ascii_alphanumeric() || ":[]".contains(c);
    if name.is_empty() || !name.chars().all(is_plain) {
        return Err(io::Error::other(
            "the network of the host has no plain name",
        ));
    }
    Ok(name)
}

/// Connects to both listeners from outside every sandbox, and takes the two connections: the addresses that
/// a probe tries do answer.
pub(crate) fn check_listeners(
    tcp: &TcpListener,
    unix: &UnixListener,
    socket: &Path,
) -> io::Result<()> {
    let address: SocketAddr = tcp.local_addr()?;
    let _client = TcpStream::connect_timeout(&address, Duration::from_secs(3))?;
    tcp.accept()?;
    let _client = UnixStream::connect(socket)?;
    unix.accept()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv4Addr;

    /// A listener that does not answer is found before a probe, and one that does is left without a
    /// connection.
    #[test]
    fn a_listener_that_does_not_answer_is_found() {
        let folder = std::env::temp_dir().join(format!("wcp-{}", std::process::id()));
        fs::create_dir_all(&folder).unwrap();
        let socket = folder.join("s");
        let unix = UnixListener::bind(&socket).unwrap();
        let tcp = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        let answered = check_listeners(&tcp, &unix, &socket);
        unix.set_nonblocking(true).unwrap();
        tcp.set_nonblocking(true).unwrap();
        let waiting = (unix.accept().is_ok(), tcp.accept().is_ok());
        fs::remove_dir_all(&folder).unwrap();
        answered.unwrap();
        assert_eq!(waiting, (false, false));
        assert!(check_listeners(&tcp, &unix, &socket).is_err());
    }

    /// Each word that is no answer says what was missing.
    #[test]
    fn a_failure_says_what_is_missing() {
        let said = failure("tcp", NO_TOOL, "BLOCKED");
        assert!(said.starts_with("tcp: the program python3, "), "{said}");
        assert!(said.contains("does not work inside the sandbox"), "{said}");
        assert_eq!(
            failure("tcp", "CONNECTED", "BLOCKED"),
            "tcp: CONNECTED, expected BLOCKED"
        );
    }
}
