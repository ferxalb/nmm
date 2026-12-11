//! R-12 minimal reproducer: the Phase 1.4 TSan reports in oneshot 0.1.13, without Tantivy.
//!
//! Tantivy's `FutureResult::wait` blocks in `oneshot::Receiver::recv` while an indexing worker
//! thread calls `Sender::send`. Both orders are exercised: the receiver already parked (the
//! sender wakes it) and the message already sent (the receiver takes it at once). The payload
//! is a heap value, so a missing happens-before edge shows up as a race on its bytes and on the
//! channel's deallocation.

pub fn round_trip(sender_first: bool, n: usize) -> u64 {
    let mut sum = 0u64;
    for i in 0..n {
        let (tx, rx) = oneshot::channel::<Vec<u64>>();
        let h = std::thread::spawn(move || {
            if !sender_first {
                std::thread::yield_now();
            }
            tx.send(vec![i as u64; 8]).unwrap();
        });
        if sender_first {
            // Let the send land first. No join and no other synchronization before `recv`:
            // as in Tantivy, where the sender is a rayon worker that is never joined, the only
            // happens-before edge is the one oneshot itself must provide.
            std::thread::sleep(std::time::Duration::from_millis(5));
            sum += rx.recv().unwrap().iter().sum::<u64>();
            h.join().unwrap();
        } else {
            sum += rx.recv().unwrap().iter().sum::<u64>();
            h.join().unwrap();
        }
    }
    sum
}

#[cfg(test)]
mod tests {
    #[test]
    fn receiver_waits_then_sender_sends() {
        assert_eq!(super::round_trip(false, 8), 8 * (0..8).sum::<u64>());
    }

    #[test]
    fn sender_sends_then_receiver_takes() {
        assert_eq!(super::round_trip(true, 8), 8 * (0..8).sum::<u64>());
    }
}
