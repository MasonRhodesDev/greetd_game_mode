use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, Context, Result};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use p256::ecdsa::{signature::Signer, Signature, SigningKey};
use p256::SecretKey;
use serde::Deserialize;
use serde_json::json;
use url::Url;

const TOKEN_LIFETIME: Duration = Duration::from_secs(12 * 60 * 60);

#[derive(Deserialize)]
pub struct Subscription {
    pub endpoint: Url,
    keys: SubscriptionKeys,
}

#[derive(Deserialize)]
struct SubscriptionKeys {
    p256dh: String,
    auth: String,
}

impl Subscription {
    pub fn encrypt(&self, payload: &[u8]) -> Result<Vec<u8>> {
        let public_key = decode(&self.keys.p256dh).context("subscription p256dh")?;
        let auth_secret = decode(&self.keys.auth).context("subscription auth")?;
        ece::encrypt(&public_key, &auth_secret, payload).map_err(|e| anyhow!("encrypt: {e}"))
    }

    pub fn authorization(&self, vapid: &SecretKey, contact: &str) -> Result<String> {
        let expires = SystemTime::now().duration_since(UNIX_EPOCH)? + TOKEN_LIFETIME;
        let header = json!({ "typ": "JWT", "alg": "ES256" });
        let claims = json!({
            "aud": self.endpoint.origin().ascii_serialization(),
            "exp": expires.as_secs(),
            "sub": contact,
        });
        let signed = format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(header.to_string()),
            URL_SAFE_NO_PAD.encode(claims.to_string())
        );
        let signature: Signature = SigningKey::from(vapid).sign(signed.as_bytes());
        Ok(format!(
            "vapid t={signed}.{}, k={}",
            URL_SAFE_NO_PAD.encode(signature.to_bytes()),
            public_key_b64u(vapid)
        ))
    }
}

pub fn public_key_b64u(vapid: &SecretKey) -> String {
    URL_SAFE_NO_PAD.encode(vapid.public_key().to_sec1_bytes())
}

fn decode(text: &str) -> Result<Vec<u8>, base64::DecodeError> {
    URL_SAFE_NO_PAD.decode(text.trim_end_matches('='))
}

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::{signature::Verifier, VerifyingKey};
    use p256::elliptic_curve::Generate;
    use serde_json::Value;

    fn subscription(p256dh: &str, auth: &str) -> Subscription {
        serde_json::from_value(json!({
            "endpoint": "https://push.example/send/abc",
            "expirationTime": null,
            "keys": { "p256dh": p256dh, "auth": auth },
        }))
        .unwrap()
    }

    #[test]
    fn subscriber_can_decrypt_the_payload() {
        let (keypair, auth) = ece::generate_keypair_and_auth_secret().unwrap();
        let p256dh = URL_SAFE_NO_PAD.encode(keypair.pub_as_raw().unwrap());
        for padding in ["", "=="] {
            let auth_text = URL_SAFE_NO_PAD.encode(auth) + padding;
            let body = subscription(&p256dh, &auth_text)
                .encrypt(b"approve?")
                .unwrap();
            let plain = ece::decrypt(&keypair.raw_components().unwrap(), &auth, &body).unwrap();
            assert_eq!(plain, b"approve?");
        }
    }

    #[test]
    fn invalid_subscription_keys_are_an_error() {
        assert!(subscription("AAAA", "AAAA").encrypt(b"x").is_err());
        assert!(subscription("not base64!", "AAAA").encrypt(b"x").is_err());
    }

    #[test]
    fn push_service_can_verify_the_authorization() {
        let vapid = SecretKey::generate();
        let value = subscription("", "")
            .authorization(&vapid, "mailto:owner@example.com")
            .unwrap();
        let (token, key) = value
            .strip_prefix("vapid t=")
            .unwrap()
            .split_once(", k=")
            .unwrap();
        let (signed, signature) = token.rsplit_once('.').unwrap();
        let (header, claims) = signed.split_once('.').unwrap();

        let verifying_key = VerifyingKey::from_sec1_bytes(&decode(key).unwrap()).unwrap();
        let signature = Signature::from_slice(&decode(signature).unwrap()).unwrap();
        verifying_key.verify(signed.as_bytes(), &signature).unwrap();

        let header: Value = serde_json::from_slice(&decode(header).unwrap()).unwrap();
        assert_eq!(header["alg"], "ES256");
        let claims: Value = serde_json::from_slice(&decode(claims).unwrap()).unwrap();
        assert_eq!(claims["aud"], "https://push.example");
        assert_eq!(claims["sub"], "mailto:owner@example.com");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let remaining = claims["exp"].as_u64().unwrap() - now;
        assert!((11 * 3600..=12 * 3600).contains(&remaining));
    }
}
