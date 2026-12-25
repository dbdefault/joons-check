// Persist only alias and UTC time. Merge writers under a separate OS file lock.
use std::{
    collections::BTreeMap,
    fs,
    io::{self, Write},
    path::Path,
};
type History = BTreeMap<String, String>;
pub fn sync(config: &Path, history: &mut History) -> io::Result<()> {
    let dir = config.parent().unwrap_or(Path::new("."));
    let file = config.with_extension("last-ok.json");
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(config.with_extension("last-ok.lock"))?;
    lock.try_lock().map_err(io::Error::other)?;
    let saved: History = match fs::read(&file) {
        Ok(bytes) => serde_json::from_slice(&bytes)?,
        Err(e) if e.kind() == io::ErrorKind::NotFound => History::new(),
        Err(e) => return Err(e),
    };
    if saved.values().any(|t| {
        !t.ends_with('Z')
            || time::OffsetDateTime::parse(t, &time::format_description::well_known::Rfc3339)
                .is_err()
    }) {
        return Err(io::ErrorKind::InvalidData.into());
    }
    for (id, ts) in &saved {
        if history.get(id).is_none_or(|prev| prev < ts) {
            history.insert(id.clone(), ts.clone());
        }
    }
    if history != &saved {
        let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut tmp, history)?;
        tmp.flush()?;
        tmp.as_file().sync_all()?;
        tmp.persist(&file)?;
        #[cfg(unix)]
        fs::File::open(dir)?.sync_all()?;
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restores_and_merges_without_regression() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("hosts.toml");
        let mut a = History::from([("a".into(), "2026-01-03T00:00:00Z".into())]);
        sync(&p, &mut a).unwrap();
        let mut b = History::from([
            ("a".into(), "2026-01-02T00:00:00Z".into()),
            ("b".into(), "2026-01-01T00:00:00Z".into()),
        ]);
        sync(&p, &mut b).unwrap();
        let mut restored = History::new();
        sync(&p, &mut restored).unwrap();
        assert_eq!(restored.len(), 2);
        assert_eq!(restored["a"], a["a"]);
        let f = p.with_extension("last-ok.json");
        fs::write(&f, "incomplete").unwrap();
        assert!(sync(&p, &mut restored).is_err());
        assert_eq!(fs::read_to_string(&f).unwrap(), "incomplete");
    }
}
