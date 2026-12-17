use super::*;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

// Offline OpenSSL test vector. No private key or live credentials.
const MODULUS: &str = "0JMqrKQHLlQAvGxq-K7JVH4oYS-Nw7vgbuzq3xLusrbDQC2gorB0YUtEhgibPD5VnO-vcMuxv-UHxGmuj5Wursy0JTf1ZO_o_MsB48SAl83pHsKZUvzvX5mHDQDVlzjb_yWNhbBj5FyEjYXDLm-Z3Hmbj7LU-wRtAgZHb3HVcPj69VuQMYK65nDCIfvniuiLWJgixyz6IUlzpmG8ekiWH9aQz8eomsWVTOBvBfBq2bWKREh16H7ptZZ_ismXymMGJV7-uZ9y-eS2WgmIUHV7sIWNmPhz797oY-7tUEHEnIkzhOCrcc4HmXhVTQslgRZj4HwZw7ADXoe6CJW5qPO7xw";
const SIGNATURE: &str = "i2Go7_mmLpWqqlwaXmDHqQB4IchPZaxQYsxnDMQlxwP4IHiOBbxC-bEAAbANhhfAi_h5l13Wj_V9WPaEXqqQpaVe4Y8fPVv9rtGFcgTNkKCpfeE1LyGPe3ccosUQC4rFGvI55jFKH_OnTLF6TjLZy0GIlS3RBSBXiOniAuwCsW4TaVtHNfs729px2VX6yJcNVeRpJDPVp3H7C0e7tmK215iLCGZRudR0FtLFxBVOVkVb2YfYS3rJQWjM9hidkip2TcV-xCU-czxgs8LjUP7F7m4JOgp6iLI__4oCjC8Lwm4nwBlQoNkpv_YBoQbeDqGLLXnYq0JWVn3aJs2lbdXfGg";
fn token(signature: &str) -> String {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"RS256","kid":"local-unit-test"}"#);
    let claims = URL_SAFE_NO_PAD.encode(br#"{"iss":"https://auth.openai.com","aud":["test-client"],"nonce":"test-nonce","sub":"test-account","exp":4102444800}"#);
    format!("{header}.{claims}.{signature}")
}
fn jwks(kid: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({"keys":[{"kid":kid,"kty":"RSA","alg":"RS256","use":"sig","n":MODULUS,"e":"AQAB"}]})).unwrap()
}

#[tokio::test]
async fn verify_signature_and_rotate_cached_keys() {
    let dir = std::env::temp_dir().join(super::super::random_token());
    std::fs::create_dir(&dir).unwrap();
    let cache = dir.join("chatgpt-jwks.cache");
    let signed = token(SIGNATURE);
    let fetch = || async { Ok(jwks("local-unit-test")) };
    assert!(verify_with(&cache, &token("sig"), fetch()).await.is_err());
    assert!(!cache.exists());
    assert!(
        verify_with(&cache, &signed, async { Ok(jwks("other")) })
            .await
            .is_err()
    );
    std::fs::write(&cache, jwks("previous")).unwrap();
    verify_with(&cache, &signed, fetch()).await.unwrap();
    assert_eq!(
        verify(&dir, &signed, "test-nonce", "test-client")
            .await
            .unwrap(),
        "test-account"
    );
    assert!(verify(&dir, &signed, "wrong", "test-client").await.is_err());
    assert!(verify(&dir, &signed, "test-nonce", "wrong").await.is_err());
    let invalid = token(&format!("A{}", &SIGNATURE[1..]));
    assert!(verify_with(&cache, &invalid, fetch()).await.is_err());
    std::fs::File::options()
        .write(true)
        .open(&cache)
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH)
        .unwrap();
    assert!(
        verify_with(&cache, &signed, async { Err("offline") })
            .await
            .is_err()
    );
    std::fs::remove_dir_all(dir).unwrap();
}

#[tokio::test]
async fn disallowed_algorithm_is_rejected_before_fetch() {
    let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"none"}"#);
    let result = verify_with(Path::new("unused"), &format!("{header}.e30."), async {
        panic!("unexpected key fetch")
    })
    .await;
    assert!(result.is_err());
}
