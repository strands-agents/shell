use crate::http_credentials::{ResponseCredentials, echoes_request};
use crate::prelude::*;

const HELP: &str = "Usage: curl [OPTIONS] URL
Transfer data from or to a server.

Options:
  -s, --silent            Suppress progress output
  -S, --show-error        Show errors even when silent
  -o, --output FILE       Write output to FILE
  -X, --request METHOD    HTTP method (GET, POST, PUT, DELETE, PATCH, HEAD)
  -H, --header HEADER     Add header (e.g. 'Content-Type: application/json')
  -d, --data DATA         Request body (implies POST)
      --json DATA         JSON body (implies POST, sets Content-Type/Accept)
                          Use @filename to read from a file
  -f, --fail              Fail silently on HTTP errors (exit 22)
  -L, --location          Follow redirects
      --location-trusted  Follow redirects and send -H login headers to other origins
  -i, --include           Include response headers in output
  -I, --head              Fetch the headers only (HEAD request)
  -k, --insecure          Allow insecure TLS connections
  -v, --verbose           Verbose output
  -w, --write-out FORMAT  Output FORMAT after completion
  -b, --cookie DATA       Send cookies (name=value pairs)
  -u, --user USER:PASS    Basic authentication
  -A, --user-agent NAME   Send User-Agent NAME instead of the default
                          'curl/<shell version> (strands-shell)'; '' sends none
  -m, --max-time SECONDS  Maximum time allowed for the transfer
      --proto PROTOCOLS   Enable/disable PROTOCOLS
      --proto-redir PROTOCOLS
                          Enable/disable PROTOCOLS on redirect
  -g, --globoff           Disable URL globbing (always off)";

/// Methods whose credentials a `TRACE` or `TRACK` reply is checked for.
const GUARDED_METHODS: [&str; 7] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];

/// The `User-Agent` sent when neither `-A` nor `-H` names one.
const DEFAULT_USER_AGENT: &str = concat!("curl/", env!("CARGO_PKG_VERSION"), " (strands-shell)");

/// The protocols this `curl` speaks, as a `--proto`/`--proto-redir` allow set.
#[derive(Clone, Copy)]
struct Protocols {
    http: bool,
    https: bool,
}

impl Protocols {
    const ALL: Protocols = Protocols {
        http: true,
        https: true,
    };

    /// Apply curl's comma-separated `--proto` list to `self`, left to right.
    ///
    /// Each entry is a protocol name or `all`, with an optional modifier: `+`
    /// (allow, the default), `-` (deny), or `=` (allow only this). A protocol
    /// this `curl` does not speak is ignored, as curl ignores one it was not
    /// built with. Returns `None` for a malformed modifier.
    fn apply(mut self, list: &str) -> Option<Protocols> {
        for token in list.split(',').filter(|t| !t.is_empty()) {
            let name = token.trim_start_matches(['+', '-', '=']);
            let modifier = token[..token.len() - name.len()].chars().last();
            if name.is_empty() || !name.starts_with(|c: char| c.is_ascii_alphanumeric()) {
                return None;
            }
            let name = name.to_ascii_lowercase();
            let (http, https) = match name.as_str() {
                "all" => (true, true),
                "http" => (true, false),
                "https" => (false, true),
                _ => (false, false),
            };
            match modifier {
                Some('=') => {
                    self = Protocols { http, https };
                }
                Some('-') => {
                    self.http &= !http;
                    self.https &= !https;
                }
                _ => {
                    self.http |= http;
                    self.https |= https;
                }
            }
        }
        Some(self)
    }

    /// The scheme of `url` when this set refuses it.
    fn refuses(self, url: &str) -> Option<String> {
        let scheme = url
            .split_once("://")
            .map_or("http", |(s, _)| s)
            .to_ascii_lowercase();
        let allowed = match scheme.as_str() {
            "http" => self.http,
            "https" => self.https,
            _ => false,
        };
        (!allowed).then_some(scheme)
    }
}

/// Whether a `Location` value names its own scheme (`scheme://…`) rather than
/// a path relative to the current URL.
fn is_absolute(loc: &str) -> bool {
    loc.split_once("://").is_some_and(|(scheme, _)| {
        scheme.starts_with(|c: char| c.is_ascii_alphabetic())
            && scheme
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    })
}

/// Whether two URLs share scheme, host and port. An unparsable URL shares none.
fn same_origin(a: &str, b: &str) -> bool {
    match (url::Url::parse(a), url::Url::parse(b)) {
        (Ok(a), Ok(b)) => {
            a.scheme() == b.scheme()
                && a.host_str() == b.host_str()
                && a.port_or_known_default() == b.port_or_known_default()
        }
        _ => false,
    }
}

/// Whether a typed request header carries a login that goes only to the first origin.
/// curl limits `Authorization` and `Cookie` this way. Shell also limits
/// `Proxy-Authorization`, which curl sends on every hop: `curl` cannot tell whether
/// the kernel sends a hop through a proxy, and through an HTTPS tunnel the header would
/// reach the origin server.
fn is_login_header(name: &str) -> bool {
    ["authorization", "cookie", "proxy-authorization"]
        .iter()
        .any(|login| name.eq_ignore_ascii_case(login))
}

/// Resolve a path-relative `Location` (`name`, `../name`, `?q`) against the
/// current URL's path, ignoring its query and fragment, as RFC 3986 does.
fn resolve_relative(current_url: &str, loc: &str) -> String {
    match url::Url::parse(current_url).and_then(|base| base.join(loc)) {
        Ok(next) => next.into(),
        Err(_) => format!("{current_url}{loc}"),
    }
}

/// A response's status line and headers, as `-i` prints them.
fn header_block(resp: &crate::os::HttpResponse) -> String {
    let mut hdr = format!("HTTP/{} {} {}\r\n", resp.version, resp.status, resp.reason);
    for (name, value) in &resp.headers {
        hdr.push_str(&format!("{}: {}\r\n", name, value));
    }
    hdr.push_str("\r\n");
    hdr
}

/// The values a `-w` format can name.
struct WriteOut<'a> {
    /// The response status, or `0` when no response arrived.
    status: u16,
    content_type: &'a str,
    size_download: usize,
    url_effective: &'a str,
}

/// Expand a `-w` format in one pass, so a substituted value, such as a server's
/// `Content-Type`, is never itself read as a variable or an escape.
fn expand_write_out(fmt: &str, vars: &WriteOut) -> String {
    let mut s = String::new();
    let mut rest = fmt;
    while let Some(i) = rest.find(['%', '\\']) {
        s.push_str(&rest[..i]);
        rest = &rest[i..];
        if let Some(after) = rest.strip_prefix("\\n") {
            s.push('\n');
            rest = after;
            continue;
        }
        if let Some(after) = rest.strip_prefix("%{")
            && let Some(end) = after.find('}')
        {
            let value = match &after[..end] {
                "http_code" | "response_code" => Some(format!("{:03}", vars.status)),
                "content_type" => Some(vars.content_type.to_string()),
                "size_download" => Some(vars.size_download.to_string()),
                "url_effective" => Some(vars.url_effective.to_string()),
                _ => None,
            };
            if let Some(value) = value {
                s.push_str(&value);
                rest = &after[end + 1..];
                continue;
            }
        }
        // Not a token this `curl` knows: keep the character as written.
        s.push_str(&rest[..1]);
        rest = &rest[1..];
    }
    s.push_str(rest);
    s
}

/// Bound `fut` by the `--max-time` deadline, reporting a lapse as `TimedOut`.
#[cfg(not(target_arch = "wasm32"))]
async fn within<T>(
    deadline: Option<tokio::time::Instant>,
    fut: impl std::future::Future<Output = std::io::Result<T>>,
) -> std::io::Result<T> {
    match deadline {
        Some(d) => tokio::time::timeout_at(d, fut)
            .await
            .unwrap_or_else(|_| Err(std::io::ErrorKind::TimedOut.into())),
        None => fut.await,
    }
}

/// WASI HTTP calls block, so a deadline cannot interrupt one; `--max-time` is
/// accepted and not enforced.
#[cfg(target_arch = "wasm32")]
async fn within<T>(
    _deadline: Option<()>,
    fut: impl std::future::Future<Output = std::io::Result<T>>,
) -> std::io::Result<T> {
    fut.await
}

#[command("curl")]
async fn cmd_curl(os: &dyn Kernel, args: &[String]) -> CommandResult {
    let mut silent = false;
    let mut show_error = false;
    let mut output: Option<String> = None;
    let mut method: Option<String> = None;
    let mut headers: Vec<String> = Vec::new();
    let mut data: Option<String> = None;
    let mut fail = false;
    let mut follow = false;
    let mut location_trusted = false;
    let mut include = false;
    let mut head = false;
    let mut insecure = false;
    let mut verbose = false;
    let mut write_out: Option<String> = None;
    let mut cookies: Vec<String> = Vec::new();
    let mut user: Option<String> = None;
    let mut url: Option<String> = None;
    let mut user_agent: Option<String> = None;
    let mut max_time: Option<String> = None;
    let mut proto = Protocols::ALL;
    let mut proto_redir = Protocols::ALL;

    let mut parser = lexopt::Parser::from_args(args);
    while let Some(arg) = parser.next()? {
        match arg {
            Short('s') | Long("silent") => silent = true,
            Short('S') | Long("show-error") => show_error = true,
            Short('o') | Long("output") => output = Some(parser.value()?.string()?),
            Short('X') | Long("request") => method = Some(parser.value()?.string()?),
            Short('H') | Long("header") => headers.push(parser.value()?.string()?),
            Short('d') | Long("data") | Long("data-raw") => data = Some(parser.value()?.string()?),
            Long("json") => {
                let val = parser.value()?.string()?;
                let json_body = if let Some(path) = val.strip_prefix('@') {
                    let fd = io::open(os, path, OpenFlags::read()).await?;
                    let mut r = io::take_reader(fd)?;
                    let max_output = io::with_process(|p| p.max_output);
                    crate::os::read_to_string_limited(&mut r, max_output).await?
                } else {
                    val
                };
                data = Some(json_body);
                headers.push("Content-Type: application/json".into());
                headers.push("Accept: application/json".into());
            }
            Short('f') | Long("fail") => fail = true,
            Short('L') | Long("location") => follow = true,
            Long("location-trusted") => {
                follow = true;
                location_trusted = true;
            }
            Short('i') | Long("include") => include = true,
            Short('I') | Long("head") => head = true,
            Short('k') | Long("insecure") => insecure = true,
            Short('v') | Long("verbose") => verbose = true,
            Short('w') | Long("write-out") => write_out = Some(parser.value()?.string()?),
            Short('b') | Long("cookie") => cookies.push(parser.value()?.string()?),
            Short('u') | Long("user") => user = Some(parser.value()?.string()?),
            Short('A') | Long("user-agent") => user_agent = Some(parser.value()?.string()?),
            Short('m') | Long("max-time") => max_time = Some(parser.value()?.string()?),
            Long("proto") | Long("proto-redir") => {
                let redir = matches!(arg, Long("proto-redir"));
                let list = parser.value()?.string()?;
                let set = if redir { &mut proto_redir } else { &mut proto };
                // Each flag starts from every protocol, so the last one wins, as in curl.
                match Protocols::ALL.apply(&list) {
                    Some(p) => *set = p,
                    None => {
                        let mut w = io::stderr()?;
                        wprintln!(w, "curl: bad protocol list: {}", list)?;
                        return Ok(2);
                    }
                }
            }
            // This `curl` never expands `{}` or `[]` in a URL, so globbing is always off.
            Short('g') | Long("globoff") => {}
            Short('h') | Long("help") => {
                let mut w = io::stdout()?;
                wprintln!(w, "{}", HELP)?;
                return Ok(0);
            }
            Value(val) => url = Some(val.string()?),
            _ => return Err(arg.unexpected().into()),
        }
    }

    let url = match url {
        Some(u) => u,
        None => {
            let mut w = io::stderr()?;
            wprintln!(w, "curl: no URL specified")?;
            return Ok(2);
        }
    };

    let max_time = match max_time.as_deref().map(str::parse::<f64>) {
        None => None,
        // A limit too large to represent is no limit.
        Some(Ok(secs)) if secs.is_finite() && secs >= 0.0 => {
            std::time::Duration::try_from_secs_f64(secs)
                .ok()
                .filter(|d| !d.is_zero())
        }
        Some(_) => {
            let mut w = io::stderr()?;
            wprintln!(
                w,
                "curl: option --max-time: expected a proper numerical parameter"
            )?;
            return Ok(2);
        }
    };
    #[cfg(not(target_arch = "wasm32"))]
    let deadline = max_time.and_then(|d| tokio::time::Instant::now().checked_add(d));
    #[cfg(target_arch = "wasm32")]
    let deadline = max_time.map(|_| ());

    // `-H 'User-Agent: …'` takes precedence over `-A`, and `-A ''` sends none.
    if let Some(ua) = user_agent
        .or_else(|| Some(DEFAULT_USER_AGENT.into()))
        .filter(|ua| !ua.is_empty())
        && !headers.iter().any(|h| {
            h.split_once(':')
                .is_some_and(|(n, _)| n.trim().eq_ignore_ascii_case("user-agent"))
        })
    {
        headers.push(format!("User-Agent: {ua}"));
    }
    // Preserve an explicit Content-Type removal so POST data does not restore
    // the default after empty header values are discarded.
    let suppress_content_type = headers.iter().any(|h| {
        h.split_once(':').is_some_and(|(name, value)| {
            name.trim().eq_ignore_ascii_case("content-type") && value.trim().is_empty()
        })
    });
    // An empty `-H 'Name:'` is not sent. The client still derives Host from the
    // URL; unlike system curl, this does not omit Host from the wire request.
    headers.retain(|h| {
        h.split_once(':')
            .is_none_or(|(_, value)| !value.trim().is_empty())
    });

    if head && data.is_some() {
        if !silent {
            let mut w = io::stderr()?;
            wprintln!(
                w,
                "Warning: You can only select one HTTP request method! You asked for both POST \n\
                 Warning: (-d, --data) and HEAD (-I, --head)."
            )?;
        }
        return Ok(2);
    }
    // `-I` shows the headers and never a body, even when `-X` picks the method.
    let include = include || head;

    let method = method.unwrap_or_else(|| {
        if head {
            "HEAD".into()
        } else if data.is_some() {
            "POST".into()
        } else {
            "GET".into()
        }
    });

    let max_redirects = if follow { 10usize } else { 0 };
    let max_response = io::with_process(|p| p.max_output);

    // Take stderr once up front
    let mut err = io::stderr().ok();

    if verbose && let Some(ref mut w) = err {
        wprintln!(w, "> {} {} HTTP/1.1", method.to_uppercase(), &url)?;
        for h in &headers {
            wprintln!(w, "> {}", h)?;
        }
        wprintln!(w, ">")?;
    }

    // Manual redirect loop
    let mut current_url = url.clone();
    let mut redirects_left = max_redirects;
    // `-I` shows the headers of every redirect hop, not just the last.
    let mut hop_headers = String::new();
    let mut credentials = ResponseCredentials::default();
    let mut reported_modification = false;
    let resp = loop {
        // Build header list for this request
        let mut req_headers: Vec<(String, String)> = Vec::new();

        // User-specified headers. As in curl, login headers go only to the
        // origin of the URL the caller gave, unless `--location-trusted`.
        // `current_url != url` only saves parsing the URLs for the first request.
        let other_origin =
            !location_trusted && current_url != url && !same_origin(&url, &current_url);
        for h in &headers {
            if let Some((name, value)) = h.split_once(':') {
                let name = name.trim();
                if other_origin && is_login_header(name) {
                    continue;
                }
                req_headers.push((name.to_string(), value.trim().to_string()));
            }
        }

        // A redirect hop must pass both `--proto` and `--proto-redir`.
        let refused = proto.refuses(&current_url).or_else(|| {
            (redirects_left != max_redirects)
                .then(|| proto_redir.refuses(&current_url))
                .flatten()
        });
        if let Some(scheme) = refused {
            if (!silent || show_error)
                && let Some(ref mut w) = err
            {
                let why = if matches!(scheme.as_str(), "http" | "https") {
                    "disabled"
                } else {
                    "not supported"
                };
                wprintln!(w, "curl: (1) Protocol \"{}\" {}", scheme, why)?;
            }
            break Err(1);
        }

        // Inject credentials (only for original URL, not redirects)
        let initial_request = redirects_left == max_redirects;
        let mut request_url = current_url.clone();
        if initial_request {
            // Query param credentials — modify URL
            // Any kernel's credential stays off a request whose reply repeats it.
            // The reply is still checked for the credentials this URL has for
            // other methods, which the server may have kept from an earlier request.
            let (injected, guarded) = if echoes_request(&method) {
                let guarded: Vec<_> = GUARDED_METHODS
                    .iter()
                    .flat_map(|other| os.resolve_credential(&current_url, other))
                    .collect();
                (Vec::new(), guarded)
            } else {
                let injected = os.resolve_credential(&current_url, &method);
                (injected.clone(), injected)
            };
            credentials = ResponseCredentials::from_injected(&guarded)?;
            for (name, value) in injected {
                if name == "__query_param__" {
                    // The parameter goes into the query, ahead of any fragment:
                    // after a `#` it is part of the fragment and never sent.
                    let (base, fragment) = match request_url.split_once('#') {
                        Some((base, fragment)) => (base, Some(fragment)),
                        None => (request_url.as_str(), None),
                    };
                    let sep = if base.contains('?') { "&" } else { "?" };
                    request_url = match fragment {
                        Some(fragment) => format!("{base}{sep}{value}#{fragment}"),
                        None => format!("{base}{sep}{value}"),
                    };
                } else {
                    req_headers.push((name, value));
                }
            }

            // Default content-type for POST data, unless explicitly removed.
            if data.is_some() && !suppress_content_type {
                let has_ct = req_headers
                    .iter()
                    .any(|(n, _)| n.eq_ignore_ascii_case("content-type"));
                if !has_ct {
                    req_headers.push((
                        "Content-Type".to_string(),
                        "application/x-www-form-urlencoded".to_string(),
                    ));
                }
            }

            // Cookies
            if !cookies.is_empty() {
                req_headers.push(("Cookie".to_string(), cookies.join("; ")));
            }

            // Basic auth
            if let Some(ref creds) = user {
                let (u, p) = creds.split_once(':').unwrap_or((creds, ""));
                use std::io::Write as _;
                let mut encoded = Vec::new();
                write!(encoded, "{}:{}", u, p).unwrap();
                // Base64 encode credentials
                let b64 = crate::os::base64_encode(&encoded);
                req_headers.push(("Authorization".to_string(), format!("Basic {}", b64)));
            }
        }
        let http_req = crate::os::HttpRequest {
            method: method.clone(),
            url: request_url,
            headers: req_headers,
            body: if initial_request {
                data.as_ref().map(|d| d.as_bytes().to_vec())
            } else {
                None
            },
            insecure,
            max_response,
        };

        let result = within(deadline, credentials.send(os, http_req))
            .await
            .and_then(|response| credentials.protect(response, redirects_left > 0, &method));
        let (r, modified) = match result {
            Ok(r) => r,
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut => {
                if (!silent || show_error)
                    && let Some(ref mut w) = err
                {
                    wprintln!(w, "curl: (28) Operation timed out")?;
                }
                break Err(28);
            }
            Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => {
                if let Some(ref mut w) = err {
                    wprintln!(w, "curl: {}", e)?;
                }
                break Err(1);
            }
            Err(e) => {
                if (!silent || show_error)
                    && let Some(ref mut w) = err
                {
                    wprintln!(w, "curl: (6) {}", e)?;
                }
                break Err(6);
            }
        };
        if modified && !reported_modification {
            if let Some(ref mut w) = err {
                wprintln!(
                    w,
                    "curl: note: response modified to protect a request credential"
                )?;
            }
            reported_modification = true;
        }

        if redirects_left > 0
            && (301..=308).contains(&r.status)
            && let Some(loc) = r
                .headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("location"))
                .map(|(_, v)| v.clone())
                .filter(|loc| !loc.is_empty())
        {
            let next = if is_absolute(&loc) {
                loc
            } else if loc.starts_with("//") {
                let scheme = current_url
                    .split_once("://")
                    .map_or("http", |(scheme, _)| scheme);
                format!("{scheme}:{loc}")
            } else if loc.starts_with('/') {
                let scheme_end = current_url.find("://").map(|i| i + 3).unwrap_or(0);
                let host_end = current_url[scheme_end..]
                    .find('/')
                    .map(|i| i + scheme_end)
                    .unwrap_or(current_url.len());
                format!("{}{loc}", &current_url[..host_end])
            } else {
                resolve_relative(&current_url, &loc)
            };
            if verbose && let Some(ref mut w) = err {
                wprintln!(w, "* Redirecting to {next}")?;
            }
            if head {
                hop_headers.push_str(&header_block(&r));
            }
            current_url = next;
            redirects_left -= 1;
            continue;
        }
        break Ok(r);
    };
    let resp = match resp {
        Ok(resp) => resp,
        Err(code) => {
            // Headers already received survive a failed redirect hop.
            if !hop_headers.is_empty() || (code == 28 && write_out.is_some()) {
                let mut out = io::stdout()?;
                if !hop_headers.is_empty() {
                    if let Some(ref path) = output {
                        let fd = io::open(os, path, OpenFlags::write()).await?;
                        io::take_writer(fd)?
                            .write_all(hop_headers.as_bytes())
                            .await?;
                    } else {
                        out.write_all(hop_headers.as_bytes()).await?;
                    }
                }
                if code == 28
                    && let Some(ref fmt) = write_out
                {
                    let vars = WriteOut {
                        status: 0,
                        content_type: "",
                        size_download: 0,
                        url_effective: &current_url,
                    };
                    wprint!(out, "{}", expand_write_out(fmt, &vars))?;
                }
            }
            return Ok(code);
        }
    };

    let status_code = resp.status;
    let content_type = resp
        .headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-type"))
        .map_or("", |(_, v)| v.as_str());

    // `-o` takes the body and the `-i` headers; `-w` always goes to stdout.
    let mut out = io::stdout()?;

    let mut included: Option<String> = None;
    if verbose || include {
        let hdr = header_block(&resp);
        if include {
            included = Some(hop_headers + &hdr);
        } else if let Some(ref mut w) = err {
            w.write_all(hdr.as_bytes()).await?;
        }
    }

    if fail && status_code >= 400 {
        // `-I` still shows the error response's headers, as curl does.
        if head && let Some(ref hdr) = included {
            if let Some(ref path) = output {
                let fd = io::open(os, path, OpenFlags::write()).await?;
                io::take_writer(fd)?.write_all(hdr.as_bytes()).await?;
            } else {
                out.write_all(hdr.as_bytes()).await?;
            }
        }
        if show_error && let Some(ref mut w) = err {
            wprintln!(
                w,
                "curl: (22) The requested URL returned error: {}",
                status_code
            )?;
        }
        if let Some(ref fmt) = write_out {
            let vars = WriteOut {
                status: status_code,
                content_type,
                size_download: 0,
                url_effective: &current_url,
            };
            wprint!(out, "{}", expand_write_out(fmt, &vars))?;
        }
        return Ok(22);
    }

    let body_bytes: &[u8] = if head { &[] } else { &resp.body };

    if let Some(ref path) = output {
        let fd = io::open(os, path, OpenFlags::write()).await?;
        let mut w = io::take_writer(fd)?;
        if let Some(ref hdr) = included {
            w.write_all(hdr.as_bytes()).await?;
        }
        w.write_all(body_bytes).await?;
    } else {
        if let Some(ref hdr) = included {
            out.write_all(hdr.as_bytes()).await?;
        }
        out.write_all(body_bytes).await?;
    }

    if let Some(ref fmt) = write_out {
        let vars = WriteOut {
            status: status_code,
            content_type,
            size_download: body_bytes.len(),
            url_effective: &current_url,
        };
        wprint!(out, "{}", expand_write_out(fmt, &vars))?;
    }

    Ok(0)
}

#[cfg(test)]
mod tests {
    use super::same_origin;

    #[test]
    fn same_origin_compares_scheme_host_and_port() {
        assert!(same_origin("http://a.test/x", "http://A.TEST:80/y?q"));
        assert!(same_origin("https://a.test/", "https://a.test:443/z"));
        assert!(same_origin("http://[::1]:80/", "http://[::1]/"));
        assert!(same_origin("http://u:p@a.test/", "http://a.test/"));
        assert!(!same_origin("https://a.test/", "http://a.test/"));
        assert!(!same_origin("https://a.test:8443/", "http://a.test:8443/"));
        assert!(!same_origin("http://a.test/", "http://a.test:8080/"));
        assert!(!same_origin("http://a.test/", "http://b.test/"));
        assert!(!same_origin("http://a.test/", "http://a.test./"));
        assert!(!same_origin("http://a.test/", "not a url"));
    }
}
