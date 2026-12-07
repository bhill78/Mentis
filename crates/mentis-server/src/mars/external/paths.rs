//! Confined fixed-name metadata reads, with handles held across traversal and read.
//! It starts no subprocess (Git included) and is not an arbitrary path-reading API.
use super::types::{Adapter, Error, MAX_FILE};
#[cfg(windows)]
use std::path::PathBuf;
use std::{
    fs::File,
    io::Read,
    path::{Component, Path},
};

pub fn valid_root(path: &Path) -> bool {
    if !path.is_absolute() {
        return false;
    }
    let text = path.to_string_lossy();
    if text.contains('\0') || text.len() > 4096 {
        return false;
    }
    #[cfg(windows)]
    {
        use std::path::Prefix;
        if !matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_)))
        {
            return false;
        }
    }
    path.components().all(|c| match c {
        Component::Normal(v) => {
            let s = v.to_string_lossy();
            !s.is_empty()
                && !s.contains([':', '\\'])
                && !s.ends_with(['.', ' '])
                && !s.chars().any(char::is_control)
        }
        Component::Prefix(_) | Component::RootDir => true,
        _ => false,
    })
}

pub struct MetadataRoot {
    // Windows ancestor handles deny delete sharing, pinning each pathname used below.
    _ancestors: Vec<File>,
    root: File,
    #[cfg(windows)]
    path: PathBuf,
}
impl MetadataRoot {
    pub fn open(path: &Path) -> Result<Self, Error> {
        if !valid_root(path) {
            return Err(Error::Denied);
        }
        open_root(path)
    }
    /// Only dedicated, metadata-only producer exports. No logs, scripts or session files.
    pub fn read(&self, adapter: Adapter) -> Result<Vec<u8>, Error> {
        let name = match adapter {
            Adapter::JobIndexV1 => "jobs-v1.json",
            Adapter::CliIndexV1 => "cli-v1.json",
            Adapter::ReleaseIndexV1 => "releases-v1.json",
            Adapter::GitV1 => "lanes-v1.json",
        };
        let mut file = open_leaf(self, name)?;
        let metadata = file.metadata().map_err(|_| Error::Denied)?;
        if !metadata.is_file() || metadata.len() > MAX_FILE as u64 {
            return Err(Error::Limit);
        }
        let mut bytes = Vec::new();
        file.by_ref()
            .take(MAX_FILE as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|_| Error::Denied)?;
        if bytes.len() > MAX_FILE {
            return Err(Error::Limit);
        }
        Ok(bytes)
    }
}

/// A root or export that is not there is `Unavailable` (nothing exported there yet); any other
/// failure to open is `Denied`. The names are fixed, so this tells nothing of other paths.
fn missing_or_denied(error: std::io::Error) -> Error {
    if error.kind() == std::io::ErrorKind::NotFound {
        Error::Unavailable
    } else {
        Error::Denied
    }
}

#[cfg(unix)]
fn open_at(parent: &File, name: &std::ffi::OsStr, directory: bool) -> Result<File, Error> {
    use std::os::{
        fd::{AsRawFd, FromRawFd},
        unix::{ffi::OsStrExt, fs::MetadataExt},
    };
    let name = std::ffi::CString::new(name.as_bytes()).map_err(|_| Error::Denied)?;
    let flags = libc::O_RDONLY
        | libc::O_NOFOLLOW
        | libc::O_CLOEXEC
        | libc::O_NONBLOCK
        | if directory { libc::O_DIRECTORY } else { 0 };
    let fd = unsafe { libc::openat(parent.as_raw_fd(), name.as_ptr(), flags) };
    if fd < 0 {
        return Err(missing_or_denied(std::io::Error::last_os_error()));
    }
    let file = unsafe { File::from_raw_fd(fd) };
    let m = file.metadata().map_err(|_| Error::Denied)?;
    if (directory && !m.is_dir()) || (!directory && (!m.is_file() || m.nlink() != 1)) {
        return Err(Error::Denied);
    }
    Ok(file)
}
#[cfg(unix)]
fn open_root(path: &Path) -> Result<MetadataRoot, Error> {
    let mut root = File::open("/").map_err(|_| Error::Denied)?;
    let mut ancestors = Vec::new();
    for c in path.components() {
        if let Component::Normal(name) = c {
            let next = open_at(&root, name, true)?;
            ancestors.push(root);
            root = next;
        }
    }
    Ok(MetadataRoot {
        _ancestors: ancestors,
        root,
    })
}
#[cfg(unix)]
fn open_leaf(root: &MetadataRoot, name: &str) -> Result<File, Error> {
    open_at(&root.root, std::ffi::OsStr::new(name), false)
}

#[cfg(windows)]
fn open_windows(path: &Path, directory: bool) -> Result<File, Error> {
    use std::os::windows::{
        fs::{MetadataExt, OpenOptionsExt},
        io::AsRawHandle,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_BACKUP_SEMANTICS,
        FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_READ, GetFileInformationByHandle,
    };
    let file = std::fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .map_err(missing_or_denied)?;
    let m = file.metadata().map_err(|_| Error::Denied)?;
    if m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
        || (directory && !m.is_dir())
        || (!directory && !m.is_file())
    {
        return Err(Error::Denied);
    }
    if !directory {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        if unsafe { GetFileInformationByHandle(file.as_raw_handle(), &mut info) } == 0
            || info.nNumberOfLinks != 1
        {
            return Err(Error::Denied);
        }
    }
    Ok(file)
}
#[cfg(windows)]
fn open_root(path: &Path) -> Result<MetadataRoot, Error> {
    let mut current = PathBuf::new();
    let mut handles = Vec::new();
    for c in path.components() {
        current.push(c.as_os_str());
        if matches!(c, Component::RootDir | Component::Normal(_)) {
            handles.push(open_windows(&current, true)?);
        }
    }
    let root = handles.pop().ok_or(Error::Denied)?;
    Ok(MetadataRoot {
        _ancestors: handles,
        root,
        path: current,
    })
}
#[cfg(windows)]
fn open_leaf(root: &MetadataRoot, name: &str) -> Result<File, Error> {
    // Keep the root handle live, as well as the ancestor handles, until the leaf is closed.
    let _pin = &root.root;
    open_windows(&root.path.join(name), false)
}
#[cfg(not(any(unix, windows)))]
fn open_root(_: &Path) -> Result<MetadataRoot, Error> {
    Err(Error::Unsupported)
}
#[cfg(not(any(unix, windows)))]
fn open_leaf(_: &MetadataRoot, _: &str) -> Result<File, Error> {
    Err(Error::Unsupported)
}
