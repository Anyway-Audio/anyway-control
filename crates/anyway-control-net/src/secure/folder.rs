// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 Chase Fiore

//! Keeping the key and the store in a folder of files.

use super::book::{Book, Mode};
use super::state::Keeper;
use super::trust::{BookError, DeviceKey, Rotation, MAX_BOOK_BYTES};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

const KEY: &str = "device.key";
const ROTATIONS: &str = "device.rotations";
const BOOK: &str = "trust.json";

/// A folder holding this device's key (`device.key`, PKCS #8), its key
/// changes (`device.rotations`) and the store of approved peers
/// (`trust.json`). On Unix the folder is made with mode 0700 and the files
/// with 0600. A folder that is there already must be this account's and
/// writable by nobody else (whoever can write in it can put a key and a
/// store of their own there); a file must be this account's, and nobody
/// else's to read or write. Anything else is an error.
/// On Windows the files take the folder's rights: use a folder of the
/// program's own account.
#[derive(Clone, Debug)]
pub struct Folder {
    path: PathBuf,
    /// This account, as the owner of the files it makes here.
    #[cfg(unix)]
    owner: u32,
}

/// What a folder held.
pub(super) struct Loaded {
    pub(super) key: DeviceKey,
    pub(super) rotations: Vec<Rotation>,
    pub(super) book: Book,
    pub(super) fault: Option<&'static str>,
}

fn bad(path: &Path, what: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{}: {what}", path.display()),
    )
}

impl Folder {
    /// The folder at `path`, made when it is not there and checked when it
    /// is.
    pub fn new(path: impl Into<PathBuf>) -> io::Result<Folder> {
        let path = path.into();
        let mut make = fs::DirBuilder::new();
        make.recursive(true);
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut make, 0o700);
        make.create(&path)?;
        #[cfg(unix)]
        let owner = {
            use std::os::unix::fs::MetadataExt;
            let owner = Folder::account(&path)?;
            let folder = fs::metadata(&path)?;
            if folder.uid() != owner {
                return Err(bad(&path, "the folder belongs to another account"));
            }
            if folder.mode() & 0o022 != 0 {
                return Err(bad(&path, "others can write in the folder: chmod 700 it"));
            }
            owner
        };
        Ok(Folder {
            path,
            #[cfg(unix)]
            owner,
        })
    }

    /// The account this program makes files as, seen on a file it makes in
    /// the folder.
    #[cfg(unix)]
    fn account(path: &Path) -> io::Result<u32> {
        use std::os::unix::fs::MetadataExt;
        let probe = path.join("account.new");
        match fs::remove_file(&probe) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let file = fs::File::create_new(&probe)?;
        let owner = file.metadata().map(|m| m.uid());
        fs::remove_file(&probe)?;
        owner
    }

    /// A file's bytes, `None` when it is not there. Never through a
    /// symbolic link, never one that is another account's or that others can
    /// read or write, never more than `most` bytes.
    fn read(&self, name: &str, most: usize) -> io::Result<Option<Vec<u8>>> {
        let path = self.path.join(name);
        let meta = match fs::symlink_metadata(&path) {
            Ok(m) => m,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
        };
        if !meta.is_file() {
            return Err(bad(&path, "not a plain file"));
        }
        let file = fs::File::open(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            // Of the file opened, not of the name.
            let meta = file.metadata()?;
            if meta.uid() != self.owner {
                return Err(bad(&path, "it belongs to another account"));
            }
            if meta.mode() & 0o077 != 0 {
                return Err(bad(&path, "others can read or write it: chmod 600 it"));
            }
        }
        let mut bytes = Vec::new();
        file.take(most as u64 + 1).read_to_end(&mut bytes)?;
        if bytes.len() > most {
            return Err(bad(&path, "too long"));
        }
        Ok(Some(bytes))
    }

    /// Replaces a file whole: a crash leaves the old one or the new one.
    fn write(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        let new = self.path.join(format!("{name}.new"));
        // Left by a crash, or put there by someone: not written through.
        match fs::remove_file(&new) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut file = options.open(&new)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&new, self.path.join(name))?;
        #[cfg(unix)]
        fs::File::open(&self.path)?.sync_all()?;
        Ok(())
    }

    /// Reads the folder; a new one gets a key and an open store. A store
    /// that is damaged, from a newer version or gone beside a key is not
    /// taken as open: the device comes up secured with nobody approved,
    /// which leaves its own machine in charge, and says so. The damaged
    /// file is kept as `trust.json.bad`.
    pub(super) fn load(&mut self) -> io::Result<Loaded> {
        // The key: a few hundred bytes.
        let key = match self.read(KEY, 4096)? {
            Some(der) => {
                let der = super::trust_zeroizing(der);
                Some(DeviceKey::from_pkcs8_der(&der).map_err(|e| {
                    bad(
                        &self.path.join(KEY),
                        &format!("{e}; remove it to start over"),
                    )
                })?)
            }
            None => None,
        };
        let secured = |fault| {
            let mut book = Book::default();
            book.settings.mode = Mode::Secure;
            (book, Some(fault))
        };
        let (book, fault) = match self.read(BOOK, MAX_BOOK_BYTES) {
            Ok(Some(bytes)) => match Book::from_json(&bytes) {
                Ok(book) if key.is_none() => {
                    (book, Some("the device's key was gone: it has a new one, and controllers must pair again"))
                }
                Ok(book) => (book, None),
                Err(e) => {
                    let from = self.path.join(BOOK);
                    fs::rename(&from, self.path.join("trust.json.bad"))?;
                    secured(match e {
                        BookError::Version => "the store of approved peers is from a newer version: nobody is approved",
                        _ => "the store of approved peers was damaged: nobody is approved",
                    })
                }
            },
            Ok(None) if key.is_some() => {
                secured("the store of approved peers was gone: nobody is approved")
            }
            Ok(None) => (Book::default(), None),
            Err(e) => return Err(e),
        };
        let mut rotations = match self.read(ROTATIONS, 4096)? {
            Some(bytes) => Rotation::decode_chain(&bytes).unwrap_or_default(),
            None => Vec::new(),
        };
        let key = match key {
            Some(key) => key,
            None => {
                let key = DeviceKey::generate(&mut super::rng());
                self.save_key(&key, &[])?;
                key
            }
        };
        // A key change cut short: the links past the key in use never came
        // to be.
        while rotations
            .last()
            .is_some_and(|r| r.new_key() != key.fingerprint())
        {
            rotations.pop();
        }
        self.save_book(&book.to_json().map_err(io::Error::other)?)?;
        Ok(Loaded {
            key,
            rotations,
            book,
            fault,
        })
    }
}

impl Keeper for Folder {
    fn save_book(&mut self, json: &str) -> io::Result<()> {
        self.write(BOOK, json.as_bytes())
    }

    fn save_key(&mut self, key: &DeviceKey, rotations: &[Rotation]) -> io::Result<()> {
        let chain: Vec<u8> = rotations.iter().flat_map(Rotation::encode).collect();
        // First, as `load` drops links the key did not follow.
        self.write(ROTATIONS, &chain)?;
        self.write(KEY, &key.to_pkcs8_der())
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A file or folder of another account is refused; made to look so by
    /// another idea of who this account is.
    #[test]
    fn another_accounts_files_are_refused() {
        let at = std::env::temp_dir().join(format!("anyway-folder-{}", std::process::id()));
        let mut folder = Folder::new(&at).unwrap();
        folder.load().unwrap();
        folder.load().unwrap();
        folder.owner = folder.owner.wrapping_add(1);
        let refused = folder.load().err().map(|e| e.to_string());
        fs::remove_dir_all(&at).unwrap();
        assert!(refused.unwrap().contains("another account"));
    }
}
