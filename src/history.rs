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
    // Validate the entire file before changing either copy. Fractional UTC
    // seconds sort before the trailing Z in a plain string comparison.
    let mut updates = Vec::new();
    for (id, ts) in &saved {
        let instant = crate::schema::parse_utc_timestamp(ts).ok_or(io::ErrorKind::InvalidData)?;
        if history
            .get(id)
            .and_then(|prev| crate::schema::parse_utc_timestamp(prev))
            .is_none_or(|prev| prev <= instant)
        {
            updates.push((id, ts));
        }
    }
    for (id, ts) in updates {
        history.insert(id.clone(), ts.clone());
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
    fn history_compares_instants_and_preserves_invalid_files() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("hosts.toml");
        let file = p.with_extension("last-ok.json");
        let base = "2026-02-01T00:00:00Z";
        let later = "2026-02-01T00:00:00.1Z";
        for (disk, memory) in [(base, later), (later, base)] {
            fs::write(&file, serde_json::json!({"a":disk}).to_string()).unwrap();
            let mut current = History::from([("a".into(), memory.into())]);
            sync(&p, &mut current).unwrap();
            assert_eq!(current["a"], later);
        }
        for bad in ["2026-02-01T00:00:00+00:00", "2026-02-30T00:00:00Z"] {
            let raw = serde_json::json!({"a":later,"b":bad}).to_string();
            fs::write(&file, &raw).unwrap();
            let mut current = History::new();
            assert_eq!(
                sync(&p, &mut current).unwrap_err().kind(),
                io::ErrorKind::InvalidData
            );
            assert!(current.is_empty());
            assert_eq!(fs::read_to_string(&file).unwrap(), raw);
        }
    }
    #[test]
    fn equivalent_instants_keep_the_disk_spelling_and_file() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("hosts.toml");
        let file = p.with_extension("last-ok.json");
        let a = "2026-02-01T00:00:00Z";
        let b = "2026-02-01T00:00:00.000Z";
        for (disk, memory) in [(a, b), (b, a)] {
            let bytes = serde_json::to_vec_pretty(&serde_json::json!({"a":disk})).unwrap();
            fs::write(&file, &bytes).unwrap();
            let mut current = History::from([("a".into(), memory.into())]);
            sync(&p, &mut current).unwrap();
            assert_eq!(current["a"], disk);
            assert_eq!(fs::read(&file).unwrap(), bytes);
        }
    }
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
