use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Semaphore;

use super::TIMEOUT;
use crate::library::AppRecord;
use crate::updates::{client::InstalledIdentity, Available, Checksum, Client};

pub(super) struct Server {
    pub(super) base: String,
    shared: Arc<ServerState>,
}

#[derive(Default)]
struct ServerState {
    routes: Mutex<HashMap<String, Reply>>,
    requests: Mutex<Vec<Request>>,
    arrived: tokio::sync::Notify,
}

#[derive(Clone)]
struct Request {
    path: String,
    range: Option<String>,
    authorized: bool,
}

#[derive(Clone, Default)]
pub(super) struct Reply {
    body: Vec<u8>,
    gate: Option<Arc<Semaphore>>,
    corrupt_range: bool,
    redirect: Option<String>,
    chunked: bool,
    status: Option<&'static str>,
    disposition: Option<&'static str>,
}

impl Reply {
    pub(super) fn with_disposition(body: Vec<u8>, disposition: &'static str) -> Self {
        Self {
            body,
            disposition: Some(disposition),
            ..Self::default()
        }
    }

    pub(super) fn gone() -> Self {
        Self {
            status: Some("410 Gone"),
            ..Self::default()
        }
    }

    pub(super) fn partial(body: impl Into<Vec<u8>>) -> Self {
        Self {
            body: body.into(),
            status: Some("206 Partial Content"),
            ..Self::default()
        }
    }

    pub(super) fn redirect(target: String) -> Self {
        Self {
            redirect: Some(target),
            ..Self::default()
        }
    }

    pub(super) fn chunked(body: Vec<u8>) -> Self {
        Self {
            body,
            chunked: true,
            ..Self::default()
        }
    }

    fn select_range(&mut self, range: &str) -> String {
        let (start, end) = range
            .strip_prefix("bytes=")
            .unwrap()
            .split_once('-')
            .unwrap();
        let start = start.parse::<usize>().unwrap();
        let end = end.parse::<usize>().unwrap();
        let content_range = format!("Content-Range: bytes {start}-{end}/{}\r\n", self.body.len());
        self.body = self.body[start..=end].to_vec();
        if self.corrupt_range {
            self.body[0] ^= 0xff;
        }
        content_range
    }
}

impl Server {
    pub(super) async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let shared = Arc::new(ServerState::default());
        let state = shared.clone();
        tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                tokio::spawn(state.clone().respond(stream));
            }
        });
        Self { base, shared }
    }

    pub(super) fn body(&self, path: &str, body: impl Into<Vec<u8>>) {
        self.reply(
            path,
            Reply {
                body: body.into(),
                ..Reply::default()
            },
        );
    }

    pub(super) fn reply(&self, path: &str, reply: Reply) {
        self.shared
            .routes
            .lock()
            .unwrap()
            .insert(path.into(), reply);
    }

    pub(super) fn json(&self, path: &str, body: Value) {
        self.body(path, serde_json::to_vec(&body).unwrap());
    }

    pub(super) fn client(&self) -> Client {
        Client::new(None).unwrap().with_api_base(&self.base)
    }

    pub(super) fn asset(&self, name: &str, digest: Option<&str>) -> Value {
        json!({
            "name": name, "browser_download_url": format!("{}/assets/{name}", self.base),
            "size": 123, "digest": digest.map(|digest| format!("sha256:{digest}")),
        })
    }

    pub(super) fn update(&self, app: &AppRecord, bytes: &[u8]) -> Available {
        let id = &app.id;
        let path = format!("/{id}.AppImage");
        self.body(&path, bytes);
        Available {
            app_id: id.clone(),
            current_version: app.version.clone(),
            new_version: Some("2.0".into()),
            url: format!("{}{path}", self.base),
            filename: None,
            asset_id: None,
            size: Some(bytes.len() as u64),
            checksum: Some(Checksum::Sha256(hex::encode(Sha256::digest(bytes)))),
            zsync_url: None,
            source_label: "test · localhost".into(),
            installed: Box::new(InstalledIdentity::from_record(app)),
        }
    }

    pub(super) fn block(&self, id: &str) -> Arc<Semaphore> {
        self.block_path(&format!("/{id}.AppImage"))
    }

    pub(super) fn block_path(&self, path: &str) -> Arc<Semaphore> {
        let gate = Arc::new(Semaphore::new(0));
        self.shared
            .routes
            .lock()
            .unwrap()
            .get_mut(path)
            .unwrap()
            .gate = Some(gate.clone());
        gate
    }

    pub(super) fn requests(&self) -> Vec<String> {
        self.shared
            .requests
            .lock()
            .unwrap()
            .iter()
            .map(|record| record.path.clone())
            .collect()
    }

    pub(super) fn sent_authorization(&self) -> bool {
        self.shared
            .requests
            .lock()
            .unwrap()
            .iter()
            .any(|record| record.authorized)
    }

    pub(super) fn ranges(&self) -> Vec<String> {
        self.shared
            .requests
            .lock()
            .unwrap()
            .iter()
            .filter_map(|record| record.range.clone())
            .collect()
    }

    pub(super) fn corrupt_range(&self, id: &str) {
        self.shared
            .routes
            .lock()
            .unwrap()
            .get_mut(&format!("/{id}.AppImage"))
            .unwrap()
            .corrupt_range = true;
    }

    pub(super) async fn wait_requests(&self, total: usize) {
        tokio::time::timeout(TIMEOUT, self.await_requests(total))
            .await
            .unwrap();
    }

    pub(super) async fn assert_no_more_requests(&self, total: usize) {
        assert!(
            tokio::time::timeout(Duration::from_millis(150), self.await_requests(total))
                .await
                .is_err()
        );
    }

    async fn await_requests(&self, total: usize) {
        loop {
            let arrival = self.shared.arrived.notified();
            if self.shared.requests.lock().unwrap().len() >= total {
                return;
            }
            arrival.await;
        }
    }
}

impl ServerState {
    async fn respond(self: Arc<Self>, stream: TcpStream) -> std::io::Result<()> {
        let mut stream = BufReader::new(stream);
        let Some(request) = read_request(&mut stream).await? else {
            return Ok(());
        };
        let reply = self.routes.lock().unwrap().get(&request.path).cloned();
        let range = request.range.clone();
        self.requests.lock().unwrap().push(request);
        self.arrived.notify_waiters();

        let (status, reply) = reply.map_or(("404 Not Found", Reply::default()), |reply| {
            (reply.status.unwrap_or("200 OK"), reply)
        });
        write_reply(stream.get_mut(), status, reply, range).await
    }
}

async fn read_request(stream: &mut BufReader<TcpStream>) -> std::io::Result<Option<Request>> {
    let mut line = String::new();
    if stream.read_line(&mut line).await? == 0 {
        return Ok(None);
    }
    let mut request = line.split_whitespace();
    assert_eq!(request.next(), Some("GET"));
    let path = request.next().unwrap().to_owned();
    let mut range = None;
    let mut authorized = false;
    loop {
        line.clear();
        if stream.read_line(&mut line).await? == 0 || line == "\r\n" {
            break;
        }
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        if name.eq_ignore_ascii_case("range") {
            range = Some(value.trim().to_owned());
        }
        authorized |= name.eq_ignore_ascii_case("authorization");
    }
    Ok(Some(Request {
        path,
        range,
        authorized,
    }))
}

async fn write_reply(
    stream: &mut TcpStream,
    mut status: &str,
    mut reply: Reply,
    range: Option<String>,
) -> std::io::Result<()> {
    if let Some(url) = reply.redirect {
        return stream
            .write_all(format!("HTTP/1.1 302 Found\r\nLocation: {url}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes())
            .await;
    }
    if reply.chunked {
        stream
            .write_all(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n",
            )
            .await?;
        for chunk in reply.body.chunks(64 * 1024) {
            stream
                .write_all(format!("{:x}\r\n", chunk.len()).as_bytes())
                .await?;
            stream.write_all(chunk).await?;
            stream.write_all(b"\r\n").await?;
        }
        return stream.write_all(b"0\r\n\r\n").await;
    }
    let mut content_range = String::new();
    if let Some(range) = range.filter(|_| status == "200 OK") {
        content_range = reply.select_range(&range);
        status = "206 Partial Content";
    }
    let disposition = reply.disposition.map_or_else(String::new, |value| {
        format!("Content-Disposition: {value}\r\n")
    });
    let headers = format!(
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\n{content_range}{disposition}Connection: close\r\n\r\n",
        reply.body.len()
    );
    stream.write_all(headers.as_bytes()).await?;
    if let Some(gate) = reply.gate {
        let first = reply.body.len().saturating_sub(1).min(128);
        stream.write_all(&reply.body[..first]).await?;
        gate.acquire().await.unwrap().forget();
        stream.write_all(&reply.body[first..]).await?;
    } else {
        stream.write_all(&reply.body).await?;
    }
    stream.shutdown().await
}
