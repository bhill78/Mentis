//! `urllib.parse.urlsplit` of the oracle Python (3.13), as far as a reader of its `scheme`,
//! `netloc`, `hostname`, `username` and `password` sees it, with every `ValueError` it raises: the
//! WHATWG strip and the removal of tab, CR and LF, the scheme's own characters, `_splitnetloc`,
//! the bracket checks (`_check_bracketed_netloc`, `_check_bracketed_host`, so `ipaddress`'s IPv4
//! and IPv6 parsers), and `_checknetloc`'s NFKC test (by `pyunicode::nfkc_has_url_delimiter`).
//! `the_split_is_pythons` checks it against the oracle on generated URLs.

use mentis_record::pyunicode;

/// What `urlsplit(url)` gives, as far as these readers ask.
#[derive(Debug, PartialEq)]
pub(crate) struct Split {
    pub(crate) scheme: String,
    pub(crate) netloc: String,
}

/// `urlsplit(url)`, or its `ValueError`.
pub(crate) fn urlsplit(url: &str) -> Result<Split, ()> {
    let mut url: String = url.trim_start_matches(|c: char| (c as u32) <= 0x20).to_owned();
    url.retain(|c| !matches!(c, '\t' | '\r' | '\n'));
    let mut scheme = String::new();
    if let Some(i) = url.find(':')
        && i > 0
        && url.chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && url[..i].chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    {
        scheme = url[..i].to_ascii_lowercase();
        url = url[i + 1..].to_owned();
    }
    let mut netloc = String::new();
    if let Some(rest) = url.strip_prefix("//") {
        let delim = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        netloc = rest[..delim].to_owned();
        let (open, close) = (netloc.contains('['), netloc.contains(']'));
        if open != close {
            return Err(());
        }
        if open {
            bracketed_netloc(&netloc)?;
        }
    }
    check_netloc(&netloc)?;
    Ok(Split { scheme, netloc })
}

/// `str.rpartition(sep)[2]`.
fn after_last(s: &str, sep: char) -> &str {
    s.rfind(sep).map_or(s, |i| &s[i + sep.len_utf8()..])
}

/// `str.partition(sep)`: (before, found, after).
fn partition(s: &str, sep: char) -> (&str, bool, &str) {
    match s.find(sep) {
        Some(i) => (&s[..i], true, &s[i + sep.len_utf8()..]),
        None => (s, false, ""),
    }
}

/// `_check_bracketed_netloc(netloc)`.
fn bracketed_netloc(netloc: &str) -> Result<(), ()> {
    let host_and_port = after_last(netloc, '@');
    let (before, open, bracketed) = partition(host_and_port, '[');
    let host = if open {
        if !before.is_empty() {
            return Err(());
        }
        let (host, _, port) = partition(bracketed, ']');
        if !port.is_empty() && !port.starts_with(':') {
            return Err(());
        }
        host
    } else {
        partition(host_and_port, ':').0
    };
    bracketed_host(host)
}

/// `_check_bracketed_host(hostname)`.
fn bracketed_host(host: &str) -> Result<(), ()> {
    if let Some(rest) = host.strip_prefix('v') {
        // `re.match(r"\Av[a-fA-F0-9]+\..+\Z", hostname)`.
        let hex = rest.chars().take_while(char::is_ascii_hexdigit).count();
        let after = &rest[hex..];
        return match after.strip_prefix('.') {
            Some(tail) if hex > 0 && !tail.is_empty() && !tail.contains('\n') => Ok(()),
            _ => Err(()),
        };
    }
    if ipv4(host) {
        // "An IPv4 address cannot be in brackets".
        return Err(());
    }
    if ipv6(host) { Ok(()) } else { Err(()) }
}

/// `ipaddress.IPv4Address(text)` parses.
fn ipv4(text: &str) -> bool {
    if text.contains('/') || text.is_empty() {
        return false;
    }
    let octets: Vec<&str> = text.split('.').collect();
    octets.len() == 4 && octets.iter().all(|o| octet(o))
}

/// `_parse_octet(text)`.
fn octet(o: &str) -> bool {
    !o.is_empty()
        && o.bytes().all(|b| b.is_ascii_digit())
        && o.len() <= 3
        && (o == "0" || !o.starts_with('0'))
        && o.parse::<u16>().is_ok_and(|n| n <= 255)
}

/// `ipaddress.IPv6Address(text)` parses (its scope id split off first).
fn ipv6(text: &str) -> bool {
    if text.contains('/') {
        return false;
    }
    let (addr, sep, scope) = partition(text, '%');
    if sep && (scope.is_empty() || scope.contains('%')) {
        return false;
    }
    if addr.is_empty() || addr.chars().count() > 45 {
        return false;
    }
    // `split(':', maxsplit=9)`.
    let mut parts: Vec<String> = addr.splitn(10, ':').map(str::to_owned).collect();
    if parts.len() < 3 {
        return false;
    }
    if parts.last().is_some_and(|p| p.contains('.')) {
        let last = parts.pop().unwrap_or_default();
        if !ipv4(&last) {
            return false;
        }
        parts.push("0".into());
        parts.push("0".into());
    }
    if parts.len() > 9 {
        return false;
    }
    let n = parts.len();
    let mut skip = None;
    for (i, p) in parts.iter().enumerate().take(n - 1).skip(1) {
        if p.is_empty() {
            if skip.is_some() {
                return false;
            }
            skip = Some(i);
        }
    }
    let (hi, lo) = match skip {
        Some(s) => {
            let (mut hi, mut lo) = (s, n - s - 1);
            if parts[0].is_empty() {
                hi -= 1;
                if hi > 0 {
                    return false;
                }
            }
            if parts[n - 1].is_empty() {
                lo -= 1;
                if lo > 0 {
                    return false;
                }
            }
            if 8 < hi + lo + 1 {
                return false;
            }
            (hi, lo)
        }
        None => {
            if n != 8 || parts[0].is_empty() || parts[n - 1].is_empty() {
                return false;
            }
            (n, 0)
        }
    };
    let hextet = |h: &String| (1..=4).contains(&h.len()) && h.bytes().all(|b| b.is_ascii_hexdigit());
    parts[..hi].iter().all(hextet) && parts[n - lo..].iter().all(hextet)
}

/// `_checknetloc(netloc)`: a character outside ASCII whose NFKC form holds a URL delimiter.
fn check_netloc(netloc: &str) -> Result<(), ()> {
    if netloc.is_ascii() {
        return Ok(());
    }
    let bad = netloc
        .chars()
        .filter(|c| !matches!(c, '@' | ':' | '#' | '?'))
        .any(pyunicode::nfkc_has_url_delimiter);
    if bad { Err(()) } else { Ok(()) }
}

/// `SplitResult.hostname` is truthy: the host part of the netloc's last `@`-separated piece.
pub(crate) fn has_hostname(netloc: &str) -> bool {
    let info = after_last(netloc, '@');
    let (_, open, bracketed) = partition(info, '[');
    let host = if open { partition(bracketed, ']').0 } else { partition(info, ':').0 };
    !host.is_empty()
}

/// `SplitResult.username or SplitResult.password`.
pub(crate) fn has_userinfo(netloc: &str) -> bool {
    match netloc.rfind('@') {
        Some(i) => {
            let (user, have, password) = partition(&netloc[..i], ':');
            !user.is_empty() || (have && !password.is_empty())
        }
        None => false,
    }
}

/// `decision_presentation`'s reference check of a URL: `urlsplit(u)`'s scheme is `http` or `https`,
/// it names a host, and no user or password (a `ValueError` is a refusal).
pub(crate) fn http_url(u: &str) -> bool {
    match urlsplit(u) {
        Ok(s) => {
            matches!(s.scheme.as_str(), "http" | "https")
                && has_hostname(&s.netloc)
                && !has_userinfo(&s.netloc)
        }
        Err(()) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_as_python_does() {
        assert!(http_url("https://example.com/pr/1"));
        assert!(http_url("http://example.com:8080/x"));
        assert!(http_url("  HTTP://Example.COM"));
        assert!(!http_url("ftp://example.com/x"));
        assert!(!http_url("http://user@example.com/"));
        assert!(!http_url("http://:pw@example.com/"));
        assert!(http_url("http://@example.com/"));
        assert!(http_url("http://[::1]:80/"));
        assert!(!http_url("http://[127.0.0.1]/"));
        assert!(!http_url("http://[::1/"));
        assert!(!http_url("http://ex\u{2100}ample.com/"));
        assert!(http_url("http://exämple.com/"));
        assert!(!http_url("http:///x"));
    }

    /// Generated URLs through the oracle's own `urlsplit`, when it is named
    /// (`MENTIS_PARITY_PYTHON`).
    #[test]
    fn the_split_is_pythons() {
        let Some(exe) = std::env::var_os("MENTIS_PARITY_PYTHON") else {
            return;
        };
        let pieces = [
            "http", "https", "HTTP", "ftp", "h+t", "1x", ":", "//", "/", "?", "#", "@", "[", "]",
            "::", "::1", "1", "ffff", "fe80", "%", "%eth0", "v1.x", "v.x", "vz.x", "127", ".", "0",
            "00", "256", "1.2.3.4", "example.com", "Ex", "user", "pw", " ", "\t", "\n", "\u{1}",
            "\u{2100}", "\u{ff0f}", "\u{e4}", "\u{fe55}", "-", "a", "x:80",
        ];
        let mut seed: u64 = 0x0517_c0de_0000_0001;
        let mut next = || {
            seed = seed
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as usize
        };
        let urls: Vec<String> = (0..30000)
            .map(|_| {
                let n = 1 + next() % 10;
                (0..n).map(|_| pieces[next() % pieces.len()]).collect()
            })
            .collect();
        let script = "import json, sys\n\
            from urllib.parse import urlsplit\n\
            out = []\n\
            for u in json.load(sys.stdin):\n\
            \x20   try:\n\
            \x20       s = urlsplit(u)\n\
            \x20       out.append([s.scheme, s.netloc, bool(s.hostname), bool(s.username or s.password)])\n\
            \x20   except ValueError:\n\
            \x20       out.append(None)\n\
            print(json.dumps(out))";
        let mut child = std::process::Command::new(exe)
            .arg("-c")
            .arg(script)
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .unwrap();
        let body = serde_json::to_string(&urls).unwrap();
        std::io::Write::write_all(&mut child.stdin.take().unwrap(), body.as_bytes()).unwrap();
        let done = child.wait_with_output().unwrap();
        let said: Vec<Option<(String, String, bool, bool)>> = serde_json::from_slice(&done.stdout).unwrap();
        assert_eq!(said.len(), urls.len());
        let mut raised = 0;
        for (u, want) in urls.iter().zip(said) {
            let got = urlsplit(u)
                .ok()
                .map(|s| (s.scheme.clone(), s.netloc.clone(), has_hostname(&s.netloc), has_userinfo(&s.netloc)));
            raised += usize::from(want.is_none());
            assert_eq!(got, want, "urlsplit({u:?})");
        }
        assert!(raised > 100, "some URLs raise: {raised}");
    }
}
