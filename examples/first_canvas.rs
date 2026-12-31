//! Measure first access to one of 50 canvases in a caller-owned buffer.
//! cargo run --release --example first_canvas -- 20 5
//! Arguments are approximate MiB per canvas and sample count.

use std::io::Cursor;
use std::time::Instant;

use fon::{DeserializeOptions, FonCollection, IndexedFile, Select};


const MIB: usize = 1 << 20;
const CANVASES: usize = 50;


fn source(size: usize) -> Vec<u8> {
    let mut bytes: Vec<u8> = Vec::with_capacity(CANVASES * size);
    for id in 0..CANVASES {
        let header: String = format!("canvasId=i:{id},kind=s:\"image\",pixels=r:\"");
        let shape: String = format!(
            "canvasId=i:{id},kind=s:\"path\",x=d:12.5,y=d:22.5,width=f:80,height=f:40,visible=b:1\n"
        );
        let image: usize = size / 5 * 4 / 5 * 5;
        let shapes: usize = (size - header.len() - image - 2) / shape.len();
        for _ in 0..shapes {
            bytes.extend_from_slice(shape.as_bytes());
        }
        bytes.extend_from_slice(header.as_bytes());
        bytes.resize(bytes.len() + image, b'0');
        bytes.extend_from_slice(b"\"\n");
    }
    bytes
}


fn main() {
    let mut args: std::iter::Skip<std::env::Args> = std::env::args().skip(1);
    let size: usize = args.next().and_then(|v| v.parse().ok()).unwrap_or(4);
    let samples: usize = args.next().and_then(|v| v.parse().ok()).unwrap_or(5);
    assert!(size > 0 && samples > 0);
    let data: Vec<u8> = source(size * MIB);
    let opts: DeserializeOptions = DeserializeOptions::default();
    let query: Select = Select::parse("SELECT * WHERE canvasId = 37").unwrap();
    let mut build: Vec<f64> = Vec::with_capacity(samples);
    let mut read: Vec<f64> = Vec::with_capacity(samples);
    let mut total: Vec<f64> = Vec::with_capacity(samples);
    for sample in 0..=samples {
        let start: Instant = Instant::now();
        let mut file: IndexedFile<Cursor<&[u8]>> =
            IndexedFile::from_reader(Cursor::new(data.as_slice()), &["canvasId"], &opts).unwrap();
        let indexed: Instant = Instant::now();
        let rows: Vec<(u64, FonCollection)> = file.run_select(&query, 0).unwrap();
        let done: Instant = Instant::now();
        assert_eq!(rows.last().unwrap().1.len(), 3);
        if sample == 0 {
            println!("{} MiB, {} records, {} selected", data.len() / MIB, file.len(), rows.len());
        } else {
            build.push((indexed - start).as_secs_f64() * 1000.0);
            read.push((done - indexed).as_secs_f64() * 1000.0);
            total.push((done - start).as_secs_f64() * 1000.0);
        }
    }
    for (name, mut times) in [("index", build), ("selected canvas", read), ("combined", total)] {
        times.sort_by(f64::total_cmp);
        println!("{name}: {:.2} ms", times[samples / 2]);
    }
}
