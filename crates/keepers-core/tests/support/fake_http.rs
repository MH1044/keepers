//! A fake HTTP server on 127.0.0.1 for the model download tests (module 03, acceptance 9), the
//! clients the download tests inject, and the guard that fails a test asking for any host other
//! than 127.0.0.1 or localhost (acceptance 15).
//!
//! Most answers come from a `tiny_http` server. An answer cut off part-way through its body needs
//! the connection closed under the client, which `tiny_http` cannot do (it keeps a connection open
//! for the next request), so a second server, a plain `TcpListener` speaking just enough
//! HTTP/1.1, serves the scripts that hold such an answer. Every request either server sees is
//! recorded with its `Range` header.

use std::collections::VecDeque;
use std::io::{self, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use keepers_core::models::{HttpError, HttpGet, HttpResponse};

// ---------------------------------------------------------------------------------------------
// The guard
// ---------------------------------------------------------------------------------------------

/// The host of `url`, lowercased: after the scheme, before the path, query or fragment, without
/// user information or port (an IPv6 literal without its brackets). `None` for anything that is
/// not an absolute URL with a host.
pub fn host_of(url: &str) -> Option<String> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host_port = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = match host_port.strip_prefix('[') {
        Some(bracketed) => bracketed.split_once(']')?.0,
        None => host_port.split(':').next().unwrap_or(""),
    };
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// Whether a test may request `url`: only 127.0.0.1 and localhost.
pub fn is_local(url: &str) -> bool {
    matches!(host_of(url).as_deref(), Some("127.0.0.1" | "localhost"))
}

/// Fails the test (panics) when `url` is not local, before anything is sent.
pub fn assert_local(url: &str) {
    assert!(
        is_local(url),
        "a test asked for {url}: only 127.0.0.1 and localhost may be requested"
    );
}

/// Wraps a client so that a request for any other host fails the test before it is made.
pub struct LocalOnly<H>(pub H);

impl<H: HttpGet> HttpGet for LocalOnly<H> {
    fn get(&self, url: &str, offset: u64) -> Result<HttpResponse, HttpError> {
        assert_local(url);
        self.0.get(url, offset)
    }
}

/// A client that records every request and answers each with `HttpError::Offline`.
#[derive(Default)]
pub struct Calls(pub Mutex<Vec<(String, u64)>>);

impl Calls {
    pub fn seen(&self) -> Vec<(String, u64)> {
        self.0.lock().unwrap().clone()
    }
}

impl HttpGet for Calls {
    fn get(&self, url: &str, offset: u64) -> Result<HttpResponse, HttpError> {
        self.0.lock().unwrap().push((url.to_string(), offset));
        Err(HttpError::Offline)
    }
}

// ---------------------------------------------------------------------------------------------
// An in-memory client whose bodies break off
// ---------------------------------------------------------------------------------------------

/// An in-memory client (local URLs only): every answer carries the body from the requested
/// offset, status 200 from zero and 206 after it, and breaks off with an I/O error once it has
/// delivered `deliver` bytes, unless the body ends first. It records the offsets asked for.
pub struct Breaking {
    pub body: Vec<u8>,
    pub deliver: usize,
    pub offsets: Mutex<Vec<u64>>,
}

impl Breaking {
    pub fn new(body: Vec<u8>, deliver: usize) -> Breaking {
        Breaking {
            body,
            deliver,
            offsets: Mutex::new(Vec::new()),
        }
    }

    pub fn offsets(&self) -> Vec<u64> {
        self.offsets.lock().unwrap().clone()
    }
}

impl HttpGet for Breaking {
    fn get(&self, url: &str, offset: u64) -> Result<HttpResponse, HttpError> {
        assert_local(url);
        self.offsets.lock().unwrap().push(offset);
        let start = usize::try_from(offset)
            .unwrap_or(usize::MAX)
            .min(self.body.len());
        let end = start.saturating_add(self.deliver).min(self.body.len());
        Ok(HttpResponse {
            status: if offset > 0 { 206 } else { 200 },
            body: Box::new(BreakingReader {
                data: self.body[start..end].to_vec(),
                pos: 0,
                breaks: end < self.body.len(),
            }),
        })
    }
}

/// Gives `data`, then an I/O error when `breaks`, else the end of the body.
struct BreakingReader {
    data: Vec<u8>,
    pos: usize,
    breaks: bool,
}

impl Read for BreakingReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.pos < self.data.len() {
            let n = buf.len().min(self.data.len() - self.pos);
            buf[..n].copy_from_slice(&self.data[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        } else if self.breaks {
            Err(io::Error::new(
                io::ErrorKind::ConnectionReset,
                "the connection broke off",
            ))
        } else {
            Ok(0)
        }
    }
}

// ---------------------------------------------------------------------------------------------
// The fake servers
// ---------------------------------------------------------------------------------------------

/// One scripted answer. Answers are used in order; once a script runs out the server answers
/// 500.
#[derive(Clone, Debug)]
pub enum Answer {
    /// 200 with the whole body, whatever the request asked for.
    Full,
    /// 200 with these bytes in place of the body.
    Bytes(Vec<u8>),
    /// 206 with the body from the offset in the request's `Range: bytes=<offset>-` (0 without
    /// one) and a `Content-Range` header.
    Partial,
    /// This status and an empty body.
    Status(u16),
    /// 200 announcing the whole body's length, then only its first `n` bytes, then the
    /// connection closes (the plain server only).
    Cut(usize),
}

/// A request a server saw: its path and its `Range` header, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Seen {
    pub path: String,
    pub range: Option<String>,
}

/// A server on 127.0.0.1 answering from a script, stopped when dropped.
pub struct FakeServer {
    addr: SocketAddr,
    seen: Arc<Mutex<Vec<Seen>>>,
    stop: Arc<AtomicBool>,
    plain: bool,
    thread: Option<JoinHandle<()>>,
}

impl FakeServer {
    /// A `tiny_http` server (any script without `Cut`).
    pub fn tiny(body: Vec<u8>, script: Vec<Answer>) -> FakeServer {
        assert!(
            !script.iter().any(|a| matches!(a, Answer::Cut(_))),
            "a cut answer needs the plain server"
        );
        let server = tiny_http::Server::http("127.0.0.1:0").expect("a server binds 127.0.0.1");
        let addr = server
            .server_addr()
            .to_ip()
            .expect("the server has an IP address");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen_in, stop_in) = (Arc::clone(&seen), Arc::clone(&stop));
        let thread = thread::spawn(move || {
            let mut script: VecDeque<Answer> = script.into();
            while !stop_in.load(Ordering::SeqCst) {
                let request = match server.recv_timeout(Duration::from_millis(25)) {
                    Ok(Some(request)) => request,
                    Ok(None) => continue,
                    Err(_) => break,
                };
                let range = request
                    .headers()
                    .iter()
                    .find(|h| h.field.equiv("Range"))
                    .map(|h| h.value.as_str().to_string());
                seen_in.lock().unwrap().push(Seen {
                    path: request.url().to_string(),
                    range: range.clone(),
                });
                let answer = script.pop_front().unwrap_or(Answer::Status(500));
                let (status, bytes, content_range) = shape(&answer, &body, range.as_deref());
                let mut response = tiny_http::Response::from_data(bytes)
                    .with_status_code(tiny_http::StatusCode(status));
                if let Some(value) = content_range {
                    let header =
                        tiny_http::Header::from_bytes(&b"Content-Range"[..], value.as_bytes())
                            .expect("a valid header");
                    response = response.with_header(header);
                }
                // A client that stops reading part-way makes the write fail; that is expected.
                let _ = request.respond(response);
            }
        });
        FakeServer {
            addr,
            seen,
            stop,
            plain: false,
            thread: Some(thread),
        }
    }

    /// A plain `TcpListener` server: one request per connection, every answer with
    /// `Connection: close`, and `Cut` supported.
    pub fn plain(body: Vec<u8>, script: Vec<Answer>) -> FakeServer {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a listener binds 127.0.0.1");
        let addr = listener.local_addr().expect("the listener has an address");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (seen_in, stop_in) = (Arc::clone(&seen), Arc::clone(&stop));
        let thread = thread::spawn(move || {
            let mut script: VecDeque<Answer> = script.into();
            for stream in listener.incoming() {
                if stop_in.load(Ordering::SeqCst) {
                    break;
                }
                let Ok(mut stream) = stream else { continue };
                let Ok(head) = read_head(&mut stream) else {
                    continue;
                };
                let (path, range) = parse_head(&head);
                seen_in.lock().unwrap().push(Seen {
                    path,
                    range: range.clone(),
                });
                let answer = script.pop_front().unwrap_or(Answer::Status(500));
                let _ = answer_plain(&mut stream, &answer, &body, range.as_deref());
            }
        });
        FakeServer {
            addr,
            seen,
            stop,
            plain: true,
            thread: Some(thread),
        }
    }

    /// `http://127.0.0.1:<port><path>`.
    pub fn url(&self, path: &str) -> String {
        format!("http://{}{path}", self.addr)
    }

    /// Every request seen so far, in order.
    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }
}

impl Drop for FakeServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if self.plain {
            // Wakes the blocking accept so the thread sees the stop flag.
            let _ = TcpStream::connect(self.addr);
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The URL of a port on 127.0.0.1 where nothing listens: a listener is bound to a free port
/// and dropped again, so a connection there is refused.
pub fn refused_url(path: &str) -> String {
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a listener binds 127.0.0.1");
        listener
            .local_addr()
            .expect("the listener has an address")
            .port()
    };
    format!("http://127.0.0.1:{port}{path}")
}

/// `bytes=<offset>-` as a number.
fn range_offset(range: Option<&str>) -> Option<usize> {
    range?
        .trim()
        .strip_prefix("bytes=")?
        .strip_suffix('-')?
        .parse()
        .ok()
}

/// Status, body bytes and `Content-Range` value of an answer that is not `Cut`.
fn shape(answer: &Answer, body: &[u8], range: Option<&str>) -> (u16, Vec<u8>, Option<String>) {
    match answer {
        Answer::Full => (200, body.to_vec(), None),
        Answer::Bytes(bytes) => (200, bytes.clone(), None),
        Answer::Partial => {
            let offset = range_offset(range).unwrap_or(0).min(body.len());
            let content_range = format!(
                "bytes {offset}-{}/{}",
                body.len().saturating_sub(1),
                body.len()
            );
            (206, body[offset..].to_vec(), Some(content_range))
        }
        Answer::Status(code) => (*code, Vec::new(), None),
        Answer::Cut(_) => unreachable!("a cut answer is written by answer_plain"),
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        200 => "OK",
        206 => "Partial Content",
        404 => "Not Found",
        416 => "Range Not Satisfiable",
        500 => "Internal Server Error",
        _ => "Status",
    }
}

/// The request head, up to and including the blank line (or what came before the connection
/// closed).
fn read_head(stream: &mut TcpStream) -> io::Result<String> {
    stream.set_read_timeout(Some(Duration::from_secs(20)))?;
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") && head.len() < 64 * 1024 {
        if stream.read(&mut byte)? == 0 {
            break;
        }
        head.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

/// The request path and the `Range` header's value.
fn parse_head(head: &str) -> (String, Option<String>) {
    let mut lines = head.lines();
    let path = lines
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("")
        .to_string();
    let range = lines
        .filter_map(|line| line.split_once(':'))
        .find(|(name, _)| name.trim().eq_ignore_ascii_case("range"))
        .map(|(_, value)| value.trim().to_string());
    (path, range)
}

fn answer_plain(
    stream: &mut TcpStream,
    answer: &Answer,
    body: &[u8],
    range: Option<&str>,
) -> io::Result<()> {
    if let Answer::Cut(n) = answer {
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes())?;
        stream.write_all(&body[..*n])?;
        stream.flush()?;
        return stream.shutdown(Shutdown::Both);
    }
    let (status, bytes, content_range) = shape(answer, body, range);
    let mut head = format!(
        "HTTP/1.1 {status} {}\r\nContent-Length: {}\r\nConnection: close\r\n",
        reason(status),
        bytes.len()
    );
    if let Some(value) = content_range {
        head.push_str("Content-Range: ");
        head.push_str(&value);
        head.push_str("\r\n");
    }
    head.push_str("\r\n");
    stream.write_all(head.as_bytes())?;
    stream.write_all(&bytes)?;
    stream.flush()?;
    stream.shutdown(Shutdown::Write)
}
