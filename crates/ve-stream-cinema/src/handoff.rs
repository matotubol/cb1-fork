//! Serve a single original to Kodi without disclosing its signed URL.
use std::{
    io::{self, Read, Write},
    net::{Shutdown, SocketAddr, TcpListener, TcpStream},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::Duration,
};

use ureq::{
    Agent,
    http::{Request, Uri},
};

use crate::{Client, Error, Result, Stream};

mod helper;
#[cfg(test)]
mod tests;
use helper::Helper;

#[derive(Default)]
pub(crate) struct Handoff {
    relay: Option<Relay>,
    helper: Option<Helper>,
}

impl Handoff {
    pub(crate) fn play(
        &mut self,
        client: &mut Client,
        stream: &Stream,
    ) -> Result<String> {
        self.stop();
        let media =
            client.resolve_with(stream, || Helper::port(&mut self.helper))?;
        let relay =
            Relay::open(&media.into_url()).map_err(|_| Error::Network)?;
        let local = relay.local_url();
        self.relay = Some(relay);
        Ok(local)
    }

    pub(crate) fn stop(&mut self) {
        self.relay = None;
    }
}

struct Relay {
    addr: SocketAddr,
    route: &'static str,
    stopped: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl Relay {
    // The target comes only from Client::resolve_with. Parse directly as
    // an HTTP URI to preserve the provider's escaping and query order.
    fn open(source: &str) -> io::Result<Self> {
        let uri: Uri =
            source.parse().map_err(|_| io::ErrorKind::InvalidInput)?;
        let mp4 = uri.path().to_ascii_lowercase().ends_with(".mp4");
        let route = if mp4 { "/original.mp4" } else { "/original.mkv" };
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let addr = listener.local_addr()?;
        listener.set_nonblocking(true)?;
        let stopped = Arc::new(AtomicBool::new(false));
        let stop = stopped.clone();
        let worker = thread::Builder::new().spawn(move || {
            let agent = Agent::new_with_config(
                Agent::config_builder()
                    .proxy(None)
                    .max_redirects(0)
                    .http_status_as_error(false)
                    .timeout_resolve(Some(Duration::from_secs(5)))
                    .timeout_connect(Some(Duration::from_secs(5)))
                    .timeout_recv_response(Some(Duration::from_secs(15)))
                    .timeout_per_read(Some(Duration::from_secs(15)))
                    .timeout_per_write(Some(Duration::from_secs(15)))
                    .build(),
            );
            // Kodi may open a seek before closing the earlier range.
            let mut active: Vec<(TcpStream, JoinHandle<()>)> = Vec::new();
            while !stop.load(Ordering::Acquire) {
                let mut sock = match listener.accept() {
                    Ok((socket, _)) => socket,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::park_timeout(Duration::from_millis(15));
                        continue;
                    }
                    Err(_) => break,
                };
                active.retain(|(_, handle)| !handle.is_finished());
                if active.len() >= 6 {
                    continue;
                }
                let Ok(copy) = sock.try_clone() else { continue };
                let (agent, uri) = (agent.clone(), uri.clone());
                let job = thread::Builder::new().spawn(move || {
                    let _ = respond(&mut sock, &agent, &uri, addr, route);
                    // The listener owns a duplicate for immediate stop.
                    let _ = sock.shutdown(Shutdown::Both);
                });
                if let Ok(handle) = job {
                    active.push((copy, handle));
                }
            }
            for (socket, _) in active {
                let _ = socket.shutdown(Shutdown::Both);
            }
        })?;
        Ok(Self { addr, route, stopped, worker: Some(worker) })
    }

    fn local_url(&self) -> String {
        format!("http://{}{}", self.addr, self.route)
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::Release);
        if let Some(worker) = self.worker.take() {
            worker.thread().unpark();
            let _ = worker.join();
        }
    }
}

// One request per connection. Only the Range header crosses the boundary.
// Neither a Kodi URL parameter nor a local HTTP client can choose a target.
fn request(
    sock: &mut TcpStream,
    addr: SocketAddr,
    route: &str,
    uri: &Uri,
) -> Option<Request<()>> {
    let mut buf = [0; 8192];
    let mut used = 0;
    loop {
        let count = sock.read(&mut buf[used..]).ok()?;
        if count == 0 {
            return None;
        }
        used += count;
        let mut headers = [httparse::EMPTY_HEADER; 48];
        let mut req = httparse::Request::new(&mut headers);
        if req.parse(&buf[..used]).ok()?.is_partial() {
            continue;
        }
        if req.path != Some(route)
            || !matches!(req.method, Some("GET" | "HEAD"))
        {
            return None;
        }
        let mut host = None;
        let mut range = None;
        for header in req.headers {
            let value = std::str::from_utf8(header.value).ok()?;
            match header.name.to_ascii_lowercase().as_str() {
                "host" if host.is_none() => host = Some(value),
                "range" if range.is_none() => range = Some(value),
                "host" | "range" | "origin" | "referer" | "sec-fetch-site" => {
                    return None;
                }
                _ => {}
            }
        }
        if host? != addr.to_string() {
            return None;
        }
        let mut out = Request::builder()
            .method(req.method?)
            .uri(uri)
            .header("Accept-Encoding", "identity");
        if let Some(value) = range {
            let (start, end) =
                value.strip_prefix("bytes=")?.split_once('-')?;
            if (start.is_empty() && end.is_empty())
                || !start
                    .bytes()
                    .chain(end.bytes())
                    .all(|b| b.is_ascii_digit())
            {
                return None;
            }
            out = out.header("Range", value);
        }
        return out.body(()).ok();
    }
}

// Match VideoEngine's byte-range checks before Kodi reads a seek response.
// A server can cap the requested end, but must start at the requested byte.
fn valid_range(
    request: &str,
    response: &str,
    length: Option<u64>,
) -> Option<()> {
    let (begin, end) = request.strip_prefix("bytes=")?.split_once('-')?;
    let (span, total) = response.strip_prefix("bytes ")?.split_once('/')?;
    let total = total.parse::<u64>().ok()?;
    let (first, last) = span.split_once('-')?;
    let (first, last) =
        (first.parse::<u64>().ok()?, last.parse::<u64>().ok()?);
    let offset = if begin.is_empty() {
        total.saturating_sub(end.parse().ok()?)
    } else {
        if !end.is_empty() && last > end.parse::<u64>().ok()? {
            return None;
        }
        begin.parse().ok()?
    };
    (first == offset
        && first <= last
        && last < total
        && length.is_none_or(|n| n == last - first + 1))
    .then_some(())
}

const BAD_GATEWAY: &[u8] = b"HTTP/1.1 502 Bad Gateway\r\nConnection: close\r\nContent-Length: 0\r\n\r\n";

fn respond(
    socket: &mut TcpStream,
    agent: &Agent,
    uri: &Uri,
    addr: SocketAddr,
    route: &str,
) -> io::Result<()> {
    socket.set_read_timeout(Some(Duration::from_secs(3)))?;
    let Some(req) = request(socket, addr, route, uri) else {
        return socket.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\nContent-Length: 0\r\n\r\n");
    };
    let get = req.method() == "GET";
    let range = req.headers().get("range").cloned();
    let Ok(mut response) = agent.run(req) else {
        return socket.write_all(BAD_GATEWAY);
    };
    let headers = response.headers();
    let status = response.status();
    let length = headers
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());
    let content_range =
        headers.get("content-range").and_then(|v| v.to_str().ok());
    if !matches!(status.as_u16(), 200 | 206 | 416)
        || headers.get_all("content-encoding").iter().any(|e| e != "identity")
    {
        return socket.write_all(BAD_GATEWAY);
    }
    if status == 206
        && range
            .as_ref()
            .and_then(|v| v.to_str().ok())
            .zip(content_range)
            .and_then(|(req, res)| valid_range(req, res, length))
            .is_none()
    {
        return socket.write_all(BAD_GATEWAY);
    }
    // Never pass through provider cookies, locations, error bodies or names.
    write!(socket, "HTTP/1.1 {status}\r\nConnection: close\r\n")?;
    if status == 206
        && let Some(range) = content_range
    {
        write!(socket, "Content-Range: {range}\r\n")?;
    }
    if status == 416 {
        if let Some(total) = content_range
            .and_then(|s| s.strip_prefix("bytes */"))
            .and_then(|v| v.parse::<u64>().ok())
        {
            write!(socket, "Content-Range: bytes */{total}\r\n")?;
        }
        return socket.write_all(b"Content-Length: 0\r\n\r\n");
    }
    if !headers.contains_key("transfer-encoding")
        && let Some(len) = length
    {
        write!(socket, "Content-Length: {len}\r\n")?;
    }
    if status == 206
        || headers.get("accept-ranges").is_some_and(|v| v == "bytes")
    {
        socket.write_all(b"Accept-Ranges: bytes\r\n")?;
    }
    let kind =
        if route.ends_with(".mp4") { "video/mp4" } else { "video/x-matroska" };
    write!(socket, "Content-Type: {kind}\r\n\r\n")?;
    if get {
        io::copy(&mut response.body_mut().as_reader(), socket)?;
    }
    Ok(())
}
