use serde_json::Value;

use super::{
    Session, SessionStore, oauth::session_from_token, session_path, storage::acquire_file_lock,
};
use crate::chatgpt_oauth::{REGISTRATION_CLIENT, RESOURCE, TOKEN_URL};
use crate::error::{Result, UmspError};

#[derive(PartialEq, Eq)]
pub(crate) struct Registration {
    pub client_id: String,
    subject: Option<String>,
}

impl SessionStore {
    // The host id belongs to every ChatGPT registration, including unbound legacy sessions.
    pub(crate) fn has_chatgpt_registration(dir: &std::path::Path) -> Result<bool> {
        let invalid = || UmspError::other("SESSION", "cannot check existing ChatGPT registrations");
        for entry in std::fs::read_dir(dir).map_err(|_| invalid())? {
            let entry = entry.map_err(|_| invalid())?;
            let path = entry.path();
            if path.extension().is_none_or(|ext| ext != "json") {
                continue;
            }
            if !entry.file_type().map_err(|_| invalid())?.is_file() {
                return Err(invalid());
            }
            let raw = std::fs::read(path).map_err(|_| invalid())?;
            let session: Session = serde_json::from_slice(&raw).map_err(|_| invalid())?;
            if session.token_url == TOKEN_URL || session.resource == RESOURCE {
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(crate) fn chatgpt_registration(
        &self,
        provider: &str,
        bind_legacy: bool,
    ) -> Result<Option<Registration>> {
        let path = session_path(self.dir(), provider)?;
        let invalid = || {
            UmspError::other(
                "SESSION",
                "cannot use existing ChatGPT registration; session unchanged",
            )
        };
        let registration = if path.try_exists().map_err(|_| invalid())? {
            let session = self.read(&path).map_err(|_| invalid())?;
            if session.client_id.trim().is_empty()
                || session.client_id == REGISTRATION_CLIENT
                || session.token_url != TOKEN_URL
                || session.resource != RESOURCE
                || session
                    .subject
                    .as_ref()
                    .is_some_and(|s| s.trim().is_empty())
            {
                return Err(invalid());
            }
            Some(Registration {
                client_id: session.client_id,
                subject: session.subject,
            })
        } else {
            None
        };
        let legacy = registration.as_ref().is_some_and(|r| r.subject.is_none());
        if legacy && !bind_legacy {
            return Err(UmspError::usage(format!(
                "this session has no verified identity; run `umsp login {provider} --bind-legacy` only if you can select the original ChatGPT account"
            )));
        }
        if !legacy && bind_legacy {
            return Err(UmspError::usage(
                "--bind-legacy requires an unbound ChatGPT session",
            ));
        }
        Ok(registration)
    }

    pub(crate) async fn save_chatgpt(
        &self,
        provider: &str,
        token: &Value,
        client_id: &str,
        subject: &str,
        expected: Option<&Registration>,
    ) -> Result<()> {
        let path = session_path(self.dir(), provider)?;
        // Do not hold a lock during interactive login. Check again under the refresh lock.
        let _guard = acquire_file_lock(provider, &path)
            .await
            .map_err(|_| UmspError::other("SESSION", "cannot lock ChatGPT session"))?;
        let bind_legacy = expected.is_some_and(|r| r.subject.is_none());
        let current = self.chatgpt_registration(provider, bind_legacy)?;
        if current.as_ref() != expected
            || expected.is_some_and(|r| {
                r.client_id != client_id || r.subject.as_deref().is_some_and(|old| old != subject)
            })
        {
            return Err(UmspError::upstream(
                "oauth_account",
                "ChatGPT account or registration changed; session unchanged. Use another provider for a different account.",
            ));
        }
        let mut session = session_from_token(token, None).ok_or_else(|| {
            UmspError::upstream(
                "oauth_token",
                "ChatGPT token response is missing credentials",
            )
        })?;
        session.client_id = client_id.to_owned();
        session.subject = Some(subject.to_owned());
        session.token_url = TOKEN_URL.to_owned();
        session.resource = RESOURCE.to_owned();
        self.write(&path, &session)
    }
}
