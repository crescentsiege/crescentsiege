//! The loopback realm's self-signed certificate and its public-key pin (the realm file's
//! `tls_pins`: base64 SHA-256 of the certificate's SubjectPublicKeyInfo).

use base64::Engine as _;
use rcgen::{CertificateParams, DnType, KeyPair, PKCS_ECDSA_P256_SHA256, PublicKeyData as _};
use time::{Duration, OffsetDateTime};

#[derive(Debug)]
pub struct Identity {
    pub cert_pem: String,
    pub key_pem: String,
    pub pin: String,
}

/// An ECDSA P-256 certificate for `127.0.0.1`, valid for seven days.
pub fn loopback() -> Result<Identity, rcgen::Error> {
    let mut params = CertificateParams::new(vec!["127.0.0.1".to_owned()])?;
    params.distinguished_name.push(DnType::CommonName, "127.0.0.1");
    let now = OffsetDateTime::now_utc();
    params.not_before = now - Duration::minutes(5);
    params.not_after = now + Duration::days(7);
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)?;
    let cert = params.self_signed(&key)?;
    Ok(Identity {
        cert_pem: cert.pem(),
        key_pem: key.serialize_pem(),
        pin: pin(&key.subject_public_key_info()),
    })
}

fn pin(spki: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(ring::digest::digest(&ring::digest::SHA256, spki))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tst_046_pin_is_the_hash_of_the_certificates_public_key() {
        let identity = loopback().unwrap();
        assert!(identity.cert_pem.starts_with("-----BEGIN CERTIFICATE-----"));
        assert!(identity.key_pem.contains("PRIVATE KEY"));
        let der = base64::engine::general_purpose::STANDARD
            .decode(
                identity
                    .cert_pem
                    .lines()
                    .filter(|line| !line.starts_with("-----"))
                    .collect::<String>(),
            )
            .unwrap();
        let key = KeyPair::from_pem(&identity.key_pem).unwrap();
        let spki = key.subject_public_key_info();
        // The certificate carries this public key, and the pin is its SHA-256.
        assert!(der.windows(spki.len()).any(|window| window == spki.as_slice()));
        let digest = base64::engine::general_purpose::STANDARD
            .decode(&identity.pin)
            .unwrap();
        assert_eq!(
            digest,
            ring::digest::digest(&ring::digest::SHA256, &spki).as_ref()
        );
        // The realm file accepts it.
        let realm = format!(
            "id = \"playtest\"\nname = \"P\"\ncontent_url = \"http://127.0.0.1\"\ncontent_keys = []\n\
             channel = \"live\"\ntls_pins = [\"{}\"]\n[login]\nhost = \"127.0.0.1\"\nport = 1\n",
            identity.pin
        );
        let parsed = cs_pack_core::Realm::parse(realm.as_bytes(), true).unwrap();
        assert_eq!(parsed.tls_pins()[0].as_slice(), digest.as_slice());
    }
}
