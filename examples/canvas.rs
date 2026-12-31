//! Warm file-open benchmark. Run with cargo run --release --example canvas -- 128 5
//! The first argument is the approximate MiB per file, the second is the sample count.
//! Add "layers" to alternate groups of shapes and 16 MiB image lines.

use std::fs::{self, File};
use std::hint::black_box;
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::time::Instant;

use fon::{deserialize_from_file, DeserializeOptions, FonDump, IndexedFile, Select, Selection};


const MIB: usize = 1 << 20;
const SHAPE: &[u8] = b"kind=s:\"path\",layer=i:4,x=d:19.25,y=d:-8.5,width=f:120,height=f:72,\
                        visible=b:1,points=f:[0,1.5,2,3.75,4,8,2,12]\n";


fn generate(path: &Path, size: usize, mode: &str) -> std::io::Result<usize> {
    let mut file: BufWriter<File> = BufWriter::new(File::create_new(path)?);
    let groups: usize = if mode == "layers" {
        (size / (24 * MIB)).max(1)
    } else {
        1
    };
    let image: usize = match mode {
        "vector" => 0,
        "layers" => (size / groups / 3) * 2,
        _ => size / 2,
    };
    let shapes: usize = (size / groups - image) / SHAPE.len();
    let block: Vec<u8> = b"HelloWorld".repeat(8192);
    for group in 0..groups {
        for _ in 0..shapes {
            file.write_all(SHAPE)?;
        }
        if image > 0 {
            file.write_all(b"kind=s:\"image\",pixels=r:\"")?;
            for _ in 0..(image / block.len()) {
                file.write_all(&block)?;
            }
            file.write_all(b"\"\n")?;
        }
        if mode == "layers" {
            writeln!(file, "kind=s:\"layer\",number=i:{group}")?;
        }
    }
    file.flush()?;
    Ok(groups * (shapes + usize::from(image > 0) + usize::from(mode == "layers")))
}


fn run(path: &Path, size: usize, reps: usize, mode: &str) -> std::io::Result<()> {
    let expected: usize = generate(path, size, mode)?;
    let bytes: u64 = fs::metadata(path)?.len();
    let mut elapsed: Vec<f64> = Vec::with_capacity(reps);
    let mut scans: Vec<f64> = Vec::with_capacity(reps);
    let mut opens: Vec<f64> = Vec::with_capacity(reps);
    let query: Select = Select::parse("SELECT x, width WHERE visible = true AND width > 80").unwrap();
    let opts: DeserializeOptions = DeserializeOptions::default();
    for sample in 0..=reps {
        let start: Instant = Instant::now();
        let dump: FonDump = deserialize_from_file(path, 0, &opts).expect("open canvas");
        let seconds: f64 = start.elapsed().as_secs_f64();
        assert_eq!(black_box(dump.len()), expected);
        let scan: Instant = Instant::now();
        let selected: Selection<'_> = query.run(&dump, 0);
        let query_ms: f64 = scan.elapsed().as_secs_f64() * 1000.0;
        assert!(!black_box(selected.ids()).is_empty());
        if sample > 0 {
            elapsed.push(seconds);
            scans.push(query_ms);
        }
    }
    for sample in 0..=reps {
        let start: Instant = Instant::now();
        let mut index: IndexedFile = IndexedFile::open(path, &opts).expect("index canvas");
        assert!(index.get(0).unwrap().is_some());
        let millis: f64 = start.elapsed().as_secs_f64() * 1000.0;
        assert_eq!(index.len(), expected);
        if sample > 0 {
            opens.push(millis);
        }
    }
    fs::remove_file(path)?;
    elapsed.sort_by(f64::total_cmp);
    scans.sort_by(f64::total_cmp);
    opens.sort_by(f64::total_cmp);
    let median: f64 = elapsed[elapsed.len() / 2];
    println!(
        "{mode}: {expected} records, {:.1} MiB, median {:.2} ms, {:.0} MiB/s",
        bytes as f64 / MIB as f64,
        median * 1000.0,
        bytes as f64 / MIB as f64 / median
    );
    println!(
        "index and first record: {:.2} ms, in-memory SELECT: {:.2} ms",
        opens[reps / 2],
        scans[reps / 2]
    );
    Ok(())
}


fn main() -> std::io::Result<()> {
    let mut args: std::iter::Skip<std::env::Args> = std::env::args().skip(1);
    let size: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(128);
    let reps: usize = args.next().and_then(|s| s.parse().ok()).unwrap_or(5);
    assert!(size > 0 && reps > 0);
    let path: PathBuf = std::env::temp_dir().join(format!("fon-canvas-{}.fon", std::process::id()));
    if args.next().as_deref() == Some("layers") {
        return run(&path, size * MIB, reps, "layers");
    }
    run(&path, size * MIB, reps, "vector")?;
    run(&path, size * MIB, reps, "mixed")
}
