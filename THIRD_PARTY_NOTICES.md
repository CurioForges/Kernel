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
The JSON Schema workspace crates that omit the MIT text use the
[pinned jsonschema workspace license](https://raw.githubusercontent.com/Stranger6667/jsonschema/e9dbe5ffd558f503f4444b8e86bb595dbcfc8cfb/LICENSE).
For \`uuid-simd\` and \`vsimd\` the notice comes from the
[pinned simd workspace license](https://raw.githubusercontent.com/Nugine/simd/d74c030d9dc4f3cae02146d1f497ff62726ef09a/LICENSE).
The Oxc workspace crates that omit the MIT text use the
[pinned Oxc workspace license](https://raw.githubusercontent.com/oxc-project/oxc/dfbc0d1ea752f021ba4a68e4703b3a9031082a46/LICENSE).
The runtime uses the Apache-2.0 option for self_cell.
The bundled SQLite amalgamation in `libsqlite3-sys` is [public domain](https://www.sqlite.org/copyright.html);
the Rust bindings' notice is listed below. No SQLCipher feature is enabled by the kernel.

Windows packages include the unmodified [WinFsp - Windows File System Proxy, Copyright (C) Bill Zissimopoulos](https://github.com/winfsp/winfsp)
[2.2.26323 installer](https://github.com/winfsp/winfsp/releases/tag/v2.2).
See notice 4ff0bf4afe0f for GPLv3 and the upstream FLOSS exception. Review the upstream terms before redistribution with other products.
The [Rust bindings](https://github.com/SnowflakePowered/winfsp-rs) are LGPL-3.0-only.
The source tree and Cargo.lock identify the versions used to rebuild and relink the kernel.

This snapshot is tied to `Cargo.lock`. When dependencies change, refresh the closure
with `cargo metadata --locked --filter-platform <target>` for each release target and review
each crate's notices and separately bundled native code before the next release.

| Crate | Version | Declared license | Notice IDs |
| --- | --- | --- | --- |
| ahash | 0.8.17 | MIT OR Apache-2.0 | 954f335b8baf, d03325792f3d |
| aho-corasick | 1.1.5 | Unlicense OR MIT | 65314a6c9668, 154c1af2b38e, ca2abdf69588 |
| allocator-api2 | 0.2.21 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| ar_archive_writer | 0.5.3 | Apache-2.0 WITH LLVM-exception | b3ab415c1713 |
| arrayvec | 0.7.8 | MIT OR Apache-2.0 | 954f335b8baf, 92c666480f81 |
| attribute-derive | 0.11.0 | MIT OR Apache-2.0 | 1aafbb76ce1d, 68708793d1ff |
| attribute-derive-macro | 0.11.0 | MIT | c3a6f1c4421d |
| autocfg | 1.5.1 | Apache-2.0 OR MIT | 954f335b8baf, 99afaa30c178 |
| base64 | 0.22.1 | MIT OR Apache-2.0 | 954f335b8baf, 6a8da4c78c72 |
| bindgen | 0.72.1 | BSD-3-Clause | 0f3a69e2be47 |
| bit-set | 0.8.0 | Apache-2.0 OR MIT | 7e1b38c60796, 4c4e6eed8b86 |
| bit-vec | 0.8.0 | Apache-2.0 OR MIT | 7e1b38c60796, 4c4e6eed8b86 |
| bitflags | 2.13.2 | MIT OR Apache-2.0 | 954f335b8baf, 14435fbcd271 |
| block-buffer | 0.10.4 | MIT OR Apache-2.0 | e8541ea93f02, 5ff5253f2cb9 |
| borrow-or-share | 0.2.4 | MIT-0 | 010492e490b9 |
| bstr | 1.13.1 | MIT OR Apache-2.0 | 8649bf6c5eca, 954f335b8baf, ffea24dba8d2 |
| bytecount | 0.6.9 | Apache-2.0/MIT | 6dc0e068dcf3, 3dda214a46ef |
| bytemuck | 1.25.2 | Zlib OR Apache-2.0 OR MIT | 0e3cbff251c1, dfbd1c2a36dc, 943f36fd309f |
| castaway | 0.2.4 | MIT | 936b4d7e9de4 |
| cc | 1.6.0 | MIT OR Apache-2.0 | 954f335b8baf, 84e1bbfebd74 |
| cexpr | 0.6.0 | Apache-2.0/MIT | 954f335b8baf, bd06f57a824a |
| cfg-if | 1.0.5 | MIT OR Apache-2.0 | 954f335b8baf, 84e1bbfebd74 |
| cfg_aliases | 0.2.2 | MIT | 48513346d335 |
| char_str | 0.0.4 | MIT | c8aa62424461 |
| chrono | 0.4.45 | MIT OR Apache-2.0 | ce4a94c006fa |
| clang-sys | 1.9.1 | Apache-2.0 | 283ea6cc2997 |
| collection_literals | 1.0.3 | MIT | e0c0fbf3aa50 |
| compact_str | 0.10.0 | MIT | 66316831909c |
| core-foundation-sys | 0.8.7 | MIT OR Apache-2.0 | 954f335b8baf, 3bfacc197ff2 |
| cow-utils | 0.1.3 | MIT | 903ee1f5fb43 |
| cpufeatures | 0.2.17 | MIT OR Apache-2.0 | e8541ea93f02, 6334e52844d6 |
| crypto-common | 0.1.7 | MIT OR Apache-2.0 | e8541ea93f02, 692b1604961d |
| data-encoding | 2.11.1 | MIT | 9db9de9edfd0 |
| digest | 0.10.7 | MIT OR Apache-2.0 | e8541ea93f02, 9c5127ab88e8 |
| displaydoc | 0.2.7 | MIT OR Apache-2.0 | 954f335b8baf, 30fefc3a7d6a |
| dragonbox_ecma | 0.1.12 | Apache-2.0 WITH LLVM-exception OR BSL-1.0 | 7fa3f523d098, 8d8291caf1ce |
| drop_bomb | 0.1.5 | MIT OR Apache-2.0 | 954f335b8baf, 30fefc3a7d6a |
| either | 1.19.0 | MIT OR Apache-2.0 | 954f335b8baf, fdd1c2117bcf |
| email_address | 0.2.10 | MIT OR Apache-2.0 | 283ea6cc2997, 169f77d02bb0 |
| equivalent | 1.0.3 | Apache-2.0 OR MIT | 954f335b8baf, 4428cd87371a |
| fallible-iterator | 0.3.0 | MIT/Apache-2.0 | 6dc0e068dcf3, 2ff0b8901359 |
| fallible-streaming-iterator | 0.1.9 | MIT/Apache-2.0 | 6dc0e068dcf3, dfc632cd74cc |
| fancy-regex | 0.21.0 | MIT | ffaf97e3da9e |
| fastrand | 2.5.0 | Apache-2.0 OR MIT | 954f335b8baf, 30fefc3a7d6a |
| find-msvc-tools | 0.1.14 | MIT OR Apache-2.0 | 954f335b8baf, 84e1bbfebd74 |
| fluent-uri | 0.4.1 | MIT | 9fa38f610a00 |
| foldhash | 0.2.0 | Zlib | b1181a40b2a7 |
| fuser | 0.18.0 | MIT | 5391d849e8b7 |
| generic-array | 0.14.7 | MIT | ad4fcfaf8d5b |
| get-size-derive2 | 0.11.1 | MIT OR Apache-2.0 | f009f34c5994 |
| get-size2 | 0.11.1 | MIT OR Apache-2.0 | a237f970db51 |
| getopts | 0.2.24 | MIT OR Apache-2.0 | 954f335b8baf, 14435fbcd271 |
| getrandom | 0.2.17 | MIT OR Apache-2.0 | e7330bf53074, 478d530cbce7 |
| getrandom | 0.4.3 | MIT OR Apache-2.0 | e7330bf53074, 94b1870d380c |
| glob | 0.3.4 | MIT OR Apache-2.0 | 954f335b8baf, 14435fbcd271 |
| hashbrown | 0.17.1 | MIT OR Apache-2.0 | 954f335b8baf, ae9791f02f2b |
| hashlink | 0.12.2 | MIT OR Apache-2.0 | 7e1b38c60796, e915669a595b |
| heck | 0.5.0 | MIT OR Apache-2.0 | 954f335b8baf, 033a9383ff21 |
| hmac | 0.12.1 | MIT OR Apache-2.0 | e8541ea93f02, 9c5127ab88e8 |
| iana-time-zone | 0.1.65 | MIT OR Apache-2.0 | 793420c92f3c, 3444712f3370 |
| icu_collections | 2.4.0 | Unicode-3.0 | cde87abe221f |
| icu_locale_core | 2.4.0 | Unicode-3.0 | cde87abe221f |
| icu_locale_fallback | 2.4.0 | Unicode-3.0 | cde87abe221f |
| icu_locale_fallback_data | 2.4.0 | Unicode-3.0 | cde87abe221f |
| icu_provider | 2.4.0 | Unicode-3.0 | cde87abe221f |
| icu_segmenter | 2.4.0 | Unicode-3.0 | cde87abe221f |
| icu_segmenter_data | 2.4.0 | Unicode-3.0 | cde87abe221f |
| indexmap | 2.14.2 | Apache-2.0 OR MIT | 954f335b8baf, 4f2ac128e429 |
| interpolator | 0.5.0 | MIT OR Apache-2.0 | 1aafbb76ce1d, 8677855fa0b3 |
| is-macro | 0.3.8 | Apache-2.0 | 283ea6cc2997 |
| itertools | 0.15.0 | MIT OR Apache-2.0 | 954f335b8baf, fdd1c2117bcf |
| itertools | 0.13.0 | MIT OR Apache-2.0 | 954f335b8baf, fdd1c2117bcf |
| itoa | 1.0.18 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| jsonschema | 0.66.0 | MIT | 19c8b10a10ca |
| jsonschema-graph | 0.66.0 | MIT | 19c8b10a10ca |
| jsonschema-regex | 0.66.0 | MIT | 19c8b10a10ca |
| jsonschema-value | 0.66.0 | MIT | 19c8b10a10ca |
| libc | 0.2.190 | MIT OR Apache-2.0 | 85ad950cce87, c96302294382 |
| libloading | 0.8.9 | ISC | bbf1ea3140c4 |
| libsqlite3-sys | 0.39.1 | MIT | 6061b8ea5b16 |
| litemap | 0.8.3 | Unicode-3.0 | cde87abe221f |
| lock_api | 0.4.14 | MIT OR Apache-2.0 | 954f335b8baf, 8d1f81ea4e87 |
| log | 0.4.34 | MIT OR Apache-2.0 | 954f335b8baf, 14435fbcd271 |
| manyhow | 0.14.1 | MIT OR Apache-2.0 | 1aafbb76ce1d, 8677855fa0b3 |
| manyhow-macros | 0.14.1 | MIT OR Apache-2.0 | c3a6f1c4421d |
| memchr | 2.8.3 | Unlicense OR MIT | 65314a6c9668, 154c1af2b38e, ca2abdf69588 |
| memoffset | 0.9.1 | MIT | 3234ac558162 |
| micromap | 0.3.0 | MIT | e55b8c89a9d9 |
| minimal-lexical | 0.2.1 | MIT/Apache-2.0 | 7e1b38c60796, 30fefc3a7d6a |
| nix | 0.31.4 | MIT | b9b039b5058c |
| nom | 7.1.3 | MIT | e9f8a16f9ed6 |
| nonmax | 0.5.5 | MIT OR Apache-2.0 | 3807885510ca, a7a9cf0c9371 |
| num-bigint | 0.4.8 | MIT OR Apache-2.0 | 954f335b8baf, 14435fbcd271 |
| num-bigint | 0.5.1 | MIT OR Apache-2.0 | 954f335b8baf, 14435fbcd271 |
| num-integer | 0.1.47 | MIT OR Apache-2.0 | 954f335b8baf, 14435fbcd271 |
| num-traits | 0.2.19 | MIT OR Apache-2.0 | 954f335b8baf, 14435fbcd271 |
| num_enum | 0.7.7 | BSD-3-Clause OR MIT OR Apache-2.0 | 30fefc3a7d6a |
| num_enum_derive | 0.7.7 | BSD-3-Clause OR MIT OR Apache-2.0 | 30fefc3a7d6a |
| object | 0.39.1 | Apache-2.0 OR MIT | 954f335b8baf, 3526044d67fd |
| once_cell | 1.21.4 | MIT OR Apache-2.0 | 954f335b8baf, 30fefc3a7d6a |
| ordermap | 1.2.2 | Apache-2.0 OR MIT | 954f335b8baf, 4f2ac128e429 |
| outref | 0.5.2 | MIT | a00511478c83 |
| oxc_allocator | 0.152.0 | MIT | 5b0650b07830 |
| oxc_ast | 0.152.0 | MIT | 5b0650b07830 |
| oxc_ast_macros | 0.152.0 | MIT | 5b0650b07830 |
| oxc_ast_visit | 0.152.0 | MIT | 5b0650b07830 |
| oxc_data_structures | 0.152.0 | MIT | 5b0650b07830 |
| oxc_diagnostics | 0.152.0 | MIT | 5b0650b07830 |
| oxc_ecmascript | 0.152.0 | MIT | 5b0650b07830 |
| oxc_estree | 0.152.0 | MIT | 5b0650b07830 |
| oxc_index | 5.0.1 | MIT | 30fefc3a7d6a |
| oxc_parser | 0.152.0 | MIT | 5b0650b07830 |
| oxc_regular_expression | 0.152.0 | MIT | 5b0650b07830 |
| oxc_semantic | 0.152.0 | MIT | 5b0650b07830 |
| oxc_span | 0.152.0 | MIT | 5b0650b07830 |
| oxc_str | 0.152.0 | MIT | 5b0650b07830 |
| oxc_syntax | 0.152.0 | MIT | 5b0650b07830 |
| page_size | 0.6.0 | MIT/Apache-2.0 | 14435fbcd271 |
| parking_lot | 0.12.5 | MIT OR Apache-2.0 | 954f335b8baf, 8d1f81ea4e87 |
| parking_lot_core | 0.9.12 | MIT OR Apache-2.0 | 954f335b8baf, 8d1f81ea4e87 |
| pastey | 0.2.4 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| percent-encoding | 2.3.2 | MIT OR Apache-2.0 | 954f335b8baf, 7a8093fb4a93 |
| phf | 0.11.3 | MIT | ec5d7c323662 |
| phf | 0.14.0 | MIT | ec5d7c323662 |
| phf_codegen | 0.11.3 | MIT | ec5d7c323662 |
| phf_generator | 0.11.3 | MIT | ec5d7c323662 |
| phf_generator | 0.14.0 | MIT | ec5d7c323662 |
| phf_macros | 0.14.0 | MIT | ec5d7c323662 |
| phf_shared | 0.11.3 | MIT | ec5d7c323662 |
| phf_shared | 0.14.0 | MIT | ec5d7c323662 |
| pkg-config | 0.3.34 | MIT OR Apache-2.0 | 954f335b8baf, 84e1bbfebd74 |
| potential_utf | 0.1.6 | Unicode-3.0 | cde87abe221f |
| ppv-lite86 | 0.2.21 | MIT OR Apache-2.0 | f0a559a11420, b2a541f10560 |
| prettyplease | 0.2.37 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| proc-macro-crate | 3.5.0 | MIT OR Apache-2.0 | 30fefc3a7d6a |
| proc-macro-utils | 0.10.0 | MIT OR Apache-2.0 | 1aafbb76ce1d, 8677855fa0b3 |
| proc-macro2 | 1.0.107 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| psm | 0.1.32 | MIT OR Apache-2.0 | 041f184d92c8, 5299390bd4b8 |
| quote | 1.0.47 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| quote-use | 0.9.0 | MIT | f10f7202ea3d |
| quote-use-macros | 0.9.0 | MIT | f10f7202ea3d |
| rand | 0.8.8 | MIT OR Apache-2.0 | 2411d70acb18, fee4d7ce394c, cc367a7134c2 |
| rand_chacha | 0.3.1 | MIT OR Apache-2.0 | 2411d70acb18, e7330bf53074, cc367a7134c2 |
| rand_core | 0.6.4 | MIT OR Apache-2.0 | 2411d70acb18, 179c83ef07a5, cc367a7134c2 |
| ref-cast | 1.0.27 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| ref-cast-impl | 1.0.27 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| referencing | 0.66.0 | MIT | 19c8b10a10ca |
| regex | 1.13.2 | MIT OR Apache-2.0 | 954f335b8baf, 14435fbcd271 |
| regex-automata | 0.4.19 | MIT OR Apache-2.0 | 954f335b8baf, 14435fbcd271 |
| regex-syntax | 0.8.12 | MIT OR Apache-2.0 | 954f335b8baf, 14435fbcd271 |
| ruff_python_ast | 0.0.15 | MIT | aaa18222a108 |
| ruff_python_parser | 0.0.15 | MIT | aaa18222a108 |
| ruff_python_trivia | 0.0.15 | MIT | aaa18222a108 |
| ruff_source_file | 0.0.15 | MIT | aaa18222a108 |
| ruff_text_size | 0.0.15 | MIT | aaa18222a108 |
| rusqlite | 0.41.1 | MIT | 6061b8ea5b16 |
| rustc-hash | 2.1.3 | Apache-2.0 OR MIT | 85ad950cce87, 30fefc3a7d6a |
| rustversion | 1.0.23 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| ryu | 1.0.23 | Apache-2.0 OR BSL-1.0 | 85ad950cce87, 8d8291caf1ce |
| scopeguard | 1.2.0 | MIT OR Apache-2.0 | 954f335b8baf, 1a6aa2616e74 |
| self_cell | 1.3.0 | Apache-2.0 OR GPL-2.0-only | 283ea6cc2997 |
| seq-macro | 0.3.6 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| serde | 1.0.229 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| serde_core | 1.0.229 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| serde_derive | 1.0.229 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| serde_json | 1.0.151 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| sha2 | 0.10.9 | MIT OR Apache-2.0 | e8541ea93f02, 4031faf6212e |
| shlex | 2.0.1 | MIT OR Apache-2.0 | a759ce38c686, cc5ba5589dfb |
| shlex | 1.3.0 | MIT OR Apache-2.0 | a759ce38c686, cc5ba5589dfb |
| siphasher | 1.0.4 | MIT OR Apache-2.0 | 24e26e8fb783, 283ea6cc2997, 21a2121221d2 |
| smallvec | 1.16.2 | MIT OR Apache-2.0 | 954f335b8baf, 7f194ae45c25 |
| smawk | 0.3.3 | MIT | 9984f3e87fea |
| stable_deref_trait | 1.2.1 | MIT OR Apache-2.0 | 954f335b8baf, 5e05b024f653 |
| stacker | 0.1.25 | MIT OR Apache-2.0 | 954f335b8baf, 84e1bbfebd74 |
| static_assertions | 1.1.0 | MIT OR Apache-2.0 | 283ea6cc2997, 95a6a71a30f3 |
| streaming-iterator | 0.1.9 | MIT OR Apache-2.0 | 6dc0e068dcf3, 9f29876c9277 |
| strum | 0.28.0 | MIT | 26da0e99dd33 |
| strum_macros | 0.28.0 | MIT | 26da0e99dd33 |
| subtle | 2.6.1 | BSD-3-Clause | 24fa06d8eae3 |
| syn | 2.0.119 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| syn | 3.0.6 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| synstructure | 0.14.0 | MIT | 3a036676ec8c |
| textwrap | 0.16.4 | MIT | 43682a866fa5 |
| thin-vec | 0.2.21 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| thiserror | 2.0.21 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| thiserror-impl | 2.0.21 | MIT OR Apache-2.0 | 85ad950cce87, 30fefc3a7d6a |
| tinystr | 0.8.5 | Unicode-3.0 | cde87abe221f |
| tinyvec | 1.13.3 | Zlib OR Apache-2.0 OR MIT | 283ea6cc2997, bccaa8b6c09f, 943f36fd309f |
| toml_datetime | 1.1.3+spec-1.1.0 | MIT OR Apache-2.0 | 4498464c2864 |
| toml_edit | 0.25.22+spec-1.1.0 | MIT OR Apache-2.0 | 4498464c2864 |
| toml_parser | 1.1.7+spec-1.1.0 | MIT OR Apache-2.0 | 4498464c2864 |
| tree-sitter | 0.26.13 | MIT | f32c5526bd03 |
| tree-sitter-c | 0.24.2 | MIT | ed00a4624e3b |
| tree-sitter-go | 0.25.0 | MIT | ed00a4624e3b |
| tree-sitter-gomod-orchard | 0.5.8 | MIT | 89de726ef5ce |
| tree-sitter-language | 0.1.7 | MIT | f32c5526bd03 |
| typenum | 1.20.1 | MIT OR Apache-2.0 | db11fec99467, 65dc2a869ff7, 87ebb37988ef |
| unicode-general-category | 1.1.0 | Apache-2.0 | 6dc0e068dcf3 |
| unicode-id-start | 1.5.0 | (MIT OR Apache-2.0) AND Unicode-3.0 | 85ad950cce87, 30fefc3a7d6a, 361d79129578 |
| unicode-ident | 1.0.26 | (MIT OR Apache-2.0) AND Unicode-3.0 | 85ad950cce87, 30fefc3a7d6a, 361d79129578 |
| unicode-normalization | 0.1.26 | (MIT OR Apache-2.0) AND Unicode-3.0 | 20cec30ad778, 954f335b8baf, 033a9383ff21, 361d79129578 |
| unicode-segmentation | 1.14.0 | MIT OR Apache-2.0 | 20cec30ad778, 954f335b8baf, 033a9383ff21 |
| unicode-width | 0.2.2 | MIT OR Apache-2.0 | 20cec30ad778, 954f335b8baf, 033a9383ff21 |
| unicode_names2 | 1.3.0 | (MIT OR Apache-2.0) AND Unicode-DFS-2016 | 954f335b8baf, 6d3a9431e65e |
| unicode_names2_generator | 1.3.0 | MIT OR Apache-2.0 | 954f335b8baf, 6d3a9431e65e |
| utf8_iter | 1.1.0 | Apache-2.0 OR MIT | 76c0e37c107d, 283ea6cc2997, 7dc2f6402447 |
| utf_types | 1.0.0 | Apache-2.0 OR MIT | 48fb3f740d15, 283ea6cc2997, 7dc2f6402447 |
| uuid | 1.27.0 | Apache-2.0 OR MIT | 954f335b8baf, 11cd7e6caed4 |
| uuid-simd | 0.8.0 | MIT | 71674605ec4c |
| vcpkg | 0.2.15 | MIT/Apache-2.0 | 954f335b8baf, 6196143cbaf5 |
| version_check | 0.9.5 | MIT/Apache-2.0 | 954f335b8baf, ed2fda479dac |
| vsimd | 0.8.0 | MIT | 71674605ec4c |
| widestring | 1.2.1 | MIT OR Apache-2.0 | 4bf96504d6e8, 1847e0e06981 |
| windows | 0.61.3 | MIT OR Apache-2.0 | 783829b43aac, ff82c90f8494 |
| windows-collections | 0.2.0 | MIT OR Apache-2.0 | 783829b43aac, ff82c90f8494 |
| windows-core | 0.61.2 | MIT OR Apache-2.0 | 783829b43aac, ff82c90f8494 |
| windows-future | 0.2.1 | MIT OR Apache-2.0 | 783829b43aac, ff82c90f8494 |
| windows-link | 0.2.1 | MIT OR Apache-2.0 | 783829b43aac, ff82c90f8494 |
| windows-link | 0.1.3 | MIT OR Apache-2.0 | 783829b43aac, ff82c90f8494 |
| windows-numerics | 0.2.0 | MIT OR Apache-2.0 | 783829b43aac, ff82c90f8494 |
| windows-registry | 0.6.1 | MIT OR Apache-2.0 | 783829b43aac, ff82c90f8494 |
| windows-result | 0.3.4 | MIT OR Apache-2.0 | 783829b43aac, ff82c90f8494 |
| windows-strings | 0.4.2 | MIT OR Apache-2.0 | 783829b43aac, ff82c90f8494 |
| windows-sys | 0.61.2 | MIT OR Apache-2.0 | 783829b43aac, ff82c90f8494 |
| windows-threading | 0.1.0 | MIT OR Apache-2.0 | 783829b43aac, ff82c90f8494 |
| winfsp | 0.13.3+winfsp-2.1 | LGPL-3.0-only | cfbd94ea9bfe |
| winfsp-sys | 0.12.2+winfsp-2.1 | LGPL-3.0-only | cfbd94ea9bfe |
| winnow | 1.0.5 | MIT | 8793aa4141de |
| writeable | 0.6.4 | Unicode-3.0 | cde87abe221f |
| yoke | 0.8.4 | Unicode-3.0 | cde87abe221f |
| yoke-derive | 0.8.4 | Unicode-3.0 | cde87abe221f |
| zerocopy | 0.8.63 | BSD-2-Clause OR Apache-2.0 OR MIT | 98ed0ad9db8a, 47248d1ec833, a03d4daa4f46 |
| zerofrom | 0.1.8 | Unicode-3.0 | cde87abe221f |
| zerofrom-derive | 0.1.8 | Unicode-3.0 | cde87abe221f |
| zerotrie | 0.2.5 | Unicode-3.0 | cde87abe221f |
| zerovec | 0.11.9 | Unicode-3.0 | cde87abe221f |
| zerovec-derive | 0.11.7 | Unicode-3.0 | cde87abe221f |
| zmij | 1.0.23 | MIT | 30fefc3a7d6a |
