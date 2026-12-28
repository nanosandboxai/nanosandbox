//! A tiny HTTP server on 127.0.0.1 for broker tests: a route table plus an
//! optional handler closure for dynamic answers. Records every request.
#![allow(dead_code)]

use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Bytes, Frame, Incoming};
use hyper::service::service_fn;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use std::collections::HashMap;
use std::convert::Infallible;
use std::sync::{Arc, Mutex};
use tokio::net::TcpListener;
use url::Url;

#[derive(Clone, Debug, Default)]
pub struct Reply {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: String,
    /// Set by [`Reply::streaming`]: after `body`, the reply sends each chunk
    /// as it arrives and ends when every sender is dropped.
    pub chunks: Option<Chunks>,
}

/// The receiving end of a streamed reply (taken by the first answer that
/// uses it).
#[derive(Clone, Default)]
pub struct Chunks(Arc<Mutex<Option<tokio::sync::mpsc::UnboundedReceiver<String>>>>);

impl std::fmt::Debug for Chunks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Chunks")
    }
}

impl Reply {
    pub fn status(status: u16) -> Self {
        Reply {
            status,
            ..Default::default()
        }
    }
    pub fn json(body: &str) -> Self {
        Reply {
            status: 200,
            headers: vec![("content-type".into(), "application/json".into())],
            body: body.into(),
            chunks: None,
        }
    }
    pub fn header(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.into(), v.into()));
        self
    }
    /// Keep the response open: `body` goes first, then every string sent on
    /// the returned sender; the response ends when the sender is dropped.
    pub fn streaming(mut self) -> (Self, tokio::sync::mpsc::UnboundedSender<String>) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        self.chunks = Some(Chunks(Arc::new(Mutex::new(Some(rx)))));
        (self, tx)
    }
}

type FakeBody = http_body_util::combinators::UnsyncBoxBody<Bytes, Infallible>;

fn reply_body(reply: Reply) -> FakeBody {
    let rx = reply.chunks.and_then(|c| c.0.lock().unwrap().take());
    let Some(rx) = rx else {
        return Full::new(Bytes::from(reply.body)).boxed_unsync();
    };
    let first = (!reply.body.is_empty()).then_some(reply.body);
    let stream = futures_util::stream::unfold((first, rx), |(first, mut rx)| async move {
        let chunk = match first {
            Some(f) => f,
            None => rx.recv().await?,
        };
        Some((Ok(Frame::data(Bytes::from(chunk))), (None, rx)))
    });
    StreamBody::new(stream).boxed_unsync()
}

#[derive(Clone, Debug)]
pub struct Hit {
    pub method: String,
    pub path: String,
    pub query: String,
    pub headers: HashMap<String, String>,
    pub body: String,
}

pub type Handler = Arc<dyn Fn(&Hit) -> Option<Reply> + Send + Sync>;

pub struct FakeServer {
    pub url: Url,
    hits: Arc<Mutex<Vec<Hit>>>,
}

impl FakeServer {
    /// Routes are `(method, path, reply)`; an unmatched request gets 404.
    pub async fn start(routes: Vec<(&str, &str, Reply)>) -> FakeServer {
        let table: Vec<(String, String, Reply)> = routes
            .into_iter()
            .map(|(m, p, r)| (m.to_string(), p.to_string(), r))
            .collect();
        Self::start_with(Arc::new(move |h: &Hit| {
            table
                .iter()
                .find(|(m, p, _)| *m == h.method && *p == h.path)
                .map(|(_, _, r)| r.clone())
        }))
        .await
    }

    /// A handler decides each answer; `None` means 404.
    pub async fn start_with(handler: Handler) -> FakeServer {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}", listener.local_addr().unwrap())).unwrap();
        let hits = Arc::new(Mutex::new(Vec::new()));
        let log = hits.clone();
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let handler = handler.clone();
                let log = log.clone();
                tokio::spawn(async move {
                    let svc = service_fn(move |req: Request<Incoming>| {
                        let handler = handler.clone();
                        let log = log.clone();
                        async move {
                            let (parts, body) = req.into_parts();
                            let bytes = body
                                .collect()
                                .await
                                .map(|b| b.to_bytes())
                                .unwrap_or_default();
                            let hit = Hit {
                                method: parts.method.to_string(),
                                path: parts.uri.path().to_string(),
                                query: parts.uri.query().unwrap_or("").to_string(),
                                headers: parts
                                    .headers
                                    .iter()
                                    .map(|(k, v)| {
                                        (k.to_string(), v.to_str().unwrap_or("").to_string())
                                    })
                                    .collect(),
                                body: String::from_utf8_lossy(&bytes).into_owned(),
                            };
                            // A handler may block (`Gate::pass`): on a multi-thread
                            // runtime, hand this worker's other tasks to another
                            // thread meanwhile, or a task queued here waits too.
                            let multi = tokio::runtime::Handle::current().runtime_flavor()
                                == tokio::runtime::RuntimeFlavor::MultiThread;
                            let reply = if multi {
                                tokio::task::block_in_place(|| handler(&hit))
                            } else {
                                handler(&hit)
                            }
                            .unwrap_or_else(|| Reply::status(404));
                            log.lock().unwrap().push(hit);
                            let mut resp = Response::builder().status(reply.status);
                            for (k, v) in &reply.headers {
                                resp = resp.header(k, v);
                            }
                            Ok::<_, Infallible>(resp.body(reply_body(reply)).unwrap())
                        }
                    });
                    let _ = hyper::server::conn::http1::Builder::new()
                        .serve_connection(TokioIo::new(stream), svc)
                        .await;
                });
            }
        });
        FakeServer { url, hits }
    }

    pub fn hits(&self) -> Vec<Hit> {
        self.hits.lock().unwrap().clone()
    }

    pub fn join(&self, path: &str) -> Url {
        self.url.join(path).unwrap()
    }
}

/// Holds a handler's answer until the test lets it go, so a race can be set up
/// without timing: the handler calls `pass()` (it reports its arrival, then
/// blocks until `release()`), the test awaits `arrived()`, acts, then releases.
/// `pass()` blocks a runtime worker, so tests using it need a multi-thread
/// runtime with at least 2 workers.
pub struct Gate {
    arrived_tx: tokio::sync::mpsc::UnboundedSender<()>,
    arrived_rx: tokio::sync::Mutex<tokio::sync::mpsc::UnboundedReceiver<()>>,
    release_tx: std::sync::mpsc::Sender<()>,
    release_rx: Mutex<std::sync::mpsc::Receiver<()>>,
}

/// Longest wait on either side, so a broken test fails instead of hanging.
const GATE_LIMIT: std::time::Duration = std::time::Duration::from_secs(30);

impl Gate {
    pub fn new() -> Arc<Gate> {
        let (arrived_tx, arrived_rx) = tokio::sync::mpsc::unbounded_channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        Arc::new(Gate {
            arrived_tx,
            arrived_rx: tokio::sync::Mutex::new(arrived_rx),
            release_tx,
            release_rx: Mutex::new(release_rx),
        })
    }

    /// From a handler: report the arrival, then wait for one `release()`.
    pub fn pass(&self) {
        let _ = self.arrived_tx.send(());
        let rx = self.release_rx.lock().unwrap();
        rx.recv_timeout(GATE_LIMIT)
            .expect("gate was never released");
    }

    /// Wait until a request reached `pass()`.
    pub async fn arrived(&self) {
        let mut rx = self.arrived_rx.lock().await;
        tokio::time::timeout(GATE_LIMIT, rx.recv())
            .await
            .expect("no request reached the gate")
            .expect("gate closed");
    }

    /// Let one waiting (or the next) request answer.
    pub fn release(&self) {
        self.release_tx.send(()).unwrap();
    }
}
