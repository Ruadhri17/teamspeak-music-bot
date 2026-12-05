mod cookies;
mod local;
mod query;
mod radio;
mod soundcloud;
mod twitch;
mod youtube;

use std::{
    fs,
    os::unix::fs::PermissionsExt,
    path::PathBuf,
    sync::{Arc, Mutex},
};

use tempfile::TempDir;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
};

use super::radio::TEST_PORTS;

fn fake_yt_dlp(script: &str) -> (TempDir, PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("yt-dlp");
    let source = dir.path().join("yt-dlp.src");
    fs::write(&source, format!("#!/bin/sh\n{script}\n")).unwrap();
    let copied = std::process::Command::new("cp")
        .arg(&source)
        .arg(&path)
        .status()
        .unwrap();
    assert!(copied.success());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    (dir, path)
}

fn logged(body: &str) -> String {
    format!(r#"d="$(dirname "$0")"; echo "$*" >> "$d/runs"; run=$(wc -l < "$d/runs"); {body}"#)
}

fn runs(dir: &TempDir) -> Vec<String> {
    fs::read_to_string(dir.path().join("runs"))
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect()
}

#[derive(Clone)]
pub(crate) struct Reply {
    head: String,
    body: Vec<u8>,
    stall: bool,
    trickle: bool,
}

pub(crate) fn reply(head: &str, body: &[u8]) -> Reply {
    Reply {
        head: format!("{}\r\n\r\n", head.trim().replace('\n', "\r\n")),
        body: body.to_vec(),
        stall: false,
        trickle: false,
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
        }
    }

    pub(crate) fn trickle(head: &str) -> Self {
        Reply {
            trickle: true,
            ..reply(head, b"")
        }
    }
}

pub(crate) struct Server {
    port: u16,
    requests: Arc<Mutex<Vec<String>>>,
}

impl Drop for Server {
    fn drop(&mut self) {
        TEST_PORTS.lock().unwrap().retain(|&port| port != self.port);
    }
}

impl Server {
    pub(crate) fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}{path}", self.port)
    }

    pub(crate) fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

pub(crate) async fn serve(routes: &[(&str, Reply)]) -> Server {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    TEST_PORTS.lock().unwrap().push(port);
    let requests = Arc::new(Mutex::new(Vec::new()));
    let routes: Vec<(String, Reply)> = routes
        .iter()
        .map(|(path, reply)| ((*path).to_owned(), reply.clone()))
        .collect();
    let seen = Arc::clone(&requests);
    tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.unwrap();
            let routes = routes.clone();
            let seen = Arc::clone(&seen);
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
                seen.lock().unwrap().push(request);
                let reply = routes
                    .iter()
                    .find(|(path, _)| *path == target)
                    .map(|(_, reply)| reply.clone())
                    .unwrap_or_else(|| reply("HTTP/1.1 404 Not Found\nContent-Length: 0", b""));
                let _ = socket.write_all(reply.head.as_bytes()).await;
                let _ = socket.write_all(&reply.body).await;
                if reply.trickle {
                    loop {
                        tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                        if socket.write_all(b"#").await.is_err() {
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
    Server { port, requests }
}
