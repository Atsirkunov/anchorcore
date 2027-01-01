use crate::fernet;
use sha2::{Digest, Sha256};
use std::io::Write;
use std::path::{Path, PathBuf};

pub const SECRET_SOURCE_FIELDS: &[&str] = &[
    "token",
    "api_key",
    "password",
    "client_secret",
    "access_token",
    "refresh_token",
    "client_id",
];
// `access_token` is the Drive connector's `token` alias (gdrive.rs), and
// `refresh_token`/`client_id`/`client_secret` back R43.14 OAuth refresh: without
// them here they would stay plaintext in the DB config and unmasked in
// GET /config. Every site driven by this list (strip/mask/resolve/delete/
// backup bundle) picks them up together — keep it that way.
const SERVICE: &str = "AnchorCore";

/// Serializes `ANCHOR_SECRETS_NO_KEYRING` mutation between test modules that
/// construct a `SecretStore` (backup.rs holds it for a whole export).
#[cfg(test)]
pub(crate) static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub struct SecretStore {
    fallback_path: PathBuf,
    service: String,
    use_keyring: bool,
    fernet: Option<fernet::Fernet>,
}

/// R51.16: create a new file atomically with `0o600` permissions on Unix.
fn create_new_private_file(path: &Path) -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    opts.open(path)
}

/// R51.16: write `data` to a new `0o600` temp file in the target directory and
/// rename it into place so the file is never world-readable or partially written.
pub(crate) fn write_private_atomic(path: &Path, data: &[u8]) -> Result<(), String> {
    let parent = path
        .parent()
        .ok_or_else(|| format!("secret path has no parent: {}", path.display()))?;
    std::fs::create_dir_all(parent).map_err(|e| format!("create secret dir: {e}"))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "secret".to_string());
    let tmp = path.with_file_name(format!(".{name}.tmp.{:08x}", rand::random::<u32>()));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = create_new_private_file(&tmp)?;
        f.write_all(data)?;
        f.flush()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("write secret file {}: {e}", path.display()));
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!("commit secret file {}: {e}", path.display()));
    }
    Ok(())
}

/// R43.22: per-data-dir keyring service name so two data directories on the
/// same machine never collide in the OS keychain.
fn keyring_service_for(fallback_path: &Path) -> String {
    let dir = fallback_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(fallback_path);
    let canonical = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    let mut hasher = Sha256::new();
    hasher.update(canonical.to_string_lossy().as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("{SERVICE}:{}", &digest[..16])
}

impl SecretStore {
    pub fn new(fallback_path: PathBuf) -> Self {
        let use_keyring = std::env::var("ANCHOR_SECRETS_NO_KEYRING").as_deref() != Ok("1");
        Self::with_keyring(fallback_path, use_keyring)
    }

    fn with_keyring(fallback_path: PathBuf, use_keyring: bool) -> Self {
        let service = keyring_service_for(&fallback_path);
        let fernet = Self::load_fernet(&fallback_path);
        Self {
            fallback_path,
            service,
            use_keyring,
            fernet,
        }
    }

    /// Hermetic constructor for tests: never touches the OS keychain, so a
    /// developer workstation's real credentials can't leak into the suite
    /// (F-11: two answer tests assumed "no key" and failed on laptops).
    #[cfg(test)]
    pub(crate) fn new_no_keyring(fallback_path: PathBuf) -> Self {
        Self::with_keyring(fallback_path, false)
    }

    #[cfg(test)]
    pub(crate) fn keyring_service(&self) -> &str {
        &self.service
    }

    fn read_fernet_key(key_path: &Path) -> Option<fernet::Fernet> {
        let s = std::fs::read_to_string(key_path).ok()?;
        fernet::Fernet::new(s.trim())
    }

    fn load_fernet(fallback_path: &Path) -> Option<fernet::Fernet> {
        let key_path = fallback_path.with_extension("key");
        // fernet key is 32 url-safe base64-encoded bytes (44 chars)
        if let Some(f) = Self::read_fernet_key(&key_path) {
            return Some(f);
        }
        if let Some(parent) = key_path.parent() {
            if let Err(e) = std::fs::create_dir_all(parent) {
                tracing::error!("failed to create secret key dir {}: {e}", parent.display());
                return None;
            }
        }
        let key = fernet::Fernet::generate_key();
        match create_new_private_file(&key_path) {
            Ok(mut file) => {
                if let Err(e) = file.write_all(key.as_bytes()).and_then(|_| file.flush()) {
                    let _ = std::fs::remove_file(&key_path);
                    tracing::error!("failed to write secret key {}: {e}", key_path.display());
                    return None;
                }
                fernet::Fernet::new(&key)
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Self::read_fernet_key(&key_path),
            Err(e) => {
                tracing::error!("failed to create secret key {}: {e}", key_path.display());
                None
            }
        }
    }

    fn fallback_file(&self, key: &str) -> PathBuf {
        let mut hasher = Sha256::new();
        hasher.update(key.as_bytes());
        let digest = hex::encode(hasher.finalize());
        let name = format!(
            "{}.{}",
            self.fallback_path.file_name().unwrap().to_string_lossy(),
            &digest
        );
        self.fallback_path.with_file_name(name)
    }

    /// Store `value` under `key` in the OS keychain or encrypted fallback file.
    /// R51.16: never falls back to plaintext — returns an error if encryption
    /// or writing fails.
    pub fn try_set(&self, key: &str, value: &str) -> Result<(), String> {
        if self.use_keyring {
            if let Ok(entry) = keyring::Entry::new(&self.service, key) {
                if entry.set_password(value).is_ok() {
                    return Ok(());
                }
                tracing::warn!("keyring unavailable for set({}); using encrypted fallback", key);
            }
        }
        let f = self
            .fernet
            .as_ref()
            .ok_or_else(|| "secret encryption key unavailable; refusing plaintext write".to_string())?;
        let enc = f.encrypt(value.as_bytes());
        write_private_atomic(&self.fallback_file(key), enc.as_bytes())
    }

    pub fn set(&self, key: &str, value: &str) {
        if let Err(e) = self.try_set(key, value) {
            tracing::error!("SecretStore::set({}) failed: {}", key, e);
        }
    }

    pub fn get(&self, key: &str) -> Option<String> {
        if self.use_keyring {
            if let Ok(entry) = keyring::Entry::new(&self.service, key) {
                if let Ok(v) = entry.get_password() {
                    return Some(v);
                }
            }
        }
        let path = self.fallback_file(key);
        if !path.exists() {
            return None;
        }
        let f = self.fernet.as_ref()?;
        let data = std::fs::read(&path).ok()?;
        let dec = f.decrypt(&String::from_utf8_lossy(&data)).ok()?;
        String::from_utf8(dec).ok()
    }

    pub fn delete(&self, key: &str) {
        if self.use_keyring {
            if let Ok(entry) = keyring::Entry::new(&self.service, key) {
                let _ = entry.delete_password();
            }
        }
        let path = self.fallback_file(key);
        let _ = std::fs::remove_file(path);
    }
}

pub fn source_secret_key(source_id: i64, field: &str) -> String {
    format!("source:{}:{}", source_id, field)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn placeholder_keeps_secret() {
        let dir = tempdir().unwrap();
        let _guard = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _store = SecretStore::new(dir.path().join("secrets.enc"));
        // set via env force fallback
        std::env::set_var("ANCHOR_SECRETS_NO_KEYRING", "1");
        let store2 = SecretStore::new(dir.path().join("secrets.enc"));
        store2.set("k1", "tok123");
        assert_eq!(store2.get("k1"), Some("tok123".to_string()));
        store2.delete("k1");
        assert_eq!(store2.get("k1"), None);
        std::env::remove_var("ANCHOR_SECRETS_NO_KEYRING");
    }

    #[test]
    fn two_data_dirs_have_distinct_keychain_namespaces() {
        let dir_a = tempdir().unwrap();
        let dir_b = tempdir().unwrap();
        let a1 = SecretStore::new_no_keyring(dir_a.path().join("secrets.enc"));
        let a2 = SecretStore::new_no_keyring(dir_a.path().join("secrets.enc"));
        let b = SecretStore::new_no_keyring(dir_b.path().join("secrets.enc"));
        assert_eq!(a1.keyring_service(), a2.keyring_service());
        assert_ne!(a1.keyring_service(), b.keyring_service());
        assert!(a1.keyring_service().starts_with("AnchorCore:"));
    }

    #[test]
    fn refuses_plaintext_fallback_when_key_unavailable() {
        let dir = tempdir().unwrap();
        let store = SecretStore {
            fallback_path: dir.path().join("secrets.enc"),
            service: "AnchorCore:test".to_string(),
            use_keyring: false,
            fernet: None,
        };
        let err = store.try_set("k1", "super-secret").unwrap_err();
        assert!(err.contains("refusing plaintext"), "{err}");
        assert!(!store.fallback_file("k1").exists());
    }

    #[cfg(unix)]
    #[test]
    fn key_and_secret_files_have_0600_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempdir().unwrap();
        let store = SecretStore::new_no_keyring(dir.path().join("secrets.enc"));
        store.try_set("k1", "tok123").unwrap();
        let key_mode = std::fs::metadata(dir.path().join("secrets.key")).unwrap().permissions().mode() & 0o777;
        let enc_mode = std::fs::metadata(store.fallback_file("k1")).unwrap().permissions().mode() & 0o777;
        assert_eq!(key_mode, 0o600, "secrets.key mode {key_mode:o}");
        assert_eq!(enc_mode, 0o600, "secrets.enc.* mode {enc_mode:o}");
    }
}
