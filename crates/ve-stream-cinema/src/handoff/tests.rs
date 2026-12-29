use std::io::{BufRead, BufReader};

use super::*;

fn send(addr: SocketAddr, method: &str, path: &str, extra: &str) -> TcpStream {
    let mut socket = TcpStream::connect(addr).unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    write!(socket, "{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{extra}\r\n")
        .unwrap();
    socket
}

fn read(socket: &mut TcpStream) -> Vec<u8> {
    let mut bytes = vec![];
    socket.read_to_end(&mut bytes).unwrap();
    bytes
}

fn accept(origin: &TcpListener) -> (TcpStream, Vec<String>) {
    let (socket, _) = origin.accept().unwrap();
    socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let headers = BufReader::new(&socket)
        .lines()
        .map(|r| r.unwrap())
        .take_while(|line| !line.is_empty())
        .collect();
    (socket, headers)
}

#[test]
fn headers_seeks_and_original_bytes_survive_without_disclosing_target() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = origin.local_addr().unwrap();
    let target = "/clip%2Fname.MP4?b=G%2Bz%3D&a=2";
    let relay = Relay::open(&format!("http://{addr}{target}")).unwrap();
    let local = relay.local_url();
    assert_eq!(local, format!("http://{}/original.mp4", relay.addr));
    let peer = thread::spawn(move || {
        let (mut probe, head) = accept(&origin);
        assert!(head[0] == format!("HEAD {target} HTTP/1.1"));
        probe.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n").unwrap();
        let (mut seek, request) = accept(&origin);
        assert!(request[0] == format!("GET {target} HTTP/1.1"));
        assert!(
            request.iter().any(|h| h.eq_ignore_ascii_case("range: bytes=4-7"))
        );
        assert!(
            request
                .iter()
                .any(|h| h.eq_ignore_ascii_case("accept-encoding: identity"))
        );
        assert!(!request.iter().any(|h| h.contains("private")));
        seek.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Length: 4\r\nContent-Range: bytes 4-7/8\r\nSet-Cookie: private\r\nContent-Disposition: private\r\nConnection: close\r\n\r\n\x00\xFF\xA2\x10").unwrap();
        let (mut whole, _) = accept(&origin);
        whole.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n3\r\nabc\r\n5\r\ndefgh\r\n0\r\n\r\n").unwrap();
    });
    let head = read(&mut send(relay.addr, "HEAD", relay.route, ""));
    assert!(head.ends_with(b"\r\n\r\n"));
    let head = std::str::from_utf8(&head).unwrap();
    assert!(head.contains("Content-Length: 8\r\n"));
    assert!(head.contains("Accept-Ranges: bytes\r\n"));
    let seek = read(&mut send(
        relay.addr,
        "GET",
        relay.route,
        "Range: bytes=4-7\r\nAuthorization: private\r\nCookie: private\r\n",
    ));
    assert!(seek.starts_with(b"HTTP/1.1 206 "));
    assert!(seek.ends_with(b"\r\n\r\n\x00\xFF\xA2\x10"));
    let text = String::from_utf8_lossy(&seek);
    assert!(!text.contains("private") && !text.contains(target));
    assert!(text.contains("Content-Range: bytes 4-7/8\r\n"));
    let whole = read(&mut send(relay.addr, "GET", relay.route, ""));
    assert!(whole.ends_with(b"\r\n\r\nabcdefgh"));
    peer.join().unwrap();
}

#[test]
fn rejects_other_routes_origins_and_redirects() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let relay = Relay::open(&format!(
        "http://{}/source",
        origin.local_addr().unwrap()
    ))
    .unwrap();
    for (method, path, extra) in [
        ("POST", relay.route, ""),
        ("GET", "/other", ""),
        ("GET", relay.route, "Host: bad.invalid\r\n"),
        ("GET", relay.route, "Origin: null\r\n"),
        ("GET", relay.route, "Range: bytes=1-2,4-5\r\n"),
    ] {
        let bytes = read(&mut send(relay.addr, method, path, extra));
        assert!(bytes.starts_with(b"HTTP/1.1 404 "));
    }
    let peer = thread::spawn(move || {
        let (mut redirect, _) = accept(&origin);
        redirect.write_all(b"HTTP/1.1 302 Found\r\nLocation: /private\r\nContent-Length: 7\r\nConnection: close\r\n\r\nprivate").unwrap();
        let (mut end, _) = accept(&origin);
        end.write_all(b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */8\r\nContent-Length: 7\r\nConnection: close\r\n\r\nprivate").unwrap();
    });
    let redirect = read(&mut send(relay.addr, "GET", relay.route, ""));
    assert_eq!(redirect, BAD_GATEWAY);
    let end = read(&mut send(
        relay.addr,
        "GET",
        relay.route,
        "Range: bytes=20-\r\n",
    ));
    let end = String::from_utf8(end).unwrap();
    assert!(end.starts_with("HTTP/1.1 416 "));
    assert!(end.contains("Content-Range: bytes */8\r\n"));
    assert!(!end.contains("private"));
    peer.join().unwrap();
}

#[test]
fn simultaneous_seek_and_stop_while_the_original_transfer_is_blocked() {
    let origin = TcpListener::bind("127.0.0.1:0").unwrap();
    let relay = Relay::open(&format!(
        "http://{}/source",
        origin.local_addr().unwrap()
    ))
    .unwrap();
    let addr = relay.addr;
    let mut movie = send(addr, "GET", relay.route, "");
    let (mut active, _) = accept(&origin);
    active
        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 8\r\n\r\na")
        .unwrap();
    let mut seek = send(addr, "GET", relay.route, "Range: bytes=4-\r\n");
    let (mut next, _) = accept(&origin);
    next.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 4-7/8\r\nContent-Length: 4\r\n\r\nefgh").unwrap();
    assert!(read(&mut seek).ends_with(b"\r\n\r\nefgh"));
    let mut handoff = Handoff { relay: Some(relay), ..Handoff::default() };
    handoff.stop();
    let _ = read(&mut movie);
    assert!(TcpStream::connect(addr).is_err());
}

#[test]
fn rejects_inconsistent_seek_offsets_and_lengths() {
    assert!(valid_range("bytes=3-", "bytes 2-4/10", Some(3)).is_none());
    assert!(valid_range("bytes=3-", "bytes 3-4/10", Some(3)).is_none());
    assert!(valid_range("bytes=3-5", "bytes 3-6/10", Some(4)).is_none());
    assert!(valid_range("bytes=3-", "bytes 3-10/10", None).is_none());
    assert!(valid_range("bytes=-2", "bytes 8-9/10", Some(2)).is_some());
    assert!(valid_range("bytes=1-7", "bytes 1-3/10", Some(3)).is_some());
}
