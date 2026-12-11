# NMM — Dependency inventory (Phase 1.5)

Generated from `cargo metadata --locked` and `cargo tree -p nmm-cli -e normal --target x86_64-unknown-linux-gnu` on the Phase 1.5 tree. Regenerate with the commands in §4.
"Shipped" means the package is compiled into the `nmm` executable on x86_64 Linux. The other packages are dev-dependencies (tests, Loom, benches), build tools, or dependencies of other platforms only.

## 1. Direct dependencies of the workspace crates

| crate | dependency | requirement | kind |
|---|---|---|---|
| nmm-cli | blake3 | `^1.8` | normal |
| nmm-cli | clap | `^4` | normal |
| nmm-cli | fastcdc | `^5` | normal |
| nmm-cli | libc | `^0.2` | normal |
| nmm-cli | memchr | `^2` | normal |
| nmm-cli | nmm-core | `*` | normal |
| nmm-cli | nmm-index | `*` | normal |
| nmm-cli | rand | `^0.9` | normal |
| nmm-cli | rand_chacha | `^0.9` | normal |
| nmm-cli | rayon | `^1.10` | normal |
| nmm-cli | rusqlite | `^0.37` | normal |
| nmm-cli | serde | `^1` | normal |
| nmm-cli | serde_json | `^1` | normal |
| nmm-cli | signal-hook | `^0.3` | normal |
| nmm-cli | tantivy | `^0.27` | normal |
| nmm-cli | tempfile | `^3` | normal |
| nmm-cli | tiny_http | `^0.12` | normal |
| nmm-cli | zstd | `^0.13` | normal |
| nmm-core | blake3 | `^1.8` | normal |
| nmm-core | fastcdc | `^5` | normal |
| nmm-core | hmac | `^0.13.0` | normal |
| nmm-core | libc | `^0.2` | normal |
| nmm-core | rand | `^0.9` | normal |
| nmm-core | rayon | `^1.10` | normal |
| nmm-core | serde | `^1` | normal |
| nmm-core | serde_json | `^1` | normal |
| nmm-core | sha2 | `^0.11.3` | normal |
| nmm-core | thiserror | `^2` | normal |
| nmm-core | ureq | `^3` | normal |
| nmm-core | zstd | `^0.13` | normal |
| nmm-core | proptest | `^1` | dev |
| nmm-core | rand_chacha | `^0.9` | dev |
| nmm-core | tempfile | `^3` | dev |
| nmm-core | tiny_http | `^0.12` | dev |
| nmm-index | blake3 | `^1.8` | normal |
| nmm-index | memchr | `^2` | normal |
| nmm-index | memmap2 | `^0.9` | normal |
| nmm-index | nmm-core | `*` | normal |
| nmm-index | rayon | `^1.10` | normal |
| nmm-index | serde | `^1` | normal |
| nmm-index | serde_json | `^1` | normal |
| nmm-index | tantivy | `^0.27` | normal |
| nmm-index | thiserror | `^2` | normal |
| nmm-index | loom | `^0.7` | dev (cfg(loom)) |
| nmm-index | rand | `^0.9` | dev |
| nmm-index | rand_chacha | `^0.9` | dev |
| nmm-index | tempfile | `^3` | dev |

## 2. Licenses of shipped packages

| license expression | packages |
|---|---|
| MIT OR Apache-2.0 | 99 |
| MIT | 30 |
| Apache-2.0 OR MIT | 10 |
| BSD-3-Clause | 6 |
| MIT/Apache-2.0 | 4 |
| Unlicense OR MIT | 3 |
| Apache-2.0 | 2 |
| Zlib | 2 |
| Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | 2 |
| ISC | 2 |
| Unlicense/MIT | 2 |
| 0BSD OR MIT OR Apache-2.0 | 1 |
| ISC AND (Apache-2.0 OR ISC) | 1 |
| ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0) | 1 |
| CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception | 1 |
| CC0-1.0 OR MIT-0 OR Apache-2.0 | 1 |
| zlib-acknowledgement OR MIT | 1 |
| Apache-2.0 / MIT | 1 |
| Apache-2.0 / MIT / MPL-2.0 | 1 |
| MIT OR Zlib OR Apache-2.0 | 1 |
| Apache-2.0 OR ISC OR MIT | 1 |
| Apache-2.0/MIT | 1 |
| (MIT OR Apache-2.0) AND Unicode-3.0 | 1 |
| CDLA-Permissive-2.0 | 1 |
| BSD-2-Clause OR Apache-2.0 OR MIT | 1 |
| BSD-3-Clause AND BSD-2-Clause | 1 |

Shipped packages: 177; all packages in the lockfile (excluding the workspace): 266.

Every shipped license is permissive: MIT, Apache-2.0, BSD-2/3-Clause, ISC, Zlib, Unlicense, 0BSD, CC0, Unicode-3.0 and CDLA-Permissive-2.0 (`webpki-roots`, certificate data). Where an expression offers MPL-2.0 or LGPL it is one alternative of an OR. No package whose only license is GPL, LGPL, AGPL or MPL is shipped (the LGPL-alternative `r-efi` is UEFI-only and not shipped). `zstd-sys` declares `BSD-3-Clause AND BSD-2-Clause` for the bundled zstd C sources; `aws-lc-sys` carries ISC, Apache-2.0, MIT and BSD-3-Clause notices. Notices: the vendored `tiny_http` keeps its `LICENSE-MIT` and `LICENSE-APACHE` in `third_party/tiny_http/`, unchanged. Distributing the executable requires reproducing the notices of the shipped packages (all of these licenses require attribution); a release process should generate them (for example with `cargo about`) — not done in Phase 1.5.

## 3. All packages

| package | version | license | source | shipped |
|---|---|---|---|---|
| adler2 | 2.0.1 | 0BSD OR MIT OR Apache-2.0 | crates.io | yes |
| aho-corasick | 1.1.5 | Unlicense OR MIT | crates.io | yes |
| anstream | 1.0.1 | MIT OR Apache-2.0 | crates.io | yes |
| anstyle | 1.0.15 | MIT OR Apache-2.0 | crates.io | yes |
| anstyle-parse | 1.0.1 | MIT OR Apache-2.0 | crates.io | yes |
| anstyle-query | 1.1.6 | MIT OR Apache-2.0 | crates.io | yes |
| anstyle-wincon | 3.0.12 | MIT OR Apache-2.0 | crates.io | no |
| arc-swap | 1.9.5 | MIT OR Apache-2.0 | crates.io | yes |
| arrayvec | 0.7.9 | MIT OR Apache-2.0 | crates.io | yes |
| ascii | 1.1.0 | Apache-2.0 OR MIT | crates.io | yes |
| async-trait | 0.1.92 | MIT OR Apache-2.0 | crates.io | yes |
| autocfg | 1.5.1 | Apache-2.0 OR MIT | crates.io | no |
| aws-lc-rs | 1.19.0 | ISC AND (Apache-2.0 OR ISC) | crates.io | yes |
| aws-lc-sys | 0.47.0 | ISC AND (Apache-2.0 OR ISC) AND Apache-2.0 AND MIT AND BSD-3-Clause AND (Apache-2.0 OR ISC OR MIT) AND (Apache-2.0 OR ISC OR MIT-0) | crates.io | yes |
| base64 | 0.23.1 | MIT OR Apache-2.0 | crates.io | yes |
| bit-set | 0.11.1 | Apache-2.0 OR MIT | crates.io | no |
| bit-vec | 0.10.2 | Apache-2.0 OR MIT | crates.io | no |
| bitflags | 2.13.2 | MIT OR Apache-2.0 | crates.io | yes |
| bitpacking | 0.9.3 | MIT | crates.io | yes |
| blake3 | 1.8.9 | CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception | crates.io | yes |
| block-buffer | 0.12.2 | MIT OR Apache-2.0 | crates.io | yes |
| bon | 3.10.3 | MIT OR Apache-2.0 | crates.io | yes |
| bon-macros | 3.10.3 | MIT OR Apache-2.0 | crates.io | yes |
| borsh | 1.9.0 | MIT OR Apache-2.0 | crates.io | no |
| borsh-derive | 1.9.0 | Apache-2.0 | crates.io | no |
| bumpalo | 3.20.4 | MIT OR Apache-2.0 | crates.io | no |
| byteorder | 1.5.1 | Unlicense OR MIT | crates.io | yes |
| bytes | 1.12.2 | MIT | crates.io | yes |
| cc | 1.13.0 | MIT OR Apache-2.0 | crates.io | no |
| census | 0.4.2 | MIT | crates.io | yes |
| cfg-if | 1.0.5 | MIT OR Apache-2.0 | crates.io | yes |
| cfg_aliases | 0.2.2 | MIT | crates.io | no |
| chacha20 | 0.10.2 | MIT OR Apache-2.0 | crates.io | no |
| chunked_transfer | 1.5.0 | MIT OR Apache-2.0 | crates.io | yes |
| clap | 4.6.10 | MIT OR Apache-2.0 | crates.io | yes |
| clap_builder | 4.6.10 | MIT OR Apache-2.0 | crates.io | yes |
| clap_derive | 4.6.9 | MIT OR Apache-2.0 | crates.io | yes |
| clap_lex | 1.1.2 | MIT OR Apache-2.0 | crates.io | yes |
| cmake | 0.1.58 | MIT OR Apache-2.0 | crates.io | no |
| cmov | 0.5.4 | Apache-2.0 OR MIT | crates.io | yes |
| colorchoice | 1.0.6 | MIT OR Apache-2.0 | crates.io | yes |
| const-oid | 0.10.3 | Apache-2.0 OR MIT | crates.io | yes |
| constant_time_eq | 0.6.2 | CC0-1.0 OR MIT-0 OR Apache-2.0 | crates.io | yes |
| core_detect | 1.0.0 | MIT/Apache-2.0 | crates.io | no |
| cpufeatures | 0.3.2 | MIT OR Apache-2.0 | crates.io | yes |
| crc32fast | 1.5.6 | MIT OR Apache-2.0 | crates.io | yes |
| crossbeam-channel | 0.5.17 | MIT OR Apache-2.0 | crates.io | yes |
| crossbeam-deque | 0.8.8 | MIT OR Apache-2.0 | crates.io | yes |
| crossbeam-epoch | 0.9.21 | MIT OR Apache-2.0 | crates.io | yes |
| crossbeam-utils | 0.8.23 | MIT OR Apache-2.0 | crates.io | yes |
| crunchy | 0.2.4 | MIT | crates.io | yes |
| crypto-common | 0.2.2 | MIT OR Apache-2.0 | crates.io | yes |
| ctutils | 0.4.9 | Apache-2.0 OR MIT | crates.io | yes |
| darling | 0.24.1 | MIT | crates.io | yes |
| darling_core | 0.24.1 | MIT | crates.io | yes |
| darling_macro | 0.24.1 | MIT | crates.io | yes |
| datasketches | 0.5.0 | Apache-2.0 | crates.io | yes |
| deranged | 0.5.9 | MIT OR Apache-2.0 | crates.io | yes |
| digest | 0.11.3 | MIT OR Apache-2.0 | crates.io | yes |
| downcast-rs | 2.0.2 | MIT OR Apache-2.0 | crates.io | yes |
| dunce | 1.0.5 | CC0-1.0 OR MIT-0 OR Apache-2.0 | crates.io | no |
| either | 1.19.0 | MIT OR Apache-2.0 | crates.io | yes |
| equivalent | 1.0.3 | Apache-2.0 OR MIT | crates.io | no |
| erased-serde | 0.4.11 | MIT OR Apache-2.0 | crates.io | yes |
| errno | 0.3.15 | MIT OR Apache-2.0 | crates.io | yes |
| fallible-iterator | 0.3.0 | MIT/Apache-2.0 | crates.io | yes |
| fallible-streaming-iterator | 0.1.9 | MIT/Apache-2.0 | crates.io | yes |
| fastcdc | 5.0.0 | MIT | crates.io | yes |
| fastdivide | 0.4.2 | zlib-acknowledgement OR MIT | crates.io | yes |
| fastrand | 2.5.0 | Apache-2.0 OR MIT | crates.io | yes |
| find-msvc-tools | 0.1.17 | MIT OR Apache-2.0 | crates.io | no |
| flate2 | 1.1.11 | MIT OR Apache-2.0 | crates.io | yes |
| fnv | 1.0.7 | Apache-2.0 / MIT | crates.io | yes |
| foldhash | 0.1.5 | Zlib | crates.io | yes |
| foldhash | 0.2.0 | Zlib | crates.io | yes |
| frostem | 1.20260821.8 | BSD-3-Clause | crates.io | yes |
| fs4 | 0.13.1 | MIT OR Apache-2.0 | crates.io | yes |
| fs_extra | 1.3.0 | MIT | crates.io | no |
| futures-core | 0.3.34 | MIT OR Apache-2.0 | crates.io | yes |
| futures-macro | 0.3.34 | MIT OR Apache-2.0 | crates.io | yes |
| futures-task | 0.3.34 | MIT OR Apache-2.0 | crates.io | yes |
| futures-util | 0.3.34 | MIT OR Apache-2.0 | crates.io | yes |
| generator | 0.8.13 | MIT/Apache-2.0 | crates.io | no |
| getrandom | 0.2.17 | MIT OR Apache-2.0 | crates.io | no |
| getrandom | 0.3.4 | MIT OR Apache-2.0 | crates.io | yes |
| getrandom | 0.4.4 | MIT OR Apache-2.0 | crates.io | yes |
| hashbrown | 0.15.5 | MIT OR Apache-2.0 | crates.io | yes |
| hashbrown | 0.17.2 | MIT OR Apache-2.0 | crates.io | yes |
| hashlink | 0.10.0 | MIT OR Apache-2.0 | crates.io | yes |
| heck | 0.5.0 | MIT OR Apache-2.0 | crates.io | yes |
| hmac | 0.13.0 | MIT OR Apache-2.0 | crates.io | yes |
| htmlescape | 0.3.1 | Apache-2.0 / MIT / MPL-2.0 | crates.io | yes |
| http | 1.6.0 | MIT OR Apache-2.0 | crates.io | yes |
| httparse | 1.10.1 | MIT OR Apache-2.0 | crates.io | yes |
| httpdate | 1.0.3 | MIT OR Apache-2.0 | crates.io | yes |
| hybrid-array | 0.4.16 | MIT OR Apache-2.0 | crates.io | yes |
| ident_case | 1.0.1 | MIT/Apache-2.0 | crates.io | yes |
| indexmap | 2.14.2 | Apache-2.0 OR MIT | crates.io | no |
| inventory | 0.3.25 | MIT OR Apache-2.0 | crates.io | yes |
| is_terminal_polyfill | 1.70.2 | MIT OR Apache-2.0 | crates.io | yes |
| itertools | 0.14.0 | MIT OR Apache-2.0 | crates.io | yes |
| itoa | 1.0.19 | MIT OR Apache-2.0 | crates.io | yes |
| jobserver | 0.1.35 | MIT OR Apache-2.0 | crates.io | no |
| js-sys | 0.3.107 | MIT OR Apache-2.0 | crates.io | no |
| lazy_static | 1.5.1 | MIT OR Apache-2.0 | crates.io | no |
| levenshtein_automata | 0.2.1 | MIT | crates.io | yes |
| libc | 0.2.191 | MIT OR Apache-2.0 | crates.io | yes |
| libsqlite3-sys | 0.35.0 | MIT | crates.io | yes |
| linux-raw-sys | 0.12.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | crates.io | yes |
| log | 0.4.35 | MIT OR Apache-2.0 | crates.io | yes |
| loom | 0.7.3 | MIT | crates.io | no |
| lru | 0.18.5 | MIT | crates.io | yes |
| lz4_flex | 0.14.2 | MIT | crates.io | yes |
| matchers | 0.2.0 | MIT | crates.io | no |
| measure_time | 0.9.0 | MIT | crates.io | yes |
| memchr | 2.8.4 | Unlicense OR MIT | crates.io | yes |
| memmap2 | 0.9.12 | MIT OR Apache-2.0 | crates.io | yes |
| minimal-lexical | 0.2.1 | MIT/Apache-2.0 | crates.io | yes |
| miniz_oxide | 0.9.1 | MIT OR Zlib OR Apache-2.0 | crates.io | yes |
| murmurhash32 | 0.4.0 | MIT | crates.io | yes |
| nom | 7.1.3 | MIT | crates.io | yes |
| nu-ansi-term | 0.50.3 | MIT | crates.io | no |
| num-conv | 0.2.2 | MIT OR Apache-2.0 | crates.io | yes |
| num-traits | 0.2.19 | MIT OR Apache-2.0 | crates.io | yes |
| once_cell | 1.21.4 | MIT OR Apache-2.0 | crates.io | yes |
| once_cell_polyfill | 1.70.2 | MIT OR Apache-2.0 | crates.io | no |
| oneshot | 0.1.13 | MIT OR Apache-2.0 | crates.io | yes |
| ordered-float | 5.5.1 | MIT | crates.io | yes |
| ownedbytes | 0.9.0 | MIT | crates.io | yes |
| percent-encoding | 2.3.2 | MIT OR Apache-2.0 | crates.io | yes |
| pin-project-lite | 0.2.19 | Apache-2.0 OR MIT | crates.io | yes |
| pkg-config | 0.3.34 | MIT OR Apache-2.0 | crates.io | no |
| powerfmt | 0.2.1 | MIT OR Apache-2.0 | crates.io | yes |
| ppv-lite86 | 0.2.21 | MIT OR Apache-2.0 | crates.io | yes |
| prettyplease | 0.3.0 | MIT OR Apache-2.0 | crates.io | yes |
| proc-macro-crate | 3.5.0 | MIT OR Apache-2.0 | crates.io | no |
| proc-macro2 | 1.0.107 | MIT OR Apache-2.0 | crates.io | yes |
| proptest | 1.12.0 | MIT OR Apache-2.0 | crates.io | no |
| quick-error | 1.2.3 | MIT/Apache-2.0 | crates.io | no |
| quote | 1.0.47 | MIT OR Apache-2.0 | crates.io | yes |
| r-efi | 5.3.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | crates.io | no |
| r-efi | 7.2.0 | MIT OR Apache-2.0 OR LGPL-2.1-or-later | crates.io | no |
| rand | 0.10.5 | MIT OR Apache-2.0 | crates.io | no |
| rand | 0.9.5 | MIT OR Apache-2.0 | crates.io | yes |
| rand_chacha | 0.9.0 | MIT OR Apache-2.0 | crates.io | yes |
| rand_core | 0.10.1 | MIT OR Apache-2.0 | crates.io | no |
| rand_core | 0.9.5 | MIT OR Apache-2.0 | crates.io | yes |
| rand_xorshift | 0.5.0 | MIT OR Apache-2.0 | crates.io | no |
| rayon | 1.12.0 | MIT OR Apache-2.0 | crates.io | yes |
| rayon-core | 1.13.0 | MIT OR Apache-2.0 | crates.io | yes |
| regex | 1.13.2 | MIT OR Apache-2.0 | crates.io | yes |
| regex-automata | 0.4.19 | MIT OR Apache-2.0 | crates.io | yes |
| regex-syntax | 0.8.12 | MIT OR Apache-2.0 | crates.io | yes |
| ring | 0.17.14 | Apache-2.0 AND ISC | crates.io | no |
| rusqlite | 0.37.0 | MIT | crates.io | yes |
| rustc-hash | 2.1.4 | Apache-2.0 OR MIT | crates.io | yes |
| rustix | 1.1.6 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | crates.io | yes |
| rustls | 0.23.48 | Apache-2.0 OR ISC OR MIT | crates.io | yes |
| rustls-pki-types | 1.16.0 | MIT OR Apache-2.0 | crates.io | yes |
| rustls-webpki | 0.103.17 | ISC | crates.io | yes |
| rustversion | 1.0.23 | MIT OR Apache-2.0 | crates.io | yes |
| rusty-fork | 0.3.1 | MIT/Apache-2.0 | crates.io | no |
| scoped-tls | 1.0.1 | MIT/Apache-2.0 | crates.io | no |
| serde | 1.0.230 | MIT OR Apache-2.0 | crates.io | yes |
| serde-tuple-vec-map | 1.0.1 | MIT | crates.io | no |
| serde_core | 1.0.230 | MIT OR Apache-2.0 | crates.io | yes |
| serde_derive | 1.0.230 | MIT OR Apache-2.0 | crates.io | yes |
| serde_json | 1.0.157 | MIT OR Apache-2.0 | crates.io | yes |
| sha2 | 0.11.3 | MIT OR Apache-2.0 | crates.io | yes |
| sharded-slab | 0.1.7 | MIT | crates.io | no |
| shlex | 2.0.1 | MIT OR Apache-2.0 | crates.io | no |
| signal-hook | 0.3.18 | Apache-2.0/MIT | crates.io | yes |
| signal-hook-registry | 1.4.9 | MIT OR Apache-2.0 | crates.io | yes |
| simd-adler32 | 0.3.10 | MIT | crates.io | yes |
| sketches-ddsketch | 0.4.2 | Apache-2.0 | crates.io | yes |
| slab | 0.4.12 | MIT | crates.io | yes |
| smallvec | 1.16.6 | MIT OR Apache-2.0 | crates.io | yes |
| stable_deref_trait | 1.2.1 | MIT OR Apache-2.0 | crates.io | yes |
| strsim | 0.11.1 | MIT | crates.io | yes |
| subtle | 2.6.1 | BSD-3-Clause | crates.io | yes |
| syn | 2.0.119 | MIT OR Apache-2.0 | crates.io | no |
| syn | 3.0.10 | MIT OR Apache-2.0 | crates.io | yes |
| tantivy | 0.27.0 | MIT | crates.io | yes |
| tantivy-bitpacker | 0.27.0 | MIT | crates.io | yes |
| tantivy-columnar | 0.27.0 | MIT | crates.io | yes |
| tantivy-common | 0.27.0 | MIT | crates.io | yes |
| tantivy-fst | 0.5.0 | Unlicense/MIT | crates.io | yes |
| tantivy-query-grammar | 0.27.0 | MIT | crates.io | yes |
| tantivy-sstable | 0.27.0 | MIT | crates.io | yes |
| tantivy-stacker | 0.27.0 | MIT | crates.io | yes |
| tantivy-tokenizer-api | 0.7.0 | MIT | crates.io | yes |
| tempfile | 3.27.0 | MIT OR Apache-2.0 | crates.io | yes |
| thiserror | 2.0.21 | MIT OR Apache-2.0 | crates.io | yes |
| thiserror-impl | 2.0.21 | MIT OR Apache-2.0 | crates.io | yes |
| thread_local | 1.1.10 | MIT OR Apache-2.0 | crates.io | no |
| time | 0.3.55 | MIT OR Apache-2.0 | crates.io | yes |
| time-core | 0.1.9 | MIT OR Apache-2.0 | crates.io | yes |
| time-macros | 0.2.32 | MIT OR Apache-2.0 | crates.io | no |
| tiny_http | 0.12.0 | MIT OR Apache-2.0 | vendored (third_party/) | yes |
| toml_datetime | 1.1.3+spec-1.1.0 | MIT OR Apache-2.0 | crates.io | no |
| toml_edit | 0.25.21+spec-1.1.0 | MIT OR Apache-2.0 | crates.io | no |
| toml_parser | 1.1.7+spec-1.1.0 | MIT OR Apache-2.0 | crates.io | no |
| tracing | 0.1.44 | MIT | crates.io | no |
| tracing-core | 0.1.36 | MIT | crates.io | no |
| tracing-log | 0.2.0 | MIT | crates.io | no |
| tracing-subscriber | 0.3.23 | MIT | crates.io | no |
| typeid | 1.0.3 | MIT OR Apache-2.0 | crates.io | yes |
| typenum | 1.20.1 | MIT OR Apache-2.0 | crates.io | yes |
| typetag | 0.2.23 | MIT OR Apache-2.0 | crates.io | yes |
| typetag-impl | 0.2.23 | MIT OR Apache-2.0 | crates.io | yes |
| unarray | 0.1.4 | MIT OR Apache-2.0 | crates.io | no |
| unicode-ident | 1.0.27 | (MIT OR Apache-2.0) AND Unicode-3.0 | crates.io | yes |
| untrusted | 0.9.0 | ISC | crates.io | yes |
| unwrap-infallible | 1.0.0 | MIT OR Apache-2.0 | crates.io | yes |
| ureq | 3.6.0 | MIT OR Apache-2.0 | crates.io | yes |
| ureq-proto | 0.7.2 | MIT OR Apache-2.0 | crates.io | yes |
| utf8-ranges | 1.0.5 | Unlicense/MIT | crates.io | yes |
| utf8-zero | 0.8.1 | MIT OR Apache-2.0 | crates.io | yes |
| utf8parse | 0.2.2 | Apache-2.0 OR MIT | crates.io | yes |
| uuid | 1.29.3 | Apache-2.0 OR MIT | crates.io | yes |
| valuable | 0.1.1 | MIT | crates.io | no |
| vcpkg | 0.2.15 | MIT/Apache-2.0 | crates.io | no |
| wait-timeout | 0.2.1 | MIT/Apache-2.0 | crates.io | no |
| wasi | 0.11.1+wasi-snapshot-preview1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | crates.io | no |
| wasip2 | 1.0.4+wasi-0.2.12 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | crates.io | no |
| wasm-bindgen | 0.2.130 | MIT OR Apache-2.0 | crates.io | no |
| wasm-bindgen-macro | 0.2.130 | MIT OR Apache-2.0 | crates.io | no |
| wasm-bindgen-macro-support | 0.2.130 | MIT OR Apache-2.0 | crates.io | no |
| wasm-bindgen-shared | 0.2.130 | MIT OR Apache-2.0 | crates.io | no |
| webpki-roots | 1.0.12 | CDLA-Permissive-2.0 | crates.io | yes |
| winapi | 0.3.9 | MIT/Apache-2.0 | crates.io | no |
| winapi-i686-pc-windows-gnu | 0.4.0 | MIT/Apache-2.0 | crates.io | no |
| winapi-x86_64-pc-windows-gnu | 0.4.0 | MIT/Apache-2.0 | crates.io | no |
| windows-core | 0.100.0 | MIT OR Apache-2.0 | crates.io | no |
| windows-implement | 0.100.0 | MIT OR Apache-2.0 | crates.io | no |
| windows-interface | 0.100.0 | MIT OR Apache-2.0 | crates.io | no |
| windows-link | 0.100.0 | MIT OR Apache-2.0 | crates.io | no |
| windows-link | 0.101.0 | MIT OR Apache-2.0 | crates.io | no |
| windows-link | 0.2.1 | MIT OR Apache-2.0 | crates.io | no |
| windows-result | 0.100.0 | MIT OR Apache-2.0 | crates.io | no |
| windows-strings | 0.100.0 | MIT OR Apache-2.0 | crates.io | no |
| windows-sys | 0.101.0 | MIT OR Apache-2.0 | crates.io | no |
| windows-sys | 0.52.0 | MIT OR Apache-2.0 | crates.io | no |
| windows-sys | 0.59.0 | MIT OR Apache-2.0 | crates.io | no |
| windows-sys | 0.61.2 | MIT OR Apache-2.0 | crates.io | no |
| windows-targets | 0.52.6 | MIT OR Apache-2.0 | crates.io | no |
| windows_aarch64_gnullvm | 0.52.6 | MIT OR Apache-2.0 | crates.io | no |
| windows_aarch64_msvc | 0.52.6 | MIT OR Apache-2.0 | crates.io | no |
| windows_i686_gnu | 0.52.6 | MIT OR Apache-2.0 | crates.io | no |
| windows_i686_gnullvm | 0.52.6 | MIT OR Apache-2.0 | crates.io | no |
| windows_i686_msvc | 0.52.6 | MIT OR Apache-2.0 | crates.io | no |
| windows_x86_64_gnu | 0.52.6 | MIT OR Apache-2.0 | crates.io | no |
| windows_x86_64_gnullvm | 0.52.6 | MIT OR Apache-2.0 | crates.io | no |
| windows_x86_64_msvc | 0.52.6 | MIT OR Apache-2.0 | crates.io | no |
| winnow | 1.0.5 | MIT | crates.io | no |
| wit-bindgen | 0.57.1 | Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT | crates.io | no |
| zerocopy | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | crates.io | yes |
| zerocopy-derive | 0.8.66 | BSD-2-Clause OR Apache-2.0 OR MIT | crates.io | no |
| zeroize | 1.9.2 | Apache-2.0 OR MIT | crates.io | yes |
| zlib-rs | 0.6.9 | Zlib | crates.io | no |
| zmij | 1.0.23 | MIT | crates.io | yes |
| zstd | 0.13.6 | BSD-3-Clause | crates.io | yes |
| zstd | 0.14.5 | BSD-3-Clause | crates.io | yes |
| zstd-safe | 7.4.2 | BSD-3-Clause | crates.io | yes |
| zstd-safe | 8.4.0 | BSD-3-Clause | crates.io | yes |
| zstd-sys | 2.2.0+zstd.1.6.0 | BSD-3-Clause AND BSD-2-Clause | crates.io | yes |

## 4. Regenerate

```
cargo metadata --format-version 1 --locked > meta.json
cargo tree -p nmm-cli -e normal --prefix none --target x86_64-unknown-linux-gnu
```

Audit notes (Phase 1.5):
- No dependency was added or upgraded in Phase 1.5 (`Cargo.lock` is unchanged from `e8eeafa`).
- Vendored: `tiny_http` 0.12.0 with two NMM patches (`third_party/README.md`).
- Known upstream issues in shipped packages: crossbeam-epoch 0.9.21 (R-15, `CONCURRENCY.md` §7.2); oneshot 0.1.13 TSan reports classified as fence-model false positives (§7.2).
