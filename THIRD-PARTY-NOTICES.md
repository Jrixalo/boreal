<!-- SPDX-FileCopyrightText: 2026 Jrixalo -->
<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Third-Party Notices

**Document version:** 1.0
**Last updated:** 2026-12-23

Boreal is licensed under GPL-3.0-or-later (see LICENSE and COPYRIGHT). This
file records third-party components used by Boreal. The Rust dependency table
and structured explorer data (`data/third-party-licenses.json`) are generated
from Cargo.lock via `cargo metadata --locked`; regenerate with
`./scripts/check-license-compliance.py --write` and verify with
`./scripts/check-license-compliance.py --check` (also run by
`scripts/verify-all.sh`).

## Rust dependencies (383 packages)

| Crate | Version | Declared license | Source |
| --- | --- | --- | --- |
| `adler2` | 2.0.1 | `0BSD OR MIT OR Apache-2.0` | crates.io |
| `ahash` | 0.8.17 | `MIT OR Apache-2.0` | crates.io |
| `aho-corasick` | 1.1.5 | `Unlicense OR MIT` | crates.io |
| `allocator-api2` | 0.2.22 | `MIT OR Apache-2.0` | crates.io |
| `annotate-snippets` | 0.12.5 | `MIT OR Apache-2.0` | crates.io |
| `anstream` | 1.0.1 | `MIT OR Apache-2.0` | crates.io |
| `anstyle` | 1.0.15 | `MIT OR Apache-2.0` | crates.io |
| `anstyle-parse` | 1.0.1 | `MIT OR Apache-2.0` | crates.io |
| `anstyle-query` | 1.1.6 | `MIT OR Apache-2.0` | crates.io |
| `anstyle-wincon` | 3.0.12 | `MIT OR Apache-2.0` | crates.io |
| `anyhow` | 1.0.105 | `MIT OR Apache-2.0` | crates.io |
| `arraydeque` | 0.5.1 | `MIT/Apache-2.0` | crates.io |
| `arrayvec` | 0.7.9 | `MIT OR Apache-2.0` | crates.io |
| `async-broadcast` | 0.7.2 | `MIT OR Apache-2.0` | crates.io |
| `async-recursion` | 1.2.0 | `MIT OR Apache-2.0` | crates.io |
| `async-trait` | 0.1.92 | `MIT OR Apache-2.0` | crates.io |
| `atomic-waker` | 1.1.2 | `Apache-2.0 OR MIT` | crates.io |
| `autocfg` | 1.5.2 | `Apache-2.0 OR MIT` | crates.io |
| `base64` | 0.22.1 | `MIT OR Apache-2.0` | crates.io |
| `base64` | 0.23.1 | `MIT OR Apache-2.0` | crates.io |
| `bitflags` | 2.13.2 | `MIT OR Apache-2.0` | crates.io |
| `blake3` | 1.8.9 | `CC0-1.0 OR Apache-2.0 OR Apache-2.0 WITH LLVM-exception` | crates.io |
| `block-buffer` | 0.10.4 | `MIT OR Apache-2.0` | crates.io |
| `bumpalo` | 3.20.4 | `MIT OR Apache-2.0` | crates.io |
| `bytemuck` | 1.25.2 | `Zlib OR Apache-2.0 OR MIT` | crates.io |
| `byteorder-lite` | 0.1.0 | `Unlicense OR MIT` | crates.io |
| `bytes` | 1.12.2 | `MIT` | crates.io |
| `cairo-rs` | 0.20.12 | `MIT` | crates.io |
| `cairo-sys-rs` | 0.20.10 | `MIT` | crates.io |
| `cassowary` | 0.3.0 | `MIT / Apache-2.0` | crates.io |
| `castaway` | 0.2.4 | `MIT` | crates.io |
| `cc` | 1.15.0 | `MIT OR Apache-2.0` | crates.io |
| `cfg-expr` | 0.20.11 | `MIT OR Apache-2.0` | crates.io |
| `cfg-if` | 1.0.5 | `MIT OR Apache-2.0` | crates.io |
| `cfg_aliases` | 0.2.2 | `MIT` | crates.io |
| `chacha20` | 0.10.2 | `MIT OR Apache-2.0` | crates.io |
| `clap` | 4.6.10 | `MIT OR Apache-2.0` | crates.io |
| `clap_builder` | 4.6.10 | `MIT OR Apache-2.0` | crates.io |
| `clap_derive` | 4.6.9 | `MIT OR Apache-2.0` | crates.io |
| `clap_lex` | 1.1.2 | `MIT OR Apache-2.0` | crates.io |
| `colorchoice` | 1.0.6 | `MIT OR Apache-2.0` | crates.io |
| `compact_str` | 0.8.2 | `MIT` | crates.io |
| `const-random` | 0.1.20 | `MIT OR Apache-2.0` | crates.io |
| `const-random-macro` | 0.1.18 | `MIT OR Apache-2.0` | crates.io |
| `constant_time_eq` | 0.6.2 | `CC0-1.0 OR MIT-0 OR Apache-2.0` | crates.io |
| `convert_case` | 0.10.0 | `MIT` | crates.io |
| `core_detect` | 1.0.0 | `MIT/Apache-2.0` | crates.io |
| `cpufeatures` | 0.2.17 | `MIT OR Apache-2.0` | crates.io |
| `cpufeatures` | 0.3.2 | `MIT OR Apache-2.0` | crates.io |
| `crc32fast` | 1.5.6 | `MIT OR Apache-2.0` | crates.io |
| `crossterm` | 0.28.1 | `MIT` | crates.io |
| `crossterm` | 0.29.0 | `MIT` | crates.io |
| `crossterm_winapi` | 0.9.1 | `MIT` | crates.io |
| `crunchy` | 0.2.4 | `MIT` | crates.io |
| `crypto-common` | 0.1.7 | `MIT OR Apache-2.0` | crates.io |
| `darling` | 0.24.1 | `MIT` | crates.io |
| `darling_core` | 0.24.1 | `MIT` | crates.io |
| `darling_macro` | 0.24.1 | `MIT` | crates.io |
| `derive_more` | 2.1.1 | `MIT` | crates.io |
| `derive_more-impl` | 2.1.1 | `MIT` | crates.io |
| `digest` | 0.10.7 | `MIT OR Apache-2.0` | crates.io |
| `directories` | 6.0.0 | `MIT OR Apache-2.0` | crates.io |
| `dirs-sys` | 0.5.0 | `MIT OR Apache-2.0` | crates.io |
| `displaydoc` | 0.2.7 | `MIT OR Apache-2.0` | crates.io |
| `dlv-list` | 0.5.2 | `MIT OR Apache-2.0` | crates.io |
| `document-features` | 0.2.12 | `MIT OR Apache-2.0` | crates.io |
| `either` | 1.19.0 | `MIT OR Apache-2.0` | crates.io |
| `encoding_rs` | 0.8.44 | `(Apache-2.0 OR MIT) AND BSD-3-Clause` | crates.io |
| `encoding_rs_io` | 0.1.8 | `MIT OR Apache-2.0` | crates.io |
| `endi` | 1.1.1 | `MIT` | crates.io |
| `enumflags2` | 0.7.12 | `MIT OR Apache-2.0` | crates.io |
| `enumflags2_derive` | 0.7.12 | `MIT OR Apache-2.0` | crates.io |
| `equivalent` | 1.0.3 | `Apache-2.0 OR MIT` | crates.io |
| `errno` | 0.3.15 | `MIT OR Apache-2.0` | crates.io |
| `event-listener` | 5.4.2 | `Apache-2.0 OR MIT` | crates.io |
| `event-listener-strategy` | 0.5.4 | `Apache-2.0 OR MIT` | crates.io |
| `fallible-iterator` | 0.3.0 | `MIT/Apache-2.0` | crates.io |
| `fallible-streaming-iterator` | 0.1.9 | `MIT/Apache-2.0` | crates.io |
| `fastrand` | 2.5.0 | `Apache-2.0 OR MIT` | crates.io |
| `fdeflate` | 0.3.7 | `MIT OR Apache-2.0` | crates.io |
| `field-offset` | 0.3.7 | `MIT OR Apache-2.0` | crates.io |
| `filetime` | 0.2.30 | `MIT/Apache-2.0` | crates.io |
| `find-msvc-tools` | 0.1.18 | `MIT OR Apache-2.0` | crates.io |
| `flate2` | 1.1.11 | `MIT OR Apache-2.0` | crates.io |
| `fnv` | 1.0.7 | `Apache-2.0 / MIT` | crates.io |
| `foldhash` | 0.1.5 | `Zlib` | crates.io |
| `foldhash` | 0.2.0 | `Zlib` | crates.io |
| `form_urlencoded` | 1.2.3 | `MIT OR Apache-2.0` | crates.io |
| `futures-channel` | 0.3.34 | `MIT OR Apache-2.0` | crates.io |
| `futures-core` | 0.3.34 | `MIT OR Apache-2.0` | crates.io |
| `futures-executor` | 0.3.34 | `MIT OR Apache-2.0` | crates.io |
| `futures-io` | 0.3.34 | `MIT OR Apache-2.0` | crates.io |
| `futures-lite` | 2.7.0 | `Apache-2.0 OR MIT` | crates.io |
| `futures-macro` | 0.3.34 | `MIT OR Apache-2.0` | crates.io |
| `futures-sink` | 0.3.34 | `MIT OR Apache-2.0` | crates.io |
| `futures-task` | 0.3.34 | `MIT OR Apache-2.0` | crates.io |
| `futures-util` | 0.3.34 | `MIT OR Apache-2.0` | crates.io |
| `gdk-pixbuf` | 0.20.10 | `MIT` | crates.io |
| `gdk-pixbuf-sys` | 0.20.10 | `MIT` | crates.io |
| `gdk4` | 0.9.6 | `MIT` | crates.io |
| `gdk4-sys` | 0.9.6 | `MIT` | crates.io |
| `generic-array` | 0.14.7 | `MIT` | crates.io |
| `getrandom` | 0.2.17 | `MIT OR Apache-2.0` | crates.io |
| `getrandom` | 0.4.4 | `MIT OR Apache-2.0` | crates.io |
| `gio` | 0.20.12 | `MIT` | crates.io |
| `gio-sys` | 0.20.10 | `MIT` | crates.io |
| `glib` | 0.20.12 | `MIT` | crates.io |
| `glib-macros` | 0.20.12 | `MIT` | crates.io |
| `glib-sys` | 0.20.10 | `MIT` | crates.io |
| `gobject-sys` | 0.20.10 | `MIT` | crates.io |
| `graphene-rs` | 0.20.10 | `MIT` | crates.io |
| `graphene-sys` | 0.20.10 | `MIT` | crates.io |
| `gsk4` | 0.9.6 | `MIT` | crates.io |
| `gsk4-sys` | 0.9.6 | `MIT` | crates.io |
| `gtk4` | 0.9.7 | `MIT` | crates.io |
| `gtk4-macros` | 0.9.5 | `MIT` | crates.io |
| `gtk4-sys` | 0.9.6 | `MIT` | crates.io |
| `h2` | 0.4.21 | `MIT` | crates.io |
| `hashbrown` | 0.14.5 | `MIT OR Apache-2.0` | crates.io |
| `hashbrown` | 0.15.5 | `MIT OR Apache-2.0` | crates.io |
| `hashbrown` | 0.16.1 | `MIT OR Apache-2.0` | crates.io |
| `hashbrown` | 0.17.2 | `MIT OR Apache-2.0` | crates.io |
| `hashlink` | 0.10.0 | `MIT OR Apache-2.0` | crates.io |
| `heck` | 0.5.0 | `MIT OR Apache-2.0` | crates.io |
| `hex` | 0.4.3 | `MIT OR Apache-2.0` | crates.io |
| `http` | 1.6.0 | `MIT OR Apache-2.0` | crates.io |
| `http-body` | 1.1.0 | `MIT` | crates.io |
| `http-body-util` | 0.1.5 | `MIT` | crates.io |
| `httparse` | 1.10.1 | `MIT OR Apache-2.0` | crates.io |
| `hyper` | 1.13.1 | `MIT` | crates.io |
| `hyper-rustls` | 0.27.11 | `Apache-2.0 OR ISC OR MIT` | crates.io |
| `hyper-util` | 0.1.22 | `MIT` | crates.io |
| `icu_collections` | 2.4.0 | `Unicode-3.0` | crates.io |
| `icu_locale_core` | 2.4.0 | `Unicode-3.0` | crates.io |
| `icu_normalizer` | 2.4.0 | `Unicode-3.0` | crates.io |
| `icu_normalizer_data` | 2.4.0 | `Unicode-3.0` | crates.io |
| `icu_properties` | 2.4.0 | `Unicode-3.0` | crates.io |
| `icu_properties_data` | 2.4.0 | `Unicode-3.0` | crates.io |
| `icu_provider` | 2.4.0 | `Unicode-3.0` | crates.io |
| `ident_case` | 1.0.1 | `MIT/Apache-2.0` | crates.io |
| `idna` | 1.1.0 | `MIT OR Apache-2.0` | crates.io |
| `idna_adapter` | 1.2.2 | `Apache-2.0 OR MIT` | crates.io |
| `image` | 0.25.10 | `MIT OR Apache-2.0` | crates.io |
| `image-webp` | 0.2.5 | `MIT OR Apache-2.0` | crates.io |
| `indexmap` | 2.15.0 | `Apache-2.0 OR MIT` | crates.io |
| `indoc` | 2.0.9 | `MIT OR Apache-2.0` | crates.io |
| `inotify` | 0.11.5 | `ISC` | crates.io |
| `inotify-sys` | 0.1.8 | `ISC` | crates.io |
| `instability` | 0.3.14 | `MIT` | crates.io |
| `ipnet` | 2.12.3 | `MIT OR Apache-2.0` | crates.io |
| `is_terminal_polyfill` | 1.70.2 | `MIT OR Apache-2.0` | crates.io |
| `itertools` | 0.13.0 | `MIT OR Apache-2.0` | crates.io |
| `itoa` | 1.0.19 | `MIT OR Apache-2.0` | crates.io |
| `jiff` | 0.2.46 | `Unlicense OR MIT` | crates.io |
| `jiff-core` | 0.1.8 | `Unlicense OR MIT` | crates.io |
| `jiff-static` | 0.2.46 | `Unlicense OR MIT` | crates.io |
| `jiff-tzdb` | 0.1.10 | `Unlicense OR MIT` | crates.io |
| `jiff-tzdb-platform` | 0.1.3 | `Unlicense OR MIT` | crates.io |
| `jobserver` | 0.1.36 | `MIT OR Apache-2.0` | crates.io |
| `js-sys` | 0.3.107 | `MIT OR Apache-2.0` | crates.io |
| `kqueue` | 1.2.1 | `MIT` | crates.io |
| `kqueue-sys` | 1.1.2 | `MIT` | crates.io |
| `lazy_static` | 1.5.1 | `MIT OR Apache-2.0` | crates.io |
| `libadwaita` | 0.7.2 | `MIT` | crates.io |
| `libadwaita-sys` | 0.7.2 | `MIT` | crates.io |
| `libc` | 0.2.192 | `MIT OR Apache-2.0` | crates.io |
| `libredox` | 0.1.25 | `MIT` | crates.io |
| `libsqlite3-sys` | 0.33.0 | `MIT` | crates.io |
| `linux-raw-sys` | 0.12.1 | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | crates.io |
| `linux-raw-sys` | 0.4.15 | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | crates.io |
| `litemap` | 0.8.3 | `Unicode-3.0` | crates.io |
| `litrs` | 1.1.0 | `MIT OR Apache-2.0` | crates.io |
| `lock_api` | 0.4.14 | `MIT OR Apache-2.0` | crates.io |
| `log` | 0.4.35 | `MIT OR Apache-2.0` | crates.io |
| `lru` | 0.12.5 | `MIT` | crates.io |
| `lru` | 0.16.4 | `MIT` | crates.io |
| `lru-slab` | 0.1.3 | `MIT OR Apache-2.0 OR Zlib` | crates.io |
| `matchers` | 0.2.0 | `MIT` | crates.io |
| `memchr` | 2.8.4 | `Unlicense OR MIT` | crates.io |
| `memoffset` | 0.9.1 | `MIT` | crates.io |
| `miniz_oxide` | 0.8.9 | `MIT OR Zlib OR Apache-2.0` | crates.io |
| `miniz_oxide` | 0.9.1 | `MIT OR Zlib OR Apache-2.0` | crates.io |
| `mio` | 1.2.6 | `MIT` | crates.io |
| `moxcms` | 0.8.2 | `BSD-3-Clause OR Apache-2.0` | crates.io |
| `multiversion_no_op` | 1.0.0 | `Apache-2.0 OR MIT` | crates.io |
| `nohash-hasher` | 0.2.0 | `Apache-2.0 OR MIT` | crates.io |
| `notify` | 8.2.2 | `CC0-1.0` | crates.io |
| `notify-types` | 2.3.1 | `MIT OR Apache-2.0` | crates.io |
| `nu-ansi-term` | 0.50.3 | `MIT` | crates.io |
| `nucleo-matcher` | 0.3.1 | `MPL-2.0` | crates.io |
| `num-traits` | 0.2.19 | `MIT OR Apache-2.0` | crates.io |
| `objc2-core-foundation` | 0.3.2 | `Zlib OR Apache-2.0 OR MIT` | crates.io |
| `objc2-core-services` | 0.3.2 | `Zlib OR Apache-2.0 OR MIT` | crates.io |
| `once_cell` | 1.21.4 | `MIT OR Apache-2.0` | crates.io |
| `once_cell_polyfill` | 1.70.2 | `MIT OR Apache-2.0` | crates.io |
| `option-ext` | 0.2.0 | `MPL-2.0` | crates.io |
| `ordered-multimap` | 0.7.3 | `MIT` | crates.io |
| `ordered-stream` | 0.2.1 | `MIT OR Apache-2.0` | crates.io |
| `pango` | 0.20.12 | `MIT` | crates.io |
| `pango-sys` | 0.20.10 | `MIT` | crates.io |
| `parking` | 2.2.1 | `Apache-2.0 OR MIT` | crates.io |
| `parking_lot` | 0.12.5 | `MIT OR Apache-2.0` | crates.io |
| `parking_lot_core` | 0.9.12 | `MIT OR Apache-2.0` | crates.io |
| `paste` | 1.0.15 | `MIT OR Apache-2.0` | crates.io |
| `percent-encoding` | 2.3.2 | `MIT OR Apache-2.0` | crates.io |
| `pin-project-lite` | 0.2.19 | `Apache-2.0 OR MIT` | crates.io |
| `pkg-config` | 0.3.34 | `MIT OR Apache-2.0` | crates.io |
| `png` | 0.18.1 | `MIT OR Apache-2.0` | crates.io |
| `portable-atomic` | 1.15.0 | `Apache-2.0 OR MIT` | crates.io |
| `portable-atomic-util` | 0.2.8 | `Apache-2.0 OR MIT` | crates.io |
| `potential_utf` | 0.1.6 | `Unicode-3.0` | crates.io |
| `proc-macro-crate` | 3.5.0 | `MIT OR Apache-2.0` | crates.io |
| `proc-macro2` | 1.0.107 | `MIT OR Apache-2.0` | crates.io |
| `pxfm` | 0.2.2 | `BSD-3-Clause OR Apache-2.0` | crates.io |
| `quick-error` | 2.0.1 | `MIT/Apache-2.0` | crates.io |
| `quick-xml` | 0.38.4 | `MIT` | crates.io |
| `quinn` | 0.11.12 | `MIT OR Apache-2.0` | crates.io |
| `quinn-proto` | 0.11.19 | `MIT OR Apache-2.0` | crates.io |
| `quinn-udp` | 0.5.16 | `MIT OR Apache-2.0` | crates.io |
| `quote` | 1.0.47 | `MIT OR Apache-2.0` | crates.io |
| `r-efi` | 7.2.0 | `MIT OR Apache-2.0 OR LGPL-2.1-or-later` | crates.io |
| `rand` | 0.10.5 | `MIT OR Apache-2.0` | crates.io |
| `rand_core` | 0.10.1 | `MIT OR Apache-2.0` | crates.io |
| `rand_pcg` | 0.10.3 | `MIT OR Apache-2.0` | crates.io |
| `ratatui` | 0.29.0 | `MIT` | crates.io |
| `redox_syscall` | 0.5.18 | `MIT` | crates.io |
| `redox_users` | 0.5.3 | `MIT` | crates.io |
| `regex` | 1.13.2 | `MIT OR Apache-2.0` | crates.io |
| `regex-automata` | 0.4.19 | `MIT OR Apache-2.0` | crates.io |
| `regex-syntax` | 0.8.12 | `MIT OR Apache-2.0` | crates.io |
| `reqwest` | 0.12.28 | `MIT OR Apache-2.0` | crates.io |
| `ring` | 0.17.14 | `Apache-2.0 AND ISC` | crates.io |
| `rusqlite` | 0.35.0 | `MIT` | crates.io |
| `rust-ini` | 0.21.3 | `MIT` | crates.io |
| `rustc-hash` | 2.1.5 | `Apache-2.0 OR MIT` | crates.io |
| `rustc_version` | 0.4.1 | `MIT OR Apache-2.0` | crates.io |
| `rustix` | 0.38.44 | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | crates.io |
| `rustix` | 1.1.6 | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | crates.io |
| `rustls` | 0.23.49 | `Apache-2.0 OR ISC OR MIT` | crates.io |
| `rustls-pki-types` | 1.16.0 | `MIT OR Apache-2.0` | crates.io |
| `rustls-webpki` | 0.103.17 | `ISC` | crates.io |
| `rustversion` | 1.0.23 | `MIT OR Apache-2.0` | crates.io |
| `ryu` | 1.0.23 | `Apache-2.0 OR BSL-1.0` | crates.io |
| `same-file` | 1.0.6 | `Unlicense/MIT` | crates.io |
| `saphyr-parser` | 0.0.6 | `MIT OR Apache-2.0` | crates.io |
| `scopeguard` | 1.2.0 | `MIT OR Apache-2.0` | crates.io |
| `semver` | 1.0.28 | `MIT OR Apache-2.0` | crates.io |
| `serde` | 1.0.230 | `MIT OR Apache-2.0` | crates.io |
| `serde-saphyr` | 0.0.12 | `MIT` | crates.io |
| `serde_core` | 1.0.230 | `MIT OR Apache-2.0` | crates.io |
| `serde_derive` | 1.0.230 | `MIT OR Apache-2.0` | crates.io |
| `serde_json` | 1.0.157 | `MIT OR Apache-2.0` | crates.io |
| `serde_repr` | 0.1.21 | `MIT OR Apache-2.0` | crates.io |
| `serde_spanned` | 1.1.3 | `MIT OR Apache-2.0` | crates.io |
| `serde_urlencoded` | 0.7.1 | `MIT/Apache-2.0` | crates.io |
| `sha2` | 0.10.9 | `MIT OR Apache-2.0` | crates.io |
| `sharded-slab` | 0.1.7 | `MIT` | crates.io |
| `shlex` | 2.0.1 | `MIT OR Apache-2.0` | crates.io |
| `signal-hook` | 0.3.18 | `Apache-2.0/MIT` | crates.io |
| `signal-hook-mio` | 0.2.5 | `MIT OR Apache-2.0` | crates.io |
| `signal-hook-registry` | 1.4.9 | `MIT OR Apache-2.0` | crates.io |
| `simd-adler32` | 0.3.10 | `MIT` | crates.io |
| `simdutf8` | 0.1.5 | `MIT OR Apache-2.0` | crates.io |
| `slab` | 0.4.12 | `MIT` | crates.io |
| `smallvec` | 1.16.7 | `MIT OR Apache-2.0` | crates.io |
| `smallvec` | 2.0.0-rc.2 | `MIT` | crates.io |
| `socket2` | 0.6.7 | `MIT OR Apache-2.0` | crates.io |
| `spdx` | 0.10.9 | `MIT OR Apache-2.0` | crates.io |
| `stable_deref_trait` | 1.2.1 | `MIT OR Apache-2.0` | crates.io |
| `static_assertions` | 1.1.0 | `MIT OR Apache-2.0` | crates.io |
| `strsim` | 0.11.1 | `MIT` | crates.io |
| `strum` | 0.26.3 | `MIT` | crates.io |
| `strum_macros` | 0.26.4 | `MIT` | crates.io |
| `subtle` | 2.6.1 | `BSD-3-Clause` | crates.io |
| `syn` | 2.0.119 | `MIT OR Apache-2.0` | crates.io |
| `syn` | 3.0.10 | `MIT OR Apache-2.0` | crates.io |
| `sync_wrapper` | 1.0.3 | `Apache-2.0` | crates.io |
| `synstructure` | 0.14.0 | `MIT` | crates.io |
| `system-deps` | 7.0.8 | `MIT OR Apache-2.0` | crates.io |
| `tar` | 0.4.47 | `MIT OR Apache-2.0` | crates.io |
| `target-lexicon` | 0.13.5 | `Apache-2.0 WITH LLVM-exception` | crates.io |
| `tempfile` | 3.27.0 | `MIT OR Apache-2.0` | crates.io |
| `terminal_size` | 0.4.4 | `MIT OR Apache-2.0` | crates.io |
| `thiserror` | 2.0.21 | `MIT OR Apache-2.0` | crates.io |
| `thiserror-impl` | 2.0.21 | `MIT OR Apache-2.0` | crates.io |
| `thread_local` | 1.1.10 | `MIT OR Apache-2.0` | crates.io |
| `tiny-keccak` | 2.0.2 | `CC0-1.0` | crates.io |
| `tinystr` | 0.8.5 | `Unicode-3.0` | crates.io |
| `tinyvec` | 1.13.3 | `Zlib OR Apache-2.0 OR MIT` | crates.io |
| `tokio` | 1.55.0 | `MIT` | crates.io |
| `tokio-macros` | 2.7.2 | `MIT` | crates.io |
| `tokio-rustls` | 0.26.6 | `MIT OR Apache-2.0` | crates.io |
| `tokio-util` | 0.7.20 | `MIT` | crates.io |
| `toml` | 1.2.3+spec-1.1.0 | `MIT OR Apache-2.0` | crates.io |
| `toml_datetime` | 1.1.3+spec-1.1.0 | `MIT OR Apache-2.0` | crates.io |
| `toml_edit` | 0.25.22+spec-1.1.0 | `MIT OR Apache-2.0` | crates.io |
| `toml_parser` | 1.1.7+spec-1.1.0 | `MIT OR Apache-2.0` | crates.io |
| `toml_writer` | 1.2.0+spec-1.1.0 | `MIT OR Apache-2.0` | crates.io |
| `tower` | 0.5.3 | `MIT` | crates.io |
| `tower-http` | 0.6.11 | `MIT` | crates.io |
| `tower-layer` | 0.3.3 | `MIT` | crates.io |
| `tower-service` | 0.3.3 | `MIT` | crates.io |
| `tracing` | 0.1.45 | `MIT` | crates.io |
| `tracing-attributes` | 0.1.32 | `MIT` | crates.io |
| `tracing-core` | 0.1.37 | `MIT` | crates.io |
| `tracing-log` | 0.2.0 | `MIT` | crates.io |
| `tracing-subscriber` | 0.3.24 | `MIT` | crates.io |
| `try-lock` | 0.2.5 | `MIT` | crates.io |
| `typenum` | 1.20.1 | `MIT OR Apache-2.0` | crates.io |
| `uds_windows` | 1.2.1 | `MIT` | crates.io |
| `unicode-ident` | 1.0.27 | `(MIT OR Apache-2.0) AND Unicode-3.0` | crates.io |
| `unicode-segmentation` | 1.14.0 | `MIT OR Apache-2.0` | crates.io |
| `unicode-truncate` | 1.1.0 | `MIT OR Apache-2.0` | crates.io |
| `unicode-width` | 0.1.14 | `MIT OR Apache-2.0` | crates.io |
| `unicode-width` | 0.2.0 | `MIT OR Apache-2.0` | crates.io |
| `untrusted` | 0.9.0 | `ISC` | crates.io |
| `url` | 2.5.9 | `MIT OR Apache-2.0` | crates.io |
| `utf8_iter` | 1.1.0 | `Apache-2.0 OR MIT` | crates.io |
| `utf8parse` | 0.2.2 | `Apache-2.0 OR MIT` | crates.io |
| `utf_types` | 1.0.0 | `Apache-2.0 OR MIT` | crates.io |
| `uuid` | 1.29.3 | `Apache-2.0 OR MIT` | crates.io |
| `valuable` | 0.1.1 | `MIT` | crates.io |
| `vcpkg` | 0.2.15 | `MIT/Apache-2.0` | crates.io |
| `version-compare` | 0.2.2 | `MIT` | crates.io |
| `version_check` | 0.9.5 | `MIT/Apache-2.0` | crates.io |
| `walkdir` | 2.5.1 | `Unlicense/MIT` | crates.io |
| `want` | 0.3.2 | `MIT` | crates.io |
| `wasi` | 0.11.1+wasi-snapshot-preview1 | `Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT` | crates.io |
| `wasm-bindgen` | 0.2.130 | `MIT OR Apache-2.0` | crates.io |
| `wasm-bindgen-futures` | 0.4.80 | `MIT OR Apache-2.0` | crates.io |
| `wasm-bindgen-macro` | 0.2.130 | `MIT OR Apache-2.0` | crates.io |
| `wasm-bindgen-macro-support` | 0.2.130 | `MIT OR Apache-2.0` | crates.io |
| `wasm-bindgen-shared` | 0.2.130 | `MIT OR Apache-2.0` | crates.io |
| `wasm-streams` | 0.4.2 | `MIT OR Apache-2.0` | crates.io |
| `web-sys` | 0.3.107 | `MIT OR Apache-2.0` | crates.io |
| `web-time` | 1.1.0 | `MIT OR Apache-2.0` | crates.io |
| `webpki-roots` | 1.0.12 | `CDLA-Permissive-2.0` | crates.io |
| `winapi` | 0.3.9 | `MIT/Apache-2.0` | crates.io |
| `winapi-i686-pc-windows-gnu` | 0.4.0 | `MIT/Apache-2.0` | crates.io |
| `winapi-util` | 0.1.11 | `Unlicense OR MIT` | crates.io |
| `winapi-x86_64-pc-windows-gnu` | 0.4.0 | `MIT/Apache-2.0` | crates.io |
| `windows-link` | 0.101.0 | `MIT OR Apache-2.0` | crates.io |
| `windows-link` | 0.2.1 | `MIT OR Apache-2.0` | crates.io |
| `windows-sys` | 0.101.0 | `MIT OR Apache-2.0` | crates.io |
| `windows-sys` | 0.52.0 | `MIT OR Apache-2.0` | crates.io |
| `windows-sys` | 0.59.0 | `MIT OR Apache-2.0` | crates.io |
| `windows-sys` | 0.61.2 | `MIT OR Apache-2.0` | crates.io |
| `windows-targets` | 0.52.6 | `MIT OR Apache-2.0` | crates.io |
| `windows_aarch64_gnullvm` | 0.52.6 | `MIT OR Apache-2.0` | crates.io |
| `windows_aarch64_msvc` | 0.52.6 | `MIT OR Apache-2.0` | crates.io |
| `windows_i686_gnu` | 0.52.6 | `MIT OR Apache-2.0` | crates.io |
| `windows_i686_gnullvm` | 0.52.6 | `MIT OR Apache-2.0` | crates.io |
| `windows_i686_msvc` | 0.52.6 | `MIT OR Apache-2.0` | crates.io |
| `windows_x86_64_gnu` | 0.52.6 | `MIT OR Apache-2.0` | crates.io |
| `windows_x86_64_gnullvm` | 0.52.6 | `MIT OR Apache-2.0` | crates.io |
| `windows_x86_64_msvc` | 0.52.6 | `MIT OR Apache-2.0` | crates.io |
| `winnow` | 1.0.5 | `MIT` | crates.io |
| `writeable` | 0.6.4 | `Unicode-3.0` | crates.io |
| `xattr` | 1.7.0 | `MIT OR Apache-2.0` | crates.io |
| `yoke` | 0.8.4 | `Unicode-3.0` | crates.io |
| `yoke-derive` | 0.8.4 | `Unicode-3.0` | crates.io |
| `zbus` | 5.19.0 | `MIT` | crates.io |
| `zbus_macros` | 5.19.0 | `MIT` | crates.io |
| `zbus_names` | 4.3.5 | `MIT` | crates.io |
| `zcheapstr` | 1.4.0 | `MIT` | crates.io |
| `zerocopy` | 0.8.66 | `BSD-2-Clause OR Apache-2.0 OR MIT` | crates.io |
| `zerocopy-derive` | 0.8.66 | `BSD-2-Clause OR Apache-2.0 OR MIT` | crates.io |
| `zerofrom` | 0.1.8 | `Unicode-3.0` | crates.io |
| `zerofrom-derive` | 0.1.8 | `Unicode-3.0` | crates.io |
| `zeroize` | 1.9.2 | `Apache-2.0 OR MIT` | crates.io |
| `zerotrie` | 0.2.5 | `Unicode-3.0` | crates.io |
| `zerovec` | 0.11.9 | `Unicode-3.0` | crates.io |
| `zerovec-derive` | 0.11.7 | `Unicode-3.0` | crates.io |
| `zlib-rs` | 0.6.10 | `Zlib` | crates.io |
| `zmij` | 1.0.23 | `MIT` | crates.io |
| `zstd` | 0.13.6 | `BSD-3-Clause` | crates.io |
| `zstd-safe` | 7.4.2 | `BSD-3-Clause` | crates.io |
| `zstd-sys` | 2.2.0+zstd.1.6.0 | `BSD-3-Clause AND BSD-2-Clause` | crates.io |
| `zune-core` | 0.5.5 | `MIT OR Apache-2.0 OR Zlib` | crates.io |
| `zune-jpeg` | 0.5.17 | `MIT OR Apache-2.0 OR Zlib` | crates.io |
| `zvariant` | 5.15.1 | `MIT` | crates.io |
| `zvariant_derive` | 5.15.1 | `MIT` | crates.io |
| `zvariant_utils` | 4.2.0 | `MIT` | crates.io |

## System libraries

Release builds dynamically link distribution-provided system libraries rather
than bundling them, including GTK 4, libadwaita, Flatpak, SQLite, libwebp,
glycin/glycin-gtk4, AppStream, GLib/GIO, and related libraries required by
`packaging/boreal.spec`. They remain separate works under their own licenses
(for example LGPL-2.1-or-later for GTK/libadwaita/Flatpak, public-domain SQLite,
BSD/Apache libwebp, MPL-2.0/LGPL glycin, and other licenses as declared by the
installed distribution packages). Exact versions and license texts come from
the distribution's package metadata; they are not relicensed by Boreal.

## First-party data and metadata

- `packaging/desktop/dev.boreal.Store.metainfo.xml` is licensed under CC0-1.0 as
  declared in that file.
- First-party catalog, curated, and locale data in `data/` is licensed under
  GPL-3.0-or-later with the rest of Boreal.
- Catalog entries reference third-party application names, package names, icons,
  and descriptions for identification; those names and marks belong to their
  respective owners (see TRADEMARK.md).

## Notes

- No vendored third-party source code is present in this repository.
- MPL-2.0 components (`nucleo-matcher`, `option-ext`) remain under MPL-2.0; their source is available
  from crates.io and their notices are preserved. Any modification to an MPL-2.0
  component must keep its source available under MPL-2.0.
- Dependency license expressions with alternatives (for example
  `MIT OR Apache-2.0 OR LGPL-2.1-or-later`) are used under a permitted alternative;
  the table records the declared expression from Cargo metadata.
