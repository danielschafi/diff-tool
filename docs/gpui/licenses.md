# Native desktop dependency and notice audit

This is a checklist, not a license bundle or release approval. **Do not redistribute until the asset and packaging checks below are complete.**

## Reproduce the inventory

Use the [desktop build instructions](../../native/README.md) first. Run from `native/` with Rust 1.100.1. The audited [Cargo.lock](../../native/Cargo.lock) has SHA-256 `98e111f15c5609151794eb7f57159f79d8c265f4820edd8418370cdc028d69e6`.

```sh
cargo tree --locked --target aarch64-apple-darwin -e normal,build --prefix none -f '{p} {l}'
cargo tree --locked --target x86_64-pc-windows-msvc -e normal,build --prefix none -f '{p} {l}'
cargo metadata --locked --format-version 1
```

The trees show resolved versions and declared licenses, including build tools but excluding test dependencies. Use `manifest_path` in metadata to locate each package’s source and notices. Inspect `license_file` when `license` is empty. Repeat on the packaging host. A target filter does not run the target linker or change the build host.

Compare with [Cargo.toml](../../native/Cargo.toml) after any feature or lock change. The lock includes alternatives such as `gpui-fast` 0.1.23 that neither desktop tree selects. Only the GPUI and Kit entries with `=` in the manifest are exact requirements. Other versions below are lock resolutions.

## Selected packages

| Area | Packages and versions | Declared terms |
| --- | --- | --- |
| UI | `gpui`, `gpui_platform`, `gpui-macros`, `gpui_scheduler`, `gpui_http_client`, `gpui_shared_string`, `gpui_sum_tree`, `gpui_util`, `gpui_refineable`, `gpui_derive_refineable` 0.3.0 | Apache-2.0 |
| Desktop backends | Mac: `gpui_platform_apple`, `gpui_platform_macos` 0.3.0. Windows: `gpui_platform_windows`, `gpui_renderer_d3d11` 0.3.0 | Apache-2.0 |
| Controls and assets | `gpui-kit`, `gpui-base`, `gpui-component`, `gpui-component-macros`, `gpui-kit-assets` 1.0.0; `gpui-pre-macros` 0.3.16 | Apache-2.0 for code. Kit enables `gpui-pre`, `component`, `assets` without defaults. See icons below. |
| Accessibility | `accesskit` 0.24.1, `accesskit_consumer` 0.38.0, `accesskit_macos` 0.26.3 or `accesskit_windows` 0.34.0 | MIT OR Apache-2.0 |
| Highlighting | `syntect` 5.3.0, `onig` 6.5.3, `onig_sys` 69.9.3 | MIT for Rust code. See data and C library below. |
| Wire and HTTP | `serde` 1.0.230, `serde_json` 1.0.157, `url` 2.5.9, `reqwest` 0.12.28 | MIT OR Apache-2.0. The app enables `blocking` and `json` without reqwest defaults. |

## Files outside the crate license summary

- **Icons:** [main.rs](../../native/src/main.rs) registers Kit’s `Assets`. Check `gpui-kit-assets-1.0.0/default-icons.txt` against `lucide.json` (Lucide 1.43.0). Ship the entire `LICENSE-LUCIDE`, including the ISC notice, Feather-derived icon list and Cole Bemis MIT notice. Check retained Kit icons separately against their source before packaging.
- **Syntax and themes:** [highlight.rs](../../native/src/highlight.rs) loads `syntect-5.3.0/assets/default_newlines.packdump` and `default.themedump`. It selects `base16-ocean.light` and `base16-ocean.dark`. The dumps contain more than the selected themes and languages. Include syntect’s `LICENSE.txt`. **Unresolved:** the crate’s `Readme.md` licenses code, not each embedded asset. Trace the shipped Sublime grammars and all bundled themes to their source revisions. Collect their grants and notices or replace uncleared assets before release.
- **Native regex:** The default `onig_sys` build compiles vendored Oniguruma 6.9.10. Verify `oniguruma/src/oniguruma.h` and `build.rs` in that crate. Reproduce `oniguruma/COPYING` in binary documentation (BSD two-clause copyright, conditions and disclaimer). Keep it in source distributions too. Recheck the provider and version if using system Oniguruma.

## Packaging checks

1. Generate a third-party notice bundle from the selected crates, embedded files and Rust runtime. Record the chosen license for each `OR`. Meet both sides of `AND`, including BSD-3-Clause for `encoding_rs` and Unicode-3.0 for `unicode-ident`.
2. Include Apache-2.0 and applicable upstream NOTICE content. Mark modified files and retain attribution in source. Keep MIT and ISC copyright and permission notices. Reproduce BSD conditions and disclaimers. Respect BSD non-endorsement clauses. Include Unicode notices for ICU data. Retain Zlib notices in source and mark changes. Preserve Boost notices except where its object-code exception applies.
3. Check MPL-2.0 `option-ext` 0.2.0, including the Mac `zed-font-kit` 0.3.0 dependency path. For shipped MPL code, provide corresponding covered source, license and instructions for obtaining that source. Keep changes to covered files under MPL. Distinguish Mac build-only `cbindgen` 0.28.0 from shipped code.
4. Inspect the Mac release with `otool -L target/release/diff-tool-native`. Check system frameworks such as AppKit, CoreText and Metal. Inspect Windows with `dumpbin /DEPENDENTS target\release\diff-tool-native.exe` in Developer PowerShell. Check Direct3D 11, DirectWrite and runtime DLLs. These commands omit static code and embedded assets.
5. Leave OS frameworks and SDK tools on the host. Verify the actual installer contents and Microsoft redistribution terms before bundling any runtime DLLs. Record native imports and unresolved notices separately for each desktop. A successful build does not settle redistribution rights.
