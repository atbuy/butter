//! Auth methods that do more than set a header from the request's fields:
//! Digest and NTLM answer the server's challenge, WSSE and AWS Signature
//! Version 4 compute their headers when the request is prepared.

pub mod aws;
pub mod digest;
pub mod ntlm;
pub mod wsse;

use std::fmt::Write as _;
use std::time::{SystemTime, UNIX_EPOCH};

/// A moment in UTC, split into its calendar parts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Utc {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
    pub millis: u32,
}

impl Utc {
    pub fn of(time: SystemTime) -> Self {
        let since = time.duration_since(UNIX_EPOCH).unwrap_or_default();
        let secs = since.as_secs();
        let days = i64::try_from(secs / 86_400).unwrap_or(i64::MAX);
        let rest = u32::try_from(secs % 86_400).unwrap_or(0);
        let (year, month, day) = civil_from_days(days);
        Self {
            year,
            month,
            day,
            hour: rest / 3600,
            minute: rest / 60 % 60,
            second: rest % 60,
            millis: since.subsec_millis(),
        }
    }

    /// Such as `2026-12-21T10:04:05.123Z`.
    pub fn iso_millis(self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
            self.year, self.month, self.day, self.hour, self.minute, self.second, self.millis
        )
    }

    /// Such as `2026-12-21T10:04:05`, as `JUnit` reports want it.
    pub fn iso_seconds(self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
            self.year, self.month, self.day, self.hour, self.minute, self.second
        )
    }

    /// Such as `3 Dec 2026`.
    pub fn day_month_year(self) -> String {
        const MONTHS: [&str; 12] = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        let month = MONTHS[(self.month as usize).clamp(1, 12) - 1];
        format!("{} {month} {}", self.day, self.year)
    }

    /// Such as `20261221`.
    pub fn basic_date(self) -> String {
        format!("{:04}{:02}{:02}", self.year, self.month, self.day)
    }

    /// Such as `20261221T100405Z`.
    pub fn basic_date_time(self) -> String {
        format!(
            "{}T{:02}{:02}{:02}Z",
            self.basic_date(),
            self.hour,
            self.minute,
            self.second
        )
    }
}

/// The calendar date of a day counted from 1970-01-01 (proleptic Gregorian).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    #[allow(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "in range"
    )]
    (year, month as u32, day as u32)
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// `len` random bytes as lowercase hex, from the system's secure source.
pub(crate) fn random_hex(len: usize) -> String {
    let mut bytes = vec![0; len];
    random_bytes(&mut bytes);
    hex(&bytes)
}

/// Fills `bytes` from the system's secure random source.
pub(crate) fn random_bytes(bytes: &mut [u8]) {
    rustls::crypto::aws_lc_rs::default_provider()
        .secure_random
        .fill(bytes)
        .expect("the system's random source works");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn dates_are_calendar_dates() {
        let at = |secs, millis| {
            Utc::of(UNIX_EPOCH + Duration::from_secs(secs) + Duration::from_millis(millis))
        };
        assert_eq!(at(0, 0).iso_millis(), "1970-01-01T00:00:00.000Z");
        assert_eq!(at(1_440_938_160, 0).basic_date_time(), "20150830T123600Z");
        // A leap day, and the last moment of a year.
        assert_eq!(at(951_782_400, 7).iso_millis(), "2000-02-29T00:00:00.007Z");
        assert_eq!(
            at(1_798_761_599, 999).iso_millis(),
            "2026-12-31T23:59:59.999Z"
        );
    }

    #[test]
    fn random_hex_has_the_length_asked() {
        let a = random_hex(16);
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(a, random_hex(16));
    }
}
