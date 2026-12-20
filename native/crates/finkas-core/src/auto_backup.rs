use chrono::{FixedOffset, NaiveDateTime, Timelike, Utc};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs,
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;
const STAMP: &str = "%Y%m%d-%H%M%S";

#[derive(Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AutoBackupConfig {
    pub enabled: bool,
    pub folder: Option<String>,
    pub interval_hours: u32,
    pub max_files: usize,
    pub last_backup_at_by_group: HashMap<String, String>,
}

impl Default for AutoBackupConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            folder: None,
            interval_hours: 24,
            max_files: 10,
            last_backup_at_by_group: HashMap::new(),
        }
    }
}

impl AutoBackupConfig {
    fn clamped(mut self) -> Self {
        self.interval_hours = self.interval_hours.clamp(1, 720);
        self.max_files = self.max_files.clamp(1, 100);
        self
    }
}

pub struct AutoBackupStore(pub PathBuf);

impl AutoBackupStore {
    pub fn load(&self) -> Result<AutoBackupConfig> {
        match fs::read(&self.0) {
            Ok(bytes) => Ok(serde_json::from_slice::<AutoBackupConfig>(&bytes)?.clamped()),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(AutoBackupConfig::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn save(&self, config: AutoBackupConfig) -> Result<AutoBackupConfig> {
        let config = config.clamped();
        let mut tmp = NamedTempFile::new_in(self.0.parent().ok_or("Invalid config path")?)?;
        serde_json::to_writer(&mut tmp, &config)?;
        tmp.as_file().sync_all()?;
        tmp.persist(&self.0)?;
        Ok(config)
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoBackupResult {
    pub saved_path: PathBuf,
    pub pruned_count: usize,
    pub timestamp: String,
}

// Group IDs may contain underscores, so a prefix match alone could prune another group.
fn backup_key(name: &str, prefix: &str) -> Option<(NaiveDateTime, u64)> {
    let tail = name.strip_prefix(prefix)?.strip_suffix(".json")?;
    let (stamp, suffix) = tail.split_at_checked(15)?;
    let date = NaiveDateTime::parse_from_str(stamp, STAMP).ok()?;
    if date.format(STAMP).to_string() != stamp {
        return None;
    }
    let index = if suffix.is_empty() {
        0
    } else {
        let digits = suffix.strip_prefix('-')?;
        if digits.starts_with('0') || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok()?
    };
    Some((date, index))
}

pub fn write_backup(
    folder: &Path,
    group_id: &str,
    snapshot_json: &str,
    max_files: usize,
) -> Result<AutoBackupResult> {
    if !(1..=64).contains(&group_id.len())
        || !group_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
    {
        return Err("Invalid groupId".into());
    }
    if !folder.is_dir() {
        return Err("Invalid backup folder".into());
    }
    if snapshot_json.len() > 25 * 1024 * 1024
        || !serde_json::from_str::<serde_json::Value>(snapshot_json)?.is_object()
    {
        return Err("Invalid backup snapshot".into());
    }

    let now = Utc::now().with_timezone(&FixedOffset::east_opt(7 * 3600).unwrap());
    let prefix = format!("Finkas_AutoBackup_{group_id}_");
    let mut previous = Vec::new();
    let mut index = 0;
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let Some(key) = entry
            .file_name()
            .to_str()
            .and_then(|name| backup_key(name, &prefix))
        else {
            continue;
        };
        if entry.file_type()?.is_file() {
            if key.0 == now.naive_local().with_nanosecond(0).unwrap() {
                index = index.max(key.1.checked_add(1).ok_or("Too many backups")?);
            }
            previous.push((key, entry.path()));
        }
    }

    let mut tmp = NamedTempFile::new_in(folder)?;
    tmp.write_all(snapshot_json.as_bytes())?;
    tmp.as_file().sync_all()?;
    let stem = format!("{prefix}{}", now.format(STAMP));
    let saved_path = loop {
        let suffix = if index == 0 {
            String::new()
        } else {
            format!("-{index}")
        };
        let path = folder.join(format!("{stem}{suffix}.json"));
        match tmp.persist_noclobber(&path) {
            Ok(_) => break path,
            Err(e) if e.error.kind() == ErrorKind::AlreadyExists => {
                tmp = e.file;
                index = index.checked_add(1).ok_or("Too many backups")?;
            }
            Err(e) => return Err(e.into()),
        }
    };

    previous.sort_unstable();
    let pruned_count = previous.len().saturating_sub(max_files.clamp(1, 100) - 1);
    for (_, path) in previous.into_iter().take(pruned_count) {
        fs::remove_file(path)?;
    }
    Ok(AutoBackupResult {
        saved_path,
        pruned_count,
        timestamp: now.to_rfc3339(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_defaults_clamps_and_replaces_atomically() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let store = AutoBackupStore(dir.path().join("auto-backup.json"));
        let config = store.load()?;
        assert!(!config.enabled && config.folder.is_none());
        assert_eq!((config.interval_hours, config.max_files), (24, 10));
        fs::write(&store.0, r#"{"intervalHours":0,"maxFiles":999}"#)?;
        let mut config = store.load()?;
        assert_eq!((config.interval_hours, config.max_files), (1, 100));
        config.interval_hours = 721;
        config.max_files = 0;
        config
            .last_backup_at_by_group
            .insert("a".into(), "now".into());
        store.save(config)?;
        let saved: serde_json::Value = serde_json::from_slice(&fs::read(&store.0)?)?;
        assert_eq!(saved["intervalHours"], 720);
        assert_eq!(saved["maxFiles"], 1);
        assert_eq!(saved["lastBackupAtByGroup"]["a"], "now");
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        fs::write(&store.0, "{")?;
        assert!(store.load().is_err());
        Ok(())
    }

    #[test]
    fn atomic_wib_snapshots_retain_latest_even_with_collisions() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let first = write_backup(dir.path(), "A_1-x", "{}", 2)?;
        let time = chrono::DateTime::parse_from_rfc3339(&first.timestamp)?;
        assert_eq!(time.offset().local_minus_utc(), 7 * 3600);
        assert_eq!(
            first.saved_path,
            dir.path().join(format!(
                "Finkas_AutoBackup_A_1-x_{}.json",
                time.format(STAMP)
            ))
        );
        let mut last = first.saved_path;
        for n in 1..=12 {
            let json = format!(r#"{{"n":{n}}}"#);
            let result = write_backup(dir.path(), "A_1-x", &json, 2)?;
            assert_ne!(last, result.saved_path);
            assert!(last.is_file());
            assert_eq!(result.pruned_count, usize::from(n > 1));
            assert_eq!(fs::read_to_string(&result.saved_path)?, json);
            last = result.saved_path;
        }
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        Ok(())
    }

    #[test]
    fn pruning_preserves_other_groups_prefixes_and_unrelated_files() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path();
        let other = write_backup(folder, "a_b", "{}", 1)?;
        let keep = [
            "notes.json",
            "Finkas_AutoBackup_a_notes.json",
            "Finkas_AutoBackup_a_20200101-000000.json.bak",
            "Finkas_AutoBackup_a_20200101-000000-10.json",
        ];
        for name in keep {
            fs::write(folder.join(name), "keep")?;
        }
        fs::write(
            folder.join("Finkas_AutoBackup_a_20200101-000000-9.json"),
            "{}",
        )?;
        fs::write(
            folder.join("Finkas_AutoBackup_a_20190101-000000.json"),
            "{}",
        )?;
        assert_eq!(write_backup(folder, "a", "{}", 2)?.pruned_count, 2);
        assert!(other.saved_path.is_file());
        for name in keep {
            assert_eq!(fs::read_to_string(folder.join(name))?, "keep");
        }
        Ok(())
    }

    #[test]
    fn rejects_invalid_inputs_before_writing() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let folder = dir.path();
        for id in ["", "../x", r"a\b", "a.b", "a/b", "é", &"a".repeat(65)] {
            assert!(write_backup(folder, id, "{}", 1).is_err());
        }
        for json in [
            "bad",
            "[]",
            "null",
            &format!("{}{{}}", " ".repeat(25 * 1024 * 1024)),
        ] {
            assert!(write_backup(folder, "a", json, 1).is_err());
        }
        let path = folder.join("missing");
        assert!(write_backup(&path, "a", "{}", 1).is_err());
        assert_eq!(fs::read_dir(folder)?.count(), 0);
        fs::write(&path, "")?;
        assert!(write_backup(&path, "a", "{}", 1).is_err());
        Ok(())
    }
}
