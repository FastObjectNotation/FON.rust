use std::io::{self, Cursor, Read, Seek, SeekFrom};
use std::ops::Range;

use fon::{
    deserialize_dump_from_bytes, DeserializeOptions, FonCollection, FonDump, FonError, FonValue, IndexedFile,
    RecordIndex, Selection
};


#[derive(Default)]
struct Measured {
    cursor: Cursor<Vec<u8>>,
    reads: Vec<Range<u64>>,
    max_read: Option<usize>,
}


impl Read for Measured {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        let start: u64 = self.cursor.position();
        let length: usize = self.max_read.unwrap_or(bytes.len()).min(bytes.len());
        let size: usize = self.cursor.read(&mut bytes[..length])?;
        if size > 0 {
            self.reads.push(start..start + size as u64);
        }
        Ok(size)
    }
}


impl Seek for Measured {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        self.cursor.seek(pos)
    }
}


#[test]
fn owned_dump_projections_match_indexed_rows_and_round_trip() {
    let opts: DeserializeOptions = DeserializeOptions::default();
    let data: &[u8] = b"x=i:1,meta=o:{z=i:4}\nx=i:2";
    let dump: FonDump = deserialize_dump_from_bytes(data, 1, &opts).unwrap();
    let mut file: IndexedFile<Cursor<&[u8]>> = IndexedFile::from_reader(Cursor::new(data), &[], &opts).unwrap();
    for sql in ["SELECT x, meta.z, x, missing, meta.z", "SELECT *", "SELECT meta, meta.z"] {
        let selection: Selection<'_> = dump.select(sql, 1).unwrap();
        let owned: Vec<(u64, FonCollection)> = selection.rows()
            .map(|row| (row.id, row.to_collection())).collect();
        assert_eq!(owned, file.select(sql, 1).unwrap());
        for (id, row) in owned {
            let encoded: String = fon::serialize_to_string(&row);
            assert_eq!(row, fon::deserialize_line(encoded.as_bytes(), &opts).unwrap(), "row {id}");
        }
    }
}


#[test]
fn one_of_fifty_canvases_reads_only_matching_byte_ranges_after_indexing() {
    let opts: DeserializeOptions = DeserializeOptions::default();
    let mut source: String = String::new();
    for canvas in 0..50 {
        for x in 0..200 {
            source.push_str(&format!("canvasId=i:{canvas},x=i:{x},visible=b:1\n"));
        }
    }
    let reader: Measured = Measured {
        cursor: Cursor::new(source.into_bytes()),
        ..Measured::default()
    };
    let indexed: IndexedFile<Measured> = IndexedFile::from_reader(reader, &["canvasId"], &opts).unwrap();
    let (mut reader, index): (Measured, RecordIndex) = indexed.into_parts();
    let ids: &[u64] = index.lookup("canvasId", &FonValue::Long(37)).unwrap();
    assert_eq!(ids, (7400..7600).collect::<Vec<u64>>());
    let expected: Range<u64> = index.byte_range(7400).unwrap().start..index.byte_range(7599).unwrap().end;
    assert!(index.byte_range(u64::MAX).is_none());
    reader.reads.clear();
    let mut selected: IndexedFile<Measured> = IndexedFile::from_trusted_index(reader, index, &opts).unwrap();
    let rows: Vec<(u64, FonCollection)> = selected.select("SELECT * WHERE canvasId = 37", 0).unwrap();
    assert_eq!(rows.len(), 200);
    assert_eq!(rows[0].0, 7400);
    assert_eq!(rows[199].1.get("x"), Some(&FonValue::Int(199)));
    assert!(selected.select("SELECT * WHERE canvasId = 51", 1).unwrap().is_empty());
    assert_eq!(selected.into_parts().0.reads, [expected]);
}


#[test]
fn predicates_and_projections_skip_unrequested_assets_even_with_eager_unpack() {
    let opts: DeserializeOptions = DeserializeOptions { unpack_raw: true, ..DeserializeOptions::default() };
    let mut text: String = "\u{feff}image=r:\"".into();
    text.push_str(&"x".repeat(9 * 1024 * 1024));
    text.push_str("\",canvasId=i:1,x=i:3\r\ncanvasId=i:2,x=i:4,image=r:\"bad\"\r\n\n");
    let mut file: IndexedFile<Cursor<String>> =
        IndexedFile::from_reader(Cursor::new(text), &["canvasId"], &opts).unwrap();
    assert_eq!(file.len(), 3);
    let rows: Vec<(u64, FonCollection)> =
        file.select("SELECT x WHERE canvasId IN (1, 2) AND EXISTS(image)", 0).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].1.len(), 1);
    assert_eq!(rows[0].1.get("x"), Some(&FonValue::Int(3)));
    assert!(file.select("SELECT image WHERE canvasId=2", 1).is_err());
    assert!(file.select("SELECT * WHERE canvasId=2", 1).is_err());
    assert!(file.select("SELECT * WHERE canvasId=2 LIMIT 0", 1).unwrap().is_empty());
}


#[test]
fn direct_queries_and_eager_queries_agree_with_or_nested_paths_and_mixed_types() {
    let data: &str = concat!(
        "\u{feff}canvas=i:1,kind=s:\"abc\",pos=o:{x=i:3},z=d:3.0\r",
        "pos=o:{x=i:4},canvas=l:2,kind=s:\"a\\\"b\",z=i:0\r\n",
        "a=s:[\"a,b\",\"x\"],canvas=d:1.0,kind=s:\"a\\\"b\",z=l:-2\n",
        "\ncanvas=g:18446744073709551615,kind=s:\"abc\",z=d:1.5\n",
        "canvas=i:4,kind=s:\"other\",pos=o:{x=i:5}"
    );
    let opts: DeserializeOptions = DeserializeOptions::default();
    let dump: FonDump = deserialize_dump_from_bytes(data.as_bytes(), 0, &opts).unwrap();
    let mut file: IndexedFile<Cursor<&str>> =
        IndexedFile::from_reader(Cursor::new(data), &["canvas", "kind"], &opts).unwrap();
    for sql in [
        "SELECT * WHERE canvas=1",
        "SELECT * WHERE canvas=1.0 OR pos.x = 5",
        "SELECT * WHERE kind='a\"b' ORDER BY z DESC LIMIT 1",
        "SELECT * WHERE canvas=18446744073709551615",
        "SELECT * WHERE canvas IN (2,1,1) AND kind='a\"b'",
        "SELECT * WHERE canvas BETWEEN 1 AND 3 ORDER BY z",
        "SELECT * WHERE EXISTS(pos.x) ORDER BY pos.x DESC",
        "SELECT *",
    ] {
        let selected: Selection<'_> = dump.select(sql, 1).unwrap();
        let rows: Vec<(u64, FonCollection)> = file.select(sql, 2).unwrap();
        assert_eq!(rows.iter().map(|(id, _)| *id).collect::<Vec<u64>>(), selected.ids(), "{sql}");
        for (id, row) in rows {
            assert_eq!(Some(&row), dump.get(id), "{sql}");
        }
    }
    let rows: Vec<(u64, FonCollection)> = file.select("SELECT pos.x WHERE canvas=1 ORDER BY z", 0).unwrap();
    assert!(rows[0].1.is_empty());
    assert_eq!(rows[1].1.get("pos.x"), Some(&FonValue::Int(3)));
}


#[test]
fn a_reader_can_be_indexed_explicitly_without_files_or_mutation_commands() {
    let opts: DeserializeOptions = DeserializeOptions::default();
    let mut source: IndexedFile<Cursor<&str>> =
        IndexedFile::from_reader(Cursor::new("x=i:5\nx=i:1"), &[], &opts).unwrap();
    assert!(source.index().lookup("x", &FonValue::Int(5)).is_none());
    source.execute("CREATE INDEX ON x;").unwrap();
    assert_eq!(source.index().lookup("x", &FonValue::Int(5)), Some(&[0u64][..]));
    assert!(source.execute("DELETE WHERE x=5").is_err());
    assert!(source.execute("CREATE INDEX ON x; DELETE WHERE x=5").is_err());
    assert!(source.execute("CREATE INDEX ON pos.x").is_err());
    assert_eq!(source.select("SELECT x WHERE x=1", 1).unwrap()[0].0, 1);
    let (_, index) = source.into_parts();
    assert!(IndexedFile::from_index(Cursor::new("short"), index, &opts).is_err());
}


#[test]
fn split_numbers_and_crlf_do_not_create_partial_postings() {
    let text: &str = "\u{feff}id=g:18446744073709551615,group=s:\"a,b\",x=i:0\r\n\rid=i:123,group=s:\"x\"\nid=i:123,x=i:3";
    let opts: DeserializeOptions = DeserializeOptions::default();
    for size in 1..=text.len() {
        let reader: Measured = Measured {
            cursor: Cursor::new(text.as_bytes().to_vec()),
            max_read: Some(size),
            ..Measured::default()
        };
        let file: IndexedFile<Measured> = IndexedFile::from_reader(reader, &["id", "group"], &opts).unwrap();
        assert_eq!(file.len(), 4, "chunk size {size}");
        assert_eq!(file.index().lookup("id", &FonValue::ULong(u64::MAX)).unwrap(), &[0]);
        assert_eq!(file.index().lookup("id", &FonValue::UInt(123)).unwrap(), &[2, 3]);
        assert_eq!(file.index().lookup("group", &FonValue::String("a,b".into())).unwrap(), &[0]);
    }
}


#[test]
fn a_projection_does_not_decode_other_fields_in_the_same_object() {
    let text: &str = "canvas=i:1,meta=o:{x=i:3,pixels=r:\"bad\",y=i:2}";
    let opts: DeserializeOptions = DeserializeOptions { unpack_raw: true, ..DeserializeOptions::default() };
    let mut file: IndexedFile<Cursor<&str>> = IndexedFile::from_reader(Cursor::new(text), &["canvas"], &opts).unwrap();
    let rows: Vec<(u64, FonCollection)> = file.select("SELECT meta.x WHERE canvas=1 AND meta.y=2", 0).unwrap();
    assert_eq!(rows[0].1.get("meta.x"), Some(&FonValue::Int(3)));
    assert!(file.select("SELECT meta WHERE canvas=1", 0).is_err());
}


#[test]
fn parallel_ranges_keep_original_line_numbers_and_honor_limits_before_parsing() {
    let opts: DeserializeOptions = DeserializeOptions::default();
    let mut text: String = "canvas=i:0\r\n".repeat(900);
    text.push_str(&"canvas=i:1,x=i:1\r\n".repeat(950));
    text.push_str("canvas=i:1,x=i:bad\n");
    let mut file: IndexedFile<Cursor<String>> =
        IndexedFile::from_reader(Cursor::new(text), &["canvas"], &opts).unwrap();
    let sql: &str = "SELECT * WHERE canvas = 1 LIMIT 950";
    let rows: Vec<(u64, FonCollection)> = file.select(sql, 2).unwrap();
    assert_eq!(rows.len(), 950);
    assert_eq!(rows[0].0, 900);
    assert_eq!(rows[949].0, 1849);
    let error: FonError = file.select("SELECT * WHERE canvas = 1", 0).unwrap_err();
    assert!(error.to_string().starts_with("line 1851:"));
    let projected: Vec<(u64, FonCollection)> = file.select("SELECT canvas WHERE canvas = 1", 2).unwrap();
    assert_eq!(projected.len(), 951);
    assert_eq!(projected[950].0, 1850);
}
