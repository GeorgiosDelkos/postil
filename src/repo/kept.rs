//! Copies of the files an Apply changes, to put back when git fails halfway. `git apply` checks
//! that a patch fits first, but then removes every file it changes before it writes any: a
//! folder it cannot write to, a locked file or a full disk leaves the engineer without files
//! whose edits are nowhere else.

use std::fs::{self, Metadata};
use std::io;
use std::os::unix::fs::{MetadataExt as _, symlink};
use std::path::{Path, PathBuf};

use crate::error::{Error, Result};

/// The files of the working tree as they were before an Apply.
pub(super) struct Kept {
    /// Where the copies are.
    dir: PathBuf,
    files: Vec<KeptFile>,
}

struct KeptFile {
    path: PathBuf,
    /// What was there, or `None` when nothing was.
    was: Option<Was>,
}

struct Was {
    stamp: Stamp,
    content: Content,
}

enum Content {
    /// A file, with its copy.
    File(PathBuf),
    /// A symbolic link, with its target.
    Link(PathBuf),
}

/// What tells whether a file was written since: its inode, size and change time.
type Stamp = (u64, u64, i64, i64);

fn stamp(found: &Metadata) -> Stamp {
    (found.ino(), found.size(), found.ctime(), found.ctime_nsec())
}

impl Kept {
    /// Copies what is at each of `paths` into `dir`, a folder of its own. A folder at one, as a
    /// submodule's, is left out: git writes no file there.
    ///
    /// # Errors
    ///
    /// [`Error::ReadWorkingTree`] when one cannot be copied. The copies made are deleted.
    pub(super) fn copy(dir: PathBuf, paths: impl Iterator<Item = PathBuf>) -> Result<Self> {
        let mut kept = Self {
            dir,
            files: Vec::new(),
        };
        for path in paths {
            if let Err(error) = kept.add(&path) {
                kept.forget();
                return Err(Error::ReadWorkingTree {
                    stderr: format!("cannot keep a copy of {}: {error}", path.display()),
                });
            }
        }
        Ok(kept)
    }

    fn add(&mut self, path: &Path) -> io::Result<()> {
        let was = match fs::symlink_metadata(path) {
            Ok(found) if found.is_dir() => return Ok(()),
            Ok(found) => Some(Was {
                stamp: stamp(&found),
                content: if found.is_symlink() {
                    Content::Link(fs::read_link(path)?)
                } else {
                    fs::create_dir_all(&self.dir)?;
                    let copy = self.dir.join(self.files.len().to_string());
                    fs::copy(path, &copy)?;
                    Content::File(copy)
                },
            }),
            // A file where one of its folders goes: nothing is at the path itself.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                None
            }
            Err(error) => return Err(error),
        };
        self.files.push(KeptFile {
            path: path.to_owned(),
            was,
        });
        Ok(())
    }

    /// Deletes the copies.
    pub(super) fn forget(self) {
        drop(fs::remove_dir_all(self.dir));
    }

    /// Puts every file back as it was: those git made go, and those it removed or wrote return.
    /// Says in `error`, why git failed, which could not be, and where their copies stay.
    pub(super) fn restore(self, error: Error) -> Error {
        for made in self.files.iter().filter(|file| file.was.is_none()) {
            if fs::remove_file(&made.path).is_ok() {
                // The folders made for it, or it would stand where a file returns.
                for folder in made.path.ancestors().skip(1) {
                    if fs::remove_dir(folder).is_err() {
                        break;
                    }
                }
            }
        }
        let lost: Vec<String> = self
            .files
            .iter()
            .filter_map(|file| {
                let was = file.was.as_ref()?;
                let error = put_back(&file.path, was).err()?;
                let was = match &was.content {
                    Content::File(copy) => format!("its copy is {}", copy.display()),
                    Content::Link(target) => format!("it was a link to {}", target.display()),
                };
                let path = file.path.display();
                Some(format!("{path} could not be put back ({error}): {was}"))
            })
            .collect();
        if lost.is_empty() {
            self.forget();
            return error;
        }
        match error {
            Error::Git { command, stderr } => Error::Git {
                command,
                stderr: format!("{}\n{}", stderr.trim_end(), lost.join("\n")),
            },
            error => error,
        }
    }
}

/// Writes what `was` at `path` there again, unless it still is.
fn put_back(path: &Path, was: &Was) -> io::Result<()> {
    if fs::symlink_metadata(path).is_ok_and(|found| stamp(&found) == was.stamp) {
        return Ok(());
    }
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    match &was.content {
        Content::File(copy) => fs::copy(copy, path).map(drop),
        Content::Link(target) => symlink(target, path),
    }
}
