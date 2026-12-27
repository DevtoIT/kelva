use std::collections::VecDeque;
use std::convert::Infallible;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;
use http_body::{Body, Frame, SizeHint};
use tokio::sync::mpsc;

#[derive(Debug)]
enum BodyInner {
    Empty,
    Once(Option<Bytes>),
    Chunks {
        chunks: VecDeque<Bytes>,
        remaining: u64,
    },
    Stream(mpsc::Receiver<Bytes>),
    PrefixedStream {
        prefix: Option<Bytes>,
        rx: mpsc::Receiver<Bytes>,
    },
}

pub(crate) enum BodyKind {
    Empty,
    Buffered(Bytes),
    Stream(mpsc::Receiver<Bytes>),
}

#[derive(Debug)]
pub struct SsrStreamBody {
    inner: BodyInner,
}

impl SsrStreamBody {
    pub(crate) fn into_kind(self) -> BodyKind {
        match self.inner {
            BodyInner::Empty | BodyInner::Once(None) => BodyKind::Empty,
            BodyInner::Once(Some(data)) => {
                if data.is_empty() {
                    BodyKind::Empty
                } else {
                    BodyKind::Buffered(data)
                }
            }
            BodyInner::Chunks { chunks, remaining } => {
                if chunks.is_empty() || remaining == 0 {
                    BodyKind::Empty
                } else {
                    let mut buf = Vec::with_capacity(usize::try_from(remaining).unwrap_or(0));
                    for chunk in chunks {
                        buf.extend_from_slice(&chunk);
                    }
                    BodyKind::Buffered(Bytes::from(buf))
                }
            }
            BodyInner::Stream(rx)
            | BodyInner::PrefixedStream {
                prefix: None, rx, ..
            } => BodyKind::Stream(rx),
            BodyInner::PrefixedStream {
                prefix: Some(p),
                mut rx,
            } => {
                if p.is_empty() {
                    BodyKind::Stream(rx)
                } else {
                    let (tx, bridged_rx) = mpsc::channel(16);
                    tokio::spawn(async move {
                        if tx.send(p).await.is_err() {
                            return;
                        }
                        while let Some(chunk) = rx.recv().await {
                            if tx.send(chunk).await.is_err() {
                                break;
                            }
                        }
                    });
                    BodyKind::Stream(bridged_rx)
                }
            }
        }
    }

    pub const fn new(rx: mpsc::Receiver<Bytes>) -> Self {
        Self {
            inner: BodyInner::Stream(rx),
        }
    }

    pub fn channel(capacity: usize) -> (mpsc::Sender<Bytes>, Self) {
        let (tx, rx) = mpsc::channel(capacity);
        (tx, Self::new(rx))
    }

    pub const fn empty() -> Self {
        Self {
            inner: BodyInner::Empty,
        }
    }

    pub fn from_bytes(bytes: impl Into<Bytes>) -> Self {
        let data = bytes.into();
        if data.is_empty() {
            Self::empty()
        } else {
            Self {
                inner: BodyInner::Once(Some(data)),
            }
        }
    }

    pub fn from_chunks(chunks: impl IntoIterator<Item = Bytes>) -> Self {
        let mut queue = VecDeque::new();
        let mut remaining: u64 = 0;
        for chunk in chunks {
            if !chunk.is_empty() {
                remaining = remaining.saturating_add(chunk.len() as u64);
                queue.push_back(chunk);
            }
        }
        match queue.len() {
            0 => Self::empty(),
            1 => Self {
                inner: BodyInner::Once(queue.pop_front()),
            },
            _ => Self {
                inner: BodyInner::Chunks {
                    chunks: queue,
                    remaining,
                },
            },
        }
    }

    #[must_use]
    pub fn prepend_bytes(self, prefix: impl Into<Bytes>) -> Self {
        let prefix = prefix.into();
        if prefix.is_empty() {
            return self;
        }
        match self.inner {
            BodyInner::Empty | BodyInner::Once(None) => Self::from_bytes(prefix),
            BodyInner::Once(Some(existing)) => {
                if existing.is_empty() {
                    Self::from_bytes(prefix)
                } else {
                    Self::from_chunks([prefix, existing])
                }
            }
            BodyInner::Chunks {
                mut chunks,
                remaining,
            } => {
                let remaining = remaining.saturating_add(prefix.len() as u64);
                chunks.push_front(prefix);
                Self {
                    inner: BodyInner::Chunks { chunks, remaining },
                }
            }
            BodyInner::Stream(rx)
            | BodyInner::PrefixedStream {
                prefix: None, rx, ..
            } => Self {
                inner: BodyInner::PrefixedStream {
                    prefix: Some(prefix),
                    rx,
                },
            },
            BodyInner::PrefixedStream {
                prefix: Some(existing),
                rx,
            } => {
                let mut combined = Vec::with_capacity(prefix.len() + existing.len());
                combined.extend_from_slice(&prefix);
                combined.extend_from_slice(&existing);
                Self {
                    inner: BodyInner::PrefixedStream {
                        prefix: Some(Bytes::from(combined)),
                        rx,
                    },
                }
            }
        }
    }
}

impl Default for SsrStreamBody {
    fn default() -> Self {
        Self::empty()
    }
}

impl From<mpsc::Receiver<Bytes>> for SsrStreamBody {
    fn from(rx: mpsc::Receiver<Bytes>) -> Self {
        Self::new(rx)
    }
}

impl From<Bytes> for SsrStreamBody {
    fn from(bytes: Bytes) -> Self {
        Self::from_bytes(bytes)
    }
}

impl Body for SsrStreamBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match &mut self.inner {
            BodyInner::Empty => Poll::Ready(None),
            BodyInner::Once(slot) => match slot.take() {
                Some(chunk) if !chunk.is_empty() => Poll::Ready(Some(Ok(Frame::data(chunk)))),
                _ => Poll::Ready(None),
            },
            BodyInner::Chunks { chunks, remaining } => match chunks.pop_front() {
                Some(chunk) => {
                    *remaining = remaining.saturating_sub(chunk.len() as u64);
                    Poll::Ready(Some(Ok(Frame::data(chunk))))
                }
                None => Poll::Ready(None),
            },
            BodyInner::Stream(rx) => match rx.poll_recv(cx) {
                Poll::Ready(Some(chunk)) => Poll::Ready(Some(Ok(Frame::data(chunk)))),
                Poll::Ready(None) => Poll::Ready(None),
                Poll::Pending => Poll::Pending,
            },
            BodyInner::PrefixedStream { prefix, rx } => {
                if let Some(chunk) = prefix.take()
                    && !chunk.is_empty()
                {
                    return Poll::Ready(Some(Ok(Frame::data(chunk))));
                }
                match rx.poll_recv(cx) {
                    Poll::Ready(Some(chunk)) => Poll::Ready(Some(Ok(Frame::data(chunk)))),
                    Poll::Ready(None) => Poll::Ready(None),
                    Poll::Pending => Poll::Pending,
                }
            }
        }
    }

    fn is_end_stream(&self) -> bool {
        match &self.inner {
            BodyInner::Empty => true,
            BodyInner::Once(slot) => slot.as_ref().is_none_or(Bytes::is_empty),
            BodyInner::Chunks { chunks, .. } => chunks.is_empty(),
            BodyInner::Stream(_) | BodyInner::PrefixedStream { .. } => false,
        }
    }

    fn size_hint(&self) -> SizeHint {
        match &self.inner {
            BodyInner::Once(Some(chunk)) => SizeHint::with_exact(chunk.len() as u64),
            BodyInner::Empty | BodyInner::Once(None) => SizeHint::with_exact(0),
            BodyInner::Chunks { remaining, .. } => SizeHint::with_exact(*remaining),
            BodyInner::Stream(_) | BodyInner::PrefixedStream { .. } => SizeHint::default(),
        }
    }
}
