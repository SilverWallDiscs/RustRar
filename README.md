# RustRar

A lightweight desktop archive manager built in Rust, with an obsidian-dark interface.

RustRar aims to combine the familiar workflow of WinRAR with a clean, modern experience inspired by NanaZip.

## Current features

- Create **ZIP** archives with selectable Deflate compression levels.
- Create **7Z** archives using the native Rust `sevenz-rust2` engine.
- Extract ZIP and 7Z archives natively.
- Extract RAR and other formats through an installed 7-Zip command-line executable (`7z`, `7zz` or `7za`).
- Add individual files or whole folders, including drag and drop.
- Background operations with progress feedback.
- ZIP extraction rejects unsafe paths and skips symbolic links.
- No bundled third-party archive executable.

> RAR creation is not included. RAR is a proprietary format; RustRar currently uses 7-Zip as an optional external extraction backend for RAR files.

## Build

Install the stable Rust toolchain, then run:

```powershell
cargo run --release
```

To build a Windows executable:

```powershell
cargo build --release
```

The executable is written to `target/release/rust-rar.exe`.

## Formats

| Format | Create | Extract |
| --- | --- | --- |
| ZIP | Yes | Yes |
| 7Z | Yes | Yes |
| RAR | No | With 7-Zip installed |
| Other 7-Zip formats | No | With 7-Zip installed |

## Project status

RustRar is an early version. Compression speed and ratio depend on the selected format, settings, storage device and the files being compressed. The project does not claim to outperform WinRAR or 7-Zip in every workload.

## License

MIT
