use std::{
    collections::HashMap,
    io,
    sync::{
        Arc, Mutex as PendingMutex,
        atomic::{AtomicI32, Ordering},
    },
    time::Duration,
};

use futures_util::{
    SinkExt, StreamExt,
    stream::{SplitSink, SplitStream},
};
use serde_json::Value;
use tokio::{
    net::TcpStream,
    sync::{Mutex, oneshot},
    task::JoinHandle,
    time::timeout,
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async,
    tungstenite::{
        Message,
        client::IntoClientRequest,
        http::header::{HOST, HeaderValue, ORIGIN},
        protocol::{CloseFrame, frame::coding::CloseCode},
    },
};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(8);

type Sink = SplitSink<WebSocketStream<MaybeTlsStream<TcpStream>>, Message>;
type Pending = Arc<PendingMutex<HashMap<i32, oneshot::Sender<io::Result<Value>>>>>;

struct PendingRequest<'a> {
    requests: &'a Pending,
    id: i32,
}

impl Drop for PendingRequest<'_> {
    fn drop(&mut self) {
        self.requests
            .lock()
            .expect("pending requests")
            .remove(&self.id);
    }
}

fn ioe<E: std::error::Error + Send + Sync + 'static>(e: E) -> io::Error {
    io::Error::other(e)
}

pub struct WaveWire {
    sink: Mutex<Sink>,
    pending: Pending,
    next_id: AtomicI32,
    reader: JoinHandle<()>,
}

impl WaveWire {
    pub async fn connect(host: &str, port: u16) -> io::Result<Self> {
        let mut req = format!("ws://{host}:{port}/")
            .into_client_request()
            .map_err(ioe)?;
        req.headers_mut()
            .insert(ORIGIN, HeaderValue::from_static("streamdeck://"));
        req.headers_mut().insert(
            HOST,
            HeaderValue::from_str(&format!("{host}:{port}")).map_err(ioe)?,
        );

        let (ws, _) = connect_async(req).await.map_err(ioe)?;
        let (sink, stream) = ws.split();
        let pending: Pending = Arc::new(PendingMutex::new(HashMap::new()));
        let reader = tokio::spawn(read_loop(stream, pending.clone()));

        Ok(Self {
            sink: Mutex::new(sink),
            pending,
            next_id: AtomicI32::new(100),
            reader,
        })
    }

    pub async fn request(&self, method: &str, params: Option<Value>) -> io::Result<Value> {
        // IDs advance independently of timing out or discarding requests.
        let id = self.next_id.fetch_add(1, Ordering::SeqCst).wrapping_add(1);
        let payload = crate::wave_codec::request(id, method, params);
        let text = serde_json::to_string(&payload).map_err(ioe)?;

        let (tx, rx) = oneshot::channel();
        {
            use std::collections::hash_map::Entry;
            let mut requests = self.pending.lock().expect("pending requests");
            match requests.entry(id) {
                Entry::Vacant(entry) => entry.insert(tx),
                Entry::Occupied(_) => {
                    return Err(io::Error::other(format!(
                        "Wave Link request {id} is already pending."
                    )));
                }
            };
        }
        let _request = PendingRequest {
            requests: &self.pending,
            id,
        };

        {
            let mut sink = self.sink.lock().await;
            sink.send(Message::Text(text.into())).await.map_err(ioe)?;
        }
        match timeout(REQUEST_TIMEOUT, rx).await {
            Ok(Ok(response)) => response,
            Ok(Err(_)) => Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "Wave Link disconnected.",
            )),
            Err(_) => Err(io::Error::new(
                io::ErrorKind::TimedOut,
                format!(
                    "Wave Link request '{method}' did not reply within {} seconds.",
                    REQUEST_TIMEOUT.as_secs()
                ),
            )),
        }
    }

    pub async fn close(mut self) {
        {
            let mut sink = self.sink.lock().await;
            let _ = sink
                .send(Message::Close(Some(CloseFrame {
                    code: CloseCode::Normal,
                    reason: "NoiseToggle closing".into(),
                })))
                .await;
            let _ = sink.close().await;
        }
        self.reader.abort();
        let _ = (&mut self.reader).await;
    }
}

impl Drop for WaveWire {
    fn drop(&mut self) {
        self.reader.abort();
    }
}

async fn read_loop(
    mut stream: SplitStream<WebSocketStream<MaybeTlsStream<TcpStream>>>,
    pending: Pending,
) {
    let error = 'read: loop {
        let Some(next) = stream.next().await else {
            break 'read None;
        };
        match next {
            Ok(Message::Text(text)) => {
                let value = match serde_json::from_str::<Value>(text.as_str()) {
                    Ok(value) if value.is_object() => value,
                    Ok(_) => {
                        break 'read Some(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "Wave Link returned a non-object response.",
                        ));
                    }
                    Err(error) => {
                        break 'read Some(io::Error::new(io::ErrorKind::InvalidData, error));
                    }
                };
                let Some(id) = value.get("id").and_then(Value::as_i64) else {
                    continue;
                };
                let Ok(id) = i32::try_from(id) else { continue };
                let sender = pending.lock().expect("pending requests").remove(&id);
                if let Some(sender) = sender {
                    let _ = sender.send(Ok(value));
                }
            }
            Ok(Message::Close(_)) => break 'read None,
            Err(error) => break 'read Some(ioe(error)),
            _ => {}
        }
    };
    for (_, response) in pending.lock().expect("pending requests").drain() {
        if let Some(error) = &error {
            let _ = response.send(Err(io::Error::new(error.kind(), error.to_string())));
        }
    }
}
