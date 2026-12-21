//! NTLM (version 2 responses), as Windows servers use it over HTTP.
//!
//! Three messages on one connection: the client says it wants NTLM
//! (negotiate), the server answers with a challenge in a `401`, and the
//! client proves it knows the password (authenticate). The older version 1 and
//! LM responses are never sent: they can be cracked, and servers set up
//! today refuse them.

use std::time::{SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use hmac::{Hmac, KeyInit as _, Mac as _};
use md4::{Digest as _, Md4};
use md5::Md5;

const SIGNATURE: &[u8; 8] = b"NTLMSSP\0";

const NEGOTIATE_UNICODE: u32 = 0x0000_0001;
const NEGOTIATE_OEM: u32 = 0x0000_0002;
const REQUEST_TARGET: u32 = 0x0000_0004;
const NEGOTIATE_NTLM: u32 = 0x0000_0200;
const NEGOTIATE_ALWAYS_SIGN: u32 = 0x0000_8000;
const NEGOTIATE_EXTENDED_SESSION_SECURITY: u32 = 0x0008_0000;
const NEGOTIATE_TARGET_INFO: u32 = 0x0080_0000;
const NEGOTIATE_128: u32 = 0x2000_0000;
const NEGOTIATE_56: u32 = 0x8000_0000;

/// What the client asks for. No signing or sealing: HTTP needs neither.
const FLAGS: u32 = NEGOTIATE_UNICODE
    | NEGOTIATE_OEM
    | REQUEST_TARGET
    | NEGOTIATE_NTLM
    | NEGOTIATE_ALWAYS_SIGN
    | NEGOTIATE_EXTENDED_SESSION_SECURITY
    | NEGOTIATE_TARGET_INFO
    | NEGOTIATE_128
    | NEGOTIATE_56;

/// The `MsvAvTimestamp` entry of the server's target information.
const AV_TIMESTAMP: u16 = 7;

/// The first message, base64-encoded for the `Authorization` header.
pub fn negotiate() -> String {
    let mut message = Vec::with_capacity(32);
    message.extend_from_slice(SIGNATURE);
    message.extend_from_slice(&1u32.to_le_bytes());
    message.extend_from_slice(&FLAGS.to_le_bytes());
    // Empty domain and workstation: the server learns both from the last
    // message.
    message.extend_from_slice(&[0; 16]);
    BASE64.encode(message)
}

/// The server's challenge, from the second message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Challenge {
    flags: u32,
    nonce: [u8; 8],
    target_info: Vec<u8>,
}

impl Challenge {
    /// Reads the base64 token of a `WWW-Authenticate: NTLM <token>` header.
    ///
    /// # Errors
    ///
    /// Returns what's wrong with the token.
    pub fn parse(token: &str) -> Result<Challenge, String> {
        let bytes = BASE64
            .decode(token.trim())
            .map_err(|_| "the server's NTLM challenge is not valid base64".to_owned())?;
        let invalid = || "the server's NTLM challenge is not a valid challenge message".to_owned();
        if bytes.len() < 32 || &bytes[..8] != SIGNATURE || u32_at(&bytes, 8) != Some(2) {
            return Err(invalid());
        }
        let flags = u32_at(&bytes, 20).ok_or_else(invalid)?;
        let mut nonce = [0; 8];
        nonce.copy_from_slice(&bytes[24..32]);
        // Older servers end the message before the target information.
        let target_info = if bytes.len() >= 48 {
            field(&bytes, 40).ok_or_else(invalid)?.to_vec()
        } else {
            Vec::new()
        };
        Ok(Challenge {
            flags,
            nonce,
            target_info,
        })
    }

    /// The server's own time, when it sent it, as a Windows file time.
    fn timestamp(&self) -> Option<[u8; 8]> {
        let mut rest = self.target_info.as_slice();
        while rest.len() >= 4 {
            let id = u16::from_le_bytes([rest[0], rest[1]]);
            let len = usize::from(u16::from_le_bytes([rest[2], rest[3]]));
            let value = rest.get(4..4 + len)?;
            if id == 0 {
                return None;
            }
            if id == AV_TIMESTAMP && len == 8 {
                let mut time = [0; 8];
                time.copy_from_slice(value);
                return Some(time);
            }
            rest = &rest[4 + len..];
        }
        None
    }

    /// The last message, base64-encoded for the `Authorization` header.
    ///
    /// `username` may name its domain as `DOMAIN\user`; a domain given
    /// separately wins.
    pub fn authenticate(&self, username: &str, password: &str, domain: &str) -> String {
        let mut client_challenge = [0; 8];
        super::random_bytes(&mut client_challenge);
        self.authenticate_with(
            username,
            password,
            domain,
            client_challenge,
            file_time(SystemTime::now()),
        )
    }

    /// [`Challenge::authenticate`] with the random and time-dependent values
    /// given.
    pub fn authenticate_with(
        &self,
        username: &str,
        password: &str,
        domain: &str,
        client_challenge: [u8; 8],
        now: [u8; 8],
    ) -> String {
        let (domain, username) = match username.split_once('\\') {
            Some((from_name, user)) if domain.is_empty() => (from_name, user),
            Some((_, user)) => (domain, user),
            None => (domain, username),
        };
        let key = response_key(username, password, domain);

        let server_time = self.timestamp();
        let mut blob = Vec::with_capacity(28 + self.target_info.len() + 4);
        blob.extend_from_slice(&[1, 1, 0, 0, 0, 0, 0, 0]);
        blob.extend_from_slice(&server_time.unwrap_or(now));
        blob.extend_from_slice(&client_challenge);
        blob.extend_from_slice(&[0; 4]);
        blob.extend_from_slice(&self.target_info);
        blob.extend_from_slice(&[0; 4]);

        let mut nt = hmac_md5(&key, &[&self.nonce, &blob]).to_vec();
        nt.extend_from_slice(&blob);
        // With the server's time in hand the LMv2 response is left as zeros,
        // as Windows does.
        let lm = if server_time.is_some() {
            vec![0; 24]
        } else {
            let mut lm = hmac_md5(&key, &[&self.nonce, &client_challenge]).to_vec();
            lm.extend_from_slice(&client_challenge);
            lm
        };

        let unicode = self.flags & NEGOTIATE_UNICODE != 0;
        let text = |s: &str| {
            if unicode {
                utf16(s)
            } else {
                s.as_bytes().to_vec()
            }
        };
        let flags = (self.flags & FLAGS)
            | if unicode {
                NEGOTIATE_UNICODE
            } else {
                NEGOTIATE_OEM
            };
        let payloads = [lm, nt, text(domain), text(username), Vec::new(), Vec::new()];

        let mut message = Vec::with_capacity(64 + payloads.iter().map(Vec::len).sum::<usize>());
        message.extend_from_slice(SIGNATURE);
        message.extend_from_slice(&3u32.to_le_bytes());
        let mut offset = 64u32;
        for payload in &payloads {
            let len = u16::try_from(payload.len()).unwrap_or(u16::MAX);
            message.extend_from_slice(&len.to_le_bytes());
            message.extend_from_slice(&len.to_le_bytes());
            message.extend_from_slice(&offset.to_le_bytes());
            offset += u32::from(len);
        }
        message.extend_from_slice(&flags.to_le_bytes());
        for payload in &payloads {
            message.extend_from_slice(&payload[..payload.len().min(usize::from(u16::MAX))]);
        }
        BASE64.encode(message)
    }
}

/// `NTOWFv2`: the key every version 2 response is made with.
fn response_key(username: &str, password: &str, domain: &str) -> [u8; 16] {
    let nt_hash = Md4::digest(utf16(password));
    let identity = utf16(&format!("{}{domain}", username.to_uppercase()));
    hmac_md5(&nt_hash, &[&identity])
}

fn hmac_md5(key: &[u8], parts: &[&[u8]]) -> [u8; 16] {
    let mut mac = Hmac::<Md5>::new_from_slice(key).expect("HMAC takes keys of any length");
    for part in parts {
        mac.update(part);
    }
    mac.finalize().into_bytes().into()
}

fn utf16(text: &str) -> Vec<u8> {
    text.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn u32_at(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// The bytes a security buffer (length, room, offset) at `at` points to.
fn field(bytes: &[u8], at: usize) -> Option<&[u8]> {
    let len = usize::from(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    let offset = usize::try_from(u32_at(bytes, at + 4)?).ok()?;
    bytes.get(offset..offset.checked_add(len)?)
}

/// Tenths of a microsecond since 1601, little-endian.
fn file_time(time: SystemTime) -> [u8; 8] {
    const UNIX_FROM_1601: u64 = 11_644_473_600;
    let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let ticks =
        (since.as_secs() + UNIX_FROM_1601) * 10_000_000 + u64::from(since.subsec_nanos() / 100);
    ticks.to_le_bytes()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unhex(text: &str) -> Vec<u8> {
        let text: String = text.split_whitespace().collect();
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    /// The server of the version 2 example in Microsoft's MS-NLMP (4.2.4).
    fn example_challenge() -> Challenge {
        Challenge {
            flags: 0xe28a_8233,
            nonce: [0x01, 0x23, 0x45, 0x67, 0x89, 0xab, 0xcd, 0xef],
            target_info: unhex(
                "02 00 0c 00 44 00 6f 00 6d 00 61 00 69 00 6e 00
                 01 00 0c 00 53 00 65 00 72 00 76 00 65 00 72 00
                 00 00 00 00",
            ),
        }
    }

    struct Fields {
        lm: Vec<u8>,
        nt: Vec<u8>,
        domain: Vec<u8>,
        user: Vec<u8>,
        flags: u32,
    }

    fn read(message: &str) -> Fields {
        let bytes = BASE64.decode(message).unwrap();
        assert_eq!(&bytes[..8], SIGNATURE);
        assert_eq!(u32_at(&bytes, 8), Some(3));
        Fields {
            lm: field(&bytes, 12).unwrap().to_vec(),
            nt: field(&bytes, 20).unwrap().to_vec(),
            domain: field(&bytes, 28).unwrap().to_vec(),
            user: field(&bytes, 36).unwrap().to_vec(),
            flags: u32_at(&bytes, 60).unwrap(),
        }
    }

    #[test]
    fn the_response_key_matches_ms_nlmp() {
        assert_eq!(
            response_key("User", "Password", "Domain").to_vec(),
            unhex("0c868a403bfd7a93a3001ef22ef02e3f")
        );
    }

    #[test]
    fn responses_match_ms_nlmp() {
        let message =
            example_challenge().authenticate_with("User", "Password", "Domain", [0xaa; 8], [0; 8]);
        let fields = read(&message);
        // LMv2 and NTProofStr from MS-NLMP 4.2.4.2.
        assert_eq!(
            fields.lm,
            unhex("86c35097ac9cec102554764a57cccc19aaaaaaaaaaaaaaaa")
        );
        assert_eq!(fields.nt[..16], unhex("68cd0ab851e51c96aabc927bebef6a1c"));
        assert_eq!(
            fields.nt[16..],
            unhex(
                "0101000000000000 0000000000000000 aaaaaaaaaaaaaaaa 00000000
                 02000c0044006f006d00610069006e00 01000c00530065007200760065007200 00000000
                 00000000"
            )
        );
        assert_eq!(fields.domain, utf16("Domain"));
        assert_eq!(fields.user, utf16("User"));
        assert_ne!(fields.flags & NEGOTIATE_UNICODE, 0);
    }

    #[test]
    fn the_domain_can_be_part_of_the_user_name() {
        let challenge = example_challenge();
        let fields = read(&challenge.authenticate_with("CORP\\ada", "p", "", [1; 8], [0; 8]));
        assert_eq!((fields.domain, fields.user), (utf16("CORP"), utf16("ada")));
        let fields = read(&challenge.authenticate_with("CORP\\ada", "p", "LAB", [1; 8], [0; 8]));
        assert_eq!(fields.domain, utf16("LAB"));
    }

    #[test]
    fn the_servers_time_is_used_and_lm_left_empty() {
        let mut challenge = example_challenge();
        challenge.target_info = unhex("0700 0800 1122334455667788 0000 0000");
        let fields = read(&challenge.authenticate_with("u", "p", "", [2; 8], [9; 8]));
        assert_eq!(fields.lm, [0; 24]);
        assert_eq!(fields.nt[24..32], unhex("1122334455667788"));
    }

    #[test]
    fn challenges_are_read_and_bad_ones_refused() {
        // A challenge message as a server sends it: the target name, flags,
        // the challenge, then the target information.
        let mut bytes = Vec::new();
        bytes.extend_from_slice(SIGNATURE);
        bytes.extend_from_slice(&2u32.to_le_bytes());
        bytes.extend_from_slice(&[0, 0, 0, 0, 48, 0, 0, 0]);
        bytes.extend_from_slice(&0xe28a_8235u32.to_le_bytes());
        bytes.extend_from_slice(&[9, 8, 7, 6, 5, 4, 3, 2]);
        bytes.extend_from_slice(&[0; 8]);
        bytes.extend_from_slice(&[4, 0, 4, 0, 48, 0, 0, 0]);
        bytes.extend_from_slice(&[0, 0, 0, 0]);
        let challenge = Challenge::parse(&BASE64.encode(&bytes)).unwrap();
        assert_eq!(challenge.nonce, [9, 8, 7, 6, 5, 4, 3, 2]);
        assert_eq!(challenge.target_info, [0, 0, 0, 0]);

        assert!(Challenge::parse("not base64!").is_err());
        assert!(Challenge::parse(&negotiate()).is_err());
        bytes[40] = 200; // target information past the end
        assert!(Challenge::parse(&BASE64.encode(&bytes)).is_err());
    }

    #[test]
    fn the_negotiate_message_asks_for_ntlm() {
        let bytes = BASE64.decode(negotiate()).unwrap();
        assert_eq!(bytes.len(), 32);
        assert_eq!(u32_at(&bytes, 8), Some(1));
        assert_eq!(u32_at(&bytes, 12), Some(FLAGS));
    }

    #[test]
    fn file_times_count_from_1601() {
        assert_eq!(
            u64::from_le_bytes(file_time(UNIX_EPOCH)),
            116_444_736_000_000_000
        );
    }
}
