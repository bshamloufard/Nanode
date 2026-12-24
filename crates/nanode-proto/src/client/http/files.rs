//! A thread's files and changes (client-protocol.md, Threads).

use serde::{Deserialize, Serialize};

/// Query of `GET /v1/threads/{id}/files`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilesQuery {
    /// The path to list or read.
    pub path: String,
}

/// `GET /v1/threads/{id}/files` and the daemon's `fs.read` result: a
/// directory listing or a file's contents. The two are told apart by the
/// presence of `entries`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum FilesResult {
    /// A directory.
    Directory(DirectoryListing),
    /// A file.
    File(FileContents),
}

/// A directory listing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryListing {
    /// The entries, sorted by name; at most 2,000.
    pub entries: Vec<DirEntry>,
    /// Whether the directory holds more entries than were listed.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub truncated: bool,
}

string_enum! {
    /// What a directory entry is. The contract names the field but not its
    /// values; these are this crate's reading.
    pub enum FileKind {
        /// A regular file.
        File => "file",
        /// A directory.
        Directory => "directory",
        /// A symbolic link.
        Symlink => "symlink",
        /// Anything else.
        Other => "other",
    }
}

/// One entry of a directory.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirEntry {
    /// Its name.
    pub name: String,
    /// What it is.
    pub kind: FileKind,
    /// Its size. Omitted where a size means nothing (a directory).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
}

/// A file's contents.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileContents {
    /// Its path.
    pub path: String,
    /// Its size.
    pub bytes: u64,
    /// Its text; absent for a file that is not text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// Whether `text` was cut.
    pub truncated: bool,
}

/// `GET /v1/threads/{id}/diff` and the daemon's `git.diff` result.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffResult {
    /// One per repository.
    pub repos: Vec<RepoDiff>,
}

/// One repository's diff against its base.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepoDiff {
    /// The repository's directory.
    pub path: String,
    /// What the diff is against.
    pub base: String,
    /// The unified diff.
    pub diff: String,
    /// Whether `diff` was cut.
    pub truncated: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_result_is_told_apart_by_entries() {
        let dir: FilesResult = serde_json::from_str(r#"{"entries": []}"#).unwrap();
        assert!(matches!(dir, FilesResult::Directory(_)));
        let file: FilesResult =
            serde_json::from_str(r#"{"path": "a", "bytes": 1, "truncated": false}"#).unwrap();
        assert!(matches!(file, FilesResult::File(_)));
    }
}
