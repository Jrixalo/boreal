// SPDX-FileCopyrightText: 2026 Jrixalo
// SPDX-License-Identifier: GPL-3.0-or-later
//! AppStream (`as_vercmp`) & RPM (`rpmvercmp`)-compatible version comparator.
//!
//! Handles:
//! - Optional numeric epochs (`1:2.3` > `2.3`, `0:1.0` == `1.0`)
//! - Optional leading `v` / `V` when followed by a digit (`v1.2.3` == `1.2.3`)
//! - Release hyphens (`0.4.32-3` < `0.4.32-10`, `1.0-2` < `1.0.1-1`, `1.0.10-f1` < `1.0.10-f2`)
//! - Tilde pre-releases sorting before everything (`1.0~rc1` < `1.0`, `1.0~` < `1.0`)
//! - Caret post-release snapshots sorting after base release but before next release
//!   (`1.0` < `1.0^git1` < `1.0.1`)
//! - Arbitrary-precision numeric segment comparisons (leading zeros ignored: `01` == `1`)
//! - Numeric segments sorting higher than alphabetic segments (`1.0a` < `1.0.1`)

use std::cmp::Ordering;

/// Parsed `(epoch, version, release)` components of an EVR or AppStream version string.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvrParts<'a> {
    pub epoch: Option<&'a str>,
    pub version: &'a str,
    pub release: Option<&'a str>,
}

/// Split a version string into `(epoch, version, release)` components.
///
/// An epoch is recognized only when the substring before the first `:` is non-empty
/// and consists solely of ASCII digits. A leading `v` or `V` followed by an ASCII
/// digit is stripped from the version part.
pub fn parse_evr(raw: &str) -> EvrParts<'_> {
    let trimmed = raw.trim();
    let (epoch, rest) = match trimmed.split_once(':') {
        Some((ep, after)) if !ep.is_empty() && ep.bytes().all(|b| b.is_ascii_digit()) => {
            (Some(ep), after)
        }
        _ => (None, trimmed),
    };

    let rest = strip_leading_v(rest);

    let (version, release) = match rest.split_once('-') {
        Some((v, r)) => (v, Some(r)),
        None => (rest, None),
    };

    EvrParts {
        epoch,
        version,
        release,
    }
}

fn strip_leading_v(s: &str) -> &str {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && matches!(bytes[0], b'v' | b'V') && bytes[1].is_ascii_digit() {
        &s[1..]
    } else {
        s
    }
}

/// Compare two non-negative ASCII digit strings numerically without overflow.
fn cmp_numeric_str(a: &str, b: &str) -> Ordering {
    let a = a.trim_start_matches('0');
    let b = b.trim_start_matches('0');
    a.len().cmp(&b.len()).then_with(|| a.cmp(b))
}

/// Compare two version or release segments using canonical RPM 4.19+ / `as_vercmp` rules.
pub fn cmp_version_segment(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }

    let mut a = a.as_bytes();
    let mut b = b.as_bytes();

    loop {
        // 1. Skip leading separators (anything not ASCII alphanumeric, '~', or '^').
        while let Some(&ch) = a.first() {
            if ch.is_ascii_alphanumeric() || ch == b'~' || ch == b'^' {
                break;
            }
            a = &a[1..];
        }
        while let Some(&ch) = b.first() {
            if ch.is_ascii_alphanumeric() || ch == b'~' || ch == b'^' {
                break;
            }
            b = &b[1..];
        }

        // 2. Tilde ('~') sorts before everything, including end-of-string.
        let a_tilde = a.first() == Some(&b'~');
        let b_tilde = b.first() == Some(&b'~');
        if a_tilde || b_tilde {
            if !a_tilde {
                return Ordering::Greater;
            }
            if !b_tilde {
                return Ordering::Less;
            }
            a = &a[1..];
            b = &b[1..];
            continue;
        }

        // 3. Caret ('^') sorts after end-of-string, but before any other non-tilde character.
        let a_caret = a.first() == Some(&b'^');
        let b_caret = b.first() == Some(&b'^');
        if a_caret || b_caret {
            if a.is_empty() {
                return Ordering::Less;
            }
            if b.is_empty() {
                return Ordering::Greater;
            }
            if !a_caret {
                return Ordering::Greater;
            }
            if !b_caret {
                return Ordering::Less;
            }
            a = &a[1..];
            b = &b[1..];
            continue;
        }

        // 4. Check termination when either slice is exhausted.
        if a.is_empty() || b.is_empty() {
            break;
        }

        // 5. Extract contiguous numeric or alphabetic runs.
        let is_num_a = a[0].is_ascii_digit();
        let is_num_b = b[0].is_ascii_digit();

        let len_a = if is_num_a {
            a.iter().take_while(|c| c.is_ascii_digit()).count()
        } else {
            a.iter().take_while(|c| c.is_ascii_alphabetic()).count()
        };
        let len_b = if is_num_b {
            b.iter().take_while(|c| c.is_ascii_digit()).count()
        } else {
            b.iter().take_while(|c| c.is_ascii_alphabetic()).count()
        };

        // Numeric segments always sort newer than alphabetic segments.
        if is_num_a != is_num_b {
            return if is_num_a {
                Ordering::Greater
            } else {
                Ordering::Less
            };
        }

        let seg_a = &a[..len_a];
        let seg_b = &b[..len_b];

        let ord = if is_num_a {
            let na = strip_leading_zero_bytes(seg_a);
            let nb = strip_leading_zero_bytes(seg_b);
            na.len().cmp(&nb.len()).then_with(|| na.cmp(nb))
        } else {
            seg_a.cmp(seg_b)
        };

        if ord != Ordering::Equal {
            return ord;
        }

        a = &a[len_a..];
        b = &b[len_b..];
    }

    match (a.is_empty(), b.is_empty()) {
        (true, true) => Ordering::Equal,
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => Ordering::Equal,
    }
}

fn strip_leading_zero_bytes(mut s: &[u8]) -> &[u8] {
    while let Some(&b'0') = s.first() {
        s = &s[1..];
    }
    s
}

/// Compare two version strings using AppStream (`as_vercmp`) / RPM (`rpmvercmp`) rules.
///
/// # Examples
/// ```
/// use std::cmp::Ordering;
/// use boreal_core::vercmp::vercmp;
///
/// assert_eq!(vercmp("1.0~rc1", "1.0"), Ordering::Less);
/// assert_eq!(vercmp("1.0^git1", "1.0"), Ordering::Greater);
/// assert_eq!(vercmp("1.0^git1", "1.0.1"), Ordering::Less);
/// assert_eq!(vercmp("1:2.0", "9.9"), Ordering::Greater);
/// assert_eq!(vercmp("v1.2.3", "1.2.3"), Ordering::Equal);
/// ```
pub fn vercmp(a: &str, b: &str) -> Ordering {
    let pa = parse_evr(a);
    let pb = parse_evr(b);

    let ep_a = pa.epoch.unwrap_or("0");
    let ep_b = pb.epoch.unwrap_or("0");
    let ep_ord = cmp_numeric_str(ep_a, ep_b);
    if ep_ord != Ordering::Equal {
        return ep_ord;
    }

    let ver_ord = cmp_version_segment(pa.version, pb.version);
    if ver_ord != Ordering::Equal {
        return ver_ord;
    }

    match (pa.release, pb.release) {
        (None, None) => Ordering::Equal,
        (Some(ra), Some(rb)) => cmp_version_segment(ra, rb),
        (Some(ra), None) => cmp_version_segment(ra, ""),
        (None, Some(rb)) => cmp_version_segment("", rb),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn handles_epochs() {
        assert_eq!(vercmp("1:2.3", "2.3"), Ordering::Greater);
        assert_eq!(vercmp("1:1.0", "99.99"), Ordering::Greater);
        assert_eq!(vercmp("0:1.2.3", "1.2.3"), Ordering::Equal);
        assert_eq!(vercmp("2:1.0", "1:9.0"), Ordering::Greater);
        assert_eq!(vercmp("01:1.0", "1:1.0"), Ordering::Equal);
        assert_eq!(vercmp("1:v2.3", "1:2.3"), Ordering::Equal);
    }

    #[test]
    fn handles_tilde_prereleases() {
        assert_eq!(vercmp("1.0~rc1", "1.0"), Ordering::Less);
        assert_eq!(vercmp("1.0~alpha", "1.0~beta"), Ordering::Less);
        assert_eq!(vercmp("1.0~rc1", "1.0~rc2"), Ordering::Less);
        assert_eq!(vercmp("1.0~", "1.0"), Ordering::Less);
        assert_eq!(vercmp("1.0~rc1-1", "1.0-1"), Ordering::Less);
        assert_eq!(vercmp("1.0~rc1", "1.0^git1"), Ordering::Less);
    }

    #[test]
    fn handles_caret_snapshots() {
        assert_eq!(vercmp("1.0^git1", "1.0"), Ordering::Greater);
        assert_eq!(vercmp("1.0^git1", "1.0.1"), Ordering::Less);
        assert_eq!(vercmp("1.0^git1", "1.0a"), Ordering::Less);
        assert_eq!(vercmp("1.0^git1", "1.0^git2"), Ordering::Less);
        assert_eq!(vercmp("1.0^git1~pre", "1.0^git1"), Ordering::Less);
        assert_eq!(
            vercmp("1.0^20260101gitabc", "1.0^20260102git000"),
            Ordering::Less
        );
    }

    #[test]
    fn handles_numeric_vs_alpha_and_leading_zeros() {
        assert_eq!(vercmp("1.0a", "1.0.1"), Ordering::Less);
        assert_eq!(vercmp("1.0.01", "1.0.1"), Ordering::Equal);
        assert_eq!(vercmp("1.0.2", "1.0.10"), Ordering::Less);
        assert_eq!(vercmp("1.0.00", "1.0.0"), Ordering::Equal);
        assert_eq!(
            vercmp("999999999999999999999999", "999999999999999999999998"),
            Ordering::Greater
        );
    }

    #[test]
    fn handles_real_fedora_and_appstream_versions() {
        assert_eq!(vercmp("0.4.32-3", "0.4.32-10"), Ordering::Less);
        assert_eq!(vercmp("2026.11.16-3", "2026.11.16-4"), Ordering::Less);
        assert_eq!(vercmp("2026.11.16-3", "2026.12.01-1"), Ordering::Less);
        assert_eq!(
            vercmp("1.2.95.453.g0eeebbed", "1.2.95.453.g1eeebbed"),
            Ordering::Less
        );
        assert_eq!(
            vercmp("1.2.95.453.g0eeebbed", "1.2.95.454.g00000000"),
            Ordering::Less
        );
        assert_eq!(vercmp("1.0.10-f1", "1.0.10-f2"), Ordering::Less);
        assert_eq!(vercmp("1.0-2", "1.0.1-1"), Ordering::Less);
        assert_eq!(vercmp("1.0-1", "1.0"), Ordering::Greater);
        assert_eq!(vercmp("v1.2.3", "1.2.3"), Ordering::Equal);
        assert_eq!(vercmp("V2.0.0", "1.9.9"), Ordering::Greater);
    }

    #[test]
    fn antisymmetry_and_transitivity() {
        let ordered = [
            "0.9.9",
            "1.0~alpha1",
            "1.0~beta2",
            "1.0~rc1",
            "1.0",
            "1.0-1",
            "1.0-2",
            "1.0^git1",
            "1.0^git2",
            "1.0a",
            "1.0.1-1",
            "1.0.10-f1",
            "1.0.10-f2",
            "2026.11.16-3",
            "1:0.1",
            "1:1.0",
        ];
        for i in 0..ordered.len() {
            assert_eq!(vercmp(ordered[i], ordered[i]), Ordering::Equal);
            for j in (i + 1)..ordered.len() {
                assert_eq!(
                    vercmp(ordered[i], ordered[j]),
                    Ordering::Less,
                    "expected {} < {}",
                    ordered[i],
                    ordered[j]
                );
                assert_eq!(
                    vercmp(ordered[j], ordered[i]),
                    Ordering::Greater,
                    "expected {} > {}",
                    ordered[j],
                    ordered[i]
                );
            }
        }
    }
}
