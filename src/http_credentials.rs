use std::borrow::Cow;
use std::io;

use aho_corasick::{AhoCorasick, MatchKind};
use percent_encoding::percent_decode;

use crate::os::{HttpRequest, HttpResponse, Kernel};

tokio::task_local! {
    // Scope this to the transport future. Concurrent public downloads keep their
    // native decoding behavior, even when an embedding app enables gzip.
    static PRESERVE_RESPONSE_ENCODING: bool;
}

#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn preserve_response_encoding() -> bool {
    PRESERVE_RESPONSE_ENCODING
        .try_with(|active| *active)
        .unwrap_or(false)
}

/// Whether a server answers this method by repeating the request it received,
/// so a credential added to the request would come back in the response.
pub(crate) fn echoes_request(method: &str) -> bool {
    let method = method.trim();
    method.eq_ignore_ascii_case("TRACE") || method.eq_ignore_ascii_case("TRACK")
}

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

    /// Ask every hop of an authenticated transfer for one complete, inspectable body.
    pub(crate) async fn send(
        &self,
        kernel: &dyn Kernel,
        mut request: HttpRequest,
    ) -> io::Result<HttpResponse> {
        let active = self.0.is_some();
        if active {
            request.headers.retain(|(name, _)| {
                !["accept-encoding", "te", "range", "if-range"]
                    .iter()
                    .any(|field| name.eq_ignore_ascii_case(field))
            });
            request
                .headers
                .push(("Accept-Encoding".into(), "identity".into()));
        }
        PRESERVE_RESPONSE_ENCODING
            .scope(active, kernel.http_request(request))
            .await
    }

    /// Return the response and whether its body or headers changed.
    pub(crate) fn protect(
        &self,
        mut response: HttpResponse,
        follow: bool,
        method: &str,
    ) -> io::Result<(HttpResponse, bool)> {
        let Some(secrets) = &self.0 else {
            return Ok((response, false));
        };
        // HEAD and bodyless status codes may describe an encoded representation.
        // Their headers still need filtering even when there are no bytes to inspect.
        let metadata_only = response.body.is_empty()
            && (method.eq_ignore_ascii_case("HEAD")
                || matches!(response.status, 100..=199 | 204 | 205 | 304));
        if !metadata_only
            && (response.status == 206
                || response.headers.iter().any(|(name, value)| {
                    name.eq_ignore_ascii_case("content-range")
                    // The transport removes chunk framing, but does not decode other transfer codings.
                    || (name.eq_ignore_ascii_case("transfer-encoding")
                        && !value.trim().eq_ignore_ascii_case("chunked"))
                    || (name.eq_ignore_ascii_case("content-encoding")
                        && !value
                            .split(',')
                            .all(|v| v.trim().eq_ignore_ascii_case("identity")))
                }))
        {
            return Err(withheld());
        }
        let changed_body = redacted(&response.body, secrets)?;
        let mut modified = changed_body.is_some();
        let header_count = response.headers.len();
        let mut headers = Vec::with_capacity(header_count);
        for (name, mut value) in response.headers {
            if name.eq_ignore_ascii_case("location") {
                match clean_location(&value, secrets)
                    .filter(|_| !contains_secret(name.as_bytes(), secrets))
                {
                    Some(Cow::Borrowed(_)) => {}
                    Some(Cow::Owned(clean)) => {
                        value = clean;
                        modified = true;
                    }
                    None if follow && (301..=308).contains(&response.status) => {
                        return Err(io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "redirect blocked to protect a request credential",
                        ));
                    }
                    None => continue,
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
                modified = true;
            }
            headers.push((name, value));
        }
        modified |= headers.len() != header_count;
        response.headers = headers;
        if let Some(body) = changed_body {
            response.body = body;
        }
        Ok((response, modified))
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

#[derive(Clone, Copy)]
enum Spelling {
    Wire,
    Url,
    Json,
}

/// Return the Unicode scalar and number of source bytes of one JSON escape.
fn json_escape(bytes: &[u8]) -> Option<(char, usize)> {
    let [b'\\', next, ..] = bytes else {
        return None;
    };
    let ch = match next {
        b'"' | b'\\' | b'/' => char::from(*next),
        b'b' => '\u{8}',
        b'f' => '\u{c}',
        b'n' => '\n',
        b'r' => '\r',
        b't' => '\t',
        b'u' => {
            let code_unit = |source: &[u8]| {
                source
                    .strip_prefix(br"\u")?
                    .get(..4)?
                    .iter()
                    .try_fold(0u16, |n, &digit| {
                        Some((n << 4) | char::from(digit).to_digit(16)? as u16)
                    })
            };
            let first = code_unit(bytes)?;
            if let Some(ch) = char::from_u32(u32::from(first)) {
                return Some((ch, 6));
            }
            let second = code_unit(&bytes[6..])?;
            return char::decode_utf16([first, second])
                .next()?
                .ok()
                .map(|ch| (ch, 12));
        }
        _ => return None,
    };
    Some((ch, 2))
}

/// Decoding is only for comparison. Preserve the spelling of bytes outside a match.
fn any_view(bytes: &[u8], mut visit: impl FnMut(&[u8], Spelling) -> bool) -> bool {
    if visit(bytes, Spelling::Wire) {
        return true;
    }
    let decoded: Cow<'_, [u8]> = percent_decode(bytes).into();
    if matches!(decoded, Cow::Owned(_)) && visit(&decoded, Spelling::Url) {
        return true;
    }
    if bytes.contains(&b'+') {
        let form: Vec<_> = bytes
            .iter()
            .map(|&b| if b == b'+' { b' ' } else { b })
            .collect();
        let decoded: Cow<'_, [u8]> = percent_decode(&form).into();
        if visit(&decoded, Spelling::Url) {
            return true;
        }
    }
    if bytes.contains(&b'\\') {
        let mut view = Vec::with_capacity(bytes.len());
        let mut remaining = bytes;
        while let Some((&byte, rest)) = remaining.split_first() {
            if let Some((ch, width)) = json_escape(remaining) {
                view.extend_from_slice(ch.encode_utf8(&mut [0; 4]).as_bytes());
                remaining = &remaining[width..];
            } else {
                view.push(byte);
                remaining = rest;
            }
        }
        return view.len() < bytes.len() && visit(&view, Spelling::Json);
    }
    false
}

fn contains_secret(bytes: &[u8], secrets: &AhoCorasick) -> bool {
    any_view(bytes, |view, _| secrets.is_match(view))
}

fn redacted(bytes: &[u8], secrets: &AhoCorasick) -> io::Result<Option<Vec<u8>>> {
    let mut covered = Vec::new();
    any_view(bytes, |view, spelling| {
        let mut decoded_pos = 0;
        let mut wire_pos = 0;
        // Matches arrive in order. Translate their endpoints back to wire offsets
        // without keeping an offset table for the whole response.
        let mut wire_offset = |end: usize| {
            if view.len() == bytes.len() {
                return end;
            }
            while decoded_pos < end {
                let remaining = &bytes[wire_pos..];
                let (consumed, produced) = match (spelling, remaining) {
                    (Spelling::Json, _) => {
                        json_escape(remaining).map_or((1, 1), |(ch, width)| (width, ch.len_utf8()))
                    }
                    (Spelling::Url, [b'%', hi, lo, ..])
                        if hi.is_ascii_hexdigit() && lo.is_ascii_hexdigit() =>
                    {
                        (3, 1)
                    }
                    _ => (1, 1),
                };
                wire_pos += consumed;
                decoded_pos += produced;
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
fn clean_location<'a>(location: &'a str, secrets: &AhoCorasick) -> Option<Cow<'a, str>> {
    if !contains_secret(location.as_bytes(), secrets) {
        return Some(Cow::Borrowed(location));
    }
    let (target, fragment) = location
        .split_once('#')
        .map_or((location, None), |(target, fragment)| {
            (target, Some(fragment))
        });
    let (path, query) = target
        .split_once('?')
        .map_or((target, None), |(path, query)| (path, Some(query)));
    if contains_secret(path.as_bytes(), secrets) {
        return None;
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
        return None;
    }
    Some(Cow::Owned(clean))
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
                "GET",
            )
            .unwrap()
            .0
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
    fn json_string_filter_preserves_unrelated_fields_and_escapes() {
        let response = protect(
            "/catalog",
            br#"{"label":"edition\"a\\b\nc","path":"a\\b"}"#,
            &["edition\"a\\b\nc"],
        );
        assert_eq!(response.body, br#"{"label":"*","path":"a\\b"}"#);
    }

    #[test]
    fn json_string_filter_recognizes_unicode_and_preserves_unrelated_spelling() {
        let body = br#"{ "label":"edition\u002bA", "label":"edition\u002BA", "mark":"\ud83d\udcda", "keep":"\u0026" }"#;
        let response = protect("/catalog", body, &["edition+A", "📚"]);
        assert_eq!(
            response.body,
            br#"{ "label":"*", "label":"*", "mark":"*", "keep":"\u0026" }"#
        );
    }

    #[test]
    fn mixed_text_keeps_unmatched_bytes_around_json_escapes() {
        let body = br#"12" print: {"edition":"spring\u002Bsummer"} / \u2603 / \uD800"#;
        let response = protect("/catalog", body, &["spring+summer"]);
        assert_eq!(
            response.body,
            br#"12" print: {"edition":"*"} / \u2603 / \uD800"#
        );
    }

    #[test]
    fn complete_chunked_response_is_allowed_after_transport_decodes_framing() {
        let filter = ResponseCredentials::from_injected(&[(
            "Authorization".into(),
            "Bearer catalog-fixture".into(),
        )])
        .unwrap();
        for (coding, expected_ok) in [("chunked", true), ("gzip, chunked", false)] {
            let response = HttpResponse {
                status: 200,
                headers: vec![("Transfer-Encoding".into(), coding.into())],
                body: b"page".to_vec(),
                version: "1.1".into(),
                reason: "OK".into(),
            };
            assert_eq!(
                filter.protect(response, false, "GET").is_ok(),
                expected_ok,
                "{coding}"
            );
        }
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
            .protect(response, false, "GET")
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
