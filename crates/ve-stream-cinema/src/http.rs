use std::{
    io::Read,
    sync::Mutex,
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use chrono::DateTime;
use serde_json::Value;
use ureq::{
    Agent,
    http::{Method, Request, Response, request::Builder},
};

use crate::{BASE, Client, Error, Result, VERSION};

pub(super) trait Transport: Send {
    fn now(&self) -> u64;
    fn exchange(
        &mut self,
        request: Request<Vec<u8>>,
    ) -> Result<Response<Vec<u8>>>;
}

pub(super) struct Https;

impl Transport for Https {
    fn now(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs()
    }

    fn exchange(
        &mut self,
        request: Request<Vec<u8>>,
    ) -> Result<Response<Vec<u8>>> {
        // Serialize even independent profiles through body completion. A
        // fresh agent like requests.request avoids stale socket retries.
        static SERIAL: Mutex<()> = Mutex::new(());
        let _guard = SERIAL.lock().map_err(|_| Error::Busy)?;
        thread::sleep(Duration::from_secs(1));
        // Only SC Helper uses HTTP. Bypass system proxies for the local
        // credential-bearing /play request.
        let local = request.uri().host() == Some("127.0.0.1");
        let seconds = if local {
            35
        } else if request.uri().host() == Some(crate::artwork::HOST) {
            5
        } else {
            10
        };
        let mut config = Agent::config_builder()
            .https_only(!local)
            .timeout_global(Some(Duration::from_secs(seconds)))
            .max_redirects(0)
            .http_status_as_error(false);
        if local {
            config = config.proxy(None);
        }
        exchange(&Agent::new_with_config(config.build()), request)
    }
}

fn exchange(
    agent: &Agent,
    request: Request<Vec<u8>>,
) -> Result<Response<Vec<u8>>> {
    let limit = if request.uri().host() == Some(crate::artwork::HOST) {
        4 * 1024 * 1024
    } else {
        16 * 1024 * 1024
    };
    let response = if request.method() == Method::GET {
        agent.run(request.map(|_| ()))
    } else {
        agent.run(request)
    }
    .map_err(|_| Error::Network)?;
    let (parts, mut body) = response.into_parts();
    let data = if parts.status.is_success() {
        let bytes = body
            .with_config()
            .limit(limit)
            .read_to_vec()
            .map_err(|_| Error::Network)?;
        let reader: Box<dyn Read + '_> = match parts
            .headers
            .get("content-encoding")
            .and_then(|v| v.to_str().ok())
        {
            Some("gzip") => {
                Box::new(flate2::read::GzDecoder::new(bytes.as_slice()))
            }
            Some("deflate") => {
                Box::new(flate2::read::ZlibDecoder::new(bytes.as_slice()))
            }
            _ => Box::new(bytes.as_slice()),
        };
        let mut output = Vec::new();
        reader
            .take(limit + 1)
            .read_to_end(&mut output)
            .map_err(|_| Error::Response)?;
        if output.len() as u64 > limit {
            return Err(Error::Response);
        }
        output
    } else {
        Vec::new()
    };
    Ok(Response::from_parts(parts, data))
}

fn retry_seconds(value: &str, now: u64) -> Option<u64> {
    value.trim().parse().ok().or_else(|| {
        let date = DateTime::parse_from_rfc2822(value).ok()?;
        Some(u64::try_from(date.timestamp()).ok()?.saturating_sub(now))
    })
}

// For single-season shows SC redirects /FGet/<id> to /FGet/<id>/1.
// Construct the only permitted destination ourselves. Never send the SC
// token to a server-supplied host, another route or a changed query.
fn first_season_url(show: &str, location: &str) -> Option<String> {
    let (path, query) = show.split_once('?')?;
    let id = path.strip_prefix(BASE)?.strip_prefix("/FGet/")?;
    if id.is_empty()
        || !id.bytes().all(|b| {
            b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')
        })
    {
        return None;
    }
    let expected = format!("{path}/1?{query}");
    let target = url::Url::parse(show).ok()?.join(location).ok()?;
    (target.as_str() == expected).then_some(expected)
}

fn success(response: Response<Vec<u8>>) -> Result<Response<Vec<u8>>> {
    if response.status().is_success() {
        Ok(response)
    } else {
        Err(Error::Status(response.status().as_u16()))
    }
}

impl Client {
    pub(super) fn check_wait(&self) -> Result<()> {
        let delay = self.blocked_until.saturating_sub(self.transport.now());
        if delay != 0 {
            return Err(Error::Wait(delay));
        }
        Ok(())
    }

    fn wait_until(&mut self, until: u64) -> Result<()> {
        self.blocked_until = self.blocked_until.max(until);
        self.db.save("wait", &self.blocked_until)
    }

    // Only explicit throttling should block a later user action. A login
    // attempt already has a separate durable guard against silent retries.
    pub(super) fn send(
        &mut self,
        builder: Builder,
        body: Vec<u8>,
    ) -> Result<Response<Vec<u8>>> {
        success(self.send_once(builder, body)?)
    }

    fn send_once(
        &mut self,
        builder: Builder,
        body: Vec<u8>,
    ) -> Result<Response<Vec<u8>>> {
        self.check_wait()?;
        let mut req = builder
            .header("Accept", "*/*")
            .header("Accept-Encoding", "gzip, deflate")
            .header("Connection", "keep-alive")
            .body(body)
            .map_err(|_| Error::Profile)?;
        if !req.headers().contains_key("User-Agent") {
            let ua =
                format!("python-requests/{}", self.settings.requests_version);
            req.headers_mut()
                .insert("User-Agent", ua.parse().map_err(|_| Error::Profile)?);
        }
        if req.method() == Method::POST && req.body().is_empty() {
            req.headers_mut().insert(
                "Content-Length",
                "0".parse().expect("valid HTTP length"),
            );
        }
        let resp = self.transport.exchange(req)?;
        let code = resp.status().as_u16();
        let now = self.transport.now();
        let retry = resp
            .headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| retry_seconds(v, now));
        if code == 429 || retry.is_some() {
            let delay = retry.unwrap_or(300);
            self.wait_until(now.saturating_add(delay))?;
            if !resp.status().is_success() {
                return Err(Error::Wait(delay));
            }
        }
        Ok(resp)
    }

    pub(super) fn request_api(
        &mut self,
        url: &str,
        directory: bool,
    ) -> Result<Value> {
        self.authorize()?;
        let mut response = self.send_once(self.api_get(url), Vec::new())?;
        if directory
            && response.status() == 302
            && let Some(target) = response
                .headers()
                .get("Location")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| first_season_url(url, v))
        {
            // One hop only. Reuse normal throttling and status checks.
            response = self.send_once(self.api_get(&target), Vec::new())?;
        }
        if self.state.tv_user.is_some()
            && matches!(response.status().as_u16(), 401 | 403)
        {
            return self.sc_denied();
        }
        let data = self.decode_json(success(response)?.body())?;
        if crate::auth::denied(&data) {
            return self.sc_denied();
        }
        if data.get("error").is_some() {
            return Err(Error::Access);
        }
        Ok(data)
    }

    fn api_get(&self, url: &str) -> Builder {
        self.sc_request(Request::get(url))
            .header("X-AUTH-TOKEN", &self.state.token)
    }

    pub(super) fn json(
        &mut self,
        builder: Builder,
        body: Vec<u8>,
    ) -> Result<Value> {
        let resp = self.send(builder, body)?;
        self.decode_json(resp.body())
    }

    fn decode_json(&mut self, body: &[u8]) -> Result<Value> {
        let Ok(value @ Value::Object(_)) =
            serde_json::from_slice::<Value>(body)
        else {
            return Err(Error::Response);
        };
        // A provider can report throttling in an HTTP 200 envelope.
        let delay = value["retry_after"]
            .as_u64()
            .or_else(|| value["retry_after"].as_str()?.parse().ok());
        if delay.is_some()
            || ["error", "code", "status"]
                .iter()
                .any(|k| value[k] == 429 || value[k] == "429")
        {
            let now = self.transport.now();
            self.wait_until(
                self.blocked_until
                    .max(now.saturating_add(delay.unwrap_or(300))),
            )?;
            return Err(Error::Wait(self.blocked_until.saturating_sub(now)));
        }
        Ok(value)
    }

    pub(super) fn sc_request(&self, builder: Builder) -> Builder {
        let ua = format!(
            "{} ({}; ver{VERSION})",
            self.settings.kodi_user_agent, self.settings.lang
        );
        builder.header("User-Agent", ua).header("X-Uuid", &self.state.uid)
    }
}

#[test]
fn retry_after_handles_both_http_formats() {
    assert_eq!(retry_seconds("601", 0), Some(601));
    assert_eq!(retry_seconds("Thu, 01 Jan 1970 00:02:00 GMT", 20), Some(100));
    assert_eq!(retry_seconds("unknown", 0), None);
}

#[test]
fn headers_survive_http_serialization() {
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
    };

    struct Local(Agent);
    impl Transport for Local {
        fn now(&self) -> u64 {
            1000
        }
        fn exchange(
            &mut self,
            req: Request<Vec<u8>>,
        ) -> Result<Response<Vec<u8>>> {
            assert_eq!(req.uri().host(), Some("127.0.0.1"));
            exchange(&self.0, req)
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let target = format!("http://{}/kodi/", listener.local_addr().unwrap());
    let reader = thread::spawn(move || {
        let mut messages = Vec::new();
        for _ in 0..2 {
            let (mut socket, _) = listener.accept().unwrap();
            socket.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let lines = BufReader::new(&socket)
                .lines()
                .map(|line| line.unwrap())
                .take_while(|line| !line.is_empty())
                .collect::<Vec<_>>();
            messages.push(lines);
            socket.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
        }
        messages
    });
    let dir = tempfile::tempdir().unwrap();
    let mut c = Client::open(dir.path()).unwrap();
    c.settings.kodi_user_agent = "Kodi/22.0 (Test)".into();
    c.transport = Box::new(Local(Agent::new_with_config(
        Agent::config_builder()
            .proxy(None)
            .timeout_global(Some(Duration::from_secs(3)))
            .build(),
    )));
    c.json(c.sc_request(Request::post(&target)), Vec::new()).unwrap();
    c.json(
        c.sc_request(Request::get(&target))
            .header("X-AUTH-TOKEN", "test-token"),
        Vec::new(),
    )
    .unwrap();
    let messages = reader.join().unwrap();
    for (index, lines) in messages.iter().enumerate() {
        let header = |name: &str| {
            lines
                .iter()
                .filter_map(|s| s.split_once(": "))
                .filter(|(k, _)| k.eq_ignore_ascii_case(name))
                .map(|(_, v)| v)
                .collect::<Vec<_>>()
        };
        assert_eq!(
            header("User-Agent"),
            ["Kodi/22.0 (Test) (sk; ver2.6.10.3+k19)"]
        );
        assert_eq!(header("X-Uuid"), [&c.state.uid]);
        assert_eq!(header("Accept-Encoding"), ["gzip, deflate"]);
        assert_eq!(header("Accept"), ["*/*"]);
        assert_eq!(header("Connection"), ["keep-alive"]);
        if index == 0 {
            assert_eq!(header("Content-Length"), ["0"]);
            assert!(header("X-AUTH-TOKEN").is_empty());
        } else {
            assert_eq!(header("X-AUTH-TOKEN"), ["test-token"]);
            assert!(header("Content-Length").is_empty());
        }
    }
}
