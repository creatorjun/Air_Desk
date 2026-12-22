//! Only the interactive user's process opens source files and chooses destinations.
//! The service handles transfer IDs, metadata and bytes, never a local path.
use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::{self, Read, Seek, Write},
    os::windows::fs::{MetadataExt, OpenOptionsExt},
    path::{Component, Path, PathBuf, Prefix},
    time::Duration,
};
use tempfile::TempPath;
use tokio::time::{sleep, timeout};
use uuid::Uuid;
use windows_sys::Win32::{
    Storage::FileSystem::{
        FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
        FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
        GetDriveTypeW,
    },
    System::WindowsProgramming::{DRIVE_FIXED, DRIVE_RAMDISK, DRIVE_REMOVABLE},
};

const LIMIT: u64 = 32 * 1024 * 1024;
const CHUNK: usize = 24 * 1024;
const TIME_LIMIT: Duration = Duration::from_secs(300);
const ZONE: &[u8] = b"[ZoneTransfer]\r\nZoneId=3\r\n";

#[derive(clap::Subcommand)]
pub enum FileAction {
    /// List incoming and outgoing transfers.
    List,
    /// Offer one ordinary local file (up to 32 MiB).
    Send {
        path: PathBuf,
    },
    /// Approve the displayed digest and save into a new folder under DIRECTORY.
    Accept {
        id: Uuid,
        #[arg(long)]
        directory: PathBuf,
        #[arg(long)]
        sha256: String,
    },
    Decline {
        id: Uuid,
    },
    Cancel {
        id: Uuid,
    },
}

fn validate_component(name: &str) -> Result<()> {
    ensure!(
        !name.is_empty()
            && !name.ends_with(['.', ' '])
            && !name.contains(['\\', '/', ':', '*', '?', '"', '<', '>', '|'])
            && !name.chars().any(char::is_control),
        "invalid Windows path component"
    );
    // Windows recognizes device names even with an extension, spaces before the
    // first dot, or a superscript digit instead of an ordinary port number.
    let stem = name
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let port = stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"));
    ensure!(
        !matches!(
            stem.as_str(),
            "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$" | "CLOCK$"
        ) && !port.is_some_and(|n| n.chars().count() == 1 && "0123456789¹²³".contains(n)),
        "Windows device names are not allowed"
    );
    Ok(())
}

pub(crate) fn validate_name(name: &str) -> Result<()> {
    validate_component(name)?;
    // Exclude direction controls, invisible fillers, and Unicode lookalikes
    // for dots and path separators. Preserve ordinary Korean names verbatim.
    ensure!(
        name.encode_utf16().count() <= 255
            && !name.starts_with(' ')
            && !name.contains(" .")
            && name.chars().all(|c| {
                (c.is_alphanumeric()
                    && !matches!(c, '\u{115f}' | '\u{1160}' | '\u{3164}' | '\u{ffa0}'))
                    || " ._-+()[]{}@!#$%&,'=~".contains(c)
            }),
        "unsafe or unsupported transfer filename"
    );
    Ok(())
}

fn ordinary(meta: &fs::Metadata) -> bool {
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0
}

fn lock_directory(path: &Path) -> Result<File> {
    let handle = File::options()
        .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        // A rename opens the destination directory for write access. Still
        // withhold FILE_SHARE_DELETE so ancestors cannot be renamed or removed.
        .share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE)
        .open(path)
        .context("cannot open local directory")?;
    let meta = handle.metadata()?;
    ensure!(
        ordinary(&meta) && meta.is_dir(),
        "expected an ordinary local directory"
    );
    Ok(handle)
}

// Pin ancestors against renaming while using their children. Never canonicalize
// user input first: doing so would follow a junction before we could reject it.
struct Directory {
    path: PathBuf,
    _handles: Vec<File>,
}

impl Directory {
    fn open(input: &Path) -> Result<Self> {
        ensure!(!input.as_os_str().is_empty(), "directory required");
        let full = if input.is_absolute() {
            input.to_owned()
        } else {
            ensure!(
                !input.has_root()
                    && !matches!(input.components().next(), Some(Component::Prefix(_))),
                "drive-relative and root-relative paths are not allowed"
            );
            std::env::current_dir()?.join(input)
        };
        let mut parts = full.components();
        let Some(Component::Prefix(prefix)) = parts.next() else {
            bail!("local drive required")
        };
        let Prefix::Disk(letter) = prefix.kind() else {
            bail!("UNC, verbatim and device paths are not allowed")
        };
        ensure!(
            parts.next() == Some(Component::RootDir),
            "local drive required"
        );
        let root = [letter as u16, b':' as u16, b'\\' as u16, 0];
        // SAFETY: root is a NUL-terminated drive root and outlives this call.
        let drive = unsafe { GetDriveTypeW(root.as_ptr()) };
        ensure!(
            matches!(drive, DRIVE_FIXED | DRIVE_REMOVABLE | DRIVE_RAMDISK),
            "a local drive is required"
        );
        let mut path = PathBuf::from(format!("{}:\\", letter as char));
        let mut handles = Vec::new();
        for part in parts {
            match part {
                Component::Normal(name) => {
                    validate_component(name.to_str().context("invalid path encoding")?)?;
                    path.push(name);
                    handles.push(lock_directory(&path)?);
                }
                Component::ParentDir => {
                    ensure!(path.pop(), "path escapes drive root");
                    handles.pop();
                }
                Component::CurDir => {}
                _ => bail!("invalid local path"),
            }
        }
        Ok(Self {
            path,
            _handles: handles,
        })
    }
}

fn source(path: &Path) -> Result<(&str, Vec<u8>)> {
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .context("filename required")?;
    validate_name(name)?;
    ensure!(
        path.to_str().and_then(|s| s.rsplit(['/', '\\']).next()) == Some(name),
        "expected an ordinary file path"
    );
    let parent = path.parent().context("missing file parent")?;
    let directory = Directory::open(if parent.as_os_str().is_empty() {
        Path::new(".")
    } else {
        parent
    })?;
    let file = File::options()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(directory.path.join(name))
        .context("cannot open selected file")?;
    let meta = file.metadata()?;
    ensure!(
        ordinary(&meta) && meta.is_file(),
        "ordinary local file required"
    );
    ensure!(meta.len() <= LIMIT, "file exceeds 32 MiB");
    // The hash and every upload chunk come from this one bounded snapshot.
    let mut data = Vec::with_capacity(meta.len() as usize);
    file.take(LIMIT + 1).read_to_end(&mut data)?;
    ensure!(data.len() as u64 == meta.len(), "file changed during read");
    Ok((name, data))
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
enum State {
    Loading,
    Offered,
    Transferring,
    Ready,
    Saved,
    Declined,
    Cancelled,
    Failed,
}

#[derive(Serialize, Deserialize)]
struct Item {
    id: Uuid,
    name: String,
    size: u64,
    sha256: String,
    state: State,
}

impl Item {
    fn validate(&self) -> Result<()> {
        validate_name(&self.name)?;
        ensure!(self.size <= LIMIT, "file exceeds 32 MiB");
        ensure!(
            self.sha256.len() == 64
                && self
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
            "invalid file digest"
        );
        Ok(())
    }

    fn check(&self, id: Uuid, sha256: &str) -> Result<()> {
        ensure!(self.id == id, "incoming transfer changed");
        ensure!(
            self.sha256.eq_ignore_ascii_case(sha256),
            "expected SHA-256 does not match offer"
        );
        Ok(())
    }
}

#[derive(Serialize, Deserialize)]
struct Transfers {
    incoming: Option<Item>,
    outgoing: Option<Item>,
}

async fn call(dir: &Path, cmd: Value) -> Result<Value> {
    crate::local::call(dir, json!({"file":cmd}))
        .await
        .map_err(|_| {
            anyhow!("file service call failed; check connection and file list before retrying")
        })
}

async fn acknowledge(dir: &Path, cmd: Value) -> Result<Value> {
    let response = call(dir, cmd).await?;
    ensure!(response["ok"] == true, "file operation not confirmed");
    Ok(json!({"ok":true}))
}

async fn list(dir: &Path) -> Result<Transfers> {
    let items: Transfers = serde_json::from_value(call(dir, json!({"op":"list"})).await?)
        .map_err(|_| anyhow!("invalid file service response"))?;
    for item in items.incoming.iter().chain(items.outgoing.iter()) {
        item.validate()?;
    }
    Ok(items)
}

async fn send(dir: &Path, path: &Path) -> Result<Value> {
    let (name, data) = source(path)?;
    let size = data.len();
    let sha256 = hex::encode(Sha256::digest(&data));
    let begin = call(
        dir,
        json!({"op":"begin","name":name,"size":size,"sha256":sha256}),
    )
    .await?;
    let id: Uuid = serde_json::from_value(begin["id"].clone())
        .map_err(|_| anyhow!("missing file transfer ID"))?;
    let upload = async {
        // An empty file also needs a final push to become an offer.
        let mut offset = 0;
        loop {
            let end = (offset + CHUNK).min(size);
            let chunk = hex::encode(&data[offset..end]);
            acknowledge(
                dir,
                json!({"op":"push","id":id,"offset":offset,"data":chunk}),
            )
            .await?;
            offset = end;
            if offset == size {
                break;
            }
        }
        Ok::<_, anyhow::Error>(())
    };
    let result = timeout(TIME_LIMIT, upload)
        .await
        .context("file upload timed out")
        .and_then(|r| r);
    if let Err(err) = result {
        // A lost last response may already have published the offer. Never
        // repeat the upload or cancel a transfer that has moved past staging.
        if let Ok(items) = list(dir).await
            && items
                .outgoing
                .is_some_and(|item| item.id == id && item.state == State::Loading)
        {
            let _ = acknowledge(dir, json!({"op":"cancel","id":id})).await;
        }
        return Err(err);
    }
    Ok(json!({"id":id,"name":name,"size":size,"sha256":sha256,"state":"offered"}))
}

fn zone_path(path: &Path) -> PathBuf {
    let mut stream = path.as_os_str().to_owned();
    stream.push(":Zone.Identifier");
    stream.into()
}

fn mark_download(path: &Path) -> Result<()> {
    let mut zone = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(zone_path(path))?;
    zone.write_all(ZONE)?;
    zone.sync_all()?;
    zone.rewind()?;
    let mut check = Vec::new();
    zone.take(ZONE.len() as u64 + 1).read_to_end(&mut check)?;
    ensure!(check == ZONE, "invalid download marker");
    Ok(())
}

struct Destination {
    _directory: Directory,
    guard: Option<File>,
    folder: PathBuf,
}

// Fields drop in declaration order. Close the no-delete-sharing handle before
// TempPath attempts to remove a cancelled or rejected download on Windows.
struct PartialDownload {
    file: File,
    path: TempPath,
}

impl Destination {
    fn create(parent: &Path, id: Uuid) -> Result<Self> {
        let directory = Directory::open(parent)?;
        let folder = directory.path.join(format!("AirDesk-{id}"));
        fs::create_dir(&folder)
            .context("cannot create a new transfer folder; check for an existing folder")?;
        let guard = Some(lock_directory(&folder)?);
        Ok(Self {
            _directory: directory,
            guard,
            folder,
        })
    }

    fn temporary(&self) -> Result<PartialDownload> {
        let (file, path) = tempfile::Builder::new()
            .prefix(".airdesk-")
            .suffix(".part")
            .make_in(&self.folder, |path| {
                File::options()
                    .read(true)
                    .write(true)
                    .create_new(true)
                    .share_mode(FILE_SHARE_READ)
                    .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
                    .open(path)
            })
            .map_err(|_| anyhow!("cannot create a temporary file"))?
            .into_parts();
        let temp = PartialDownload { file, path };
        // Require a working Zone.Identifier stream before receiving any bytes.
        mark_download(&temp.path)
            .context("destination does not support the required Mark of the Web")?;
        Ok(temp)
    }

    fn publish(mut self, mut temp: PartialDownload, item: &Item) -> Result<PathBuf> {
        item.validate()?;
        let file = &mut temp.file;
        file.sync_all()?;
        let meta = file.metadata()?;
        ensure!(
            ordinary(&meta) && meta.is_file() && meta.len() == item.size,
            "received size mismatch"
        );
        file.rewind()?;
        let mut hash = Sha256::new();
        let size = io::copy(&mut file.take(LIMIT + 1), &mut hash)?;
        ensure!(
            size == item.size && hex::encode(hash.finalize()) == item.sha256,
            "received SHA-256 mismatch"
        );
        let target = self.folder.join(&item.name);
        // Close the no-delete-sharing handle immediately before the same-directory
        // rename. The named stream follows the file and no destination is replaced.
        drop(temp.file);
        temp.path
            .persist_noclobber(&target)
            .map_err(|e| e.error)
            .context("cannot save file without replacing an existing entry")?;
        self.guard.take();
        Ok(target)
    }
}

impl Drop for Destination {
    fn drop(&mut self) {
        // Remove only an empty, newly created transfer folder. Never recurse.
        if self.guard.take().is_some() {
            let _ = fs::remove_dir(&self.folder);
        }
    }
}

async fn incoming(dir: &Path) -> Result<Item> {
    list(dir).await?.incoming.context("no incoming transfer")
}

async fn current_state(dir: &Path, expected: &Item) -> Result<State> {
    let current = incoming(dir).await?;
    current.check(expected.id, &expected.sha256)?;
    ensure!(
        current.name == expected.name && current.size == expected.size,
        "incoming file metadata changed"
    );
    Ok(current.state)
}

async fn download(dir: &Path, item: &Item, temp: &mut File) -> Result<()> {
    let id = item.id;
    if item.state == State::Offered {
        acknowledge(dir, json!({"op":"accept","id":id})).await?;
    }
    loop {
        match current_state(dir, item).await? {
            State::Ready => break,
            State::Transferring => sleep(Duration::from_millis(500)).await,
            _ => bail!("incoming transfer stopped; check file list"),
        }
    }
    let mut offset = 0;
    loop {
        let reply = call(dir, json!({"op":"pull","id":id,"offset":offset})).await?;
        let chunk = reply["data"].as_str().context("missing incoming bytes")?;
        let expected = (item.size - offset).min(CHUNK as u64);
        ensure!(
            chunk.len() as u64 == 2 * expected,
            "wrong incoming chunk size"
        );
        let bytes = hex::decode(chunk).map_err(|_| anyhow!("invalid incoming data"))?;
        temp.write_all(&bytes)?;
        offset += expected;
        if offset == item.size {
            break;
        }
    }
    ensure!(
        current_state(dir, item).await? == State::Ready,
        "incoming transfer changed"
    );
    Ok(())
}

async fn accept(dir: &Path, id: Uuid, directory: &Path, sha256: &str) -> Result<Value> {
    let item = incoming(dir).await?;
    item.check(id, sha256)?;
    ensure!(
        matches!(
            item.state,
            State::Offered | State::Transferring | State::Ready
        ),
        "file is not available for acceptance"
    );
    let dest = Destination::create(directory, id)?;
    let mut temp = dest.temporary()?;
    timeout(TIME_LIMIT, download(dir, &item, &mut temp.file))
        .await
        .context("file transfer timed out; check file list before retrying")??;
    let path = dest.publish(temp, &item)?;
    acknowledge(dir, json!({"op":"saved","id":id})).await
        .map_err(|_| anyhow!("file saved locally but service confirmation failed; check destination and file list"))?;
    Ok(json!({"id":id,"path":path,"sha256":item.sha256,"size":item.size,"state":"saved"}))
}

pub async fn execute(dir: &Path, action: FileAction) -> Result<()> {
    let response = match action {
        FileAction::List => serde_json::to_value(list(dir).await?)?,
        FileAction::Send { path } => send(dir, &path).await?,
        FileAction::Accept {
            id,
            directory,
            sha256,
        } => accept(dir, id, &directory, &sha256).await?,
        FileAction::Decline { id } => acknowledge(dir, json!({"op":"decline","id":id})).await?,
        FileAction::Cancel { id } => acknowledge(dir, json!({"op":"cancel","id":id})).await?,
    };
    println!("{response}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offered(bytes: &[u8]) -> Item {
        Item {
            id: Uuid::new_v4(),
            name: "자료 (1).bin".to_string(),
            size: bytes.len() as u64,
            sha256: hex::encode(Sha256::digest(bytes)),
            state: State::Offered,
        }
    }

    #[test]
    fn reject_devices_paths_streams_and_obscured_extensions() {
        for name in [
            "",
            ".",
            "..",
            r"..\outside",
            "/root",
            r"C:\x",
            "x:stream",
            "a?b",
            "x\n.txt",
            "CON",
            "nUl.txt",
            "conIN$.dat",
            "AUX .doc",
            "PRN.exe",
            "Lpt².log",
            "com9.1.txt",
            "name.",
            "name ",
            " name",
            "x\u{202e}exe.jpg",
            "x\u{2067}a",
            "x\u{200b}.txt",
            "x\u{3164}.txt",
            "x\u{ff0e}pdf",
            "x\u{2024}txt",
            "x\u{2215}y",
            "a.pdf  .exe",
        ] {
            assert!(validate_name(name).is_err(), "{name:?}");
        }
        assert!(validate_name(&"a".repeat(256)).is_err());
        for name in [
            "자료 (최종) 1.xlsx",
            "file.tar.gz",
            "README",
            "conifer.txt",
            "COM10.zip",
        ] {
            assert!(validate_name(name).is_ok(), "{name:?}");
        }
    }

    #[test]
    fn reject_nonlocal_or_ambiguous_paths_without_opening_targets() {
        for path in [
            r"\\host\share",
            r"\\?\C:\folder",
            r"\\.\pipe\service",
            r"\rooted",
            "C:relative",
            "",
            "//host/share",
        ] {
            assert!(Directory::open(Path::new(path)).is_err(), "{path:?}");
        }
    }

    #[test]
    fn bind_approval_to_id_and_digest_and_bound_the_offer() {
        let mut item = offered(b"test");
        assert!(
            item.check(item.id, &item.sha256.to_ascii_uppercase())
                .is_ok()
        );
        assert!(item.check(Uuid::new_v4(), &item.sha256).is_err());
        assert!(item.check(item.id, &"0".repeat(64)).is_err());
        item.size = LIMIT;
        assert!(item.validate().is_ok());
        item.size += 1;
        assert!(item.validate().is_err());
        item.size = 0;
        item.sha256 = "z".repeat(64);
        assert!(item.validate().is_err());
    }

    #[test]
    fn publish_verified_download_with_zone_and_no_overwrite() -> Result<()> {
        let base = tempfile::tempdir()?;
        for bytes in [Vec::new(), vec![0xab; CHUNK + 1]] {
            let item = offered(&bytes);
            let dest = Destination::create(base.path(), item.id)?;
            assert!(Destination::create(base.path(), item.id).is_err());
            let mut temp = dest.temporary()?;
            temp.file.write_all(&bytes)?;
            let path = dest.publish(temp, &item)?;
            assert_eq!(
                path,
                base.path()
                    .join(format!("AirDesk-{}", item.id))
                    .join(&item.name)
            );
            assert_eq!(fs::read(zone_path(&path))?, ZONE);
            let (name, data) = source(&path)?;
            assert_eq!(name, item.name);
            assert_eq!(data, bytes);
            assert!(source(&zone_path(&path)).is_err());
            assert!(Destination::create(base.path(), item.id).is_err());
        }
        Ok(())
    }

    #[test]
    fn bad_size_or_hash_leaves_no_download() -> Result<()> {
        let base = tempfile::tempdir()?;
        let item = offered(b"abc");
        for bad in [b"ab".as_slice(), b"abd".as_slice()] {
            let dest = Destination::create(base.path(), item.id)?;
            let mut temp = dest.temporary()?;
            temp.file.write_all(bad)?;
            assert!(dest.publish(temp, &item).is_err());
            assert_eq!(fs::read_dir(base.path())?.count(), 0);
        }
        Ok(())
    }

    #[test]
    fn competing_target_is_preserved() -> Result<()> {
        let base = tempfile::tempdir()?;
        let item = offered(b"new");
        let dest = Destination::create(base.path(), item.id)?;
        let mut temp = dest.temporary()?;
        temp.file.write_all(b"new")?;
        let path = dest.folder.join(&item.name);
        fs::write(&path, b"existing")?;
        assert!(dest.publish(temp, &item).is_err());
        assert_eq!(fs::read(path)?, b"existing");
        Ok(())
    }
}
