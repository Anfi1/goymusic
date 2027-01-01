use super::*;
use std::net::TcpListener;

#[test]
fn invalid_index_never_uses_default_route() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    for name in ["0", "16777216", "-1", "NIC", " "] {
        let client = with_interface(Agent::config_builder(), Some(OsStr::new(name)));
        assert!(
            matches!(client.get(&url).call(), Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::InvalidInput)
        );
    }
    listener.set_nonblocking(true).unwrap();
    assert_eq!(
        listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[cfg(windows)]
mod windows_client {
    use super::*;
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpStream,
        thread,
        time::Duration,
    };

    const LIMIT: Duration = Duration::from_secs(3);

    fn client() -> Agent {
        let proxy = ureq::Proxy::new("http://127.0.0.1:1").unwrap();
        let builder = Agent::config_builder()
            .proxy(Some(proxy))
            .timeout_global(Some(LIMIT));
        with_interface(builder, Some(OsStr::new("1")))
    }

    fn header(socket: &mut TcpStream) {
        socket.set_read_timeout(Some(LIMIT)).unwrap();
        let mut reader = BufReader::new(socket);
        loop {
            let mut line = String::new();
            assert!(reader.read_line(&mut line).unwrap() > 0);
            if line == "\r\n" {
                return;
            }
        }
    }

    #[test]
    fn reuses_http_stream_and_ignores_proxy_only_for_selected_interface() {
        let proxy = ureq::Proxy::new("http://127.0.0.1:1").unwrap();
        let normal = with_interface(Agent::config_builder().proxy(Some(proxy)), None);
        assert!(normal.config().proxy().is_some());
        let client = client();
        assert!(client.config().proxy().is_none());
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            for n in 1..=2 {
                header(&mut stream);
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n{n}").unwrap();
            }
        });
        for n in 1..=2 {
            let body = client
                .get(&url)
                .call()
                .unwrap()
                .body_mut()
                .read_to_string()
                .unwrap();
            assert_eq!(body, n.to_string());
        }
        server.join().unwrap();
    }

    #[test]
    fn tls_still_uses_rustls_and_rejects_plaintext() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("https://{}/", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(LIMIT)).unwrap();
            let mut first = [0; 3];
            stream.read_exact(&mut first).unwrap();
            assert_eq!(&first[..2], &[0x16, 3]);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .unwrap();
        });
        assert!(client().get(&url).call().is_err());
        server.join().unwrap();
    }

    #[test]
    fn per_read_deadline_remains_effective() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let builder = Agent::config_builder()
            .timeout_global(Some(LIMIT))
            .timeout_per_read(Some(Duration::from_millis(60)));
        let client = with_interface(builder, Some(OsStr::new("1")));
        let result = client.get(&url).call();
        assert!(matches!(
            result,
            Err(Error::Timeout(ureq::Timeout::PerRead))
        ));
    }

    #[test]
    fn shutdown_interrupts_an_active_request() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let client = client();
        let request = client.clone();
        let worker = thread::spawn(move || request.get(&url).call());
        let (mut stream, _) = listener.accept().unwrap();
        header(&mut stream);
        client.shutdown();
        let result = worker.join().unwrap();
        assert!(result.is_err() && !matches!(result, Err(Error::Timeout(_))));
    }
}
