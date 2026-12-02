use std::io::Cursor;

use super::*;

struct FixedTransport {
    status: u16,
    validators: UpstreamValidators,
}

impl Transport for FixedTransport {
    fn get_blocking(
        &self,
        _url: &str,
        range: Option<&str>,
    ) -> Result<TransportResponse, FetchError> {
        assert_eq!(range, Some("bytes=0-0"));
        Ok(TransportResponse {
            status: self.status,
            body: Box::new(Cursor::new(Vec::new())),
            validators: self.validators.clone(),
        })
    }
}

fn posted() -> UpstreamValidators {
    UpstreamValidators {
        last_modified: Some("Wed, 28 Oct 2026 18:21:52 GMT".to_owned()),
        etag: Some("W/\"259273723-1793211712085\"".to_owned()),
        size_bytes: Some(259_273_723),
    }
}

#[test]
fn probe_reports_validators_of_a_served_archive() {
    let transport = FixedTransport {
        status: 206,
        validators: posted(),
    };
    let probe = probe_upstream_archive(&transport, "https://example.invalid/a.zip").unwrap();
    assert!(probe.published);
    assert_eq!(probe.validators, posted());
}

#[test]
fn probe_treats_not_found_as_unpublished_without_validators() {
    for status in [404, 410] {
        let transport = FixedTransport {
            status,
            validators: posted(),
        };
        let probe = probe_upstream_archive(&transport, "https://example.invalid/a.zip").unwrap();
        assert!(!probe.published);
        assert_eq!(probe.validators, UpstreamValidators::default());
    }
}

#[test]
fn probe_surfaces_an_outage_as_an_error_not_as_unpublished() {
    let transport = FixedTransport {
        status: 503,
        validators: posted(),
    };
    let err = probe_upstream_archive(&transport, "https://example.invalid/a.zip").unwrap_err();
    assert!(matches!(err, FetchError::Status { status: 503, .. }));
}

#[test]
fn total_size_comes_from_content_range_or_whole_body_length() {
    assert_eq!(
        total_size_bytes(206, Some("bytes 0-0/259273723"), Some("1")),
        Some(259_273_723)
    );
    assert_eq!(
        total_size_bytes(200, None, Some("9116096")),
        Some(9_116_096)
    );
    assert_eq!(total_size_bytes(206, Some("bytes 0-0/*"), Some("1")), None);
    assert_eq!(total_size_bytes(404, None, Some("397")), None);
}

/// Serves one canned HTTP response per entry of `responses` on a local port and returns the
/// port plus the requests it received, in order.
fn serve(
    responses: Vec<&'static str>,
) -> (
    u16,
    std::sync::mpsc::Receiver<String>,
    std::thread::JoinHandle<()>,
) {
    use std::io::{BufRead, BufReader, Write};
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        for response in responses {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = String::new();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                request.push_str(&line);
            }
            tx.send(request).unwrap();
            stream.write_all(response.as_bytes()).unwrap();
        }
    });
    (port, rx, server)
}

#[test]
fn ureq_transport_sends_the_range_and_returns_error_statuses_as_answers() {
    let (port, requests, server) = serve(vec![
        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/1234\r\nContent-Length: 1\r\n\
         ETag: \"abc\"\r\nLast-Modified: Thu, 26 Nov 2026 00:00:00 GMT\r\nConnection: close\r\n\r\nP",
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
    ]);
    let transport = UreqTransport::new();
    let url = format!("http://127.0.0.1:{port}/archive.zip");

    let mut served = transport.get_blocking(&url, Some("bytes=0-0")).unwrap();
    let request = requests.recv().unwrap().to_ascii_lowercase();
    assert!(
        request.starts_with("get /archive.zip http/1.1"),
        "{request}"
    );
    assert!(request.contains("range: bytes=0-0"), "{request}");
    assert!(
        request.contains(&format!("user-agent: {}", USER_AGENT.to_ascii_lowercase())),
        "{request}"
    );
    assert_eq!(served.status, 206);
    assert_eq!(
        served.validators,
        UpstreamValidators {
            last_modified: Some("Thu, 26 Nov 2026 00:00:00 GMT".to_owned()),
            etag: Some("\"abc\"".to_owned()),
            size_bytes: Some(1234),
        }
    );
    let mut body = String::new();
    served.body.read_to_string(&mut body).unwrap();
    assert_eq!(body, "P");

    // A 404 is the authority's answer (not published), not a network failure to retry.
    let missing = transport.get_blocking(&url, None).unwrap();
    requests.recv().unwrap();
    assert_eq!(missing.status, 404);
    assert_eq!(missing.validators, UpstreamValidators::default());
    server.join().unwrap();
}

#[test]
fn hash_file_gives_the_standard_lowercase_sha256_hex() {
    // FIPS 180-2 test vector for "abc": the published `sha256_hex` must keep this exact form
    // across `sha2` releases.
    let path = std::env::temp_dir().join(format!("flightbag-hash-abc-{}", std::process::id()));
    std::fs::write(&path, b"abc").unwrap();
    let hashed = hash_file(&path);
    std::fs::remove_file(&path).unwrap();
    assert_eq!(
        hashed.unwrap(),
        (
            3,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad".to_owned()
        )
    );
}
