use std::path::Path;
use std::sync::Arc;
use std::time::SystemTime;

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

use super::storage::acquire_file_lock;
use super::{Session, SessionError, SessionStore, session_path};

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
    #[cfg(unix)]
    ino: u64,
}

#[derive(Clone)]
pub(super) struct CachedSession {
    stamp: FileStamp,
    session: Session,
}

fn file_stamp(path: &Path) -> Option<FileStamp> {
    let meta = std::fs::metadata(path).ok()?;
    Some(FileStamp {
        modified: meta.modified().ok(),
        len: meta.len(),
        #[cfg(unix)]
        ino: meta.ino(),
    })
}

impl SessionStore {
    /// Access token for `provider_id`, serving from an mtime/inode-validated
    /// cache on the steady-state path and serializing refreshes across both
    /// in-process tasks and external processes (e.g. CLI vs daemon) via flock.
    pub async fn access_token(
        &self,
        provider_id: &str,
    ) -> std::result::Result<String, SessionError> {
        let path =
            session_path(&self.inner.dir, provider_id).map_err(|_| SessionError::Missing {
                provider: provider_id.to_string(),
            })?;
        if let Some(token) = self.cached_fresh_token(provider_id, &path) {
            return Ok(token);
        }

        let lock = self.lock_for(provider_id);
        let _guard = lock.lock().await;
        let (session, stamp) = self
            .read_stamped(&path)
            .map_err(|_| SessionError::Missing {
                provider: provider_id.to_string(),
            })?;
        if !session.expires_soon() {
            self.store_cache(provider_id, stamp, &session);
            return Ok(session.access_token);
        }

        // Cross-process lock: re-read after acquiring so a concurrent refresh
        // in another process (CLI vs daemon) is reused instead of double-rotating.
        let _flock = acquire_file_lock(provider_id, &path).await?;
        let (session, stamp) = self
            .read_stamped(&path)
            .map_err(|_| SessionError::Missing {
                provider: provider_id.to_string(),
            })?;
        if !session.expires_soon() {
            self.store_cache(provider_id, stamp, &session);
            return Ok(session.access_token);
        }
        let updated = self.refresh_and_store(provider_id, &path, &session).await?;
        if let Some(new_stamp) = file_stamp(&path) {
            self.store_cache(provider_id, new_stamp, &updated);
        }
        Ok(updated.access_token)
    }

    /// After the proxy rejected `rejected`, return a token that is not that
    /// one. A concurrent refresh in this process or another process that
    /// already rotated the file is reused.
    pub async fn refresh_rejected(
        &self,
        provider_id: &str,
        rejected: &str,
    ) -> std::result::Result<String, SessionError> {
        let lock = self.lock_for(provider_id);
        let _guard = lock.lock().await;
        let path =
            session_path(&self.inner.dir, provider_id).map_err(|_| SessionError::Missing {
                provider: provider_id.to_string(),
            })?;
        let _flock = acquire_file_lock(provider_id, &path).await?;
        let (session, stamp) = self
            .read_stamped(&path)
            .map_err(|_| SessionError::Missing {
                provider: provider_id.to_string(),
            })?;
        if session.access_token != rejected && !session.expires_soon() {
            self.store_cache(provider_id, stamp, &session);
            return Ok(session.access_token);
        }
        let updated = self.refresh_and_store(provider_id, &path, &session).await?;
        if let Some(new_stamp) = file_stamp(&path) {
            self.store_cache(provider_id, new_stamp, &updated);
        }
        Ok(updated.access_token)
    }

    fn cached_fresh_token(&self, provider_id: &str, path: &Path) -> Option<String> {
        let stamp = file_stamp(path)?;
        let cache = self.inner.cache.lock().expect("session cache poisoned");
        let entry = cache.get(provider_id)?;
        if entry.stamp == stamp && !entry.session.expires_soon() {
            Some(entry.session.access_token.clone())
        } else {
            None
        }
    }

    fn store_cache(&self, provider_id: &str, stamp: FileStamp, session: &Session) {
        let mut cache = self.inner.cache.lock().expect("session cache poisoned");
        cache.insert(
            provider_id.to_string(),
            CachedSession {
                stamp,
                session: session.clone(),
            },
        );
    }

    fn read_stamped(&self, path: &Path) -> std::result::Result<(Session, FileStamp), ()> {
        let stamp = file_stamp(path).ok_or(())?;
        let session = self.read(path)?;
        Ok((session, stamp))
    }

    pub(super) async fn refresh_and_store(
        &self,
        provider_id: &str,
        path: &Path,
        session: &Session,
    ) -> std::result::Result<Session, SessionError> {
        let updated = self.exchange_refresh(provider_id, session).await?;
        if let Ok(current) = self.read(path)
            && current.refresh_token != session.refresh_token
        {
            return Ok(current);
        }
        self.write(path, &updated)
            .map_err(|err| SessionError::Refresh {
                provider: provider_id.to_string(),
                reason: err.message,
            })?;
        Ok(updated)
    }

    fn lock_for(&self, provider_id: &str) -> Arc<tokio::sync::Mutex<()>> {
        let mut locks = self.inner.locks.lock().expect("session lock map poisoned");
        locks
            .entry(provider_id.to_string())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    }
}
