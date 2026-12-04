//! Stand-in programs that a test writes and then runs.
//!
//! Writing a program with `std::fs::write` and running it at once fails
//! now and then in a test binary whose other tests start processes: a child
//! forked by another thread while this one has the file open for writing
//! holds that descriptor until it execs, and running the file meanwhile
//! fails with `ETXTBSY` ("Text file busy"). [`write`] never opens the
//! program in this process: `install` writes it, and exits before anything
//! runs it.

use std::io;
use std::path::Path;
use std::process::Command;

/// Writes `text` to `path` as a program (mode 0755), never holding the
/// program open for writing in this process.
pub fn write(path: &Path, text: &str) -> io::Result<()> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a program needs a file name"))?;
    let mut source_name = std::ffi::OsString::from(".");
    source_name.push(name);
    source_name.push(".text");
    // This file is never run: the race above does not touch it.
    let source = path.with_file_name(source_name);
    std::fs::write(&source, text)?;
    let installed = Command::new("install")
        .args(["-m", "0755"])
        .arg(&source)
        .arg(path)
        .output();
    let _ = std::fs::remove_file(&source);
    let installed = installed?;
    if !installed.status.success() {
        return Err(io::Error::other(format!(
            "install {}: {}",
            path.display(),
            String::from_utf8_lossy(&installed.stderr).trim()
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_written_program_runs_and_says_what_it_was_given() {
        let dir = tempfile::tempdir().expect("tmp");
        let program = dir.path().join("hello");
        super::write(&program, "#!/bin/sh\necho \"hello $1\"\n").expect("write");
        let out = std::process::Command::new(&program)
            .arg("there")
            .output()
            .expect("run");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "hello there\n");
        let mode = std::os::unix::fs::PermissionsExt::mode(
            &std::fs::metadata(&program).expect("stat").permissions(),
        );
        assert_eq!(mode & 0o777, 0o755);
        // Only the program is left.
        assert_eq!(std::fs::read_dir(dir.path()).expect("dir").count(), 1);
    }
}
