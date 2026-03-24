/// Minimal reproducer for aws-sdk-s3 PutObject stall with `ByteStream::from_path`.
///
/// Bug: `ByteStream::from_path` uploads hang (or time out) on aws-sdk-s3 <= 1.121.0
/// due to a bug in the `aws-smithy-checksums` 0.63.x checksum pipeline's handling of
/// streaming bodies with aws-chunked transfer encoding.
///
/// Fixed in aws-sdk-s3 >= 1.122.0 (aws-smithy-checksums 0.64.x) via smithy-rs #4484.
///
/// Usage:
///   export REPRO_BUCKET=my-test-bucket
///   export REPRO_KEY_PREFIX=repro-test          # optional, defaults to "repro-test"
///   export REPRO_IDLE_SECS=45                   # optional, defaults to 45
///   export AWS_REGION=us-west-2                 # or your bucket's region
///   cargo run
///
/// See: https://github.com/awslabs/aws-sdk-rust/issues/1417
use std::time::{Duration, Instant};

use aws_sdk_s3::primitives::ByteStream;

const DEFAULT_KEY_PREFIX: &str = "repro-test";
const DEFAULT_IDLE_SECS: u64 = 45;
const OPERATION_TIMEOUT: Duration = Duration::from_secs(30);
const FILE_SIZE: usize = 2 * 1024 * 1024; // 2 MiB — matches the reporter's Lambda case

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let bucket = std::env::var("REPRO_BUCKET")
        .expect("Set REPRO_BUCKET to an S3 bucket you have write access to");
    let prefix = std::env::var("REPRO_KEY_PREFIX").unwrap_or_else(|_| DEFAULT_KEY_PREFIX.into());
    let idle_secs: u64 = std::env::var("REPRO_IDLE_SECS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(DEFAULT_IDLE_SECS);

    let cfg = aws_config::defaults(aws_config::BehaviorVersion::latest())
        .timeout_config(
            aws_config::timeout::TimeoutConfig::builder()
                .operation_timeout(OPERATION_TIMEOUT)
                .connect_timeout(Duration::from_secs(5))
                .build(),
        )
        .load()
        .await;
    let client = aws_sdk_s3::Client::new(&cfg);

    let s3_version = s3_crate_version();
    println!("aws-sdk-s3 version: {s3_version}");
    println!("bucket: {bucket}");
    println!("idle gap: {idle_secs}s");
    println!("operation timeout: {}s", OPERATION_TIMEOUT.as_secs());
    println!("file size: {} bytes", FILE_SIZE);
    println!();

    // Verify bucket access
    print!("HeadBucket ... ");
    client.head_bucket().bucket(&bucket).send().await?;
    println!("OK");

    // Generate test payload
    let payload: Vec<u8> = (0..FILE_SIZE).map(|i| (i % 256) as u8).collect();

    // Write to a temp file for the from_path test
    let tmp = tempfile::NamedTempFile::new()?;
    std::fs::write(tmp.path(), &payload)?;

    // ── Test 1: in-memory ByteStream (always works) ──────────────
    let key_mem = format!("{prefix}/from-memory.bin");
    println!("\n[Test 1] PutObject with ByteStream::from(Vec<u8>)");
    println!("  key: {key_mem}");

    simulate_idle(idle_secs);

    let body = ByteStream::from(payload.clone());
    let t = Instant::now();
    match client
        .put_object()
        .bucket(&bucket)
        .key(&key_mem)
        .content_type("application/octet-stream")
        .body(body)
        .send()
        .await
    {
        Ok(_) => println!("  result: OK ({:.1}s)", t.elapsed().as_secs_f64()),
        Err(e) => println!("  result: FAILED ({:.1}s) — {e}", t.elapsed().as_secs_f64()),
    }

    // ── Test 2: file-based ByteStream (broken on <= 1.121.0) ─────
    let key_file = format!("{prefix}/from-path.bin");
    println!("\n[Test 2] PutObject with ByteStream::from_path(...)");
    println!("  key: {key_file}");

    simulate_idle(idle_secs);

    let body = ByteStream::from_path(tmp.path()).await?;
    let t = Instant::now();
    match client
        .put_object()
        .bucket(&bucket)
        .key(&key_file)
        .content_type("application/octet-stream")
        .body(body)
        .send()
        .await
    {
        Ok(_) => println!("  result: OK ({:.1}s)", t.elapsed().as_secs_f64()),
        Err(e) => println!("  result: FAILED ({:.1}s) — {e}", t.elapsed().as_secs_f64()),
    }

    // ── Test 3: from_path with checksums disabled (workaround) ───
    let key_nocheck = format!("{prefix}/from-path-no-checksum.bin");
    println!("\n[Test 3] PutObject with ByteStream::from_path(...) + checksums disabled");
    println!("  key: {key_nocheck}");

    let client_nocheck = aws_sdk_s3::Client::from_conf(
        aws_sdk_s3::Config::from(&cfg)
            .to_builder()
            .request_checksum_calculation(
                aws_sdk_s3::config::RequestChecksumCalculation::WhenRequired,
            )
            .build(),
    );

    simulate_idle(idle_secs);

    let body = ByteStream::from_path(tmp.path()).await?;
    let t = Instant::now();
    match client_nocheck
        .put_object()
        .bucket(&bucket)
        .key(&key_nocheck)
        .content_type("application/octet-stream")
        .body(body)
        .send()
        .await
    {
        Ok(_) => println!("  result: OK ({:.1}s)", t.elapsed().as_secs_f64()),
        Err(e) => println!("  result: FAILED ({:.1}s) — {e}", t.elapsed().as_secs_f64()),
    }

    // ── Cleanup ──────────────────────────────────────────────────
    println!("\nCleaning up test objects ...");
    for key in [&key_mem, &key_file, &key_nocheck] {
        let _ = client
            .delete_object()
            .bucket(&bucket)
            .key(key)
            .send()
            .await;
    }
    println!("Done.");

    println!("\n── Summary ─────────────────────────────────────────");
    println!("If Test 1 passed and Test 2 failed/timed out:");
    println!("  → You have hit the ByteStream::from_path checksum bug");
    println!("  → Upgrade aws-sdk-s3 to >= 1.122.0, or disable checksums (Test 3)");
    println!("If all tests passed:");
    println!("  → Your aws-sdk-s3 version includes the fix (aws-smithy-checksums 0.64.x)");

    Ok(())
}

/// Simulate a long CPU/GPU-bound gap with no SDK I/O.
fn simulate_idle(secs: u64) {
    println!("  simulating {secs}s idle gap (CPU/GPU work) ...");
    std::thread::sleep(Duration::from_secs(secs));
}

/// Best-effort extraction of the aws-sdk-s3 crate version from Cargo metadata.
fn s3_crate_version() -> String {
    // The version is baked into the user-agent header by the SDK at build time.
    // We just read it from Cargo.toml for display purposes.
    option_env!("CARGO_PKG_VERSION")
        .map(String::from)
        .unwrap_or_else(|| "unknown".into())
}
