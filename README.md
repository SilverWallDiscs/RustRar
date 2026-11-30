# RustRar

RustRar is a lightweight Windows-first archive manager written in Rust. It has a minimal obsidian-dark interface and a native archive format of its own: **.rrar**.

The goal is to make common archive operations fast, straightforward and independent of installed archive utilities.

## Native RRAR format

- Custom `.rrar` container with a versioned binary header.
- 1 MiB independent compression blocks.
- Pure-Rust LZ4 block compression.
- Per-block CRC32 checksums to detect damaged data.
- Stores multiple files and folders, including empty files and nested directories.
- Extracts one block at a time instead of loading an entire archive into memory.
- Rejects unsafe paths, duplicate case-insensitive paths, Windows reserved names and symbolic-link directories.
- Writes new archives and extracted files through temporary files before finalizing them.

The RRAR container is RustRar's own format. LZ4 is the compression codec used inside its blocks; it is not a ZIP or 7Z file with a renamed extension.

See [RRAR_FORMAT.md](RRAR_FORMAT.md) for the version 1 binary specification.

## Compatibility formats

| Format | Create | Extract |
| --- | --- | --- |
| RRAR | Native Rust engine | Native Rust engine |
| ZIP | Yes | Yes |
| 7Z | Yes | Yes |
| RAR | No | With 7-Zip installed |
| Other 7-Zip formats | No | With 7-Zip installed |

## Build

Install Rust **1.93 or newer**, then run:

```powershell
cargo run --release
```

To build the Windows executable:

```powershell
cargo build --release
```

The executable is written to `target/release/rust-rar.exe`.

## Tests

```powershell
cargo test
```

The test suite includes RRAR round-trip coverage, path traversal rejection, corrupted-block detection and ZIP compatibility checks.

## Performance

RRAR uses LZ4 because it is designed for fast block compression and decompression. Actual performance and compression ratio depend on CPU, storage, block size and input data. RustRar has not yet been benchmarked against WinRAR or NanaZip, so no universal speed advantage is claimed.

## Project status

RRAR v1 is an initial format implementation. The file format is documented and versioned so future releases can add features without silently changing old archives.

## License

MIT
