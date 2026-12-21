//! Reading PKCS#12 (`.p12`, `.pfx`) files: the certificates and the private
//! key inside, after checking the password against the file's MAC.
//!
//! Both kinds in use are read: files protected with PBES2 (AES, as OpenSSL
//! 3 and current Windows make them) and with the older PKCS#12 schemes
//! (3DES and RC2, as OpenSSL 1 and older Windows and Java made them).
//! Files protected with a public key, or signed rather than given a MAC, are
//! rare and refused.
//!
//! The format is RFC 7292.

use der::asn1::{AnyRef, ObjectIdentifier, OctetStringRef};
use der::{Decode as _, Encode as _, Sequence};
use pkcs8::spki::AlgorithmIdentifierRef;

use super::IdentityError;

const DATA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.7.1");
const ENCRYPTED_DATA: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.7.6");
const KEY_BAG: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.12.10.1.1");
const SHROUDED_KEY_BAG: ObjectIdentifier =
    ObjectIdentifier::new_unwrap("1.2.840.113549.1.12.10.1.2");
const CERT_BAG: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.12.10.1.3");
const X509_CERTIFICATE: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.9.22.1");
const PBES2: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.5.13");
const PBE_SHA1_RC2_128: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.12.1.5");
const PBE_SHA1_RC2_40: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.12.1.6");
const PBE_SHA1_3DES: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.12.1.3");
const PBE_SHA1_2DES: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.2.840.113549.1.12.1.4");
const SHA1: ObjectIdentifier = ObjectIdentifier::new_unwrap("1.3.14.3.2.26");
const SHA224: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.2.4");
const SHA256: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.2.1");
const SHA384: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.2.2");
const SHA512: ObjectIdentifier = ObjectIdentifier::new_unwrap("2.16.840.1.101.3.4.2.3");

#[derive(Sequence)]
struct Pfx<'a> {
    version: u8,
    auth_safe: ContentInfo<'a>,
    mac_data: Option<MacData<'a>>,
}

#[derive(Sequence)]
struct ContentInfo<'a> {
    content_type: ObjectIdentifier,
    #[asn1(context_specific = "0", tag_mode = "EXPLICIT", optional = "true")]
    content: Option<AnyRef<'a>>,
}

#[derive(Sequence)]
struct MacData<'a> {
    mac: DigestInfo<'a>,
    salt: &'a OctetStringRef,
    #[asn1(default = "one")]
    iterations: u32,
}

fn one() -> u32 {
    1
}

#[derive(Sequence)]
struct DigestInfo<'a> {
    algorithm: AlgorithmIdentifierRef<'a>,
    digest: &'a OctetStringRef,
}

#[derive(Sequence)]
struct EncryptedData<'a> {
    version: u8,
    content: EncryptedContentInfo<'a>,
}

#[derive(Sequence)]
struct EncryptedContentInfo<'a> {
    content_type: ObjectIdentifier,
    algorithm: AlgorithmIdentifierRef<'a>,
    #[asn1(context_specific = "0", tag_mode = "IMPLICIT", optional = "true")]
    encrypted: Option<&'a OctetStringRef>,
}

#[derive(Sequence)]
struct SafeBag<'a> {
    bag_id: ObjectIdentifier,
    #[asn1(context_specific = "0", tag_mode = "EXPLICIT")]
    value: AnyRef<'a>,
    attributes: Option<AnyRef<'a>>,
}

#[derive(Sequence)]
struct CertBag<'a> {
    cert_id: ObjectIdentifier,
    #[asn1(context_specific = "0", tag_mode = "EXPLICIT")]
    value: &'a OctetStringRef,
}

#[derive(Sequence)]
struct EncryptedKey<'a> {
    algorithm: AlgorithmIdentifierRef<'a>,
    data: &'a OctetStringRef,
}

#[derive(Sequence)]
struct PbeParams<'a> {
    salt: &'a OctetStringRef,
    iterations: u32,
}

/// What a PKCS#12 file holds: certificates in DER form, and PKCS#8 keys.
#[derive(Debug, Default)]
pub(crate) struct Contents {
    pub certificates: Vec<Vec<u8>>,
    pub keys: Vec<Vec<u8>>,
}

/// The file's password, in the two forms its schemes use.
struct Password {
    /// UTF-8, for PBES2.
    text: Vec<u8>,
    /// UTF-16 big-endian, ending in a zero character, for the PKCS#12
    /// schemes and the MAC. Empty for no password at all, which some tools
    /// write in place of an empty one.
    bmp: Vec<u8>,
}

impl Password {
    fn new(text: &str) -> Self {
        let mut bmp: Vec<u8> = text.encode_utf16().flat_map(u16::to_be_bytes).collect();
        bmp.extend([0, 0]);
        Self {
            text: text.as_bytes().to_vec(),
            bmp,
        }
    }

    fn none() -> Self {
        Self {
            text: Vec::new(),
            bmp: Vec::new(),
        }
    }
}

fn not_pkcs12() -> IdentityError {
    IdentityError::Invalid("it isn't a certificate, a key or a PKCS#12 file".to_owned())
}

fn unsupported(what: &str) -> IdentityError {
    IdentityError::Invalid(format!(
        "the file is protected in a way Butter can't open ({what})"
    ))
}

fn damaged() -> IdentityError {
    IdentityError::Invalid("the file is damaged".to_owned())
}

/// The certificates and keys in `data`, opened with `password`, or an
/// empty password when there is none.
pub(crate) fn read(data: &[u8], password: Option<&str>) -> Result<Contents, IdentityError> {
    let pfx = Pfx::from_der(data).map_err(|_| not_pkcs12())?;
    if pfx.auth_safe.content_type != DATA {
        return Err(unsupported("a signature instead of a password"));
    }
    let safe = octets(pfx.auth_safe.content.as_ref())?;
    let wrong = if password.is_some() {
        IdentityError::WrongPassword
    } else {
        IdentityError::NeedsPassword
    };
    // An empty password is written two ways: try both.
    let candidates = match password {
        Some(text) => vec![Password::new(text)],
        None => vec![Password::new(""), Password::none()],
    };
    let password = match &pfx.mac_data {
        Some(mac) => {
            let mut matching = None;
            for candidate in candidates {
                if verify_mac(mac, safe, &candidate.bmp)? {
                    matching = Some(candidate);
                    break;
                }
            }
            matching.ok_or(wrong.clone())?
        }
        None => candidates.into_iter().next().unwrap_or_else(Password::none),
    };

    let mut contents = Contents::default();
    let infos = Vec::<ContentInfo<'_>>::from_der(safe).map_err(|_| damaged())?;
    for info in infos {
        let bags = if info.content_type == DATA {
            octets(info.content.as_ref())?.to_vec()
        } else if info.content_type == ENCRYPTED_DATA {
            let any = info.content.ok_or_else(damaged)?;
            let encrypted: EncryptedData<'_> = any.decode_as().map_err(|_| damaged())?;
            let Some(data) = encrypted.content.encrypted else {
                continue;
            };
            decrypt(&encrypted.content.algorithm, data.as_bytes(), &password)
                .map_err(|err| failed(err, &wrong))?
        } else {
            return Err(unsupported("a public key instead of a password"));
        };
        read_bags(&bags, &password, &wrong, &mut contents)?;
    }
    Ok(contents)
}

/// A decryption that failed: without a MAC, the password is the likely
/// reason.
fn failed(err: IdentityError, wrong: &IdentityError) -> IdentityError {
    match err {
        IdentityError::WrongPassword => wrong.clone(),
        other => other,
    }
}

fn read_bags(
    bags: &[u8],
    password: &Password,
    wrong: &IdentityError,
    contents: &mut Contents,
) -> Result<(), IdentityError> {
    for bag in Vec::<SafeBag<'_>>::from_der(bags).map_err(|_| damaged())? {
        if bag.bag_id == CERT_BAG {
            let cert: CertBag<'_> = bag.value.decode_as().map_err(|_| damaged())?;
            if cert.cert_id == X509_CERTIFICATE {
                contents.certificates.push(cert.value.as_bytes().to_vec());
            }
        } else if bag.bag_id == SHROUDED_KEY_BAG {
            let key: EncryptedKey<'_> = bag.value.decode_as().map_err(|_| damaged())?;
            let key = decrypt(&key.algorithm, key.data.as_bytes(), password)
                .map_err(|err| failed(err, wrong))?;
            contents.keys.push(key);
        } else if bag.bag_id == KEY_BAG {
            contents
                .keys
                .push(bag.value.to_der().map_err(|_| damaged())?);
        }
    }
    Ok(())
}

/// The bytes of a `Data` content.
fn octets<'a>(content: Option<&AnyRef<'a>>) -> Result<&'a [u8], IdentityError> {
    let any = content.ok_or_else(damaged)?;
    let octets: &'a OctetStringRef = any.decode_as().map_err(|_| damaged())?;
    Ok(octets.as_bytes())
}

/// Whether the file's MAC matches with `password` (in BMP form).
fn verify_mac(mac: &MacData<'_>, data: &[u8], password: &[u8]) -> Result<bool, IdentityError> {
    let algorithm = mac.mac.algorithm.oid;
    let hash =
        Hash::of(algorithm).ok_or_else(|| unsupported(&format!("a MAC with {algorithm}")))?;
    let key = kdf(
        hash,
        password,
        mac.salt.as_bytes(),
        3,
        mac.iterations,
        hash.output_len(),
    );
    Ok(hash.hmac(&key, data) == mac.mac.digest.as_bytes())
}

/// Decrypts `data`, protected by the scheme `algorithm` names.
/// [`IdentityError::WrongPassword`] stands for any failure to decrypt.
fn decrypt(
    algorithm: &AlgorithmIdentifierRef<'_>,
    data: &[u8],
    password: &Password,
) -> Result<Vec<u8>, IdentityError> {
    use cbc::cipher::block_padding::Pkcs7;
    use cbc::cipher::{BlockModeDecrypt as _, InnerIvInit as _, KeyIvInit as _};

    if algorithm.oid == PBES2 {
        let scheme = pkcs8::pkcs5::EncryptionScheme::try_from(*algorithm)
            .map_err(|_| unsupported("an unknown cipher"))?;
        return scheme
            .decrypt(&password.text, data)
            .map_err(|_| IdentityError::WrongPassword);
    }
    let (key_len, rc2_bits) = match algorithm.oid {
        PBE_SHA1_3DES => (24, None),
        PBE_SHA1_2DES => (16, None),
        PBE_SHA1_RC2_128 => (16, Some(128)),
        PBE_SHA1_RC2_40 => (5, Some(40)),
        other => return Err(unsupported(&other.to_string())),
    };
    let params: PbeParams<'_> = algorithm
        .parameters
        .ok_or_else(damaged)?
        .decode_as()
        .map_err(|_| damaged())?;
    let salt = params.salt.as_bytes();
    let key = kdf(
        Hash::Sha1,
        &password.bmp,
        salt,
        1,
        params.iterations,
        key_len,
    );
    let iv = kdf(Hash::Sha1, &password.bmp, salt, 2, params.iterations, 8);
    let decrypted = match (key_len, rc2_bits) {
        (24, None) => cbc::Decryptor::<des::TdesEde3>::new_from_slices(&key, &iv)
            .map_err(|_| damaged())?
            .decrypt_padded_vec::<Pkcs7>(data),
        (_, None) => cbc::Decryptor::<des::TdesEde2>::new_from_slices(&key, &iv)
            .map_err(|_| damaged())?
            .decrypt_padded_vec::<Pkcs7>(data),
        (_, Some(bits)) => {
            let cipher = rc2::Rc2::new_with_eff_key_len(&key, bits);
            cbc::Decryptor::<rc2::Rc2>::inner_iv_slice_init(cipher, &iv)
                .map_err(|_| damaged())?
                .decrypt_padded_vec::<Pkcs7>(data)
        }
    };
    decrypted.map_err(|_| IdentityError::WrongPassword)
}

/// The digests PKCS#12 files use, for the MAC and the key derivation.
#[derive(Clone, Copy)]
enum Hash {
    Sha1,
    Sha224,
    Sha256,
    Sha384,
    Sha512,
}

impl Hash {
    fn of(oid: ObjectIdentifier) -> Option<Self> {
        Some(match oid {
            SHA1 => Hash::Sha1,
            SHA224 => Hash::Sha224,
            SHA256 => Hash::Sha256,
            SHA384 => Hash::Sha384,
            SHA512 => Hash::Sha512,
            _ => return None,
        })
    }

    fn block_len(self) -> usize {
        match self {
            Hash::Sha1 | Hash::Sha224 | Hash::Sha256 => 64,
            Hash::Sha384 | Hash::Sha512 => 128,
        }
    }

    fn output_len(self) -> usize {
        match self {
            Hash::Sha1 => 20,
            Hash::Sha224 => 28,
            Hash::Sha256 => 32,
            Hash::Sha384 => 48,
            Hash::Sha512 => 64,
        }
    }

    fn digest(self, parts: &[&[u8]]) -> Vec<u8> {
        fn run<D: sha2::Digest>(parts: &[&[u8]]) -> Vec<u8> {
            let mut digest = D::new();
            for part in parts {
                digest.update(part);
            }
            digest.finalize().to_vec()
        }
        match self {
            Hash::Sha1 => run::<sha1::Sha1>(parts),
            Hash::Sha224 => run::<sha2::Sha224>(parts),
            Hash::Sha256 => run::<sha2::Sha256>(parts),
            Hash::Sha384 => run::<sha2::Sha384>(parts),
            Hash::Sha512 => run::<sha2::Sha512>(parts),
        }
    }

    fn hmac(self, key: &[u8], data: &[u8]) -> Vec<u8> {
        use hmac::{KeyInit as _, Mac as _, SimpleHmac};

        fn run<D>(key: &[u8], data: &[u8]) -> Vec<u8>
        where
            D: sha2::Digest + hmac::digest::common::BlockSizeUser,
        {
            let mut mac = SimpleHmac::<D>::new_from_slice(key).expect("HMAC takes any key");
            mac.update(data);
            mac.finalize().into_bytes().to_vec()
        }
        match self {
            Hash::Sha1 => run::<sha1::Sha1>(key, data),
            Hash::Sha224 => run::<sha2::Sha224>(key, data),
            Hash::Sha256 => run::<sha2::Sha256>(key, data),
            Hash::Sha384 => run::<sha2::Sha384>(key, data),
            Hash::Sha512 => run::<sha2::Sha512>(key, data),
        }
    }
}

/// The PKCS#12 key derivation (RFC 7292, appendix B.2): `len` bytes for
/// `purpose` (1 a key, 2 an IV, 3 a MAC key).
fn kdf(
    hash: Hash,
    password: &[u8],
    salt: &[u8],
    purpose: u8,
    iterations: u32,
    len: usize,
) -> Vec<u8> {
    let v = hash.block_len();
    let fill = |bytes: &[u8]| -> Vec<u8> {
        if bytes.is_empty() {
            return Vec::new();
        }
        let size = v * bytes.len().div_ceil(v);
        bytes.iter().copied().cycle().take(size).collect()
    };
    let diversifier = vec![purpose; v];
    let mut input = fill(salt);
    input.extend(fill(password));
    let mut out = Vec::with_capacity(len + hash.output_len());
    loop {
        let mut a = hash.digest(&[&diversifier, &input]);
        for _ in 1..iterations.max(1) {
            a = hash.digest(&[&a]);
        }
        out.extend_from_slice(&a);
        if out.len() >= len {
            out.truncate(len);
            return out;
        }
        // Each block of the input becomes (block + B + 1) mod 2^(8v).
        let b: Vec<u8> = a.iter().copied().cycle().take(v).collect();
        for block in input.chunks_mut(v) {
            let mut carry = 1u16;
            for (byte, add) in block.iter_mut().zip(&b).rev() {
                let sum = u16::from(*byte) + u16::from(*add) + carry;
                *byte = (sum & 0xff) as u8;
                carry = sum >> 8;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn the_key_derivation_matches_openssl() {
        // The pkcs12 crate's vectors, checked against OpenSSL's
        // `PKCS12_key_gen_utf8`.
        let password = Password::new("ge@äheim");
        let salt = [1, 2, 3, 4, 5, 6, 7, 8];
        let derive = |purpose, len| kdf(Hash::Sha256, &password.bmp, &salt, purpose, 100, len);
        assert_eq!(
            derive(1, 32),
            hex("fae4d4957a3cc781e1180b9d4fb79c1e0c8579b746a3177e5b0768a3118bf863")
        );
        assert_eq!(
            derive(2, 32),
            hex("e5ff813bc6547de5155b14d2fada85b3201a977349db6e26ccc998d9e8f83d6c")
        );
        assert_eq!(
            derive(3, 20),
            hex("136355ed9434516682534f46d63956db5ff06b84")
        );
    }
}
