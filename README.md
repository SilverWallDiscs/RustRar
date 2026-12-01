# SilverArchive

A desktop file explorer dedicated to the native **SilverArchive (.svra)** format. Built with Rust and a restrained dark interface.

SilverArchive creates, opens, inspects and extracts its own SVRA containers.

## The SVRA format

- A custom, versioned binary container identified by the `SVRA` signature.
- Independent 1 MiB blocks compressed with LZ4.
- Uncompressible blocks are stored raw instead of growing.
- Per-block CRC32 checksums detect accidental data corruption.
- Stores file and folder paths, empty folders and empty files.
- The archive browser reads entry metadata and skips compressed payloads; it does not need to extract the archive just to browse its directory structure.
- Selective extraction can skip all data blocks belonging to unselected files.
- Unsafe paths and Windows-reserved names are rejected.
- New archives and extracted files are written through temporary files before being finalized.

CRC32 detects accidental corruption. It is not encryption or cryptographic authentication.

See [SVRA_FORMAT.md](SVRA_FORMAT.md) for the binary format specification. Files produced by the earlier RRAR prototype are not compatible; changing their extension does not convert their contents.

## Explorer

- Open a `.svra` archive from the toolbar or by dropping it onto the window.
- Browse folders using the left tree and breadcrumbs.
- Search names and paths across the archive.
- Inspect file size, stored size, compression savings and archive location.
- Create a new archive from selected files or an entire folder.
- Extract selected files/folders or the complete archive.

The application is dedicated exclusively to the SVRA format.

## Build

Install Rust **1.93 or newer** and run:

```powershell
cargo run --release
```

Build the Windows executable:

```powershell
cargo build --release
```

The executable is written to `target/release/silverarchive.exe`.

## Tests

```powershell
cargo test --all-targets
```

Tests cover SVRA round trips, reading the archive index, selective extraction, path traversal rejection and corrupted block detection.

## Performance and PressRs

SVRA uses LZ4 for speed-oriented compression. PressRs uses an LZW implementation. The projects' published figures were produced on different systems and datasets, so they are not a direct comparison. No speed advantage is guaranteed until both are benchmarked on the same files and hardware.

## Project status

SVRA version 1 is an early format revision. The format is documented and versioned to support future extensions. Encryption, previewing file contents and archive updates are not implemented yet.

## License

MIT
