# SVRA file format — version 1

This document specifies the native RustRar archive container. All integer fields are unsigned little-endian values. Paths are UTF-8 and use forward slashes.

## Header

The header is 24 bytes:

| Offset | Size | Field | Version 1 value |
| --- | ---: | --- | --- |
| 0 | 4 | Magic | ASCII `SVRA` |
| 4 | 2 | Version | `1` |
| 6 | 2 | Flags | `0` |
| 8 | 4 | Block size | `1,048,576` bytes |
| 12 | 4 | Entry count | Number of entries |
| 16 | 8 | Total uncompressed file bytes | Sum of regular-file sizes |

Unknown versions and non-zero header flags must be rejected.

## Entries

Entries immediately follow the header. Each entry is encoded as:

| Field | Size | Description |
| --- | ---: | --- |
| Kind | 1 byte | `0` = regular file, `1` = directory |
| Path length | 4 bytes | UTF-8 path byte count |
| Path | Variable | Relative path, with `/` separators |
| Original size | 8 bytes | Uncompressed size; directories use zero |
| Block count | 4 bytes | Number of data blocks; directories use zero |

Paths must be relative. Empty segments, `.`, `..`, backslashes, drive prefixes, control characters and Windows-reserved device names are not valid. Duplicate paths ignoring ASCII case are rejected by the current implementation.

Entries do not store symbolic links or platform-specific ownership and permission metadata.

## Data blocks

A regular file is split into independent blocks of at most 1 MiB. The number of blocks must equal the ceiling of the original file size divided by the header block size. Empty files have zero blocks.

Each block has this 13-byte header followed by its payload:

| Field | Size | Description |
| --- | ---: | --- |
| Uncompressed length | 4 bytes | Expected decoded bytes |
| Stored length | 4 bytes | Payload bytes following this header |
| Codec | 1 byte | `0` = raw, `1` = LZ4 block |
| CRC32 | 4 bytes | CRC32/IEEE of the uncompressed block |
| Payload | Stored length | Raw or LZ4-compressed bytes |

The writer uses LZ4 only when the encoded block is smaller than the source block. Otherwise it stores the bytes without compression. This avoids expanding already-compressed or incompressible data.

A reader must validate block sizes before allocating buffers, reject unknown codec IDs, verify the decoded length, and compare the CRC32 before committing the extracted file. CRC32 detects accidental corruption; it is not cryptographic authentication and does not protect against deliberate tampering.

## Limits in the current implementation

- Maximum path length: 32 KiB.
- Maximum entry count: 1,000,000.
- Maximum blocks per file: 4,194,304.
- Maximum decoded block size: 1 MiB.
- No encryption in version 1.
- No solid compression: each block is independent.
- No append/update operation in version 1.

## Forward compatibility

The version field identifies the container format. Any incompatible change must increment it. New codecs must use new codec IDs and readers must reject unknown IDs rather than guessing.
