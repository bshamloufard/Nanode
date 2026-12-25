//! The capsule's file archives (capsule.md, "What is in it" and
//! "Unpacking"): zstd-compressed tar archives of untracked and loose files,
//! packed within the caps and the deny list, and unpacked by rules that
//! keep every entry inside its directory.
//!
//! Everything here acts on the files of the process that calls it. The
//! daemon calls it through `agentop`, which runs it as the agent user, so
//! that root never reads or writes a path the agent can change.

mod pack;
mod unpack;

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path};

pub use self::pack::{PackReport, PackRequest, Select, choose_for, path_list, write_chosen};
pub use self::unpack::{UnpackReport, UnpackRequest, unpack};

/// Dependency caches and build output, never captured outside a
/// repository (`omitted.reason` `cache`).
pub const CACHE_DIRS: &[&str] = &["node_modules", "target", ".venv", "__pycache__", ".cache"];

/// The zstd level a capsule's archives are written with.
pub const ZSTD_LEVEL: i32 = 3;

/// Whether a file's name is on the deny list (capsule.md): `.env*`,
/// `*.pem`, `*.key`, `id_*`, `.netrc`, `.git-credentials`.
pub fn is_secret_name(name: &str) -> bool {
    name.starts_with(".env")
        || name.ends_with(".pem")
        || name.ends_with(".key")
        || name.starts_with("id_")
        || name == ".netrc"
        || name == ".git-credentials"
}

/// Opens the regular file at `path` for reading, never following a link in
/// its last part and never waiting: opening a FIFO nobody writes to would
/// otherwise block for good. `None` when there is nothing there.
pub fn open_regular(path: &Path) -> io::Result<Option<File>> {
    let flags = nix::fcntl::OFlag::O_NOFOLLOW | nix::fcntl::OFlag::O_NONBLOCK;
    let file = match OpenOptions::new()
        .read(true)
        .custom_flags(flags.bits())
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::other(format!("{} is not a file", path.display())));
    }
    Ok(Some(file))
}

/// Whether `path` is a relative path of plain components.
pub fn is_plain_relative(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
}

#[cfg(test)]
mod tests;
