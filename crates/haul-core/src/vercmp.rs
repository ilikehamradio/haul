//! Port of libalpm's `alpm_pkg_vercmp` / `rpmvercmp`.

use std::cmp::Ordering;

fn rpmvercmp(a: &[u8], b: &[u8]) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let (mut one, mut two) = (0usize, 0usize);
    let (mut p1, mut p2) = (0usize, 0usize);
    let at = |s: &[u8], i: usize| s.get(i).copied().unwrap_or(0);

    while at(a, one) != 0 && at(b, two) != 0 {
        while at(a, one) != 0 && !at(a, one).is_ascii_alphanumeric() {
            one += 1;
        }
        while at(b, two) != 0 && !at(b, two).is_ascii_alphanumeric() {
            two += 1;
        }
        if at(a, one) == 0 || at(b, two) == 0 {
            break;
        }
        if one - p1 != two - p2 {
            return if one - p1 < two - p2 { Ordering::Less } else { Ordering::Greater };
        }
        p1 = one;
        p2 = two;
        let isnum = at(a, p1).is_ascii_digit();
        if isnum {
            while at(a, p1).is_ascii_digit() {
                p1 += 1;
            }
            while at(b, p2).is_ascii_digit() {
                p2 += 1;
            }
        } else {
            while at(a, p1).is_ascii_alphabetic() {
                p1 += 1;
            }
            while at(b, p2).is_ascii_alphabetic() {
                p2 += 1;
            }
        }
        if one == p1 {
            return Ordering::Less;
        }
        if two == p2 {
            return if isnum { Ordering::Greater } else { Ordering::Less };
        }
        let (mut s1, mut s2) = (&a[one..p1], &b[two..p2]);
        if isnum {
            while s1.first() == Some(&b'0') {
                s1 = &s1[1..];
            }
            while s2.first() == Some(&b'0') {
                s2 = &s2[1..];
            }
            match s1.len().cmp(&s2.len()) {
                Ordering::Equal => {}
                o => return o,
            }
        }
        match s1.cmp(s2) {
            Ordering::Equal => {}
            o => return o,
        }
        one = p1;
        two = p2;
    }

    if at(a, one) == 0 && at(b, two) == 0 {
        return Ordering::Equal;
    }
    if (at(a, one) == 0 && !at(b, two).is_ascii_alphabetic()) || at(a, one).is_ascii_alphabetic() {
        Ordering::Less
    } else {
        Ordering::Greater
    }
}

fn parse_evr(evr: &str) -> (&str, &str, Option<&str>) {
    let digits = evr.bytes().take_while(u8::is_ascii_digit).count();
    let rest = &evr[digits..];
    let (epoch, version_rel) = if let Some(stripped) = rest.strip_prefix(':') {
        let e = &evr[..digits];
        (if e.is_empty() { "0" } else { e }, stripped)
    } else {
        ("0", evr)
    };
    match version_rel.rfind('-') {
        Some(i) => (epoch, &version_rel[..i], Some(&version_rel[i + 1..])),
        None => (epoch, version_rel, None),
    }
}

/// Compare two pacman version strings (`[epoch:]version[-release]`).
pub fn vercmp(a: &str, b: &str) -> Ordering {
    if a == b {
        return Ordering::Equal;
    }
    let (e1, v1, r1) = parse_evr(a);
    let (e2, v2, r2) = parse_evr(b);
    let mut ret = rpmvercmp(e1.as_bytes(), e2.as_bytes());
    if ret == Ordering::Equal {
        ret = rpmvercmp(v1.as_bytes(), v2.as_bytes());
        if ret == Ordering::Equal
            && let (Some(r1), Some(r2)) = (r1, r2) {
                ret = rpmvercmp(r1.as_bytes(), r2.as_bytes());
            }
    }
    ret
}

#[cfg(test)]
mod tests {
    use super::vercmp;
    use std::cmp::Ordering::*;

    #[test]
    fn matches_pacman() {
        // Cases from pacman's test/util/vercmptest.sh
        let cases = [
            ("1.5.0", "1.5.0", Equal),
            ("1.5.1", "1.5.0", Greater),
            ("1.5.1", "1.5", Greater),
            ("1.5.0-1", "1.5.0-1", Equal),
            ("1.5.0-1", "1.5.0-2", Less),
            ("1.5.0-1", "1.5.1-1", Less),
            ("1.5.0-2", "1.5.1-1", Less),
            ("1.5-1", "1.5", Equal),
            ("1.1-1", "1.1", Equal),
            ("1.0a", "1.0alpha", Less),
            ("1.0b", "1.0alpha", Greater),
            ("1.0a", "1.0", Less),
            ("1.0.a", "1.0", Greater),
            ("1.0", "1.0.a", Less),
            ("1.0rc1", "1.0", Less),
            ("1.0", "1.0rc1", Greater),
            ("1.0", "1.0.1", Less),
            ("1.0.1", "1.0.1a", Greater),
            ("1:1.0", "1.0", Greater),
            ("1:1.0", "2:1.0", Less),
            ("0:1.0", "1.0", Equal),
            ("1.0", "1_0", Equal),
            ("1.0_1", "1..0", Less),
            ("1.0.1", "1_0_1", Equal),
            ("1.0a", "1.0.a", Less),
            ("2026.11.24-1", "20261124-1", Less),
        ];
        for (a, b, want) in cases {
            assert_eq!(vercmp(a, b), want, "{a} vs {b}");
            assert_eq!(vercmp(b, a), want.reverse(), "{b} vs {a}");
        }
    }
}
