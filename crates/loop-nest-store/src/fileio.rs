use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let tmp = tmp_path(path);
    {
        let mut file = fs::File::create(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    fs::rename(&tmp, path)
}

/// Like [`write_atomic`], but when `path` is a symlink the write lands on its
/// target, so the link survives.
pub fn write_preserving_symlink(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let is_symlink =
        fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_symlink());
    if is_symlink {
        let target = fs::canonicalize(path)?;
        write_atomic(&target, bytes)
    } else {
        write_atomic(path, bytes)
    }
}

fn tmp_path(path: &Path) -> PathBuf {
    append_to_file_name(path, ".tmp")
}

pub fn bak_path(path: &Path) -> PathBuf {
    append_to_file_name(path, ".bak")
}

fn append_to_file_name(path: &Path, suffix: &str) -> PathBuf {
    let mut name = path.file_name().unwrap_or_default().to_os_string();
    name.push(suffix);
    path.with_file_name(name)
}
