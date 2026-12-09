mod hls;
mod link;
mod metadata;
mod net;
mod search;
mod station;
mod stream;

use std::{
    io::{self, Read},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use reqwest::header::{HeaderMap, HeaderName, HeaderValue};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};
use url::Url;

use super::{NowPlaying, RadioError, TEST_PORTS, metadata::Splitter, open, resolve};
use crate::{
    audio::AudioInput,
    config::Bitrate,
    process::Stopper,
    sources::{Location, QueryType, SearchKind, TrackRef},
};

const BITRATE: Bitrate = Bitrate::new(96).unwrap();

const STREAM: &str = "HTTP/1.1 200 OK\nContent-Type: audio/mpeg\nicy-name: Test FM\nicy-url: https://test.example/\nicy-metaint: 4";

fn headers(pairs: &[(&str, &str)]) -> HeaderMap {
    pairs
        .iter()
        .map(|(name, value)| {
            (
                HeaderName::from_bytes(name.as_bytes()).unwrap(),
                HeaderValue::from_str(value).unwrap(),
            )
        })
        .collect()
}

fn page(track: &TrackRef) -> Option<String> {
    track.location.page()
}

async fn found(link: &str) -> Result<TrackRef, RadioError> {
    let query = QueryType::Link(Url::parse(link).unwrap());
    resolve(&query, SearchKind::Track, BITRATE)
        .await
        .map(|found| {
            assert_eq!(found.tracks.len(), 1);
            assert_eq!(found.playlist, None);
            found.tracks.into_iter().next().unwrap()
        })
}

fn shown(err: &(dyn std::error::Error + 'static)) -> String {
    std::iter::successors(Some(err), |&err| err.source())
        .map(|err| format!("{err} {err:?}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn open_track(track: &TrackRef, stop: &Stopper) -> (Box<dyn Read + Send>, NowPlaying) {
    open_at(track, BITRATE, stop)
}

fn open_at(
    track: &TrackRef,
    bitrate: Bitrate,
    stop: &Stopper,
) -> (Box<dyn Read + Send>, NowPlaying) {
    let Location::Radio(station) = &track.location else {
        panic!("not a radio: {track:?}");
    };
    let (input, now) = open(station, bitrate, stop).unwrap();
    let AudioInput::Stream(reader) = input else {
        panic!("a radio is a stream");
    };
    (reader, now)
}

async fn read_all(mut reader: Box<dyn Read + Send>) -> (Vec<u8>, io::Result<usize>) {
    tokio::task::spawn_blocking(move || {
        let mut data = Vec::new();
        let mut buf = [0u8; 3];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => return (data, Ok(0)),
                Ok(n) => data.extend_from_slice(&buf[..n]),
                Err(err) => return (data, Err(err)),
            }
        }
    })
    .await
    .unwrap()
}

fn radio_failure(end: io::Result<usize>) -> RadioError {
    let err = end.unwrap_err();
    let err = err.into_inner().unwrap();
    *err.downcast::<RadioError>().unwrap()
}

fn block(text: &[u8]) -> Vec<u8> {
    let length = text.len().div_ceil(16);
    let mut block = vec![u8::try_from(length).unwrap()];
    block.extend_from_slice(text);
    block.resize(1 + length * 16, 0);
    block
}

fn metadata_stream(title: &[u8]) -> Vec<u8> {
    let mut data = b"abcd".to_vec();
    data.extend(block(title));
    data.extend_from_slice(b"efgh");
    data.push(0);
    data.extend_from_slice(b"ijkl");
    data
}

fn fed(metaint: Option<usize>, data: &[u8], step: usize) -> (Vec<u8>, Option<String>) {
    let mut splitter = Splitter::new(metaint);
    let now = NowPlaying::default();
    let mut audio = Vec::new();
    for part in data.chunks(step) {
        splitter.feed(part, &mut audio, &now);
    }
    (audio, now.get())
}

#[derive(Clone)]
pub(crate) struct Reply {
    head: String,
    body: Vec<u8>,
    stall: bool,
    trickle: bool,
    every: u64,
    piece: usize,
}

pub(crate) fn reply(head: &str, body: &[u8]) -> Reply {
    Reply {
        head: format!("{}\r\n\r\n", head.trim().replace('\n', "\r\n")),
        body: body.to_vec(),
        stall: false,
        trickle: false,
        every: 500,
        piece: 0,
    }
}

impl Reply {
    pub(crate) fn stalling(mut self) -> Self {
        self.stall = true;
        self
    }

    pub(crate) fn silent() -> Self {
        Reply {
            head: String::new(),
            body: Vec::new(),
            stall: true,
            trickle: false,
            every: 500,
            piece: 0,
        }
    }

    pub(crate) fn raw_in_pieces(data: &[u8], piece: usize) -> Self {
        Reply {
            head: String::new(),
            body: data.to_vec(),
            stall: false,
            trickle: false,
            every: 5,
            piece,
        }
    }

    pub(crate) fn apart(mut self, millis: u64) -> Self {
        self.every = millis;
        self
    }

    pub(crate) fn trickling(mut self) -> Self {
        self.trickle = true;
        self
    }

    pub(crate) fn trickling_every(mut self, millis: u64) -> Self {
        self.every = millis;
        self.trickling()
    }
}

pub(crate) struct Server {
    port: u16,
    requests: Arc<Mutex<Vec<String>>>,
    hung_up: Arc<AtomicUsize>,
}

impl Drop for Server {
    fn drop(&mut self) {
        forget_port(self.port);
    }
}

pub(crate) fn forget_port(port: u16) {
    let mut ports = TEST_PORTS.lock().unwrap();
    if let Some(at) = ports.iter().position(|&open| open == port) {
        ports.swap_remove(at);
    }
}

impl Server {
    pub(crate) fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    pub(crate) fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }

    pub(crate) fn hung_up(&self) -> usize {
        self.hung_up.load(Ordering::Relaxed)
    }
}

pub(crate) async fn serve(routes: &[(&str, Reply)]) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    TEST_PORTS.lock().unwrap().push(port);
    let requests = Arc::new(Mutex::new(Vec::<String>::new()));
    let routes: Vec<(String, Reply)> = routes
        .iter()
        .map(|(path, reply)| ((*path).to_owned(), reply.clone()))
        .collect();
    let hung_up = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&requests);
    let gone = Arc::clone(&hung_up);
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let routes = routes.clone();
            let seen = Arc::clone(&seen);
            let gone = Arc::clone(&gone);
            tokio::spawn(async move {
                let mut request = Vec::new();
                let mut buf = [0u8; 1024];
                while !request.ends_with(b"\r\n\r\n") {
                    let n = socket.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    request.extend_from_slice(&buf[..n]);
                }
                let request = String::from_utf8_lossy(&request).into_owned();
                let target = request.split(' ').nth(1).unwrap_or_default().to_owned();
                let asked_before = {
                    let mut seen = seen.lock().unwrap();
                    let before = seen
                        .iter()
                        .filter(|earlier| earlier.split(' ').nth(1) == Some(target.as_str()))
                        .count();
                    seen.push(request);
                    before
                };
                let matching: Vec<&Reply> = routes
                    .iter()
                    .filter(|(path, _)| *path == target)
                    .map(|(_, reply)| reply)
                    .collect();
                let reply = matching
                    .get(asked_before.min(matching.len().saturating_sub(1)))
                    .map(|reply| (*reply).clone())
                    .unwrap_or_else(|| reply("HTTP/1.1 404 Not Found\nContent-Length: 0", b""));
                let _ = socket.write_all(reply.head.as_bytes()).await;
                if reply.piece == 0 {
                    let _ = socket.write_all(&reply.body).await;
                } else {
                    for piece in reply.body.chunks(reply.piece) {
                        tokio::time::sleep(std::time::Duration::from_millis(reply.every)).await;
                        if socket.write_all(piece).await.is_err() {
                            return;
                        }
                    }
                }
                if reply.trickle {
                    loop {
                        tokio::time::sleep(std::time::Duration::from_millis(reply.every)).await;
                        if socket.write_all(b"#").await.is_err() {
                            gone.fetch_add(1, Ordering::Relaxed);
                            return;
                        }
                    }
                }
                if reply.stall {
                    std::future::pending::<()>().await;
                }
            });
        }
    });
    Server {
        port,
        requests,
        hung_up,
    }
}
