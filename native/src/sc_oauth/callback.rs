use super::*;
use std::{
    io::{ErrorKind, Read, Write},
    net::TcpStream,
    thread,
};
const MAX_HEADER_BYTES: usize = 8192;
const POLL_STEP: Duration = Duration::from_millis(25);
const CONN_BUDGET: Duration = Duration::from_millis(300);
#[derive(Debug, PartialEq, Eq)]
enum Parsed {
    Code(String),
    Denied,
    Ignored,
}

pub(super) fn receive(
    listener: TcpListener,
    state: &str,
    cancelled: impl Fn() -> bool,
    timeout: Duration,
) -> Result<String, SignInIssue> {
    if state.trim().is_empty() {
        return Err(SignInIssue::Verification);
    }
    let port = listener
        .local_addr()
        .map_err(|_| SignInIssue::Verification)?
        .port();
    listener
        .set_nonblocking(true)
        .map_err(|_| SignInIssue::Verification)?;
    let deadline = Instant::now() + timeout;
    loop {
        if cancelled() {
            return Err(SignInIssue::Closed);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(SignInIssue::Timeout);
        }
        match listener.accept() {
            Ok((mut stream, _)) => {
                if let Some(raw) = read_headers(&mut stream, deadline, &cancelled)? {
                    match parse_request(&raw, port, state) {
                        Parsed::Code(code) => {
                            write_response(
                                &mut stream,
                                "200 OK",
                                "Response received. Return to GoyMusic to check sign-in.",
                            );
                            return Ok(code);
                        }
                        Parsed::Denied => {
                            write_response(
                                &mut stream,
                                "400 Bad Request",
                                "Sign-in failed. You can close this tab.",
                            );
                            return Err(SignInIssue::Closed);
                        }
                        Parsed::Ignored => {
                            write_response(&mut stream, "400 Bad Request", "Ignored.")
                        }
                    }
                }
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                thread::sleep(POLL_STEP.min(deadline - now))
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(_) => return Err(SignInIssue::Verification),
        }
    }
}

fn read_headers(
    stream: &mut TcpStream,
    deadline: Instant,
    cancelled: &impl Fn() -> bool,
) -> Result<Option<Vec<u8>>, SignInIssue> {
    // В Windows принятый сокет может наследовать неблокирующий режим.
    if stream.set_nonblocking(false).is_err() {
        return Ok(None);
    }
    let conn_deadline = deadline.min(Instant::now() + CONN_BUDGET);
    let (mut buf, mut chunk) = (Vec::new(), [0u8; 1024]);
    loop {
        if cancelled() {
            return Err(SignInIssue::Closed);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(SignInIssue::Timeout);
        } else if now >= conn_deadline {
            return Ok(None);
        }
        if stream
            .set_read_timeout(Some(POLL_STEP.min(conn_deadline - now)))
            .is_err()
        {
            return Ok(None);
        }
        let limit = (MAX_HEADER_BYTES - buf.len()).min(chunk.len());
        match stream.read(&mut chunk[..limit]) {
            Ok(0) => return Ok(None),
            Ok(n) => {
                buf.extend_from_slice(&chunk[..n]);
                if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                    buf.truncate(pos + 4);
                    return Ok(Some(buf));
                }
                if buf.len() >= MAX_HEADER_BYTES {
                    return Ok(None);
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                ) => {}
            Err(_) => return Ok(None),
        }
    }
}

fn parse_request(raw: &[u8], port: u16, expected_state: &str) -> Parsed {
    if expected_state.trim().is_empty() || raw.len() > MAX_HEADER_BYTES {
        return Parsed::Ignored;
    }
    let Some((head, _)) = std::str::from_utf8(raw)
        .ok()
        .and_then(|s| s.split_once("\r\n\r\n"))
    else {
        return Parsed::Ignored;
    };
    let mut lines = head.split("\r\n");
    let mut parts = lines.next().unwrap_or("").split(' ');
    let (Some("GET"), Some(target), Some("HTTP/1.1"), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Parsed::Ignored;
    };
    if !target.starts_with("/sc/callback?")
        || target.contains('#')
        || target.bytes().any(|b| b.is_ascii_control())
    {
        return Parsed::Ignored;
    }
    let expected_host = format!("127.0.0.1:{port}");
    let mut host_seen = false;
    for line in lines {
        let Some((name, val)) = line.split_once(':') else {
            return Parsed::Ignored;
        };
        if line.contains(['\r', '\n'])
            || name.is_empty()
            || name.bytes().any(|b| b <= 0x20 || b == 0x7f)
        {
            return Parsed::Ignored;
        }
        if name.eq_ignore_ascii_case("host") {
            if host_seen || val.trim_matches(|c| c == ' ' || c == '\t') != expected_host {
                return Parsed::Ignored;
            }
            host_seen = true;
        }
    }
    let Ok(url) = Url::parse(&format!("http://{expected_host}{target}")) else {
        return Parsed::Ignored;
    };
    if !host_seen || url.path() != "/sc/callback" || url.fragment().is_some() {
        return Parsed::Ignored;
    }
    let (mut state_seen, mut code, mut error) = (false, None, None);
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "state" if !state_seen && v == expected_state => state_seen = true,
            "code"
                if code.is_none() && v.bytes().all(|b| b.is_ascii_graphic()) && !v.is_empty() =>
            {
                code = Some(v.into_owned())
            }
            "error"
                if error.is_none() && v.bytes().all(|b| b.is_ascii_graphic()) && !v.is_empty() =>
            {
                error = Some(v.into_owned())
            }
            "state" | "code" | "error" => return Parsed::Ignored,
            _ => {}
        }
    }
    match (state_seen, code, error) {
        (true, Some(c), None) => Parsed::Code(c),
        (true, None, Some(_)) => Parsed::Denied,
        _ => Parsed::Ignored,
    }
}

fn write_response(stream: &mut TcpStream, status: &str, body: &str) {
    if stream.set_write_timeout(Some(CONN_BUDGET)).is_err() {
        return;
    }
    let _ = write!(stream, "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Length: {}\r\nCache-Control: no-store\r\nPragma: no-cache\r\nReferrer-Policy: no-referrer\r\nX-Content-Type-Options: nosniff\r\nConnection: close\r\n\r\n{body}", body.len());
    let _ = stream.flush();
}

#[cfg(test)]
mod tests {
    use super::{parse_request, Parsed};
    #[test]
    fn parses_callback_requests() {
        assert_eq!(
            parse_request(
                b"GET /sc/callback?state=s1&code=c1 HTTP/1.1\r\nHost: 127.0.0.1:4321\r\n\r\n",
                4321,
                "s1"
            ),
            Parsed::Code("c1".into())
        );
        assert_eq!(parse_request(b"GET /sc/callback?state=s1&error=access_denied HTTP/1.1\r\nHost: 127.0.0.1:4321\r\n\r\n", 4321, "s1"), Parsed::Denied);
        for req in [
            "GET /sc/callback?state=s1&code=c1 HTTP/1.1\r\nHost: localhost:4321\r\n\r\n", "GET /other?state=s1&code=c1 HTTP/1.1\r\nHost: 127.0.0.1:4321\r\n\r\n",
            "GET /sc/callback?state=bad&code=c1 HTTP/1.1\r\nHost: 127.0.0.1:4321\r\n\r\n", "GET /sc/callback?state=s1&state=s1&code=c1 HTTP/1.1\r\nHost: 127.0.0.1:4321\r\n\r\n",
            "GET /sc/callback?state=s1&code=a&code=b HTTP/1.1\r\nHost: 127.0.0.1:4321\r\n\r\n", "GET /sc/callback?state=s1&code=a&error=e HTTP/1.1\r\nHost: 127.0.0.1:4321\r\n\r\n",
            "GET /sc/callback?state=s1&code=%20 HTTP/1.1\r\nHost: 127.0.0.1:4321\r\n\r\n", "GET /sc/callback?state=s1&code=c1 HTTP/1.1\r\nHost: 127.0.0.1:4321\r\nHost: 127.0.0.1:4321\r\n\r\n",
        ] { assert_eq!(parse_request(req.as_bytes(), 4321, "s1"), Parsed::Ignored); }
    }
}
