# aws-sdk-s3 PutObject Stall — Minimal Reproducer

Minimal reproducer for [awslabs/aws-sdk-rust#1417](https://github.com/awslabs/aws-sdk-rust/issues/1417).

`S3Client::put_object().send().await` stalls (or times out) when the body is
constructed via `ByteStream::from_path(...)`. In-memory bodies
(`ByteStream::from(Vec<u8>)`) are unaffected.

## Root cause

The bug is in `aws-smithy-checksums` **0.63.x** — specifically how the checksum
interceptor handles streaming file-based bodies with aws-chunked transfer
encoding. The fix landed in `aws-smithy-checksums` **0.64.x** via
[smithy-rs #4484](https://github.com/smithy-lang/smithy-rs/pull/4484) (http 1.x
merge), first released as `aws-sdk-s3` **1.122.0** on 2026-02-03.

## Bisection results

| `aws-sdk-s3` | `aws-smithy-checksums` | `from(Vec)` | `from_path` | Verdict    |
|:-------------|:-----------------------|:-------------|:------------|:-----------|
| 1.95.0       | 0.63.x                 | ✅ OK        | ❌ timeout   | **BROKEN** |
| 1.113.0      | 0.63.x                 | ✅ OK        | ❌ timeout   | **BROKEN** |
| 1.119.0      | 0.63.x                 | ✅ OK        | ❌ timeout   | **BROKEN** |
| 1.121.0      | 0.63.x                 | ✅ OK        | ❌ timeout   | **BROKEN** |
| **1.122.0**  | **0.64.x**             | ✅ OK        | ✅ OK        | **FIXED**  |
| 1.123.0      | 0.64.x                 | ✅ OK        | ✅ OK        | FIXED      |
| 1.127.0      | 0.64.x                 | ✅ OK        | ✅ OK        | FIXED      |

### Workaround on affected versions

Disabling automatic checksum calculation resolves the stall without upgrading:

```rust
let client = aws_sdk_s3::Client::from_conf(
    aws_sdk_s3::Config::from(&sdk_config)
        .to_builder()
        .request_checksum_calculation(
            aws_sdk_s3::config::RequestChecksumCalculation::WhenRequired,
        )
        .build(),
);
```

## Prerequisites

- Rust toolchain (stable)
- AWS credentials with S3 read/write access
- An S3 bucket to test against

## Quick start

```bash
# Set your bucket and region
export REPRO_BUCKET=my-test-bucket
export AWS_REGION=us-west-2

# Run with the default BROKEN version (1.119.0)
cargo run

# Run with a FIXED version — edit Cargo.toml:
#   aws-sdk-s3 = "=1.122.0"
# then:
cargo run
```

## Expected output (broken version)

```
aws-sdk-s3 version: 0.1.0
bucket: my-test-bucket
idle gap: 45s
operation timeout: 30s
file size: 2097152 bytes

HeadBucket ... OK

[Test 1] PutObject with ByteStream::from(Vec<u8>)
  key: repro-test/from-memory.bin
  simulating 45s idle gap (CPU/GPU work) ...
  result: OK (1.2s)

[Test 2] PutObject with ByteStream::from_path(...)
  key: repro-test/from-path.bin
  simulating 45s idle gap (CPU/GPU work) ...
  result: FAILED (30.0s) — ...timeout...

[Test 3] PutObject with ByteStream::from_path(...) + checksums disabled
  key: repro-test/from-path-no-checksum.bin
  simulating 45s idle gap (CPU/GPU work) ...
  result: OK (0.3s)
```

## Automated bisection

```bash
export REPRO_BUCKET=my-test-bucket
export AWS_REGION=us-west-2

# Optionally reduce idle gap for faster iteration:
export REPRO_IDLE_SECS=10

./bisect.sh
```

Results are saved to `bisect-results.txt`.

## What this demonstrates

1. **`ByteStream::from(Vec<u8>)`** (in-memory): always succeeds, all versions.
2. **`ByteStream::from_path(...)`** (file-based): stalls/times out on
   `aws-smithy-checksums` 0.63.x (aws-sdk-s3 <= 1.121.0).
3. **Checksum workaround**: disabling automatic checksums
   (`RequestChecksumCalculation::WhenRequired`) fixes the stall on affected
   versions.
4. **The idle gap is not required** to trigger the bug, but it matches the
   real-world pattern (download → CPU/GPU work → upload) where this was
   discovered in production.

## Context

Discovered in [Lexmata OCR](https://github.com/Lexmata/lexmata-ocr) — a
GPU-accelerated OCR pipeline that downloads PDFs from S3, runs CUDA-based
processing for 30-120 seconds, then uploads results back to S3. The stall
caused all uploads to hang indefinitely until operation timeouts fired.

## License

MIT — Lexmata LLC
