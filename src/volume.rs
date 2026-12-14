//! Volume facts: free space and whether the filesystem clones blocks.

use std::io;
use std::path::{Path, PathBuf};

/// The nearest existing ancestor of `path` (the path itself included).
pub fn existing_ancestor(path: &Path) -> Option<PathBuf> {
    path.ancestors().find(|p| p.exists()).map(Path::to_path_buf)
}

/// Facts about the volume holding a path.
#[derive(Debug, Clone)]
pub struct VolumeInfo {
    /// Mount point or volume root, such as `C:\`.
    pub mount: String,
    /// Filesystem name, such as `NTFS`, `ReFS`, `btrfs`.
    pub fs: String,
    /// True when the filesystem can share blocks between files.
    pub clones: bool,
}

#[cfg(windows)]
mod imp {
    use super::VolumeInfo;
    use std::ffi::OsString;
    use std::io;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::Path;
    use windows_sys::Win32::Storage::FileSystem::{
        GetDiskFreeSpaceExW, GetVolumeInformationW, GetVolumePathNameW,
    };

    /// `FILE_SUPPORTS_BLOCK_REFCOUNTING`: ReFS block cloning.
    const FILE_SUPPORTS_BLOCK_REFCOUNTING: u32 = 0x0800_0000;

    fn wide(path: &Path) -> Vec<u16> {
        path.as_os_str().encode_wide().chain(Some(0)).collect()
    }

    fn from_wide(buf: &[u16]) -> String {
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        OsString::from_wide(&buf[..end])
            .to_string_lossy()
            .into_owned()
    }

    pub fn free_space(path: &Path) -> io::Result<u64> {
        let w = wide(path);
        let mut free = 0u64;
        // SAFETY: `w` is NUL-terminated; out pointers are valid or null.
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                w.as_ptr(),
                &mut free,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(free)
    }

    pub fn info(path: &Path) -> io::Result<VolumeInfo> {
        let w = wide(path);
        let mut root = [0u16; 1024];
        // SAFETY: buffer length matches the buffer.
        let ok = unsafe { GetVolumePathNameW(w.as_ptr(), root.as_mut_ptr(), root.len() as u32) };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        let mut flags = 0u32;
        let mut fs = [0u16; 64];
        // SAFETY: `root` is NUL-terminated by the previous call; buffers are sized.
        let ok = unsafe {
            GetVolumeInformationW(
                root.as_ptr(),
                std::ptr::null_mut(),
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut flags,
                fs.as_mut_ptr(),
                fs.len() as u32,
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(VolumeInfo {
            mount: from_wide(&root),
            fs: from_wide(&fs),
            clones: flags & FILE_SUPPORTS_BLOCK_REFCOUNTING != 0,
        })
    }
}

#[cfg(unix)]
mod imp {
    use super::VolumeInfo;
    use std::ffi::CString;
    use std::io;
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;

    fn cpath(path: &Path) -> io::Result<CString> {
        CString::new(path.as_os_str().as_bytes())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))
    }

    pub fn free_space(path: &Path) -> io::Result<u64> {
        let c = cpath(path)?;
        // SAFETY: zeroed statvfs is a valid out buffer; `c` is NUL-terminated.
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(st.f_bavail as u64 * st.f_frsize as u64)
    }

    fn mount_point(path: &Path) -> String {
        let dev = std::fs::metadata(path).map(|m| m.dev()).ok();
        let mut mount = path.to_path_buf();
        for ancestor in path.ancestors() {
            match std::fs::metadata(ancestor) {
                Ok(m) if Some(m.dev()) == dev => mount = ancestor.to_path_buf(),
                _ => break,
            }
        }
        mount.display().to_string()
    }

    #[cfg(target_os = "linux")]
    fn fs_kind(path: &Path) -> io::Result<(String, bool)> {
        const BTRFS: i64 = 0x9123_683E;
        const XFS: i64 = 0x5846_5342;
        let c = cpath(path)?;
        // SAFETY: as above.
        let mut st: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
            return Err(io::Error::last_os_error());
        }
        #[allow(clippy::unnecessary_cast)]
        let magic = st.f_type as i64;
        Ok(match magic {
            BTRFS => ("btrfs".into(), true),
            XFS => ("xfs".into(), true),
            other => (format!("0x{other:x}"), false),
        })
    }

    #[cfg(target_os = "macos")]
    fn fs_kind(path: &Path) -> io::Result<(String, bool)> {
        let c = cpath(path)?;
        // SAFETY: as above.
        let mut st: libc::statfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: f_fstypename is NUL-terminated by the kernel.
        let name = unsafe { std::ffi::CStr::from_ptr(st.f_fstypename.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        let clones = name == "apfs";
        Ok((name, clones))
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn fs_kind(_path: &Path) -> io::Result<(String, bool)> {
        Ok(("unknown".into(), false))
    }

    pub fn info(path: &Path) -> io::Result<VolumeInfo> {
        let (fs, clones) = fs_kind(path)?;
        Ok(VolumeInfo {
            mount: mount_point(path),
            fs,
            clones,
        })
    }
}

/// Free bytes available to the caller on the volume holding `path`.
pub fn free_space(path: &Path) -> io::Result<u64> {
    let existing = existing_ancestor(path)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no existing ancestor"))?;
    imp::free_space(&existing)
}

/// Volume facts for the volume holding `path`.
pub fn info(path: &Path) -> io::Result<VolumeInfo> {
    let existing = existing_ancestor(path)
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "no existing ancestor"))?;
    imp::info(&existing)
}

/// Total size of the files under `dir`, never following links.
pub fn dir_size(dir: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if meta.is_dir() {
                stack.push(entry.path());
            } else if meta.is_file() {
                total += meta.len();
            }
        }
    }
    total
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_current_volume() {
        let here = std::env::current_dir().unwrap();
        assert!(free_space(&here).unwrap() > 0);
        let v = info(&here).unwrap();
        assert!(!v.fs.is_empty());
        assert!(!v.mount.is_empty());
    }
}
