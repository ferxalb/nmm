#!/bin/sh
# Phase 1.5 R-12: reproduce the third-party Miri and TSan findings without NMM.
# Needs: rustup toolchain `nightly` with components miri and rust-src; git; network for the
# upstream crossbeam clone. Outputs go to $OUT (default bench-results/p1.5/r12).
set -eu
HERE=$(cd "$(dirname "$0")" && pwd)
OUT=${OUT:-$HERE/../../../bench-results/p1.5/r12}
WORK=${WORK:-/tmp/nmm-r12}
mkdir -p "$OUT" "$WORK"

# 1. crossbeam-epoch 0.9.21 under Miri: Stacked Borrows (reports UB), Tree Borrows (16 seeds).
cd "$HERE/epoch"
CARGO_TARGET_DIR=$WORK/t-sb cargo +nightly miri test > "$OUT/epoch-sb.txt" 2>&1 || true
CARGO_TARGET_DIR=$WORK/t-tb MIRIFLAGS="-Zmiri-tree-borrows -Zmiri-many-seeds=0..16" \
  cargo +nightly miri test > "$OUT/epoch-tb.txt" 2>&1

# 2. Same test against upstream main (fixed by 02fb08a6) and v0.8-next (0.9.22 preparation).
[ -d "$WORK/crossbeam" ] || git clone -q https://github.com/crossbeam-rs/crossbeam "$WORK/crossbeam"
U=$WORK/crossbeam
git -C "$U" fetch -q origin main v0.8-next
for ref in main v0.8-next; do
  rm -rf "$WORK/wt-$ref"; git -C "$U" worktree add -q -f "$WORK/wt-$ref" "origin/$ref"
  rm -rf "$WORK/copy-$ref"; cp -r "$HERE/epoch" "$WORK/copy-$ref"; rm -f "$WORK/copy-$ref/Cargo.lock"
  sed -i 's/"=0.9.21"/"0.9"/; s/"=0.8.23"/"0.8"/' "$WORK/copy-$ref/Cargo.toml"
  (cd "$WORK/copy-$ref" && CARGO_TARGET_DIR=$WORK/t-$ref cargo +nightly miri test \
     --config "patch.crates-io.crossbeam-epoch.path=\"$WORK/wt-$ref/crossbeam-epoch\"" \
     --config "patch.crates-io.crossbeam-utils.path=\"$WORK/wt-$ref/crossbeam-utils\"" \
     > "$OUT/epoch-sb-$ref.txt" 2>&1) || true
  git -C "$WORK/wt-$ref" rev-parse HEAD > "$OUT/epoch-$ref-rev.txt"
done

# 3. oneshot 0.1.13 under TSan (reports), Miri (32 seeds, no race), TSan with the two reported
#    acquire fences replaced by acquire loads of the same state (no reports).
cd "$HERE/oneshot"
CARGO_TARGET_DIR=$WORK/t-tsan RUSTFLAGS=-Zsanitizer=thread RUSTDOCFLAGS=-Zsanitizer=thread \
  cargo +nightly test -Zbuild-std --target x86_64-unknown-linux-gnu > "$OUT/oneshot-tsan-0.1.13.txt" 2>&1 || true
CARGO_TARGET_DIR=$WORK/t-miri MIRIFLAGS="-Zmiri-many-seeds=0..32" \
  cargo +nightly miri test > "$OUT/oneshot-miri-0.1.13.txt" 2>&1
SRC=$(ls -d "$HOME"/.cargo/registry/src/*/oneshot-0.1.13 | head -1)
rm -rf "$WORK/oneshot-acqload"; cp -r "$SRC" "$WORK/oneshot-acqload"
patch -s "$WORK/oneshot-acqload/src/lib.rs" < "$HERE/oneshot/oneshot-acqload.patch"
CARGO_TARGET_DIR=$WORK/t-tsan2 RUSTFLAGS=-Zsanitizer=thread RUSTDOCFLAGS=-Zsanitizer=thread \
  cargo +nightly test -Zbuild-std --target x86_64-unknown-linux-gnu \
  --config "patch.crates-io.oneshot.path=\"$WORK/oneshot-acqload\"" > "$OUT/oneshot-tsan-acqload.txt" 2>&1
rm -f "$HERE/epoch/Cargo.lock" "$HERE/oneshot/Cargo.lock"
grep -c "WARNING: ThreadSanitizer" "$OUT/oneshot-tsan-0.1.13.txt" "$OUT/oneshot-tsan-acqload.txt" || true
