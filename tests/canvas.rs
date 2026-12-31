use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};

use fon::{
    deserialize_dump_from_bytes, deserialize_from_file, DeserializeOptions, FonDump, FonError, FonValue,
    IndexedFile
};


const MIB: usize = 1 << 20;
static NEXT: AtomicUsize = AtomicUsize::new(0);


struct Canvas(PathBuf);


impl Canvas {
    fn new(bytes: &[u8]) -> Self {
        let id: usize = NEXT.fetch_add(1, Ordering::Relaxed);
        let path: PathBuf = std::env::temp_dir().join(format!("fon-test-{}-{id}.fon", std::process::id()));
        fs::write(&path, bytes).unwrap();
        Self(path)
    }
}


impl Drop for Canvas {
    fn drop(&mut self) {
        fs::remove_file(&self.0).unwrap();
    }
}


#[test]
fn large_assets_cross_windows_without_splitting_crlf_or_stripping_later_boms() {
    let mut bytes: Vec<u8> = b"\xef\xbb\xbfid=i:1\nasset=r:\"".to_vec();
    bytes.resize(8 * MIB - 2, b'x');
    bytes.extend_from_slice(b"\"\r\n\xef\xbb\xbfid=i:2\r\n\nasset=r:\"");
    bytes.resize(26 * MIB, b'y');
    bytes.extend_from_slice(b"\"\rvisible=b:1");
    let file: Canvas = Canvas::new(&bytes);
    for workers in [1, 0] {
        let dump: FonDump = deserialize_from_file(&file.0, workers, &DeserializeOptions::default()).unwrap();
        assert_eq!(dump.len(), 6);
        assert_eq!(dump.get(0).unwrap().get("id"), Some(&FonValue::Int(1)));
        assert_eq!(dump.get(2).unwrap().get("\u{feff}id"), Some(&FonValue::Int(2)));
        assert!(dump.get(3).unwrap().is_empty());
        for id in [1, 4] {
            let Some(FonValue::Raw(raw)) = dump.get(id).unwrap().get("asset") else {
                panic!("expected packed image");
            };
            assert!(raw.encoded().len() > 7 * MIB);
        }
        assert_eq!(dump.get(5).unwrap().get("visible"), Some(&FonValue::Bool(true)));
    }
}


#[test]
fn errors_in_later_windows_have_absolute_line_numbers() {
    let mut bytes: Vec<u8> = b"\nname=s:\"".to_vec();
    bytes.resize(9 * MIB, b'x');
    bytes.extend_from_slice(b"\"\r\nname=s:\"");
    bytes.resize(18 * MIB, b'y');
    bytes.extend_from_slice(b"\"\r\n\rbad=i:abc\nbad=s:\"\xff\"");
    let file: Canvas = Canvas::new(&bytes);
    let error: FonError = deserialize_from_file(&file.0, 0, &DeserializeOptions::default()).unwrap_err();
    assert_eq!(error.to_string(), "line 5: Failed to parse number: 'abc'");
}


#[test]
fn matching_prefixes_do_not_hide_changes_in_shape_or_duplicate_keys() {
    let wide: String = (0..40).map(|i| format!("k{i}=i:{i},")).collect();
    let text: String = format!("{wide}x=i:0\n{wide}x=s:\"changed\"\nk0=d:0.5,k2=i:5\n\nk=i:1");
    let opts: DeserializeOptions = DeserializeOptions::default();
    let dump: FonDump = deserialize_dump_from_bytes(text.as_bytes(), 1, &opts).unwrap();
    assert_eq!(dump.get(1).unwrap().get("x"), Some(&FonValue::String("changed".into())));
    assert_eq!(dump.get(2).unwrap().get("k2"), Some(&FonValue::Int(5)));
    assert!(dump.get(3).unwrap().is_empty());
    assert_eq!(dump.get(4).unwrap().get("k"), Some(&FonValue::Int(1)));
    for ending in ["k0=i:0,k0=i:1".to_string(), format!("{wide}k1=i:0")] {
        let invalid: String = format!("{wide}x=i:0\n{ending}");
        let error: FonError = deserialize_dump_from_bytes(invalid.as_bytes(), 1, &opts).unwrap_err();
        assert!(error.to_string().contains("Duplicate key"));
    }
}


#[test]
fn index_agrees_with_eager_reader_for_every_line_ending_and_bom() {
    let opts: DeserializeOptions = DeserializeOptions::default();
    for input in [
        "", "\u{feff}", "\n", "\r\n\r\n", "\u{feff}\r", "\na=i:1\r\n\u{feff}b=i:2\r\n\nend=b:1"
    ] {
        let file: Canvas = Canvas::new(input.as_bytes());
        let mut index: IndexedFile = IndexedFile::open(&file.0, &opts).unwrap();
        let eager: FonDump = deserialize_dump_from_bytes(input.as_bytes(), 0, &opts).unwrap();
        assert_eq!(index.len(), eager.len());
        assert_eq!(index.is_empty(), eager.is_empty());
        for id in (0..eager.len() as u64).rev() {
            assert_eq!(index.get(id).unwrap().as_ref(), eager.get(id));
        }
        assert!(index.get(index.len() as u64).unwrap().is_none());
        assert!(index.get(u64::MAX).unwrap().is_none());
    }
}


#[test]
fn index_reads_only_requested_records_and_defers_errors() {
    let mut bytes: Vec<u8> = b"pixels=r:\"".to_vec();
    bytes.resize(8 * MIB - 2, b'x');
    bytes.extend_from_slice(b"\"\r\ninvalid=s:\"\xff\"\r\n\nn=o:{x=i:0}\nend=b:1");
    let file: Canvas = Canvas::new(&bytes);
    let opts: DeserializeOptions = DeserializeOptions { max_depth: 0, unpack_raw: true };
    let mut index: IndexedFile = IndexedFile::open(&file.0, &opts).unwrap();
    assert_eq!(index.len(), 5);
    assert_eq!(index.get(4).unwrap().unwrap().get("end"), Some(&FonValue::Bool(true)));
    assert!(index.get(1).unwrap_err().to_string().starts_with("line 2: Invalid UTF-8"));
    assert!(index.get(2).unwrap().unwrap().is_empty());
    assert!(index.get(3).unwrap_err().to_string().starts_with("line 4: Maximum"));
    assert!(index.get(0).unwrap_err().to_string().starts_with("line 1: Invalid Z85"));
}
