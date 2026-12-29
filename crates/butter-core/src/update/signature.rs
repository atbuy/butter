//! Checks that a release was signed with one of Butter's own keys.
//!
//! The signature is the one `ssh-keygen -Y sign` makes (OpenSSH's
//! `PROTOCOL.sshsig`), with an Ed25519 key. Its namespace names the release,
//! so an old release's signature doesn't fit a new one.

use aws_lc_rs::signature::{ED25519, UnparsedPublicKey};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use sha2::{Digest as _, Sha256, Sha512};

const ALGORITHM: &[u8] = b"ssh-ed25519";
const MAGIC: &[u8] = b"SSHSIG";

/// A key releases are signed with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseKey(Vec<u8>);

impl ReleaseKey {
    /// The keys of an OpenSSH `allowed_signers` file, one on each line. Other
    /// lines are passed over.
    pub fn read_all(text: &str) -> Vec<Self> {
        text.lines()
            .filter_map(|line| {
                let mut words = line.split_whitespace();
                if line.trim_start().starts_with('#') || !words.any(|w| w == "ssh-ed25519") {
                    return None;
                }
                let blob = STANDARD.decode(words.next()?).ok()?;
                public_key(&blob).map(|key| Self(key.to_vec()))
            })
            .collect()
    }
}

/// Checks that `signature` is one of `keys`' for `message` in `namespace`.
///
/// # Errors
///
/// Says why it isn't, to go after "because".
pub fn verify(
    keys: &[ReleaseKey],
    namespace: &str,
    message: &[u8],
    signature: &str,
) -> Result<(), &'static str> {
    const BROKEN: &str = "its signature can't be read";
    let blob = unwrap(signature).ok_or(BROKEN)?;
    let mut rest = blob.strip_prefix(MAGIC).ok_or(BROKEN)?;
    if rest.split_off(..4) != Some([0, 0, 0, 1].as_slice()) {
        return Err(BROKEN);
    }
    let mut next = || string(&mut rest).ok_or(BROKEN);
    let signer = next()?;
    let signed_namespace = next()?;
    let reserved = next()?;
    let hash = next()?;
    let signature = next()?;
    if !rest.is_empty() {
        return Err(BROKEN);
    }

    let signer = public_key(signer).ok_or(BROKEN)?;
    if !keys.iter().any(|key| key.0 == signer) {
        return Err("it is signed with a key this Butter doesn't know");
    }
    if signed_namespace != namespace.as_bytes() {
        return Err("its signature is for another version");
    }
    let digest = match hash {
        b"sha512" => Sha512::digest(message).to_vec(),
        b"sha256" => Sha256::digest(message).to_vec(),
        _ => return Err(BROKEN),
    };
    let mut content = MAGIC.to_vec();
    for part in [signed_namespace, reserved, hash, &digest] {
        let length = u32::try_from(part.len()).map_err(|_| BROKEN)?;
        content.extend_from_slice(&length.to_be_bytes());
        content.extend_from_slice(part);
    }
    let mut signature = signature;
    if string(&mut signature) != Some(ALGORITHM) {
        return Err(BROKEN);
    }
    let signature = string(&mut signature).ok_or(BROKEN)?;
    UnparsedPublicKey::new(&ED25519, signer)
        .verify(&content, signature)
        .map_err(|_| "its signature doesn't fit")
}

/// The bytes between the BEGIN and END lines.
fn unwrap(text: &str) -> Option<Vec<u8>> {
    let body = text
        .trim()
        .strip_prefix("-----BEGIN SSH SIGNATURE-----")?
        .strip_suffix("-----END SSH SIGNATURE-----")?;
    let body: String = body.split_ascii_whitespace().collect();
    STANDARD.decode(body).ok()
}

/// The 32 bytes of an Ed25519 key, from OpenSSH's form of it.
fn public_key(mut blob: &[u8]) -> Option<&[u8]> {
    let algorithm = string(&mut blob)?;
    let key = string(&mut blob)?;
    (algorithm == ALGORITHM && key.len() == 32 && blob.is_empty()).then_some(key)
}

/// Takes a string off the front: its length in four bytes, then itself.
fn string<'a>(data: &mut &'a [u8]) -> Option<&'a [u8]> {
    let length = u32::from_be_bytes(data.split_off(..4)?.try_into().ok()?);
    data.split_off(..usize::try_from(length).ok()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Made with `ssh-keygen -Y sign -n butter-v0.3.0`.
    const KEY: &str = "butter ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIF8lbBgMi60KygnKNjxYGg73uv1xRNXhLGotP2GbQGLn test";
    const OTHER_KEY: &str = "# Another key\nbutter ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAINRgpJ2vc41tC6igIgxy7W/v7Oz9dC4xzCDqNLv3FSda other";
    const MESSAGE: &[u8] = b"butter\n";
    const SIGNATURE: &str = "-----BEGIN SSH SIGNATURE-----
U1NIU0lHAAAAAQAAADMAAAALc3NoLWVkMjU1MTkAAAAgXyVsGAyLrQrKCco2PFgaDve6/X
FE1eEsai0/YZtAYucAAAANYnV0dGVyLXYwLjMuMAAAAAAAAAAGc2hhNTEyAAAAUwAAAAtz
c2gtZWQyNTUxOQAAAEB78DNoABmBTHT96WXvb7M1nOWa+q8snieantONaUDzJcZpF0hTLQ
TOEh6rftD2e/xDxE8zuAn1tMoprzfyvAAD
-----END SSH SIGNATURE-----
";

    #[test]
    fn a_real_signature_fits_only_what_was_signed() {
        let keys = ReleaseKey::read_all(KEY);
        assert_eq!(keys.len(), 1);
        assert_eq!(verify(&keys, "butter-v0.3.0", MESSAGE, SIGNATURE), Ok(()));
        assert_eq!(
            verify(&keys, "butter-v0.4.0", MESSAGE, SIGNATURE),
            Err("its signature is for another version")
        );
        assert_eq!(
            verify(&keys, "butter-v0.3.0", b"other", SIGNATURE),
            Err("its signature doesn't fit")
        );
        let other = ReleaseKey::read_all(OTHER_KEY);
        assert_eq!(
            verify(&other, "butter-v0.3.0", MESSAGE, SIGNATURE),
            Err("it is signed with a key this Butter doesn't know")
        );
        assert!(verify(&[], "butter-v0.3.0", MESSAGE, SIGNATURE).is_err());
        let both = [other, keys].concat();
        assert_eq!(verify(&both, "butter-v0.3.0", MESSAGE, SIGNATURE), Ok(()));
    }

    #[test]
    fn a_signature_changed_anywhere_is_refused() {
        let keys = ReleaseKey::read_all(KEY);
        let blob = unwrap(SIGNATURE).unwrap();
        let wrap = |blob: &[u8]| {
            format!(
                "-----BEGIN SSH SIGNATURE-----\n{}\n-----END SSH SIGNATURE-----\n",
                STANDARD.encode(blob)
            )
        };
        assert_eq!(
            verify(&keys, "butter-v0.3.0", MESSAGE, &wrap(&blob)),
            Ok(())
        );
        for at in 0..blob.len() {
            let mut changed = blob.clone();
            changed[at] ^= 1;
            let result = verify(&keys, "butter-v0.3.0", MESSAGE, &wrap(&changed));
            assert!(result.is_err(), "byte {at}");
            assert!(verify(&keys, "butter-v0.3.0", MESSAGE, &wrap(&blob[..at])).is_err());
        }
        for text in ["", "-----BEGIN SSH SIGNATURE-----", "signature"] {
            assert!(verify(&keys, "butter-v0.3.0", MESSAGE, text).is_err());
        }
    }

    #[test]
    fn only_whole_ed25519_keys_are_read() {
        let text = "# keys\nssh-rsa AAAA\nssh-ed25519 AAAA short\n\nssh-ed25519 !!!\n";
        assert_eq!(ReleaseKey::read_all(text), []);
    }
}
