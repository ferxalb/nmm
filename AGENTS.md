# Repository Guidelines

## Project Structure

NMM is a Rust 2024 Cargo workspace for content-addressed storage and lexical retrieval.

- `crates/nmm-core/src/` implements storage, chunking, compression, manifests, and filesystem and S3 backends.
- `crates/nmm-index/src/` implements fragment indexing and search. `crates/nmm-cli/src/` provides the `nmm` binary and HTTP server.
- Integration tests live in `crates/nmm-core/tests/` and `crates/nmm-index/tests/`. Benchmark scripts live in `bench/`, with recorded results in `bench-results/`. Deployment files live in `deploy/`.

## Build and Development

- Rust and Cargo 1.99.0 are pinned in `rust-toolchain.toml`.
- `cargo build --release` builds `target/release/nmm`.
- `NMM_STORE=./dev.nmm-store ./target/release/nmm init` initializes a local development store. Use the same `NMM_STORE` setting for subsequent commands.
- `NMM_STORE=./dev.nmm-store ./target/release/nmm serve --listen 127.0.0.1:7700` starts the local HTTP API.
- `cargo test --workspace --release` runs the workspace test suite. Use `cargo test -p nmm-core --test model` to run the storage reference-model tests alone.

## Coding Style

Use four spaces for Rust indentation, `snake_case` for functions and modules, and `UpperCamelCase` for types. Use rustfmt on touched code and keep formatting changes scoped to the files you edit. Read `docs/ARCHITECTURE.md` before changing on-disk formats, commit ordering, or snapshot behavior.

## Testing

Use Rust's built-in test harness and descriptive `snake_case` test names that state the behavior under test. Put cross-module regressions in the relevant crate's integration suite. Extend the existing model, power-loss, or S3 emulator tests when changing the corresponding storage behavior. Real S3/R2 tests require `NMM_S3_REAL_TESTS=1` and credentials scoped to a dedicated test bucket. See `crates/nmm-core/tests/s3_real.rs` for setup.

## Commits and Pull Requests

Recent commits use phase-prefixed summaries such as `Phase 1.1: add reproducible benchmark harnesses`. Use a short, action-oriented subject. In the PR, describe the behavior change, list the commands you ran, and link related issues when available. For performance claims, include reproduction commands and measurements, and add you never co author is forbbiden.

## End-of-Session Documentation

Before ending a work session, complete both steps, including for research and design sessions that produce no code changes.

1. Update the relevant documentation in `docs/` with information future contributors will need. Capture changes to behavior or architecture, design choices and their rationale, experiments and findings, and relevant verification commands and results. Use an existing document when it fits and add a focused document when the topic needs its own reference.
2. Read [the history tracker](docs/HISTORY_TRACKER.md) from the top and add the dated entry to the newest session. Insert new sessions directly below the tracker rules so older sessions stay at the bottom. Record the goal, what changed or was explored, decisions and trade-offs, rejected approaches and why, verification and evidence, and any open questions or next steps. Link to the relevant documents and artifacts. Distinguish measured results from hypotheses and preserve prior entries.
