//! One request and its answer, on a connection of its own.

use std::{
    fmt,
    future::Future,
    io,
    pin::{Pin, pin},
};

use http_body_util::{BodyExt, Full};
use hyper::{
    Method, Request, Response, StatusCode,
    body::{Bytes, Incoming},
    client::conn::http1::{self, SendRequest},
    header,
};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};

use super::Trouble;
use crate::types::private::{VERSION, VERSION_HEADER};

/// An answer whose body may still come. No task runs for it: it goes on only while somebody
/// reads.
pub struct Exchange {
    /// Carries the bytes of the connection. `None` once it ended.
    carrier: Option<Pin<Box<dyn Future<Output = ()> + Send>>>,
    /// The connection closes when this is dropped.
    _open: SendRequest<Full<Bytes>>,
    status: StatusCode,
    body: Incoming,
}

impl fmt::Debug for Exchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Exchange")
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

fn broken(error: impl std::error::Error + Send + Sync + 'static) -> Trouble {
    Trouble::NoEngine(io::Error::other(error))
}

impl Exchange {
    /// Sends the request and waits for the head of its answer.
    pub(super) async fn begin(
        stream: impl AsyncRead + AsyncWrite + Unpin + Send + 'static,
        method: Method,
        path: &str,
        body: Option<Bytes>,
    ) -> Result<Self, Trouble> {
        let request = Request::builder()
            .method(method)
            .uri(path)
            .header(header::HOST, "clauth")
            .header(header::CONTENT_TYPE, "application/json")
            .header(VERSION_HEADER, VERSION)
            .body(Full::new(body.unwrap_or_default()))
            .map_err(broken)?;
        let (mut open, connection) = http1::handshake(TokioIo::new(stream))
            .await
            .map_err(broken)?;
        let mut carrier: Pin<Box<dyn Future<Output = ()> + Send>> = Box::pin(async move {
            // Whoever reads learns from its own error that the connection broke.
            drop(connection.await);
        });
        let mut answer = pin!(open.send_request(request));
        let (answer, has_ended) = tokio::select! {
            biased;
            answer = answer.as_mut() => (answer, false),
            () = carrier.as_mut() => (answer.as_mut().await, true),
        };
        let (head, body) = Response::into_parts(answer.map_err(broken)?);
        Ok(Self {
            carrier: (!has_ended).then_some(carrier),
            _open: open,
            status: head.status,
            body,
        })
    }

    pub fn status(&self) -> StatusCode {
        self.status
    }

    /// The next bytes of the body, `None` at its end.
    pub async fn next(&mut self) -> Result<Option<Bytes>, Trouble> {
        loop {
            let frame = match &mut self.carrier {
                None => self.body.frame().await,
                Some(carrier) => tokio::select! {
                    biased;
                    frame = self.body.frame() => frame,
                    () = carrier.as_mut() => {
                        self.carrier = None;
                        continue;
                    }
                },
            };
            match frame {
                None => return Ok(None),
                Some(Err(error)) => return Err(broken(error)),
                Some(Ok(frame)) => {
                    if let Ok(bytes) = frame.into_data() {
                        return Ok(Some(bytes));
                    }
                }
            }
        }
    }

    /// Everything that is left of the body.
    pub async fn rest(&mut self) -> Result<Vec<u8>, Trouble> {
        let mut rest = Vec::new();
        while let Some(bytes) = self.next().await? {
            rest.extend_from_slice(&bytes);
        }
        Ok(rest)
    }
}

/// Bytes that come in pieces, taken apart at a sign that ends each part.
#[derive(Debug, Default)]
pub(super) struct Pieces(Vec<u8>);

impl Pieces {
    pub(super) fn add(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    /// The next whole line, without its end.
    pub(super) fn line(&mut self) -> Option<Vec<u8>> {
        let end = self.0.iter().position(|sign| *sign == b'\n')?;
        let mut line: Vec<u8> = self.0.drain(..=end).collect();
        line.pop();
        Some(line)
    }
}
