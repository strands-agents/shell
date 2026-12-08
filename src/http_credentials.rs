use std::borrow::Cow;
use std::io;

use aho_corasick::{AhoCorasick, MatchKind};
use percent_encoding::percent_decode;

use crate::os::HttpResponse;

/// Protect every hop using only the values the kernel supplied for the original request.
#[derive(Default)]
pub(crate) struct ResponseCredentials(Option<AhoCorasick>);

impl ResponseCredentials {
    pub(crate) fn from_injected(fields: &[(String, String)]) -> io::Result<Self> {
        let mut patterns = Vec::new();
        for (name, value) in fields {
            if name == "__query_param__" {
                for (_, key) in url::form_urlencoded::parse(value.as_bytes()) {
                    add_patterns(&mut patterns, &key);
                }
            } else {
                let key = if name.eq_ignore_ascii_case("authorization") {
                    value.strip_prefix("Bearer ").unwrap_or(value)
                } else {
                    value
                };
                add_patterns(&mut patterns, key);
            }
        }
        if patterns.is_empty() {
            return Ok(Self(None));
        }
        let secrets = AhoCorasick::builder()
            .match_kind(MatchKind::LeftmostLongest)
            .build(patterns)
            .map_err(|_| io::Error::other("cannot filter credentials from HTTP response"))?;
        Ok(Self(Some(secrets)))
    }

    pub(crate) fn protect(
        &self,
        mut response: HttpResponse,
        follow: bool,
    ) -> io::Result<HttpResponse> {
        let Some(secrets) = &self.0 else {
            return Ok(response);
        };
        let changed_body = redacted(&response.body, secrets)?;
        // Rewriting compressed data or a byte range cannot preserve its representation.
        if changed_body.is_some()
            && (response.status == 206
                || response.headers.iter().any(|(name, value)| {
                    name.eq_ignore_ascii_case("content-range")
                        || (name.eq_ignore_ascii_case("content-encoding")
                            && !value.eq_ignore_ascii_case("identity"))
                }))
        {
            return Err(withheld());
        }
        let mut headers = Vec::with_capacity(response.headers.len());
        for (name, mut value) in response.headers {
            if name.eq_ignore_ascii_case("location") {
                if contains_secret(name.as_bytes(), secrets) || !clean_location(&mut value, secrets)
                {
                    if follow && (301..=308).contains(&response.status) {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "redirect blocked to protect a request credential",
                        ));
                    }
                    continue;
                }
            } else if contains_secret(name.as_bytes(), secrets) {
                continue;
            } else if name.eq_ignore_ascii_case("content-length") {
                if let Some(body) = &changed_body {
                    value = body.len().to_string();
                }
                if contains_secret(value.as_bytes(), secrets) {
                    continue;
                }
            } else if [
                "etag",
                "content-md5",
                "digest",
                "content-digest",
                "repr-digest",
            ]
            .iter()
            .any(|field| name.eq_ignore_ascii_case(field))
            {
                if changed_body.is_some() || contains_secret(value.as_bytes(), secrets) {
                    continue;
                }
            } else if let Some(bytes) = redacted(value.as_bytes(), secrets)? {
                value = String::from_utf8(bytes).map_err(|_| withheld())?;
            }
            headers.push((name, value));
        }
        response.headers = headers;
        if let Some(body) = changed_body {
            response.body = body;
        }
        Ok(response)
    }
}

fn add_patterns(patterns: &mut Vec<String>, key: &str) {
    if key.is_empty() {
        return;
    }
    patterns.push(key.to_owned());
    let encoded: String = url::form_urlencoded::byte_serialize(key.as_bytes()).collect();
    if encoded != key {
        if encoded.contains('+') {
            patterns.push(encoded.replace('+', "%20"));
        }
        patterns.push(encoded);
    }
}

fn withheld() -> io::Error {
    io::Error::new(
        io::ErrorKind::PermissionDenied,
        "HTTP response withheld to protect a request credential",
    )
}

/// Inspect raw bytes, percent-decoded bytes, and form-decoded bytes. Decoding is only
/// for matching: callers keep the wire spelling of everything outside a match.
fn any_view(bytes: &[u8], mut visit: impl FnMut(&[u8]) -> bool) -> bool {
    if visit(bytes) {
        return true;
    }
    let decoded: Cow<'_, [u8]> = percent_decode(bytes).into();
    if matches!(decoded, Cow::Owned(_)) && visit(&decoded) {
        return true;
    }
    if bytes.contains(&b'+') {
        let form: Vec<_> = bytes
            .iter()
            .map(|&b| if b == b'+' { b' ' } else { b })
            .collect();
        let decoded: Cow<'_, [u8]> = percent_decode(&form).into();
        return visit(&decoded);
    }
    false
}

fn contains_secret(bytes: &[u8], secrets: &AhoCorasick) -> bool {
    any_view(bytes, |view| secrets.is_match(view))
}

fn redacted(bytes: &[u8], secrets: &AhoCorasick) -> io::Result<Option<Vec<u8>>> {
    let mut covered = Vec::new();
    any_view(bytes, |view| {
        let mut decoded_pos = 0;
        let mut wire_pos = 0;
        // Matches arrive in order. Translate their endpoints back to wire offsets
        // without keeping an offset table for the whole response.
        let mut wire_offset = |end: usize| {
            if view.len() == bytes.len() {
                return end;
            }
            while decoded_pos < end {
                wire_pos += match &bytes[wire_pos..] {
                    [b'%', hi, lo, ..] if hi.is_ascii_hexdigit() && lo.is_ascii_hexdigit() => 3,
                    _ => 1,
                };
                decoded_pos += 1;
            }
            wire_pos
        };
        for m in secrets.find_iter(view) {
            covered.resize(bytes.len(), false);
            covered[wire_offset(m.start())..wire_offset(m.end())].fill(true);
        }
        false
    });
    if covered.is_empty() {
        return Ok(None);
    }
    let mut safe = Vec::with_capacity(bytes.len());
    let mut inside_match = false;
    for (&byte, hide) in bytes.iter().zip(covered) {
        if !hide {
            safe.push(byte);
        } else if !inside_match {
            safe.push(b'*');
        }
        inside_match = hide;
    }
    if contains_secret(&safe, secrets) {
        return Err(withheld());
    }
    Ok(Some(safe))
}

/// Preserve unrelated query fields byte for byte. Omit a Location if cleaning it would
/// require rewriting the host or path. A displayed redaction must never become a destination.
fn clean_location(location: &mut String, secrets: &AhoCorasick) -> bool {
    if !contains_secret(location.as_bytes(), secrets) {
        return true;
    }
    let (target, fragment) = location
        .split_once('#')
        .map_or((location.as_str(), None), |(target, fragment)| {
            (target, Some(fragment))
        });
    let (path, query) = target
        .split_once('?')
        .map_or((target, None), |(path, query)| (path, Some(query)));
    if contains_secret(path.as_bytes(), secrets) {
        return false;
    }
    let mut clean = path.to_owned();
    if let Some(query) = query {
        let fields: Vec<_> = query
            .split('&')
            .filter(|field| !contains_secret(field.as_bytes(), secrets))
            .collect();
        if !fields.is_empty() || path.is_empty() {
            clean.push('?');
            clean.push_str(&fields.join("&"));
        }
    }
    if let Some(fragment) = fragment.filter(|f| !contains_secret(f.as_bytes(), secrets)) {
        clean.push('#');
        clean.push_str(fragment);
    }
    if clean.is_empty() || contains_secret(clean.as_bytes(), secrets) {
        return false;
    }
    *location = clean;
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn protect(location: &str, body: &[u8], keys: &[&str]) -> HttpResponse {
        let fields = keys
            .iter()
            .map(|key| ("Authorization".into(), format!("Bearer {key}")))
            .collect::<Vec<_>>();
        ResponseCredentials::from_injected(&fields)
            .unwrap()
            .protect(
                HttpResponse {
                    status: 302,
                    headers: vec![("Location".into(), location.into())],
                    body: body.to_vec(),
                    version: "1.1".into(),
                    reason: "Found".into(),
                },
                false,
            )
            .unwrap()
    }

    #[test]
    fn redirect_preserves_other_query_fields_and_the_fragment() {
        let location = "https://static.example/files?tag=a%20b&tag=c+d&key=fixture%2fvalue#section";
        let response = protect(location, b"\xff\x00plain bytes", &["fixture/value"]);
        assert_eq!(
            response.headers[0].1,
            "https://static.example/files?tag=a%20b&tag=c+d#section"
        );
        assert_eq!(response.body, b"\xff\x00plain bytes");
    }

    #[test]
    fn location_with_a_protected_path_is_omitted() {
        let response = protect("/files/fixture-token", b"see header", &["fixture-token"]);
        assert!(response.headers.is_empty());
        assert_eq!(response.body, b"see header");
    }

    #[test]
    fn query_only_location_clears_the_previous_query() {
        let response = protect("?key=fixture", b"", &["fixture"]);
        assert_eq!(response.headers[0].1, "?");
    }

    #[test]
    fn raw_and_wire_values_are_removed_from_binary_responses() {
        let body = b"\xff\0one=a b+c two=a+b%2Bc three=a%20b%2Bc end";
        let response = protect("/ordinary", body, &["", "a b", "a b+c"]);
        assert_eq!(response.body, b"\xff\0one=* two=* three=* end");
        assert_eq!(response.headers[0].1, "/ordinary");
    }

    #[test]
    fn mixed_encodings_preserve_unmatched_binary_and_wire_bytes() {
        let body = b"\xff%zz=%61+b%2bc&keep=%2F%ff+%&label=a%20b+c\0";
        let response = protect("/ordinary", body, &["a b+c"]);
        assert_eq!(response.body, b"\xff%zz=*&keep=%2F%ff+%&label=*\0");
    }

    #[test]
    fn a_modified_byte_range_returns_an_explicit_error() {
        let filter = ResponseCredentials::from_injected(&[(
            "Authorization".into(),
            "Bearer catalog-fixture".into(),
        )])
        .unwrap();
        let response = HttpResponse {
            status: 206,
            headers: vec![("content-range".into(), "bytes 0-14/100".into())],
            body: b"catalog-fixture".to_vec(),
            version: "1.1".into(),
            reason: "Partial Content".into(),
        };
        let error = filter
            .protect(response, false)
            .err()
            .expect("must withhold the range");
        assert_eq!(error.kind(), io::ErrorKind::PermissionDenied);
        assert!(error.to_string().contains("response withheld"));
    }

    #[test]
    fn response_without_credentials_is_returned_intact() {
        let location = "../index?key=public+value#top";
        let response = protect(location, b"\x00\xffpublic", &[""]);
        assert_eq!(response.headers[0].1, location);
        assert_eq!(response.body, b"\x00\xffpublic");
    }
}
