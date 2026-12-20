use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

pub trait SecretVault: Send {
    fn mode(&self) -> &'static str;
    fn get(&self, key: &str) -> Result<Option<String>>;
    fn set(&mut self, key: &str, value: &str) -> Result<()>;
    fn delete(&mut self, key: &str) -> Result<()>;
}

fn checked(key: &str) -> Result<&str> {
    match key {
        "admin_session" | "group_sessions" | "admin_role" | "admin_email" | "admin_view_mode" => {
            Ok(key)
        }
        _ => Err("Invalid vault key".into()),
    }
}

#[derive(Default)]
pub struct MemoryVault(HashMap<String, String>);

impl SecretVault for MemoryVault {
    fn mode(&self) -> &'static str {
        "memory"
    }
    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.0.get(checked(key)?).cloned())
    }
    fn set(&mut self, key: &str, value: &str) -> Result<()> {
        self.0.insert(checked(key)?.into(), value.into());
        Ok(())
    }
    fn delete(&mut self, key: &str) -> Result<()> {
        self.0.remove(checked(key)?);
        Ok(())
    }
}

#[cfg(not(target_os = "android"))]
pub struct KeyringVault;

#[cfg(not(target_os = "android"))]
fn entry(key: &str) -> Result<keyring::Entry> {
    Ok(keyring::Entry::new("id.finkas.app", checked(key)?)?)
}

#[cfg(not(target_os = "android"))]
impl SecretVault for KeyringVault {
    fn mode(&self) -> &'static str {
        "os-keyring"
    }
    fn get(&self, key: &str) -> Result<Option<String>> {
        match entry(key)?.get_secret() {
            Ok(value) => Ok(Some(String::from_utf8(value)?)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn set(&mut self, key: &str, value: &str) -> Result<()> {
        Ok(entry(key)?.set_secret(value.as_bytes())?)
    }
    fn delete(&mut self, key: &str) -> Result<()> {
        match entry(key)?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

// shortcut: app-private files are plaintext, replace with Android Keystore before distributing on Android.
pub struct FileVault(PathBuf);

impl FileVault {
    pub fn open(dir: impl AsRef<Path>) -> Result<Self> {
        let dir = dir.as_ref();
        fs::create_dir_all(dir)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
        }
        Ok(Self(dir.to_owned()))
    }
}

impl SecretVault for FileVault {
    fn mode(&self) -> &'static str {
        "private-file"
    }
    fn get(&self, key: &str) -> Result<Option<String>> {
        match fs::read_to_string(self.0.join(checked(key)?)) {
            Ok(value) => Ok(Some(value)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }
    fn set(&mut self, key: &str, value: &str) -> Result<()> {
        let path = self.0.join(checked(key)?);
        // NamedTempFile creates mode 0600 on Unix and persist replaces atomically.
        let mut tmp = tempfile::NamedTempFile::new_in(&self.0)?;
        tmp.write_all(value.as_bytes())?;
        tmp.as_file().sync_all()?;
        tmp.persist(path)?;
        Ok(())
    }
    fn delete(&mut self, key: &str) -> Result<()> {
        match fs::remove_file(self.0.join(checked(key)?)) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

pub fn platform_vault(_dir: &Path) -> Result<Box<dyn SecretVault>> {
    #[cfg(target_os = "android")]
    return Ok(Box::new(FileVault::open(_dir)?));

    #[cfg(target_os = "linux")]
    if _dir.exists()
        || std::env::var_os("DBUS_SESSION_BUS_ADDRESS").is_none()
        || matches!(
            entry("admin_role")?.get_secret(),
            Err(keyring::Error::PlatformFailure(_))
        )
    {
        return Ok(Box::new(FileVault::open(_dir)?));
    }
    #[cfg(not(target_os = "android"))]
    Ok(Box::new(KeyringVault))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn exercise(store: &mut dyn SecretVault) -> Result<()> {
        for bad in [
            "",
            "../admin_session",
            "admin",
            "finkas_admin_session",
            "ADMIN_ROLE",
        ] {
            assert!(store.set(bad, "x").is_err());
            assert!(store.get(bad).is_err());
            assert!(store.delete(bad).is_err());
        }
        for key in [
            "admin_session",
            "group_sessions",
            "admin_role",
            "admin_email",
            "admin_view_mode",
        ] {
            assert_eq!(store.get(key)?, None);
            store.set(key, "first")?;
            store.set(key, "next")?;
            assert_eq!(store.get(key)?.as_deref(), Some("next"));
            store.delete(key)?;
            store.delete(key)?;
            assert_eq!(store.get(key)?, None);
        }
        Ok(())
    }

    #[test]
    fn memory_vault_contract() -> Result<()> {
        exercise(&mut MemoryVault::default())
    }

    #[test]
    fn private_files_survive_reopen() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let mut store = FileVault::open(dir.path())?;
        assert_eq!(store.mode(), "private-file");
        exercise(&mut store)?;
        store.set("admin_session", "session")?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(dir.path().join("admin_session"))?
                    .permissions()
                    .mode()
                    & 0o777,
                0o600
            );
        }
        assert_eq!(
            FileVault::open(dir.path())?
                .get("admin_session")?
                .as_deref(),
            Some("session")
        );
        Ok(())
    }
}
