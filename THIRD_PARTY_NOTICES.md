# Third-party notices — NoiseToggle

NoiseToggle is licensed under the MIT License (see `LICENSE`). It includes or depends on the third-party components listed below. This file is generated from the Rust dependency graph and should be regenerated when dependencies change.

## Bundled fonts and icons

- **Phosphor icon font** (`assets/fonts/Phosphor.ttf`)
  Copyright (c) 2023 Romet Tagobert. Licensed under the MIT License.
- **Application icons** (`assets/noisetoggle.ico`, `assets/noisetoggle-icon.png`, `assets/installer/noisetoggle.ico`)
  Original project assets, distributed under the project's MIT License.

## Rust crates

Generated with `cargo tree -e normal,build --target x86_64-pc-windows-msvc` for the shipped application and installer binaries. Each entry is `name version`, grouped by its declared SPDX license expression. Where a crate offers a choice (`OR`), the project relies on one of the permissive alternatives.

### Unicode-3.0 (18)

`icu_collections v2.4.0`, `icu_locale_core v2.4.0`, `icu_normalizer v2.4.0`, `icu_normalizer_data v2.4.0`, `icu_properties v2.4.0`, `icu_properties_data v2.4.0`, `icu_provider v2.4.0`, `litemap v0.8.3`, `potential_utf v0.1.6`, `tinystr v0.8.5`, `writeable v0.6.4`, `yoke v0.8.4`, `yoke-derive v0.8.4`, `zerofrom v0.1.8`, `zerofrom-derive v0.1.8`, `zerotrie v0.2.5`, `zerovec v0.11.9`, `zerovec-derive v0.11.7`

### MIT OR Apache-2.0 (78)

`arrayvec v0.7.8`, `base64 v0.22.1`, `base64 v0.23.1`, `bitflags v2.13.2`, `block-buffer v0.10.4`, `cc v1.12.0`, `cfg-if v1.0.5`, `chrono v0.4.45`, `cpufeatures v0.2.17`, `crypto-common v0.1.7`, `digest v0.10.7`, `displaydoc v0.2.7`, `find-msvc-tools v0.1.16`, `form_urlencoded v1.2.3`, `futures-channel v0.3.34`, `futures-core v0.3.34`, `futures-io v0.3.34`, `futures-macro v0.3.34`, `futures-sink v0.3.34`, `futures-task v0.3.34`, `futures-util v0.3.34`, `getrandom v0.2.17`, `getrandom v0.3.4`, `getrandom v0.4.3`, `hashbrown v0.17.2`, `http v1.5.0`, `httparse v1.10.1`, `idna v1.1.0`, `ipnet v2.12.2`, `itoa v1.0.19`, `libc v0.2.191`, `log v0.4.35`, `notify-types v2.3.1`, `num-traits v0.2.19`, `once_cell v1.21.4`, `percent-encoding v2.3.2`, `ppv-lite86 v0.2.21`, `proc-macro2 v1.0.107`, `quote v1.0.47`, `rand v0.9.5`, `rand_chacha v0.9.0`, `rand_core v0.9.5`, `reqwest v0.12.28`, `rustc_version v0.4.1`, `rustls-pki-types v1.16.0`, `semver v1.0.28`, `serde v1.0.229`, `serde_core v1.0.229`, `serde_derive v1.0.229`, `serde_json v1.0.154`, `sha1 v0.10.7`, `sha2 v0.10.9`, `shlex v2.0.1`, `smallvec v1.16.6`, `socket2 v0.6.5`, `stable_deref_trait v1.2.1`, `syn v2.0.119`, `syn v3.0.10`, `thiserror v2.0.21`, `thiserror-impl v2.0.21`, `tokio-rustls v0.26.6`, `tungstenite v0.28.0`, `typenum v1.20.1`, `url v2.5.9`, `utf-8 v0.7.6`, `windows v0.61.3`, `windows-collections v0.2.0`, `windows-core v0.61.2`, `windows-future v0.2.1`, `windows-implement v0.60.2`, `windows-interface v0.59.3`, `windows-link v0.1.3`, `windows-link v0.2.1`, `windows-numerics v0.2.0`, `windows-result v0.3.4`, `windows-strings v0.4.2`, `windows-sys v0.61.2`, `windows-threading v0.1.0`

### Apache-2.0 (1)

`sync_wrapper v1.0.2`

### Apache-2.0 OR ISC OR MIT (2)

`hyper-rustls v0.27.10`, `rustls v0.23.46`

### MIT/Apache-2.0 (3)

`curve25519-dalek-derive v0.1.1`, `serde_urlencoded v0.7.1`, `version_check v0.9.5`

### CDLA-Permissive-2.0 (1)

`webpki-roots v1.0.12`

### Apache-2.0 OR MIT (12)

`atomic-waker v1.1.2`, `autocfg v1.5.1`, `ed25519 v2.2.3`, `equivalent v1.0.3`, `idna_adapter v1.2.2`, `indexmap v2.14.2`, `pin-project-lite v0.2.18`, `signature v2.2.0`, `utf8_iter v1.1.0`, `utf_types v1.0.0`, `uuid v1.29.3`, `zeroize v1.9.2`

### (MIT OR Apache-2.0) AND Unicode-3.0 (1)

`unicode-ident v1.0.27`

### BSD-2-Clause OR Apache-2.0 OR MIT (1)

`zerocopy v0.8.66`

### Apache-2.0 AND ISC (1)

`ring v0.17.14`

### Unlicense/MIT (2)

`same-file v1.0.6`, `walkdir v2.5.1`

### ISC (2)

`rustls-webpki v0.103.17`, `untrusted v0.9.0`

### BSD-3-Clause (3)

`curve25519-dalek v4.1.3`, `ed25519-dalek v2.2.0`, `subtle v2.6.1`

### Apache-2.0 OR BSL-1.0 (1)

`ryu v1.0.23`

### MIT (23)

`bytes v1.12.2`, `data-encoding v2.11.1`, `generic-array v0.14.7`, `http-body v1.1.0`, `http-body-util v0.1.5`, `hyper v1.13.0`, `hyper-util v0.1.21`, `mio v1.2.5`, `quick-xml v0.42.0`, `rust_decimal v1.43.0`, `slab v0.4.12`, `synstructure v0.14.0`, `tokio v1.54.1`, `tokio-tungstenite v0.28.0`, `tower v0.5.3`, `tower-http v0.6.11`, `tower-layer v0.3.3`, `tower-service v0.3.3`, `tracing v0.1.44`, `tracing-core v0.1.36`, `try-lock v0.2.5`, `want v0.3.2`, `zmij v1.0.23`

### CC0-1.0 (1)

`notify v8.2.2`

### Unlicense OR MIT (2)

`memchr v2.8.3`, `winapi-util v0.1.11`

### Zlib (1)

`foldhash v0.2.0`

## Notes

- No component in this graph is licensed under MPL-2.0, OpenSSL, GPL, AGPL or another copyleft license that would extend to NoiseToggle's own code.

## Full license texts

The complete text of the MIT License is in `LICENSE`. Apache-2.0, BSD, ISC, Zlib, Unicode, BSL-1.0, CC0 and OFL texts are available from the respective upstream crates and their repositories; the SPDX identifiers above identify the applicable terms.
