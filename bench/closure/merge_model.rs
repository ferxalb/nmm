//! Deterministic planner sensitivity only. No storage, timers or background worker.
#[allow(dead_code)]
#[path = "../../crates/nmm-core/src/maintenance.rs"]
mod maintenance;

fn main() {
    println!("cadence,merge_bytes,manifest_refs,peak_segments,final_segments");
    for cadence in [16, 32, 64, 128, 256] {
        let opts = maintenance::MergeOptions::default();
        let target = 64 << 20;
        opts.validate(target).unwrap();
        let mut sizes = Vec::new();
        let (mut rewritten, mut refs, mut peak) = (0u64, 0usize, 0usize);
        for i in 1..=6000 {
            sizes.push(4096u64);
            refs += sizes.len();
            peak = peak.max(sizes.len());
            if i % cadence == 0 || i == 6000 {
                let groups = maintenance::plan(&sizes, &opts, target);
                if groups.is_empty() {
                    continue;
                }
                for range in groups.into_iter().rev() {
                    let total = sizes[range.clone()].iter().sum::<u64>();
                    rewritten += total;
                    sizes.splice(range, [total]);
                }
                assert_eq!(sizes.iter().sum::<u64>(), i * 4096);
                refs += sizes.len();
            }
        }
        println!("{cadence},{rewritten},{refs},{peak},{}", sizes.len());
    }
}
