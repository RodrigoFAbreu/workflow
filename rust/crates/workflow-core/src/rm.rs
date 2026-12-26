//! `rm -rf -- PATH...` of GNU coreutils, with its messages.
//!
//! As in rm, whose walk is gnulib's fts, everything below a path is listed, opened and removed
//! relative to the opened folder that holds it. The functions for that are those of
//! [`crate::pyfmt::rmtree`], which says how they work without `openat`. A folder is listed as a
//! whole, then its entries go in the order of the listing, the tree of a subfolder in its turn.
//! What the listing calls a folder is looked at again with `lstat`; anything else is unlinked
//! unseen. A folder that cannot be opened is still removed if it is empty. One in which something
//! was left is not tried.
//!
//! The current folder and the last [`HELD`] above it stay open, so the depth of a tree is not
//! limited by the open files. The way back to one closed before is `..`, and the folder found there
//! must be the one that was left: otherwise rm stops, the other paths included.
//!
//! Differences from rm (8.32). A folder must be the one that `lstat` saw a moment before, else it
//! is treated as one that cannot be opened; rm takes whichever folder it opens. When an empty
//! folder cannot be removed, rm passes over the entry after it and says nothing; here that entry is
//! handled like any other. rm sorts a listing of more than 10000 entries by inode on most file
//! systems, and reads one of more than 100000 in parts. It says `traversal failed` for a listing
//! that breaks off, and refuses `.`, `..` and `/`, which no caller passes. Without `/proc` no folder
//! is removed.

use std::ffi::OsString;
use std::fs::{self, File, Metadata};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::vec;

use crate::pyfmt::os::{is_not_found, strerror};
use crate::pyfmt::rmtree::{fd_path, identity, open_folder, Failure, Identity, ENOTDIR};

#[cfg(test)]
mod tests;

const EPERM: i32 = 1;
const ENOENT: i32 = 2;
const EACCES: i32 = 13;
const EINVAL: i32 = 22;
const ENOTEMPTY: i32 = 39;
const EILSEQ: i32 = 84;

/// How many folders above the current one stay open (fts keeps as many).
const HELD: usize = 4;

/// Removes `paths` as one call of `rm -rf --` does and returns what rm writes to stderr. rm's
/// status is 1 if it writes something and 0 otherwise. `utf8` is for [`quoteaf`].
pub fn rm_rf(paths: &[&Path], utf8: bool) -> Vec<u8> {
    let mut walk = Walk {
        utf8,
        errors: Vec::new(),
        path: PathBuf::new(),
        folders: Vec::new(),
    };
    for path in paths {
        if let Err(error) = walk.remove(path) {
            let text = strerror(error.raw_os_error().unwrap_or(0));
            let message = format!("rm: fts_read failed: {text}\n");
            walk.errors.extend_from_slice(message.as_bytes());
            break;
        }
    }
    walk.errors
}

/// A folder whose entries are being removed.
struct Folder {
    /// `None` once more than [`HELD`] folders are open below it.
    opened: Option<File>,
    checked: Identity,
    entries: vec::IntoIter<Entry>,
    /// The error that ended the listing after its first entries.
    cut: Option<io::Error>,
    /// Something in it was not removed.
    left: bool,
}

struct Entry {
    name: OsString,
    folder: bool,
}

struct Walk {
    utf8: bool,
    errors: Vec<u8>,
    /// The path that errors name: the one of the last folder, or of the entry at work in it.
    path: PathBuf,
    /// From the path given down to the current folder.
    folders: Vec<Folder>,
}

impl Walk {
    /// An error means that the way back up is lost.
    fn remove(&mut self, path: &Path) -> io::Result<()> {
        self.path = path.to_owned();
        self.entry(true);
        while let Some(current) = self.folders.last_mut() {
            if let Some(entry) = current.entries.next() {
                self.path.push(entry.name);
                if !self.entry(entry.folder) {
                    self.path.pop();
                }
            } else {
                self.leave()?;
                if !self.folders.is_empty() {
                    self.path.pop();
                }
            }
        }
        Ok(())
    }

    /// The path of the system calls.
    fn at(&self) -> PathBuf {
        let parent = self.folders.last().and_then(|f| f.opened.as_ref());
        match (parent, self.path.file_name()) {
            (Some(parent), Some(name)) => fd_path(parent).join(name),
            _ => self.path.clone(),
        }
    }

    /// Removes the entry at `path`, or returns true for a folder with entries to remove first.
    fn entry(&mut self, folder: bool) -> bool {
        let at = self.at();
        let info = folder.then(|| fs::symlink_metadata(&at));
        if matches!(&info, Some(Err(error)) if is_not_found(error)) {
            return false; // Nothing to remove, also where nothing can be removed.
        }
        let info = info.and_then(io::Result::ok);
        let Some(info) = info.filter(Metadata::is_dir) else {
            self.removed(fs::remove_file(&at), None);
            return false;
        };
        #[cfg(test)]
        crate::pyfmt::rmtree::tests::checked(&self.path);
        match list(&at, identity(&info)) {
            Ok(folder) if folder.entries.len() > 0 => {
                self.folders.push(folder);
                if let Some(far) = self.folders.len().checked_sub(HELD + 2) {
                    self.folders[far].opened = None;
                }
                return true;
            }
            Ok(_) => self.removed(fs::remove_dir(&at), None),
            Err(Failure::NoProc) => self.error("/proc/self/fd is not available"),
            Err(Failure::Link) => self.removed(fs::remove_dir(&at), None),
            Err(Failure::Os(error)) => self.removed(fs::remove_dir(&at), error.raw_os_error()),
        }
        false
    }

    /// Removes the current folder, now that its entries are done.
    fn leave(&mut self) -> io::Result<()> {
        let Some(done) = self.folders.pop() else {
            return Ok(());
        };
        if let (Some(parent), Some(opened)) = (self.folders.last_mut(), &done.opened) {
            if parent.opened.is_none() {
                let up = open_folder(&fd_path(opened).join(".."), parent.checked);
                parent.opened = Some(up.map_err(|failure| match failure {
                    Failure::Os(error) => error,
                    _ => io::Error::from_raw_os_error(ENOENT),
                })?);
            }
        }
        if let Some(error) = done.cut {
            self.error(&strerror(error.raw_os_error().unwrap_or(0)));
        } else if done.left {
            self.mark();
        } else {
            self.removed(fs::remove_dir(self.at()), None);
        }
        Ok(())
    }

    /// Reports a failed removal. `opening` is the error of the folder's `open`, which rm shows
    /// instead when it says more.
    fn removed(&mut self, done: io::Result<()>, opening: Option<i32>) {
        let Err(error) = done else { return };
        let errno = match (error.raw_os_error().unwrap_or(0), opening) {
            (ENOENT | ENOTDIR | EINVAL | EILSEQ, _) => return,
            (ENOTEMPTY, Some(opening @ (EPERM | EACCES))) => opening,
            (errno, _) => errno,
        };
        self.error(&strerror(errno));
    }

    fn error(&mut self, text: &str) {
        self.errors.extend_from_slice(b"rm: cannot remove ");
        let path = quoteaf(self.path.as_os_str().as_bytes(), self.utf8);
        self.errors.extend_from_slice(&path);
        self.errors
            .extend_from_slice(format!(": {text}\n").as_bytes());
        self.mark();
    }

    fn mark(&mut self) {
        if let Some(holder) = self.folders.last_mut() {
            holder.left = true;
        }
    }
}

/// Opens the folder that was `checked` and reads its entries.
fn list(at: &Path, checked: Identity) -> Result<Folder, Failure> {
    let opened = open_folder(at, checked)?;
    let mut entries = Vec::new();
    let mut cut = None;
    for entry in fs::read_dir(fd_path(&opened))? {
        match entry {
            Ok(entry) => entries.push(Entry {
                name: entry.file_name(),
                folder: entry.file_type().map_or(true, |kind| kind.is_dir()),
            }),
            Err(error) if entries.is_empty() => return Err(error.into()),
            Err(error) => {
                cut = Some(error);
                break;
            }
        }
    }
    Ok(Folder {
        opened: Some(opened),
        checked,
        entries: entries.into_iter(),
        cut,
        left: false,
    })
}

/// gnulib's `quoteaf`, the quotes in the messages of rm, cp and mv: `'a b'`, `"it's"`,
/// `'two'$'\n''lines'`. `utf8` says whether the locale is a UTF-8 one; in another every byte that
/// is not ASCII is escaped. An unassigned code point counts as printable. A name with a single quote
/// that ends in an escape comes out of coreutils 8.32 with its first quotes garbled, here not.
pub fn quoteaf(text: &[u8], utf8: bool) -> Vec<u8> {
    let mut quoted = vec![b'\''];
    let mut escaping = false;
    // Double quotes serve when there is a single quote and nothing that they would not protect.
    let (mut single, mut plain) = (false, true);
    for chunk in text.utf8_chunks() {
        for (at, c) in chunk.valid().char_indices() {
            let bytes = &chunk.valid().as_bytes()[at..at + c.len_utf8()];
            let shown = !(c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'));
            if c == '\'' {
                single = true;
                quoted.extend_from_slice(b"'\\''");
                escaping = false;
            } else if shown && (utf8 || c.is_ascii()) {
                plain &= !c.is_ascii()
                    || c.is_ascii_alphanumeric()
                    || b"%+,-./:@]_ ".contains(&bytes[0]);
                if escaping {
                    quoted.extend_from_slice(b"''");
                    escaping = false;
                }
                quoted.extend_from_slice(bytes);
            } else {
                plain = false;
                escape(&mut quoted, &mut escaping, bytes);
            }
        }
        if !chunk.invalid().is_empty() {
            plain = false;
            escape(&mut quoted, &mut escaping, chunk.invalid());
        }
    }
    if single && plain {
        return [b"\"", text, b"\""].concat();
    }
    quoted.push(b'\'');
    quoted
}

fn escape(quoted: &mut Vec<u8>, escaping: &mut bool, bytes: &[u8]) {
    if !*escaping {
        quoted.extend_from_slice(b"'$'");
        *escaping = true;
    }
    for byte in bytes {
        match byte {
            7 => quoted.extend_from_slice(b"\\a"),
            8 => quoted.extend_from_slice(b"\\b"),
            b'\t' => quoted.extend_from_slice(b"\\t"),
            b'\n' => quoted.extend_from_slice(b"\\n"),
            11 => quoted.extend_from_slice(b"\\v"),
            12 => quoted.extend_from_slice(b"\\f"),
            b'\r' => quoted.extend_from_slice(b"\\r"),
            _ => quoted.extend_from_slice(format!("\\{byte:03o}").as_bytes()),
        }
    }
}
