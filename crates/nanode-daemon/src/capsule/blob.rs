//! Files of root's that become blobs: hashed while they are written, so
//! that they are not read back only to learn their name.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use nanode_proto::capsule::Sha256Hex;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWriteExt};

/// The buffer, in bytes, that capsule data is copied through. A read of a
/// file costs an async task a trip to a blocking thread, so it is large.
pub const BUFFER: usize = 256 * 1024;

/// The name and size of a blob.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Digested {
    pub sha256: Sha256Hex,
    pub bytes: u64,
}

/// Bytes on their way to their name.
#[derive(Default)]
pub struct Hashing {
    hasher: Sha256,
    bytes: u64,
}

impl Hashing {
    pub fn update(&mut self, data: &[u8]) {
        self.hasher.update(data);
        self.bytes += data.len() as u64;
    }

    /// How many bytes there were so far.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    pub fn finish(self) -> Digested {
        let hex = hex::encode(self.hasher.finalize());
        Digested {
            sha256: Sha256Hex::parse(&hex)
                .unwrap_or_else(|_| unreachable!("a SHA-256 digest is 64 hex digits")),
            bytes: self.bytes,
        }
    }
}

/// A new file that is hashed as it is written.
pub struct HashedFile {
    file: File,
    hashing: Hashing,
}

impl HashedFile {
    /// Creates (or truncates) the file at `path`.
    pub fn create(path: &Path) -> io::Result<Self> {
        Ok(Self {
            file: File::create(path)?,
            hashing: Hashing::default(),
        })
    }

    pub fn finish(self) -> Digested {
        self.hashing.finish()
    }
}

impl Write for HashedFile {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        let written = self.file.write(data)?;
        self.hashing.update(&data[..written]);
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.file.flush()
    }
}

/// Copies all of `from` into a new file at `path`, hashing it on the way.
pub async fn copy_into(mut from: impl AsyncRead + Unpin, path: &Path) -> io::Result<Digested> {
    let mut file = tokio::fs::File::create(path).await?;
    let mut hashing = Hashing::default();
    let mut buffer = vec![0u8; BUFFER];
    loop {
        let read = from.read(&mut buffer).await?;
        if read == 0 {
            file.flush().await?;
            return Ok(hashing.finish());
        }
        hashing.update(&buffer[..read]);
        file.write_all(&buffer[..read]).await?;
    }
}

/// The name and size of a file that is there already.
pub async fn digest_of(path: &Path) -> io::Result<Digested> {
    let path = path.to_owned();
    tokio::task::spawn_blocking(move || {
        let mut file = File::open(path)?;
        let mut hashing = Hashing::default();
        let mut buffer = vec![0u8; BUFFER];
        loop {
            match file.read(&mut buffer)? {
                0 => return Ok(hashing.finish()),
                read => hashing.update(&buffer[..read]),
            }
        }
    })
    .await
    .map_err(io::Error::other)?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_file_has_the_same_name_however_it_was_hashed() {
        let dir = tempfile::tempdir().expect("tmp");
        let data: Vec<u8> = (0..BUFFER * 2 + 7).map(|i| (i % 251) as u8).collect();
        let expected = Digested {
            sha256: Sha256Hex::parse(&hex::encode(Sha256::digest(&data))).expect("a digest"),
            bytes: data.len() as u64,
        };

        let written = dir.path().join("written");
        let mut file = HashedFile::create(&written).expect("created");
        file.write_all(&data).expect("written");
        assert_eq!(file.finish(), expected);
        assert_eq!(std::fs::read(&written).expect("read"), data);

        let copied = dir.path().join("copied");
        let digested = copy_into(data.as_slice(), &copied).await.expect("copied");
        assert_eq!(digested, expected);
        assert_eq!(std::fs::read(&copied).expect("read"), data);
        assert_eq!(digest_of(&copied).await.expect("read"), expected);
    }
}
