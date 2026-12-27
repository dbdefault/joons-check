//! Optional service identity for session-zero callers whose process metadata
//! is not readable from the unprivileged interactive desktop.
use std::io;
use std::path::Path;

pub(super) struct Account(String);
impl Account {
    pub(super) fn rights(&self) -> String {
        // The owner creates listeners. Only add read and FILE_WRITE_DATA for
        // the enrolled local or domain user, never FILE_CREATE_PIPE_INSTANCE.
        format!("D:P(A;;GA;;;OW)(A;;0x12008b;;;{})\0", self.0)
    }
}

pub(super) fn load(path: &Path) -> io::Result<Option<Account>> {
    use std::io::Read;
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !meta.is_file() || meta.len() > 80 || !super::image::ordinary(path)? {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut raw = String::new();
    std::fs::File::open(path)?
        .take(81)
        .read_to_string(&mut raw)?;
    let sid = raw
        .strip_suffix("\r\n")
        .or_else(|| raw.strip_suffix('\n'))
        .unwrap_or(&raw);
    let valid = sid.strip_prefix("S-1-5-21-").is_some_and(|parts| {
        parts.split('-').count() == 4
            && parts.split('-').all(|field| {
                !field.starts_with('0')
                    && field.bytes().all(|b| b.is_ascii_digit())
                    && field.parse::<u32>().is_ok()
            })
    });
    if !valid {
        return Err(io::ErrorKind::InvalidData.into());
    }
    Ok(Some(Account(sid.to_owned())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn account_pin_is_optional_but_invalid_configuration_fails_closed() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("argus-client.sid");
        assert!(load(&path).unwrap().is_none());
        for bad in [
            "",
            "S-1-5-18",
            "S-1-1-0",
            "S-1-5-32-544",
            "S-1-5-21-123-456-789",
            "S-1-5-21-123-456-789-1001-1002",
            "S-1-5-21-123-456-789-1001\nS-1-5-18",
            "S-1-5-21-123-456-789-1001)(A;;GA;;;WD",
            "S-1-5-21-4294967296-456-789-1001",
            "S-1-5-21-123-456-789-0001",
            "S-1-5-21-123-456-789-0",
            "S-1-5-21-123-+456-789-1001",
            "S-1-5-21-123-456-789-1001\0",
            &"x".repeat(500),
        ] {
            fs::write(&path, bad).unwrap();
            assert!(load(&path).is_err());
        }
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        assert!(load(&path).is_err());
    }

    #[test]
    fn one_account_can_send_data_but_not_create_a_pipe() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("argus-client.sid");
        let sid = "S-1-5-21-123-456-789-1001";
        for suffix in ["", "\r\n", "\n"] {
            fs::write(&path, format!("{sid}{suffix}")).unwrap();
            let account = load(&path).unwrap().unwrap();
            assert_eq!(
                account.rights(),
                format!("D:P(A;;GA;;;OW)(A;;0x12008b;;;{sid})\0")
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn redirected_account_file_cannot_authorize_a_client() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("argus-client.sid");
        let other = root.path().join("other");
        fs::write(&other, "S-1-5-21-123-456-789-1001").unwrap();
        std::os::unix::fs::symlink(other, &path).unwrap();
        assert!(load(&path).is_err());
    }
}
