//! Durable private image recovery storage.
//!
//! Recovery assets stay in private state until the user explicitly opens and
//! discards them. No generic path cleanup is ever performed.
use std::fs::{self, OpenOptions};
use std::io::{self, Read};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

const PROTOCOL: &str = "tuojian-image-handoff/1";
const ROOT_ENV: &str = "TUOJIAN_IMAGE_RECOVERY_ROOT";

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "invalid image recovery ownership or receipt",
    )
}

fn valid_id(id: &str) -> bool {
    id.starts_with("request-")
        && id.len() > 8
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn root() -> io::Result<PathBuf> {
    if let Some(root) = std::env::var_os(ROOT_ENV) {
        let path = PathBuf::from(root);
        if path.is_absolute() {
            return Ok(path);
        }
        return Err(invalid());
    }
    Ok(tuojian_core::paths::state_dir().join("recovery"))
}

fn owned_private(path: &Path, dir: bool) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink() || meta.is_dir() != dir {
        return Err(invalid());
    }
    // SAFETY: `geteuid` has no preconditions and always succeeds.
    let uid = unsafe { libc::geteuid() };
    if meta.uid() != uid || (meta.mode() & 0o077) != 0 {
        return Err(invalid());
    }
    Ok(meta)
}

fn open_dir_private(path: &Path) -> io::Result<()> {
    if let Ok(meta) = fs::symlink_metadata(path) {
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(invalid());
        }
        owned_private(path, true)?;
        return Ok(());
    }
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    owned_private(path, true)?;
    Ok(())
}

fn read_private(path: &Path, limit: u64) -> io::Result<String> {
    let meta = owned_private(path, false)?;
    if meta.len() > limit {
        return Err(invalid());
    }
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let mut buf = String::new();
    file.take(limit + 1).read_to_string(&mut buf)?;
    if buf.len() as u64 > limit {
        return Err(invalid());
    }
    Ok(buf)
}

#[derive(Clone, Debug)]
pub struct Asset {
    dir: PathBuf,
    image: PathBuf,
    request: PathBuf,
    context: PathBuf,
}

impl Asset {
    pub fn open(id: &str) -> io::Result<Self> {
        Self::open_in(&root()?, id)
    }

    fn open_in(base: &Path, id: &str) -> io::Result<Self> {
        if !valid_id(id) {
            return Err(invalid());
        }
        open_dir_private(base)?;
        let dir = base.join(id);
        owned_private(&dir, true)?;
        let request = dir.join("request");
        let image = dir.join("image.png");
        let context = dir.join("context");
        owned_private(&image, false)?;
        let text = read_private(&request, 4096)?;
        if !text.lines().any(|line| line.trim() == PROTOCOL) {
            return Err(invalid());
        }
        Ok(Self {
            dir,
            image,
            request,
            context,
        })
    }

    pub fn image_path(&self) -> PathBuf {
        self.image.clone()
    }

    /// Removes only known recovery files and the empty directory; unexpected files cause refusal.
    pub fn discard(&self) -> io::Result<()> {
        owned_private(&self.dir, true)?;
        let mut allowed = vec![
            self.request.as_path(),
            self.image.as_path(),
            self.context.as_path(),
        ];
        allowed.retain(|p| fs::symlink_metadata(p).is_ok());
        for entry in fs::read_dir(&self.dir)? {
            let path = entry?.path();
            let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
            if !matches!(name, "request" | "context" | "image.png") {
                return Err(invalid());
            }
            owned_private(&path, false)?;
        }
        for path in allowed {
            fs::remove_file(path)?;
        }
        fs::remove_dir(&self.dir)?;
        Ok(())
    }
}

pub fn list() -> io::Result<Vec<String>> {
    let base = root()?;
    if !base.exists() {
        return Ok(Vec::new());
    }
    owned_private(&base, true)?;
    let mut ids = Vec::new();
    for entry in fs::read_dir(&base)? {
        let entry = entry?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if valid_id(&name) && Asset::open_in(&base, &name).is_ok() {
            ids.push(name);
        }
    }
    ids.sort();
    Ok(ids)
}
