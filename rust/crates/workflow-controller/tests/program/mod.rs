//! Scripts that a test runs as programs.

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// Write an executable script. Another process writes it: while this one has the file open, a child
/// that another test starts can have it too, and then the script cannot be run ("Text file busy").
pub fn write_program(path: &Path, text: &str) {
    let mut writer = Command::new("/bin/sh")
        .args(["-c", "cat > \"$1\" && chmod 755 \"$1\"", "sh"])
        .arg(path)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = writer.stdin.take().unwrap();
    stdin.write_all(text.as_bytes()).unwrap();
    drop(stdin);
    assert!(writer.wait().unwrap().success());
}
