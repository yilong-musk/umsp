use axum::body::Bytes;
use futures_util::{Stream, StreamExt};
use std::sync::atomic::{AtomicUsize, Ordering};

use super::client::ProxyError;
use crate::config::ServerConfig;

static BUFFERED: AtomicUsize = AtomicUsize::new(0);

#[derive(Debug, Default)]
pub(super) struct Lease(usize);

impl Lease {
    pub(super) fn cover(&mut self, size: usize, limit: usize) -> Result<(), ProxyError> {
        let additional = size.saturating_sub(self.0);
        if additional > 0 {
            let mut used = BUFFERED.load(Ordering::Relaxed);
            loop {
                let total = used
                    .checked_add(additional)
                    .filter(|&n| n <= limit)
                    .ok_or(ProxyError::Capacity)?;
                match BUFFERED.compare_exchange_weak(
                    used,
                    total,
                    Ordering::Relaxed,
                    Ordering::Relaxed,
                ) {
                    Ok(_) => break,
                    Err(current) => used = current,
                }
            }
            self.0 = size;
        }
        Ok(())
    }

    pub(super) fn into_bytes(self, data: Vec<u8>) -> Bytes {
        Bytes::from_owner(Buffered { data, _lease: self })
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        BUFFERED.fetch_sub(self.0, Ordering::Relaxed);
    }
}

struct Buffered {
    data: Vec<u8>,
    _lease: Lease,
}

impl AsRef<[u8]> for Buffered {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

pub(super) enum ReadError<E> {
    TooLarge,
    Capacity,
    Read(E),
}

pub(super) async fn collect<E>(
    mut chunks: impl Stream<Item = Result<Bytes, E>> + Unpin,
    max_bytes: usize,
    budget: usize,
) -> Result<(Vec<u8>, Lease), ReadError<E>> {
    let mut bytes = Vec::new();
    let mut lease = Lease::default();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.map_err(ReadError::Read)?;
        let size = bytes.len().saturating_add(chunk.len());
        if size > max_bytes {
            return Err(ReadError::TooLarge);
        }
        lease.cover(size, budget).map_err(|_| ReadError::Capacity)?;
        bytes.extend_from_slice(&chunk);
    }
    Ok((bytes, lease))
}

pub(super) async fn upstream_body(
    resp: reqwest::Response,
    cfg: &ServerConfig,
) -> Result<(Vec<u8>, Lease), ProxyError> {
    let failure = resp.status().as_u16() >= 400;
    if resp
        .content_length()
        .is_some_and(|n| n > cfg.max_response_bytes as u64)
    {
        return if failure {
            Ok(Default::default())
        } else {
            Err(ProxyError::ResponseTooLarge)
        };
    }
    let body = collect(
        resp.bytes_stream(),
        cfg.max_response_bytes,
        cfg.max_buffered_bytes,
    )
    .await
    .map_err(|err| match err {
        ReadError::TooLarge => ProxyError::ResponseTooLarge,
        ReadError::Capacity => ProxyError::Capacity,
        ReadError::Read(e) if e.is_timeout() => ProxyError::Timeout(e.to_string()),
        ReadError::Read(e) => ProxyError::Network(e.to_string()),
    });
    if failure
        && matches!(
            body,
            Err(ProxyError::Capacity | ProxyError::ResponseTooLarge)
        )
    {
        return Ok(Default::default());
    }
    body
}
