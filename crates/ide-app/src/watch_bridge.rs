//! 백그라운드 감시 스레드 콜백(`ProjectWatcher`, `AgentWatcher`)을 GPUI 비동기 태스크로 넘기는 경량 채널.
//!
//! 추가 크레이트나 별도 브리지 스레드 없이 `Waker` 기반으로 즉시 깨어난다.
//! 감시 핸들이 drop되면 송신 측도 함께 drop되어 수신 루프가 깔끔하게 종료된다.

use std::collections::VecDeque;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};

struct Inner<T> {
    queue: VecDeque<T>,
    waker: Option<Waker>,
    closed: bool,
}

/// 백그라운드 스레드에서 이벤트를 밀어 넣는 송신단.
pub struct EventSender<T> {
    inner: Arc<Mutex<Inner<T>>>,
}

/// GPUI 비동기 태스크에서 이벤트를 기다리는 수신단.
pub struct EventReceiver<T> {
    inner: Arc<Mutex<Inner<T>>>,
}

/// 감시 이벤트용 송수신 채널을 만든다.
pub fn channel<T>() -> (EventSender<T>, EventReceiver<T>) {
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

impl<T> EventSender<T> {
    /// 이벤트를 큐에 넣고 대기 중인 GPUI 태스크를 깨운다.
    pub fn send(&self, item: T) {
        let waker = {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if guard.closed {
                return;
            }
            guard.queue.push_back(item);
            guard.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }
}

impl<T> Drop for EventSender<T> {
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

impl<T> EventReceiver<T> {
    /// 다음 이벤트를 비동기로 기다린다. 송신단이 닫히면 `None`.
    pub fn recv(&self) -> RecvFuture<T> {
        RecvFuture {
            inner: Arc::clone(&self.inner),
        }
    }

    /// 큐에 이미 쌓여 있는 이벤트를 블로킹 없이 한 번에 모두 꺼낸다 (50ms 배치 갱신용).
    pub fn drain(&self) -> Vec<T> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.queue.drain(..).collect()
    }
}

pub struct RecvFuture<T> {
    inner: Arc<Mutex<Inner<T>>>,
}

impl<T> Future for RecvFuture<T> {
    type Output = Option<T>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(item) = guard.queue.pop_front() {
            return Poll::Ready(Some(item));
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

    use ide_core::watch::FileEvent;

    use super::*;

    struct FlagWaker(std::sync::atomic::AtomicBool);

    impl Wake for FlagWaker {
        fn wake(self: Arc<Self>) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    #[test]
    fn sender_is_send_and_sync_for_agent_watcher() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<EventSender<Result<Vec<herdr_client::AgentInfo>, String>>>();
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
