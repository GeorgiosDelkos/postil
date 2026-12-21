//! Copies of the files an Apply changes, to put back when git fails halfway. `git apply` checks
//! that a patch fits first, but then removes every file it changes before it writes any: a
//! folder it cannot write to, a locked file or a full disk leaves the engineer without files
//! whose edits are nowhere else.

use std::fs::{self, File, Metadata, OpenOptions};
use std::io;
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, symlink};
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
    was: Was,
}

/// What was at a path.
enum Was {
    /// Nothing, with the folders that were missing too, the deepest first.
    Nothing(Vec<PathBuf>),
    /// A folder, as one whose files make way for a file of its name, or a submodule's.
    Folder,
    /// A file, with its copy.
    File(PathBuf, Stamp),
    /// A symbolic link, with its target.
    Link(PathBuf, Stamp),
}

/// What tells whether a file was written since: its inode, size and change time.
type Stamp = (u64, u64, i64, i64);

fn stamp(found: &Metadata) -> Stamp {
    (found.ino(), found.size(), found.ctime(), found.ctime_nsec())
}

impl Kept {
    /// Copies what is at each of `paths` into `dir`, a folder of its own.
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
            Ok(found) if found.is_dir() => Was::Folder,
            Ok(found) if found.is_symlink() => Was::Link(fs::read_link(path)?, stamp(&found)),
            // To read a pipe would wait for a writer.
            Ok(found) if !found.is_file() => {
                return Err(io::Error::other("it is neither a file nor a folder"));
            }
            Ok(found) => {
                fs::create_dir_all(&self.dir)?;
                let copy = self.dir.join(self.files.len().to_string());
                copy_file(path, &copy)?;
                Was::File(copy, stamp(&found))
            }
            // A file where one of its folders goes: nothing is at the path itself.
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                let folders = path.ancestors().skip(1);
                let missing = folders.take_while(|folder| {
                    !fs::symlink_metadata(folder).is_ok_and(|found| !found.is_file())
                });
                Was::Nothing(missing.map(Path::to_owned).collect())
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
        // First what git made, or it would stand where a file returns.
        for file in &self.files {
            if let Was::Nothing(folders) = &file.was {
                drop(fs::remove_file(&file.path));
                for folder in folders {
                    drop(fs::remove_dir(folder));
                }
            }
        }
        // Then the folders, for the files in them.
        let (folders, files): (Vec<_>, Vec<_>) = self
            .files
            .iter()
            .partition(|file| matches!(file.was, Was::Folder));
        let lost: Vec<String> = folders
            .into_iter()
            .chain(files)
            .filter_map(|file| {
                let error = put_back(&file.path, &file.was).err()?;
                let was = match &file.was {
                    Was::Nothing(_) => return None,
                    Was::Folder => "it was a folder".to_owned(),
                    Was::File(copy, _) => format!("its copy is {}", copy.display()),
                    Was::Link(target, _) => format!("it was a link to {}", target.display()),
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
    let there = fs::symlink_metadata(path).ok();
    let still = match was {
        Was::Nothing(_) => true,
        Was::Folder => there.is_some_and(|found| found.is_dir()),
        Was::File(_, before) | Was::Link(_, before) => {
            there.is_some_and(|found| stamp(&found) == *before)
        }
    };
    if still {
        return Ok(());
    }

    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }

    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }

    match was {
        Was::Nothing(_) => Ok(()),
        Was::Folder => fs::create_dir(path),
        Was::File(copy, _) => copy_file(copy, path),
        Was::Link(target, _) => symlink(target, path),
    }
}

/// Copies the text and permissions of `from` to `to`, a new file. [`fs::copy`] takes the lock
/// the Finder sets along on macOS, and then the copy cannot be deleted.
fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = File::open(from)?;
    let mut copy = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(to)?;
    io::copy(&mut source, &mut copy)?;

    copy.set_permissions(source.metadata()?.permissions())
}
