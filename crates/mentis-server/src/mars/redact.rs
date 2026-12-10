//! Credential-shaped text masked before it is recorded or shown (Python `mentis.redaction.redact_flag`).
//!
//! Moved out of the removed native permission reader (execution simplification, 2026-12-10): execution
//! evidence and historical permission records still use it.

const SECRET_NAMES: [&str; 7] = [
    "KEY",
    "TOKEN",
    "SECRET",
    "PASSWORD",
    "PASSWD",
    "PWD",
    "CREDENTIAL",
];

/// Python `mentis.redaction.redact_flag`. It is
/// intentionally conservative: only values behind credential-shaped syntax or well-known token
/// prefixes are replaced, while ordinary prose remains byte-identical.
pub(crate) fn redact(text: &str) -> (String, bool) {
    if text.is_empty() {
        return (String::new(), false);
    }
    let bytes = text.as_bytes();
    let lower = text.to_ascii_lowercase();
    let mut spans = Vec::new();

    // Environment assignments. Ordinary shell variable names are uppercase; PowerShell's
    // `$env:` form is case-insensitive.
    for (equal, _) in text.match_indices('=') {
        let mut name_end = equal;
        while name_end > 0 && bytes[name_end - 1].is_ascii_whitespace() {
            name_end -= 1;
        }
        let mut name_start = name_end;
        while name_start > 0
            && (bytes[name_start - 1].is_ascii_alphanumeric() || bytes[name_start - 1] == b'_')
        {
            name_start -= 1;
        }
        let name = &text[name_start..name_end];
        let env = name_start >= 5 && text[name_start - 5..name_start].eq_ignore_ascii_case("$env:");
        let eligible = !name.is_empty()
            && (env
                || name
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_'))
            && SECRET_NAMES
                .iter()
                .any(|word| name.to_ascii_uppercase().contains(word));
        if eligible && let Some(span) = value_span(text, equal + 1, env) {
            spans.push(span);
        }
    }

    // Header and password flag values.
    for marker in ["-h ", "--header "] {
        for start in indices(&lower, marker) {
            let tail = &text[start + marker.len()..];
            let Some(colon) = tail.find(':') else {
                continue;
            };
            let header = tail[..colon]
                .trim_matches(['\'', '"', ' '])
                .to_ascii_lowercase();
            if ["authorization", "api-key", "apikey", "token", "secret"]
                .iter()
                .any(|kind| header.ends_with(kind))
            {
                let mut at = start + marker.len() + colon + 1;
                at = skip_ascii_space(text, at);
                for scheme in ["bearer ", "token ", "basic "] {
                    if lower[at..].starts_with(scheme) {
                        at += scheme.len();
                        break;
                    }
                }
                if let Some(span) = bare_span(text, at, b" \t\r\n'\"") {
                    spans.push(span);
                }
            }
        }
    }
    for start in indices(&lower, "bearer ") {
        if let Some(span) = bare_span(text, start + 7, b" \t\r\n'\"")
            && span.1 - span.0 >= 8
        {
            spans.push(span);
        }
    }
    for marker in ["--password="] {
        for start in indices(&lower, marker) {
            if let Some(span) = value_span(text, start + marker.len(), false) {
                spans.push(span);
            }
        }
    }
    for start in indices(&lower, "convertto-securestring ") {
        let mut at = start + "convertto-securestring ".len();
        if lower[at..].starts_with("-string ") {
            at += 8;
        }
        if let Some(span) = value_span(text, at, true) {
            spans.push(span);
        }
    }

    // URL userinfo and curl-style `-u user:password`.
    for scheme in ["://", "-u ", "--user "] {
        for start in indices(&lower, scheme) {
            let at = start + scheme.len();
            let Some(colon) = text[at..].find(':').map(|n| at + n) else {
                continue;
            };
            let stops: &[u8] = if scheme == "://" {
                b"@ \t\r\n/'\""
            } else {
                b" \t\r\n'\""
            };
            if let Some(span) = bare_span(text, colon + 1, stops)
                && (scheme != "://" || bytes.get(span.1) == Some(&b'@'))
            {
                spans.push(span);
            }
        }
    }

    // mysql's attached `-pPASSWORD` form.
    for command in ["mysql ", "mysqldump ", "mysqladmin "] {
        for start in indices(&lower, command) {
            let tail_at = start + command.len();
            let tail_end = text[tail_at..]
                .find(['\n', ';', '|', '&'])
                .map_or(text.len(), |n| tail_at + n);
            if let Some(relative) = lower[tail_at..tail_end].find(" -p") {
                let at = tail_at + relative + 3;
                if let Some(span) = bare_span(text, at, b" \t\r\n'\"") {
                    spans.push(span);
                }
            }
        }
    }

    // High-confidence token shapes. Prefix and minimum lengths mirror Python; JWTs are recognized
    // by their three URL-safe components.
    for (start, token) in words(text) {
        let len = token.len();
        let known = (["ghp_", "gho_", "ghs_", "ghu_", "ghr_"]
            .iter()
            .any(|p| token.starts_with(p) && len >= p.len() + 16))
            || (token.starts_with("github_pat_") && len >= 31)
            || (token.starts_with("glpat-") && len >= 22)
            || (token.starts_with("sk-ant-") && len >= 23)
            || (token.starts_with("sk-") && len >= 23)
            || (["xoxb-", "xoxp-", "xoxa-", "xoxs-"]
                .iter()
                .any(|p| token.starts_with(p) && len >= p.len() + 10))
            || (token.starts_with("AKIA") && len == 20)
            || (token.starts_with("npm_") && len >= 24)
            || jwt(token);
        if known {
            spans.push((start, start + len));
        }
    }

    if spans.is_empty() {
        return (text.to_owned(), false);
    }
    spans.sort_unstable();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    for (start, end) in spans {
        let start = start.max(at);
        if start >= end {
            continue;
        }
        out.push_str(&text[at..start]);
        out.push_str("***");
        at = end;
    }
    out.push_str(&text[at..]);
    (out, true)
}

fn indices<'a>(text: &'a str, needle: &'a str) -> impl Iterator<Item = usize> + 'a {
    text.match_indices(needle).map(|(at, _)| at)
}

fn skip_ascii_space(text: &str, mut at: usize) -> usize {
    while text.as_bytes().get(at).is_some_and(u8::is_ascii_whitespace) {
        at += 1;
    }
    at
}

fn value_span(text: &str, at: usize, spaces: bool) -> Option<(usize, usize)> {
    let at = if spaces {
        skip_ascii_space(text, at)
    } else {
        at
    };
    match text.as_bytes().get(at).copied()? {
        quote @ (b'\'' | b'"') => {
            let end = text.as_bytes()[at + 1..].iter().position(|b| *b == quote)? + at + 1;
            (end > at + 1).then_some((at + 1, end))
        }
        _ => bare_span(text, at, b" \t\r\n'\";&|)"),
    }
}

fn bare_span(text: &str, at: usize, stops: &[u8]) -> Option<(usize, usize)> {
    let end = text.as_bytes()[at..]
        .iter()
        .position(|b| stops.contains(b))
        .map_or(text.len(), |n| at + n);
    (end > at).then_some((at, end))
}

fn words(text: &str) -> Vec<(usize, &str)> {
    let allowed = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.');
    let mut out = Vec::new();
    let mut at = 0;
    while at < text.len() {
        while at < text.len() && !allowed(text.as_bytes()[at]) {
            at += 1;
        }
        let start = at;
        while at < text.len() && allowed(text.as_bytes()[at]) {
            at += 1;
        }
        if at > start {
            out.push((start, &text[start..at]));
        }
    }
    out
}

fn jwt(token: &str) -> bool {
    let mut parts = token.split('.');
    let (Some(a), Some(b), Some(c), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return false;
    };
    a.starts_with("eyJ") && a.len() >= 11 && b.len() >= 8 && !c.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permission_audit_redacts_the_python_oracles_credential_shapes() {
        let cases = [
            (
                "export OPENAI_API_KEY=abcdef1234567890",
                "export OPENAI_API_KEY=***",
            ),
            (
                "GH_TOKEN=abc123def456 gh pr list",
                "GH_TOKEN=*** gh pr list",
            ),
            (
                "$env:NPM_TOKEN='npm_abcdefabcdef1234567890'",
                "$env:NPM_TOKEN='***'",
            ),
            ("set DB_PASSWORD=hunter2&& run", "set DB_PASSWORD=***&& run"),
            (
                "AWS_SECRET_ACCESS_KEY=wJalrXUtnFEMI/K7MDENG",
                "AWS_SECRET_ACCESS_KEY=***",
            ),
            ("curl -u bob:hunter2 https://x", "curl -u bob:*** https://x"),
            ("mysql -u root -phunter2", "mysql -u root -p***"),
            ("mysql --password=hunter2 db", "mysql --password=*** db"),
            (
                "curl -H 'Authorization: token ghx_short123'",
                "curl -H 'Authorization: token ***'",
            ),
            (
                "curl -H \"X-Api-Key: abc123\" x",
                "curl -H \"X-Api-Key: ***\" x",
            ),
            ("Bearer abcdefgh123", "Bearer ***"),
            ("eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.sig", "***"),
            ("push glpat-abcdefghij1234567890 now", "push *** now"),
            (
                "git clone https://u:tok@github.com/x",
                "git clone https://u:***@github.com/x",
            ),
            ("echo ghp_abcdefghijklmnopqrstuv1234", "echo ***"),
            ("key sk-ant-api03-abcdefghijklmnop", "key ***"),
            (
                "ConvertTo-SecureString 'P@ss' -AsPlainText",
                "ConvertTo-SecureString '***' -AsPlainText",
            ),
        ];
        for (plain, masked) in cases {
            assert_eq!(redact(plain), (masked.into(), true), "{plain}");
        }
        for plain in [
            "git commit -m \"fix auth: handle expiry\"",
            "Select-String -Pattern 'password=' src",
            "python -c \"auth=None; print(auth)\"",
            "rg 'token: ' -n",
            "pytest -k test_password_reset",
            "grep -rn KEY= .",
        ] {
            assert_eq!(redact(plain), (plain.into(), false), "{plain}");
        }
    }
}
