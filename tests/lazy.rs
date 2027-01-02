use std::io::{Cursor, Read, Seek, SeekFrom};

use fon::{DeserializeOptions, FonError, FonValue, IndexedFile, LazyFile};


struct Counted {
    inner: Cursor<Vec<u8>>,
    bytes: usize,
    largest: usize,
}


impl Read for Counted {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        let n: usize = self.inner.read(out)?;
        self.bytes += n;
        self.largest = self.largest.max(n);
        Ok(n)
    }
}


impl Seek for Counted {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        self.inner.seek(pos)
    }
}


#[test]
fn deferred_fields_do_not_buffer_the_line_or_lose_edits() {
    let raw: String = "00000".repeat(600_000);
    let text: String = format!("\u{feff}id=i:1,asset=r:\"{raw}\",x=i:003\r\n\nid=i:2,asset=r:\"00000\"");
    let input: Counted = Counted {
        inner: Cursor::new(text.clone().into_bytes()),
        bytes: 0,
        largest: 0,
    };
    let opts: DeserializeOptions = DeserializeOptions { unpack_raw: true, ..Default::default() };
    let mut doc = LazyFile::from_reader(input, &opts, |f| f.kind == b'r').unwrap();
    assert_eq!(doc.len(), 3);
    assert!(doc.source().largest <= 1 << 20);
    assert!(doc.source().bytes < text.len() + 100);
    assert!(doc.loaded(1).unwrap().is_empty());
    assert_eq!(doc.get(0, "x").unwrap(), &FonValue::Int(3));
    assert!(matches!(doc.get(0, "asset"), Err(FonError::NotLoaded(_))));
    assert_eq!(doc.fields(0).unwrap()[1].size(), 3_000_002);
    let before: usize = doc.source().bytes;
    assert_eq!(doc.preload(|field| field.size() < 20, 2).unwrap(), 1);
    assert_eq!(doc.source().bytes - before, 7);
    let FonValue::Raw(blob) = doc.get(2, "asset").unwrap() else {
        panic!("expected raw");
    };
    assert_eq!(blob.data(), &[0; 4]);
    doc.unload(2, "asset").unwrap();
    doc.load(2, "asset").unwrap();
    doc.set(0, "id", FonValue::Int(23)).unwrap();
    assert!(doc.unload(0, "id").is_err());
    let mut output: Vec<u8> = Vec::new();
    doc.write_to(&mut output).unwrap();
    assert_eq!(output, text.replacen("id=i:1", "id=i:23", 1).as_bytes());
    assert!(doc.loaded(0).unwrap().get("asset").is_none());
}


#[test]
fn quoted_delimiters_arrays_empty_lines_and_invalid_payloads() {
    let text: &str = "a=s:\"x,\\\"[=]\",b=o:{v=i:[1,2]},c=o:[{k=s:\"}\"},{}]\r\na=s:\"test\",p=r:\"bad\"";
    let opts: DeserializeOptions = DeserializeOptions { unpack_raw: true, ..Default::default() };
    let mut doc = LazyFile::from_reader(Cursor::new(text), &opts, |_| true).unwrap();
    assert_eq!(doc.preload(|f| f.id == 0, 2).unwrap(), 3);
    assert_eq!(doc.loaded(0).unwrap(), &fon::deserialize_line(text.lines().next().unwrap().as_bytes(), &opts).unwrap());
    assert!(matches!(doc.load(1, "p"), Err(FonError::DataCorrupted(_))));
    assert_eq!(doc.load(1, "a").unwrap(), &FonValue::String("test".to_owned()));
    for bad in ["a=i:1,", "a=i:1,a=i:2", "a=o:{x=i:2", "a=s:\"x\n", "a=i:[1}", "a=x:1"] {
        assert!(LazyFile::from_reader(Cursor::new(bad), &opts, |_| true).is_err(), "{bad}");
    }
}


#[test]
fn rebind_checks_content_even_for_identical_lengths() {
    let opts: DeserializeOptions = DeserializeOptions::default();
    let original = IndexedFile::from_reader(Cursor::new(b"id=i:7"), &["id"], &opts).unwrap();
    let index = original.into_parts().1;
    let result = IndexedFile::from_index(Cursor::new(b"id=i:9"), index, &opts);
    assert!(matches!(result, Err(FonError::IndexInvalidated(_))));
}


#[test]
fn changed_deleted_and_truncated_sources_do_not_replace_resident_values() {
    use std::fs;
    let opts: DeserializeOptions = DeserializeOptions::default();
    let path = std::env::temp_dir().join(format!("fon-lazy-{}-source.fon", std::process::id()));
    let out = path.with_extension("copy");
    let source: &[u8] = b"id=i:1,x=s:\"first\"";
    fs::write(&path, source).unwrap();
    let mut doc = LazyFile::open(&path, &opts, |f| f.kind == b's').unwrap();
    assert!(doc.save_new(&path).is_err());
    doc.save_new(&out).unwrap();
    assert_eq!(fs::read(&out).unwrap(), source);
    fs::remove_file(&out).unwrap();
    fs::write(&path, b"id=i:1,x=s:\"other\"").unwrap();
    assert!(matches!(doc.load(0, "x"), Err(FonError::SourceModified(_))));
    assert!(doc.save_new(&out).is_err());
    assert!(!out.exists());
    fs::write(&path, b"id=i:1").unwrap();
    assert!(matches!(doc.verify(), Err(FonError::SourceModified(_))));
    fs::remove_file(&path).unwrap();
    assert!(matches!(doc.load(0, "x"), Err(FonError::SourceUnavailable(_))));
    assert_eq!(doc.get(0, "id").unwrap(), &FonValue::Int(1));
}


#[test]
fn split_escapes_and_mixed_line_endings_round_trip() {
    let opts: DeserializeOptions = DeserializeOptions::default();
    for shift in 0..7 {
        let text: String = format!("a=s:\"{}\\\"λ\",b=i:[1,2]\r\n\rid=i:2\n", "a".repeat((1 << 20) - shift));
        let mut doc = LazyFile::from_reader(Cursor::new(&text), &opts, |f| f.array || f.size() > 500).unwrap();
        assert_eq!(doc.len(), 3);
        assert_eq!(doc.preload(|_| true, 2).unwrap(), 2);
        assert_eq!(doc.get(0, "b").unwrap(), &FonValue::IntArray(vec![1, 2]));
        let mut result: Vec<u8> = Vec::new();
        doc.write_to(&mut result).unwrap();
        assert_eq!(result, text.as_bytes());
    }
}
