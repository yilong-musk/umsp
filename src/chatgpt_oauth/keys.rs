use std::path::Path;
use std::time::Duration;

use jsonwebtoken::{Algorithm, DecodingKey, Validation, decode, decode_header};
use serde_json::Value;

const JWKS_URL: &str = "https://auth.openai.com/.well-known/jwks.json";
const CACHE_TTL: Duration = Duration::from_secs(3600);
const MAX_BYTES: usize = 256 * 1024;

type Check<T> = Result<T, &'static str>;

async fn download() -> Check<Vec<u8>> {
    let mut response = crate::upstream::build_login_client()
        .map_err(|_| "cannot initialize issuer client")?
        .get(JWKS_URL)
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .map_err(|_| "cannot fetch issuer keys")?;
    if !response.status().is_success() {
        return Err("issuer key request failed");
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| "cannot read issuer keys")?
    {
        if bytes.len() + chunk.len() > MAX_BYTES {
            return Err("issuer key set too large");
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

fn select(bytes: &[u8], kid: &str) -> Check<DecodingKey> {
    let set: Value = serde_json::from_slice(bytes).map_err(|_| "invalid issuer key set")?;
    let mut keys = set["keys"]
        .as_array()
        .ok_or("missing issuer keys")?
        .iter()
        .filter(|key| key["kid"] == kid);
    let key = keys.next().ok_or("unknown signing key")?;
    if keys.next().is_some()
        || key["kty"] != "RSA"
        || key.get("use").is_some_and(|v| v != "sig")
        || key.get("alg").is_some_and(|v| v != "RS256")
        || key.get("key_ops").is_some_and(|ops| {
            !ops.as_array()
                .is_some_and(|a| a.iter().any(|v| v == "verify"))
        })
    {
        return Err("unexpected signing key");
    }
    DecodingKey::from_rsa_components(
        key["n"].as_str().ok_or("missing modulus")?,
        key["e"].as_str().ok_or("missing exponent")?,
    )
    .map_err(|_| "invalid RSA signing key")
}

fn signed_claims(token: &str, key: &DecodingKey) -> Check<Value> {
    let mut policy = Validation::new(Algorithm::RS256);
    policy.leeway = 0;
    policy.validate_nbf = true;
    policy.set_issuer(&[super::ISSUER]);
    // Check the entire audience list in plan_claims_ok, not just membership.
    policy.validate_aud = false;
    decode::<Value>(token, key, &policy)
        .map(|data| data.claims)
        .map_err(|_| "invalid signature or token claims")
}

async fn verify_with(
    cache: &Path,
    token: &str,
    fetch: impl Future<Output = Check<Vec<u8>>>,
) -> Check<Value> {
    let header = decode_header(token).map_err(|_| "invalid id token header")?;
    if header.alg != Algorithm::RS256 {
        return Err("unexpected id token algorithm");
    }
    let kid = header
        .kid
        .filter(|id| !id.is_empty())
        .ok_or("missing key id")?;
    if let Ok(meta) = cache.metadata()
        && meta.len() <= MAX_BYTES as u64
        && let Ok(modified) = meta.modified()
        && modified.elapsed().is_ok_and(|age| age < CACHE_TTL)
        && let Ok(bytes) = std::fs::read(cache)
        && let Ok(key) = select(&bytes, &kid)
        && let Ok(claims) = signed_claims(token, &key)
    {
        return Ok(claims);
    }
    // Fetch once on expiry, an unknown kid, or rotation under the same kid.
    let bytes = fetch.await?;
    let claims = signed_claims(token, &select(&bytes, &kid)?)?;
    let _ = crate::util::atomic_write(cache, &bytes, 0o600);
    Ok(claims)
}

pub(super) async fn verify(
    dir: &Path,
    token: &str,
    nonce: &str,
    client: &str,
) -> Result<String, String> {
    let claims = verify_with(&dir.join("chatgpt-jwks.cache"), token, download()).await?;
    super::plan_claims_ok(&claims, nonce, client)
}

#[cfg(test)]
mod tests;
