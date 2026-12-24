//! Several requests sent without waiting for each other's answers: the
//! client writes each as it is first polled, and the server answers them
//! in turn, in one trip.

use std::pin::{Pin, pin};
use std::task::Poll;

/// What each of `requests` came to, in their order.
pub(super) async fn all<T>(requests: impl Iterator<Item = impl Future<Output = T>>) -> Vec<T> {
    let mut waiting: Vec<(Pin<Box<_>>, Option<T>)> =
        requests.map(|request| (Box::pin(request), None)).collect();
    let everyone = std::future::poll_fn(|cx| {
        let mut left = false;
        for (request, done) in &mut waiting {
            if done.is_none() {
                match request.as_mut().poll(cx) {
                    Poll::Ready(answer) => *done = Some(answer),
                    Poll::Pending => left = true,
                }
            }
        }
        if left { Poll::Pending } else { Poll::Ready(()) }
    });
    pin!(everyone).await;
    waiting.into_iter().filter_map(|(_, done)| done).collect()
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn answers_keep_their_order_whoever_is_first() {
        let requests = (0..5_u32).map(|n| async move {
            for _ in n..5 {
                tokio::task::yield_now().await;
            }
            n
        });
        assert_eq!(super::all(requests).await, [0, 1, 2, 3, 4]);
        let none = std::iter::empty::<std::future::Ready<()>>();
        assert_eq!(super::all(none).await.len(), 0);
    }
}
