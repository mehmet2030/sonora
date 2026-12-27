# Vendored sonora-core crates

`music` and `local` are copies of the same crates from
[sonorahq/sonora-core](https://github.com/sonorahq/sonora-core) at revision
`2af4bb22964c08fe05663b257f266e4142f8ee7c` (the revision Sonora 0.55.2 pins),
patched through `[patch]` in the workspace `Cargo.toml`.

They carry the final pack's two local-library changes that have no hook in the
upstream traits yet: songs opened from disk join the library
(`remember_opened`) and the folder-scan format filter (`set_scan_formats`).
Everything else is upstream code, unchanged. When upstream grows those hooks,
delete this folder and the patch table.
