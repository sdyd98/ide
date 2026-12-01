//! `ide_core::watch::ProjectWatcher`의 감시 스레드 콜백을 GPUI 비동기 태스크로 넘기는 경량 채널.
//!
//! 추가 크레이트나 별도 브리지 스레드 없이 `Waker` 기반으로 즉시 깨어난다.
//! `ProjectWatcher`가 drop되면 송신 측도 함께 drop되어 수신 루프가 깔끔하게 종료된다.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

use ide_core::watch::FileEvent;

struct Inner {
    queue: VecDeque<Vec<FileEvent>>,
    waker: Option<Waker>,
    closed: bool,
}

/// 감시 스레드에서 이벤트 묶음을 밀어 넣는 송신단.
pub struct EventSender {
    inner: Arc<Mutex<Inner>>,
}

/// GPUI 비동기 태스크에서 이벤트 묶음을 기다리는 수신단.
pub struct EventReceiver {
    inner: Arc<Mutex<Inner>>,
}

/// 감시 이벤트용 송수신 채널을 만든다.
pub fn channel() -> (EventSender, EventReceiver) {
    let inner = Arc::new(Mutex::new(Inner {
        queue: VecDeque::new(),
        waker: None,
        closed: false,
    }));
    (
        EventSender {
            inner: Arc::clone(&inner),
        },
        EventReceiver { inner },
    )
}

impl EventSender {
    /// 이벤트 묶음을 큐에 넣고 대기 중인 GPUI 태스크를 깨운다.
    pub fn send(&self, events: Vec<FileEvent>) {
        if events.is_empty() {
            return;
        }
        let waker = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.closed {
                return;
            }
            guard.queue.push_back(events);
            guard.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }
}

impl Drop for EventSender {
    fn drop(&mut self) {
        let waker = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.closed = true;
            guard.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }
}

impl EventReceiver {
    /// 다음 이벤트 묶음을 비동기로 기다린다. 송신단이 닫히면 `None`.
    pub fn recv(&self) -> RecvFuture {
        RecvFuture {
            inner: Arc::clone(&self.inner),
        }
    }
}

pub struct RecvFuture {
    inner: Arc<Mutex<Inner>>,
}

impl Future for RecvFuture {
    type Output = Option<Vec<FileEvent>>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(batch) = guard.queue.pop_front() {
            return Poll::Ready(Some(batch));
        }
        if guard.closed {
            return Poll::Ready(None);
        }
        guard.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::task::{Context, Poll, Wake, Waker};

    use super::*;

    struct FlagWaker(std::sync::atomic::AtomicBool);

    impl Wake for FlagWaker {
        fn wake(self: Arc<Self>) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn delivers_batches_in_fifo_order_and_closes_on_drop() {
        let (tx, rx) = channel();
        tx.send(vec![FileEvent::Changed(PathBuf::from("a.cpp"))]);
        tx.send(vec![FileEvent::Created(PathBuf::from("b.h"))]);

        let flag = Arc::new(FlagWaker(std::sync::atomic::AtomicBool::new(false)));
        let waker = Waker::from(Arc::clone(&flag));
        let mut cx = Context::from_waker(&waker);

        let mut fut1 = rx.recv();
        assert_eq!(
            Pin::new(&mut fut1).poll(&mut cx),
            Poll::Ready(Some(vec![FileEvent::Changed(PathBuf::from("a.cpp"))]))
        );

        let mut fut2 = rx.recv();
        assert_eq!(
            Pin::new(&mut fut2).poll(&mut cx),
            Poll::Ready(Some(vec![FileEvent::Created(PathBuf::from("b.h"))]))
        );

        // 비어 있으면 Pending, 송신단 drop 시 깨어나고 None.
        let mut fut3 = rx.recv();
        assert_eq!(Pin::new(&mut fut3).poll(&mut cx), Poll::Pending);
        assert!(!flag.0.load(std::sync::atomic::Ordering::SeqCst));

        drop(tx);
        assert!(flag.0.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(Pin::new(&mut fut3).poll(&mut cx), Poll::Ready(None));
    }
}
