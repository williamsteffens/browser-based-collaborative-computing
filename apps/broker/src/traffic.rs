//! Body bytes received and sent by the broker, grouped by kind of traffic.
//!
//! Counts HTTP body bytes as they cross the socket, so with compression
//! enabled the sent bytes are the compressed size. Headers, TLS and TCP
//! framing are not included. The provider web interface (`/provider`) and
//! `/traffic` itself are not counted.

use crate::state::AppState;
use axum::{
    Json,
    body::{Body, Bytes},
    extract::{Request, State},
    middleware::Next,
    response::Response,
};
use http_body::{Body as HttpBody, Frame, SizeHint};
use serde::Serialize;
use std::{
    pin::Pin,
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
    },
    task::{Context, Poll},
};

/// Running totals since the broker started.
#[derive(Clone, Default)]
pub struct Traffic {
    control: Direction,
    module: Direction,
    blob: Direction,
}

#[derive(Clone, Default)]
struct Direction {
    received: Arc<AtomicU64>,
    sent: Arc<AtomicU64>,
}

#[derive(Debug, Serialize)]
pub struct TrafficSnapshot {
    pub control: Counts,
    pub module: Counts,
    pub blob: Counts,
}

#[derive(Debug, Serialize)]
pub struct Counts {
    pub received_bytes: u64,
    pub sent_bytes: u64,
}

impl Traffic {
    /// Which counters a request path belongs to, if any.
    fn direction(&self, path: &str) -> Option<&Direction> {
        if path == "/traffic"
            || path == "/provider"
            || path.starts_with("/provider/")
        {
            None
        } else if path.starts_with("/modules") || path.starts_with("/programs")
        {
            Some(&self.module)
        } else if path.starts_with("/blobs") || path.contains("/outputs/") {
            Some(&self.blob)
        } else {
            Some(&self.control)
        }
    }

    pub fn snapshot(&self) -> TrafficSnapshot {
        let counts = |direction: &Direction| Counts {
            received_bytes: direction.received.load(Ordering::Relaxed),
            sent_bytes: direction.sent.load(Ordering::Relaxed),
        };
        TrafficSnapshot {
            control: counts(&self.control),
            module: counts(&self.module),
            blob: counts(&self.blob),
        }
    }
}

/// Middleware: wraps request and response bodies in byte counters.
/// Must sit outside the compression layer to count compressed bytes.
pub async fn count(
    State(state): State<AppState>,
    request: Request,
    next: Next,
) -> Response {
    let Some(direction) =
        state.traffic.direction(request.uri().path()).cloned()
    else {
        return next.run(request).await;
    };
    let request = request.map(|body| counted(body, direction.received));
    next.run(request)
        .await
        .map(|body| counted(body, direction.sent))
}

/// GET /traffic
pub async fn report(State(state): State<AppState>) -> Json<TrafficSnapshot> {
    Json(state.traffic.snapshot())
}

fn counted(inner: Body, bytes: Arc<AtomicU64>) -> Body {
    Body::new(Counted { inner, bytes })
}

/// Passes frames through unchanged and adds their data length to `bytes`.
struct Counted {
    inner: Body,
    bytes: Arc<AtomicU64>,
}

impl HttpBody for Counted {
    type Data = Bytes;
    type Error = axum::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        context: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, axum::Error>>> {
        let poll = Pin::new(&mut self.inner).poll_frame(context);
        if let Poll::Ready(Some(Ok(frame))) = &poll
            && let Some(data) = frame.data_ref()
        {
            self.bytes.fetch_add(data.len() as u64, Ordering::Relaxed);
        }
        poll
    }

    fn is_end_stream(&self) -> bool {
        self.inner.is_end_stream()
    }

    fn size_hint(&self) -> SizeHint {
        self.inner.size_hint()
    }
}
