//! Only the signed-in user's own Argus copy may anchor the desktop session.
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

pub(super) fn ordinary(path: &Path) -> io::Result<bool> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;
        if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Ok(false);
        }
    }
    Ok(!meta.is_symlink())
}

/// Argus 0.9.2 uses this exact copy when its owner has enabled administrator
/// startup. Never execute it. The public client remains Argus\argus.exe.
pub(super) fn accepts_admin_copy(installed: &Path, actual: &Path, sid: &str) -> io::Result<bool> {
    let Some(pf) = installed.parent().and_then(Path::parent) else {
        return Ok(false);
    };
    if !pf.is_absolute()
        || !sid.starts_with("S-1-")
        || !sid[4..]
            .split('-')
            .all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        || !installed
            .as_os_str()
            .eq_ignore_ascii_case(pf.join("Argus").join("argus.exe").as_os_str())
    {
        return Ok(false);
    }
    let expected = pf
        .join("Argus Privileged")
        .join("runtime")
        .join("dev.argus.taskmanager")
        .join(sid)
        .join("argus-admin.exe");
    if !actual
        .as_os_str()
        .eq_ignore_ascii_case(expected.as_os_str())
    {
        return Ok(false);
    }
    for leaf in [installed, actual] {
        for path in leaf
            .ancestors()
            .take(leaf.components().count() - pf.components().count() + 1)
        {
            if !ordinary(path)? {
                return Ok(false);
            }
        }
    }
    if fs::canonicalize(actual)? != fs::canonicalize(&expected)? {
        return Ok(false);
    }
    let mut base = File::open(installed)?;
    let mut copy = File::open(actual)?;
    let size = base.metadata()?.len();
    if !(1..=256 * 1024 * 1024).contains(&size)
        || copy.metadata()?.len() != size
        || !base.metadata()?.is_file()
        || !copy.metadata()?.is_file()
    {
        return Ok(false);
    }
    let (mut a, mut b) = ([0_u8; 32768], [0_u8; 32768]);
    let mut remaining = size as usize;
    while remaining > 0 {
        let n = remaining.min(a.len());
        base.read_exact(&mut a[..n])?;
        copy.read_exact(&mut b[..n])?;
        if a[..n] != b[..n] {
            return Ok(false);
        }
        remaining -= n;
    }
    Ok(base.read(&mut a[..1])? == 0 && copy.read(&mut b[..1])? == 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::path::PathBuf;

    const ACCOUNT: &str = "S-1-5-21-111-222-333-1001";

    fn pair() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let base = tempfile::tempdir().unwrap();
        let app = base.path().join("Argus").join("argus.exe");
        let copy = base
            .path()
            .join("Argus Privileged")
            .join("runtime")
            .join("dev.argus.taskmanager")
            .join(ACCOUNT)
            .join("argus-admin.exe");
        for path in [&app, &copy] {
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, vec![19u8; 99_147]).unwrap();
        }
        (base, app, copy)
    }

    #[test]
    fn matches_only_the_current_accounts_identical_admin_copy() {
        let (base, app, copy) = pair();
        assert!(accepts_admin_copy(&app, &copy, ACCOUNT).unwrap());
        assert!(!accepts_admin_copy(&app, &copy, "S-1-5-18").unwrap());
        assert!(!accepts_admin_copy(&app, &copy, "../other").unwrap());
        for path in [
            base.path().join("argus-admin.exe"),
            copy.with_file_name("argus-service.exe"),
            copy.with_file_name("argus-admin.old.exe"),
            copy.with_file_name("argus.exe"),
        ] {
            fs::copy(&app, &path).unwrap();
            assert!(!accepts_admin_copy(&app, &path, ACCOUNT).unwrap());
        }
    }

    #[test]
    fn denies_changed_runtime_even_with_identical_size() {
        let (_base, app, copy) = pair();
        for offset in [0, 32768, 99146] {
            let mut data = fs::read(&app).unwrap();
            data[offset] ^= 1;
            fs::write(&copy, data).unwrap();
            assert!(!accepts_admin_copy(&app, &copy, ACCOUNT).unwrap());
        }
        fs::write(&copy, [19; 80]).unwrap();
        assert!(!accepts_admin_copy(&app, &copy, ACCOUNT).unwrap());
        fs::write(&app, []).unwrap();
        fs::write(&copy, []).unwrap();
        assert!(!accepts_admin_copy(&app, &copy, ACCOUNT).unwrap());
    }

    #[cfg(unix)]
    #[test]
    fn refuses_symlinks_in_the_account_folder() {
        let (_base, app, copy) = pair();
        fs::remove_file(&copy).unwrap();
        std::os::unix::fs::symlink(&app, &copy).unwrap();
        assert!(!accepts_admin_copy(&app, &copy, ACCOUNT).unwrap_or(false));
        fs::remove_file(&copy).unwrap();
        let account = copy.parent().unwrap();
        let moved = account.with_file_name("different");
        fs::rename(account, &moved).unwrap();
        fs::copy(&app, moved.join("argus-admin.exe")).unwrap();
        std::os::unix::fs::symlink(&moved, account).unwrap();
        assert!(!accepts_admin_copy(&app, &copy, ACCOUNT).unwrap_or(false));
    }
}
