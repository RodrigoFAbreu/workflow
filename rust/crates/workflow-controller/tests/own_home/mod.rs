//! A home of the test's own for a program that keeps the rest of the environment.

use std::ffi::OsStr;
use std::process::Command;

pub trait OwnHome {
    /// Sets `HOME`, and removes the variables that lead to the user's folders past it.
    fn own_home(&mut self, home: impl AsRef<OsStr>) -> &mut Command;
}

impl OwnHome for Command {
    fn own_home(&mut self, home: impl AsRef<OsStr>) -> &mut Command {
        for name in ["CONFIG", "STATE", "CACHE", "DATA"] {
            self.env_remove(format!("XDG_{name}_HOME"));
        }
        self.env("HOME", home)
    }
}
