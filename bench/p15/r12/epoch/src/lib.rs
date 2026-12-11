//! R-12 minimal reproducer: the Phase 1.4 Miri report in crossbeam-epoch 0.9.21
//! (`Local::element_of`), without rayon or NMM.
//!
//! A second thread registering with a collector puts a second `Local` on the global list;
//! `Global::try_advance` then iterates the list and turns each `&Entry` (the first field of a
//! `#[repr(C)] Local`) into a `&Local` (a container_of cast).

#[cfg(test)]
mod tests {
    use crossbeam_epoch::Collector;

    #[test]
    fn two_threads_pin_and_flush() {
        let c = Collector::new();
        let h = c.register();
        std::thread::scope(|s| {
            s.spawn(|| {
                let h2 = c.register();
                for _ in 0..4 {
                    h2.pin().flush();
                }
            });
            for _ in 0..4 {
                h.pin().flush();
            }
        });
    }
}
