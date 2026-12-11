# Third-party notices

Atelier Kernel and its SDKs are distributed under the project [MIT license](LICENSE).
Third-party packages remain under their own upstream terms.

The runtime bundles include a Rust executable built from the locked dependency graph.
The inventory below conservatively covers its normal and build dependency closure
for Linux x86_64/AArch64, Windows x86_64 and macOS ARM64. A listed build dependency
is not necessarily linked into the binary. The three standalone SDK packages do not
embed third-party dependencies; Cargo resolves Rust SDK dependencies independently.

The notice IDs refer to exact upstream texts in [THIRD_PARTY_LICENSES.txt](THIRD_PARTY_LICENSES.txt),
deduplicated by content. The five Ruff crates ship MIT metadata but omit their license text
from the crate; their text comes from the [pinned Ruff source revision](https://raw.githubusercontent.com/astral-sh/ruff/0be08a206f9c3180afd3e93bcc792ed5cb1f4db1/LICENSE).
The bundled SQLite amalgamation in `libsqlite3-sys` is [public domain](https://www.sqlite.org/copyright.html);
the Rust bindings' notice is listed below. No SQLCipher feature is enabled by the kernel.

This snapshot is tied to `Cargo.lock`. When dependencies change, refresh the closure
with `cargo metadata --locked --filter-platform <target>` for each release target and review
each crate's notices and separately bundled native code before the next release.

| Crate | Version | Declared license | Notice IDs |
| --- | --- | --- | --- |
| aho-corasick | 1.1.5 | Unlicense OR MIT | 65314a6c9668, 154c1af2b38e, ca2abdf69588 |
| ar_archive_writer | 0.5.3 | Apache-2.0 WITH LLVM-exception | b3ab415c1713 |
| arrayvec | 0.7.8 | MIT OR Apache-2.0 | 954f335b8baf, 92c666480f81 |
| ascii | 1.1.0 | Apache-2.0 OR MIT | e07c56fea52c, 46684c22dcda |
| attribute-derive | 0.11.0 | MIT OR Apache-2.0 | 1aafbb76ce1d, 68708793d1ff |
| attribute-derive-macro | 0.11.0 | MIT | c3a6f1c4421d |
| autocfg | 1.5.1 | Apache-2.0 OR MIT | 954f335b8baf, 99afaa30c178 |
| base64 | 0.22.1 | MIT OR Apache-2.0 | 954f335b8baf, 6a8da4c78c72 |
| bitflags | 2.13.2 | MIT OR Apache-2.0 | 954f335b8baf, 14435fbcd271 |
| block-buffer | 0.10.4 | MIT OR Apache-2.0 | e8541ea93f02, 5ff5253f2cb9 |
| bstr | 1.13.1 | MIT OR Apache-2.0 | 8649bf6c5eca, 954f335b8baf, ffea24dba8d2 |
| castaway | 0.2.4 | MIT | 936b4d7e9de4 |
| cc | 1.6.0 | MIT OR Apache-2.0 | 954f335b8baf, 84e1bbfebd74 |
| cfg-if | 1.0.5 | MIT OR Apache-2.0 | 954f335b8baf, 84e1bbfebd74 |
| char_str | 0.0.4 | MIT | c8aa62424461 |
| chrono | 0.4.45 | MIT OR Apache-2.0 | ce4a94c006fa |
| chunked_transfer | 1.5.0 | MIT OR Apache-2.0 | 954f335b8baf, 60a4acac640f |
| collection_literals | 1.0.3 | MIT | e0c0fbf3aa50 |
| compact_str | 0.10.0 | MIT | 66316831909c |
| core-foundation-sys | 0.8.7 | MIT OR Apache-2.0 | 954f335b8baf, 3bfacc197ff2 |
| cpufeatures | 0.2.17 | MIT OR Apache-2.0 | e8541ea93f02, 6334e52844d6 |
| crypto-common | 0.1.7 | MIT OR Apache-2.0 | e8541ea93f02, 692b1604961d |
| digest | 0.10.7 | MIT OR Apache-2.0 | e8541ea93f02, 9c5127ab88e8 |
| drop_bomb | 0.1.5 | MIT OR Apache-2.0 | 954f335b8baf, 30fefc3a7d6a |
| either | 1.19.0 | MIT OR Apache-2.0 | 954f335b8baf, fdd1c2117bcf |
| equivalent | 1.0.3 | Apache-2.0 OR MIT | 954f335b8baf, 4428cd87371a |
| fallible-iterator | 0.3.0 | MIT/Apache-2.0 | 6dc0e068dcf3, 2ff0b8901359 |
| fallible-streaming-iterator | 0.1.9 | MIT/Apache-2.0 | 6dc0e068dcf3, dfc632cd74cc |
| find-msvc-tools | 0.1.14 | MIT OR Apache-2.0 | 954f335b8baf, 84e1bbfebd74 |
| foldhash | 0.2.0 | Zlib | b1181a40b2a7 |
| generic-array | 0.14.7 | MIT | ad4fcfaf8d5b |
| get-size-derive2 | 0.11.1 | MIT OR Apache-2.0 | f009f34c5994 |
| get-size2 | 0.11.1 | MIT OR Apache-2.0 | a237f970db51 |
| getopts | 0.2.24 | MIT OR Apache-2.0 | 954f335b8baf, 14435fbcd271 |
| getrandom | 0.2.17 | MIT OR Apache-2.0 | e7330bf53074, 478d530cbce7 |
| getrandom | 0.4.3 | MIT OR Apache-2.0 | e7330bf53074, 94b1870d380c |
| hashbrown | 0.17.1 | MIT OR Apache-2.0 | 954f335b8baf, ae9791f02f2b |
| hashlink | 0.12.2 | MIT OR Apache-2.0 | 7e1b38c60796, e915669a595b |
| heck | 0.5.0 | MIT OR Apache-2.0 | 954f335b8baf, 033a9383ff21 |
| hmac | 0.12.1 | MIT OR Apache-2.0 | e8541ea93f02, 9c5127ab88e8 |
| httpdate | 1.0.3 | MIT OR Apache-2.0 | 793b7448f5be, 8ee77b53f701 |
| iana-time-zone | 0.1.65 | MIT OR Apache-2.0 | 793420c92f3c, 3444712f3370 |
| indexmap | 2.14.2 | Apache-2.0 OR MIT | 954f335b8baf, 4f2ac128e429 |
| interpolator | 0.5.0 | MIT OR Apache-2.0 | 1aafbb76ce1d, 8677855fa0b3 |
| is-macro | 0.3.8 | Apache-2.0 | 283ea6cc2997 |
| itertools | 0.15.0 | MIT OR Apache-2.0 | 954f335b8baf, fdd1c2117bcf |
| itoa | 1.0.18 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| libc | 0.2.190 | MIT OR Apache-2.0 | 85ad950cce87, c96302294382 |
| libsqlite3-sys | 0.38.2 | MIT | 6061b8ea5b16 |
| lock_api | 0.4.14 | MIT OR Apache-2.0 | 954f335b8baf, 8d1f81ea4e87 |
| log | 0.4.34 | MIT OR Apache-2.0 | 954f335b8baf, 14435fbcd271 |
| manyhow | 0.14.1 | MIT OR Apache-2.0 | 1aafbb76ce1d, 8677855fa0b3 |
| manyhow-macros | 0.14.1 | MIT OR Apache-2.0 | c3a6f1c4421d |
| memchr | 2.8.3 | Unlicense OR MIT | 65314a6c9668, 154c1af2b38e, ca2abdf69588 |
| num-traits | 0.2.19 | MIT OR Apache-2.0 | 954f335b8baf, 14435fbcd271 |
| object | 0.39.1 | Apache-2.0 OR MIT | 954f335b8baf, 3526044d67fd |
| ordermap | 1.2.2 | Apache-2.0 OR MIT | 954f335b8baf, 4f2ac128e429 |
| parking_lot | 0.12.5 | MIT OR Apache-2.0 | 954f335b8baf, 8d1f81ea4e87 |
| parking_lot_core | 0.9.12 | MIT OR Apache-2.0 | 954f335b8baf, 8d1f81ea4e87 |
| percent-encoding | 2.3.2 | MIT OR Apache-2.0 | 954f335b8baf, 7a8093fb4a93 |
| phf | 0.11.3 | MIT | ec5d7c323662 |
| phf_codegen | 0.11.3 | MIT | ec5d7c323662 |
| phf_generator | 0.11.3 | MIT | ec5d7c323662 |
| phf_shared | 0.11.3 | MIT | ec5d7c323662 |
| pkg-config | 0.3.34 | MIT OR Apache-2.0 | 954f335b8baf, 84e1bbfebd74 |
| ppv-lite86 | 0.2.21 | MIT OR Apache-2.0 | f0a559a11420, b2a541f10560 |
| proc-macro-utils | 0.10.0 | MIT OR Apache-2.0 | 1aafbb76ce1d, 8677855fa0b3 |
| proc-macro2 | 1.0.107 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| psm | 0.1.32 | MIT OR Apache-2.0 | 041f184d92c8, 5299390bd4b8 |
| quote | 1.0.47 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| quote-use | 0.9.0 | MIT | f10f7202ea3d |
| quote-use-macros | 0.9.0 | MIT | f10f7202ea3d |
| rand | 0.8.8 | MIT OR Apache-2.0 | 2411d70acb18, fee4d7ce394c, cc367a7134c2 |
| rand_chacha | 0.3.1 | MIT OR Apache-2.0 | 2411d70acb18, e7330bf53074, cc367a7134c2 |
| rand_core | 0.6.4 | MIT OR Apache-2.0 | 2411d70acb18, 179c83ef07a5, cc367a7134c2 |
| ruff_python_ast | 0.0.15 | MIT | aaa18222a108 |
| ruff_python_parser | 0.0.15 | MIT | aaa18222a108 |
| ruff_python_trivia | 0.0.15 | MIT | aaa18222a108 |
| ruff_source_file | 0.0.15 | MIT | aaa18222a108 |
| ruff_text_size | 0.0.15 | MIT | aaa18222a108 |
| rusqlite | 0.40.2 | MIT | 6061b8ea5b16 |
| rustc-hash | 2.1.3 | Apache-2.0 OR MIT | 85ad950cce87, 30fefc3a7d6a |
| rustversion | 1.0.23 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| ryu | 1.0.23 | Apache-2.0 OR BSL-1.0 | 85ad950cce87, 8d8291caf1ce |
| scopeguard | 1.2.0 | MIT OR Apache-2.0 | 954f335b8baf, 1a6aa2616e74 |
| serde | 1.0.229 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| serde_core | 1.0.229 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| serde_derive | 1.0.229 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| serde_json | 1.0.151 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| sha2 | 0.10.9 | MIT OR Apache-2.0 | e8541ea93f02, 4031faf6212e |
| shlex | 2.0.1 | MIT OR Apache-2.0 | a759ce38c686, cc5ba5589dfb |
| siphasher | 1.0.4 | MIT OR Apache-2.0 | 24e26e8fb783, 283ea6cc2997, 21a2121221d2 |
| smallvec | 1.16.2 | MIT OR Apache-2.0 | 954f335b8baf, 7f194ae45c25 |
| stacker | 0.1.25 | MIT OR Apache-2.0 | 954f335b8baf, 84e1bbfebd74 |
| static_assertions | 1.1.0 | MIT OR Apache-2.0 | 283ea6cc2997, 95a6a71a30f3 |
| subtle | 2.6.1 | BSD-3-Clause | 24fa06d8eae3 |
| syn | 2.0.119 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| syn | 3.0.6 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| thin-vec | 0.2.21 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| thiserror | 2.0.21 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| thiserror-impl | 2.0.21 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| tiny_http | 0.12.0 | MIT OR Apache-2.0 | 954f335b8baf, 4f6ec25394d4 |
| tinyvec | 1.13.3 | Zlib OR Apache-2.0 OR MIT | 283ea6cc2997, bccaa8b6c09f, 943f36fd309f |
| typenum | 1.20.1 | MIT OR Apache-2.0 | db11fec99467, 65dc2a869ff7, 87ebb37988ef |
| unicode-ident | 1.0.26 | (MIT OR Apache-2.0) AND Unicode-3.0 | 85ad950cce87, 30fefc3a7d6a, 361d79129578 |
| unicode-normalization | 0.1.26 | (MIT OR Apache-2.0) AND Unicode-3.0 | 20cec30ad778, 954f335b8baf, 033a9383ff21, 361d79129578 |
| unicode-width | 0.2.2 | MIT OR Apache-2.0 | 20cec30ad778, 954f335b8baf, 033a9383ff21 |
| unicode_names2 | 1.3.0 | (MIT OR Apache-2.0) AND Unicode-DFS-2016 | 954f335b8baf, 6d3a9431e65e |
| unicode_names2_generator | 1.3.0 | MIT OR Apache-2.0 | 954f335b8baf, 6d3a9431e65e |
| uuid | 1.27.0 | Apache-2.0 OR MIT | 954f335b8baf, 11cd7e6caed4 |
| vcpkg | 0.2.15 | MIT/Apache-2.0 | 954f335b8baf, 6196143cbaf5 |
| version_check | 0.9.5 | MIT/Apache-2.0 | 954f335b8baf, ed2fda479dac |
| windows-link | 0.2.1 | MIT OR Apache-2.0 | 783829b43aac, ff82c90f8494 |
| windows-sys | 0.61.2 | MIT OR Apache-2.0 | 783829b43aac, ff82c90f8494 |
| zerocopy | 0.8.63 | BSD-2-Clause OR Apache-2.0 OR MIT | 98ed0ad9db8a, 47248d1ec833, a03d4daa4f46 |
| zmij | 1.0.23 | MIT | 30fefc3a7d6a |
