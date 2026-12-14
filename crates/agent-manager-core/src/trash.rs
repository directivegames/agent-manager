//! Moving files to the Recycle Bin (Windows) or the Trash (macOS), so a
//! session deleted by mistake can be put back.

use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result};

/// What the system calls the place deleted files go.
pub const NAME: &str = if cfg!(target_os = "macos") {
    "Trash"
} else {
    "Recycle Bin"
};

/// Moves `paths` (files or folders) to the Recycle Bin or Trash. Paths that
/// are already gone are skipped, and so are paths inside another one given:
/// they go with it.
pub fn move_to_trash(paths: &[PathBuf]) -> Result<()> {
    let paths: Vec<&Path> = outermost(paths)
        .into_iter()
        .filter(|p| p.exists())
        .collect();
    if paths.is_empty() {
        return Ok(());
    }
    os::move_to_trash(&paths)
}

/// `paths` without those inside another of them, and without repeats.
fn outermost(paths: &[PathBuf]) -> Vec<&Path> {
    let mut kept: Vec<&Path> = Vec::new();
    for path in paths {
        let inside = paths
            .iter()
            .any(|other| other != path && path.starts_with(other));
        if !inside && !kept.contains(&path.as_path()) {
            kept.push(path);
        }
    }
    kept
}

#[cfg(windows)]
mod os {
    use super::*;
    use std::os::windows::ffi::OsStrExt as _;

    /// `SHFILEOPSTRUCTW`, for 64-bit Windows.
    #[repr(C)]
    struct FileOp {
        hwnd: isize,
        func: u32,
        from: *const u16,
        to: *const u16,
        flags: u16,
        aborted: i32,
        mappings: *mut std::ffi::c_void,
        title: *const u16,
    }

    #[link(name = "shell32")]
    unsafe extern "system" {
        fn SHFileOperationW(op: *mut FileOp) -> i32;
    }

    const FO_DELETE: u32 = 3;
    const FOF_SILENT: u16 = 0x4;
    const FOF_NOCONFIRMATION: u16 = 0x10;
    const FOF_ALLOWUNDO: u16 = 0x40;
    const FOF_NOERRORUI: u16 = 0x400;

    pub fn move_to_trash(paths: &[&Path]) -> Result<()> {
        // The paths, each ending in a zero, and a zero after the last.
        let mut from: Vec<u16> = Vec::new();
        for path in paths {
            let full =
                std::path::absolute(path).with_context(|| format!("finding {}", path.display()))?;
            from.extend(full.as_os_str().encode_wide());
            from.push(0);
        }
        from.push(0);
        let mut op = FileOp {
            hwnd: 0,
            func: FO_DELETE,
            from: from.as_ptr(),
            to: std::ptr::null(),
            flags: FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI,
            aborted: 0,
            mappings: std::ptr::null_mut(),
            title: std::ptr::null(),
        };
        // SAFETY: `op` and the path list it points to live past the call.
        let code = unsafe { SHFileOperationW(&mut op) };
        if code != 0 || op.aborted != 0 {
            anyhow::bail!(
                "moving {} to the Recycle Bin failed (code {code:#x})",
                describe(paths)
            );
        }
        Ok(())
    }
}

#[cfg(not(windows))]
mod os {
    use super::*;

    /// Moves each path into `~/.Trash`, under a new name if one is taken.
    pub fn move_to_trash(paths: &[&Path]) -> Result<()> {
        let trash = dirs::home_dir()
            .context("finding the home folder")?
            .join(".Trash");
        for path in paths {
            let name = path
                .file_name()
                .with_context(|| format!("{} has no name", path.display()))?
                .to_string_lossy()
                .into_owned();
            let mut target = trash.join(&name);
            let mut n = 2;
            while target.exists() {
                target = trash.join(format!("{name} {n}"));
                n += 1;
            }
            std::fs::rename(path, &target).with_context(|| {
                format!(
                    "moving {} to the Trash ({})",
                    path.display(),
                    describe(paths)
                )
            })?;
        }
        Ok(())
    }
}

/// `a.jsonl`, or `a.jsonl and 2 more`, for an error.
fn describe(paths: &[&Path]) -> String {
    let first = paths
        .first()
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    match paths.len() {
        0 | 1 => first,
        n => format!("{first} and {} more", n - 1),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_paths_are_skipped() {
        let dir = tempfile::tempdir().unwrap();
        move_to_trash(&[dir.path().join("gone.jsonl")]).unwrap();
    }

    #[test]
    fn paths_inside_another_given_path_go_with_it() {
        let folder = PathBuf::from("a").join("id");
        let paths = [
            folder.join("subagents").join("x.jsonl"),
            PathBuf::from("a").join("id.jsonl"),
            folder.clone(),
            folder.clone(),
        ];
        assert_eq!(outermost(&paths), [paths[1].as_path(), folder.as_path()]);
    }
}
