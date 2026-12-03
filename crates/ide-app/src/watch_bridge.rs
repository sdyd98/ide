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

pub struct EventSender<T> {
    inner: Arc<Mutex<Inner<T>>>,
}

pub struct EventReceiver<T> {
    inner: Arc<Mutex<Inner<T>>>,
}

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
    pub fn recv(&self) -> RecvFuture<T> {
        RecvFuture {
            inner: Arc::clone(&self.inner),
        }
    }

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

        let mut fut3 = rx.recv();
        assert_eq!(Pin::new(&mut fut3).poll(&mut cx), Poll::Pending);
        assert!(!flag.0.load(std::sync::atomic::Ordering::SeqCst));

        drop(tx);
        assert!(flag.0.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(Pin::new(&mut fut3).poll(&mut cx), Poll::Ready(None));
    }
}
