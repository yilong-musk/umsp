use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

#[cfg(unix)]
use std::os::fd::AsRawFd;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use crate::error::{Result, UmspError};

use super::{GROK_SCOPES, Session, SessionError, SessionStore};

fn lock_path_for(session_file: &Path) -> PathBuf {
    let mut os = session_file.as_os_str().to_os_string();
    os.push(".lock");
    PathBuf::from(os)
}

/// Cross-process exclusive advisory lock on `<provider>.json.lock` or `<provider>.login.lock`.
///
/// The lock file itself is intentionally kept on disk after drop so concurrent
/// waiters always lock the same inode (unlinking while another process waits
/// would split lockers across two inodes).
pub(crate) struct SessionFileLock {
    /// Kept open solely to hold the advisory flock until dropped.
    _file: File,
    session_file: PathBuf,
}

impl SessionFileLock {
    fn acquire(session_file: PathBuf, wait: bool) -> std::io::Result<Self> {
        let lock_path = lock_path_for(&session_file);
        if let Some(parent) = lock_path.parent() {
            std::fs::create_dir_all(parent)?;
            #[cfg(unix)]
            {
                let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
            }
        }
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true).truncate(false);
        #[cfg(unix)]
        opts.mode(0o600);
        let file = opts.open(lock_path)?;
        #[cfg(unix)]
        let flags = if wait {
            libc::LOCK_EX
        } else {
            libc::LOCK_EX | libc::LOCK_NB
        };
        #[cfg(unix)]
        loop {
            // SAFETY: `file` owns a valid descriptor for the duration of the call.
            if unsafe { libc::flock(file.as_raw_fd(), flags) } == 0 {
                break;
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::Interrupted {
                return Err(err);
            }
        }
        Ok(Self {
            _file: file,
            session_file,
        })
    }

    // Keep provider identity stable during login without blocking daemon refreshes.
    pub(crate) fn try_lifecycle(session_file: &Path) -> Result<Self> {
        Self::try_acquire(session_file.with_extension("login"))
    }

    pub(crate) fn try_existing(path: PathBuf) -> Result<Option<Self>> {
        if !path
            .try_exists()
            .map_err(|err| UmspError::other("SESSION", format!("cannot check session: {err}")))?
        {
            return Ok(None);
        }
        Self::try_acquire(path).map(Some)
    }

    // Synchronous commands must not block the runtime behind an async refresh.
    pub(crate) fn try_acquire(session_file: PathBuf) -> Result<Self> {
        Self::acquire(session_file, false).map_err(|err| {
            UmspError::other("SESSION", format!("cannot lock session; retry: {err}"))
        })
    }

    pub(crate) fn ensure_absent(&self) -> Result<()> {
        match self.session_file.symlink_metadata() {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(UmspError::other(
                "SESSION",
                format!("cannot check session: {err}"),
            )),
            Ok(_) => Err(UmspError::other(
                "SESSION",
                format!(
                    "refusing to reuse existing session {}; choose a different --id or move the file first",
                    self.session_file.display()
                ),
            )),
        }
    }

    pub(crate) fn remove(&self) -> Result<bool> {
        match std::fs::remove_file(&self.session_file) {
            Ok(()) => Ok(true),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
            Err(err) => Err(UmspError::other(
                "SESSION",
                format!("cannot remove {}: {err}", self.session_file.display()),
            )),
        }
    }
}

pub(crate) async fn acquire_file_lock(
    provider_id: &str,
    session_file: &Path,
) -> std::result::Result<SessionFileLock, SessionError> {
    let session_file = session_file.to_owned();
    let provider = provider_id.to_string();
    tokio::task::spawn_blocking(move || SessionFileLock::acquire(session_file, true))
        .await
        .map_err(|err| SessionError::Refresh {
            provider: provider.clone(),
            reason: format!("session lock task failed: {err}"),
        })?
        .map_err(|err| SessionError::Refresh {
            provider,
            reason: format!("cannot lock session file: {err}"),
        })
}

impl SessionStore {
    pub(super) fn read(&self, path: &Path) -> std::result::Result<Session, ()> {
        let raw = std::fs::read_to_string(path).map_err(|_| ())?;
        serde_json::from_str(&raw).map_err(|_| ())
    }

    pub(super) fn write(&self, path: &Path, session: &Session) -> Result<()> {
        persist(path, session)
    }
}

fn persist(path: &Path, session: &Session) -> Result<()> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|err| {
            UmspError::other(
                "SESSION",
                format!("cannot create {}: {err}", parent.display()),
            )
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let body = serde_json::to_string(session)
        .map_err(|err| UmspError::other("SESSION", format!("cannot encode session: {err}")))?;
    crate::envfile::write_private(path, &body)
}

pub fn session_path(dir: &Path, provider_id: &str) -> Result<PathBuf> {
    if !safe_provider_id(provider_id) {
        return Err(UmspError::usage(format!(
            "invalid provider id '{provider_id}'"
        )));
    }
    Ok(dir.join(format!("{provider_id}.json")))
}

pub fn session_ready(dir: &Path, provider_id: &str) -> bool {
    let Ok(path) = session_path(dir, provider_id) else {
        return false;
    };
    let Ok(raw) = std::fs::read_to_string(path) else {
        return false;
    };
    serde_json::from_str::<Session>(&raw)
        .map(|session| !session.refresh_token.is_empty() && !session.access_token.is_empty())
        .unwrap_or(false)
}

pub fn remove_session(dir: &Path, provider_id: &str) -> Result<bool> {
    let path = session_path(dir, provider_id)?;
    match SessionFileLock::try_existing(path)? {
        Some(lock) => lock.remove(),
        None => Ok(false),
    }
}

/// Install a session file without going through the network. Used by tests
/// and not by the CLI.
pub fn write_session(
    dir: &Path,
    provider_id: &str,
    access_token: &str,
    refresh_token: &str,
    expires_at: &str,
) -> Result<()> {
    let path = session_path(dir, provider_id)?;
    persist(
        &path,
        &Session {
            access_token: access_token.to_string(),
            refresh_token: refresh_token.to_string(),
            expires_at: expires_at.to_string(),
            token_type: "Bearer".into(),
            scope: GROK_SCOPES.into(),
            client_id: String::new(),
            token_url: String::new(),
            resource: String::new(),
            subject: None,
        },
    )
}

fn safe_provider_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && !id.contains("..")
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '-')
}
