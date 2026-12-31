# Benchmark examples

These optional benchmarks simulate a large vector drawing with embedded binary data. Run them from the repository root.

For warm-cache measurements, run `cargo run --release --example canvas -- 128 5`
for vector and mixed files, or append `layers` after the arguments to interleave
shapes and image records. The two numbers set the approximate size in MiB and
sample count. The benchmark reports median full open, index plus first record,
and in-memory selection times separately.

Run `cargo run --release --example first_canvas -- 20 5` to measure building
an index and selecting one of 50 groups from a caller-owned memory buffer.
The arguments set MiB per group and sample count. This example does no file I/O.
