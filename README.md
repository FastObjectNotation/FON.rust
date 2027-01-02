# FON for Rust

[![CI](https://github.com/FastObjectNotation/FON.rust/actions/workflows/ci.yml/badge.svg)](https://github.com/FastObjectNotation/FON.rust/actions/workflows/ci.yml)

Fast Object Notation (FON) is a text format for typed records. Each line is one record, and each
field uses `key=type:value`. A file can contain different kinds of records.

```text
id=i:42,name=s:"Ada",active=b:1
id=i:43,name=s:"Lin",active=b:0
```

Here `i` means a 32-bit integer, `s` a string, and `b` a boolean. FON also
supports other numeric types, nested records, arrays and binary data encoded
as Z85. Separate lines let Git merge edits to different records.

## Install

```sh
cargo add FastObjectNotation
```

The crate is imported as `fon`.

## Read and write a record

```rust
use fon::{deserialize_line, serialize_to_string, DeserializeOptions, FonCollection, FonError, FonValue};


fn main() -> Result<(), FonError> {
    let line: &[u8] = br#"id=i:42,name=s:"Ada",active=b:1"#;
    let mut record: FonCollection = deserialize_line(line, &DeserializeOptions::default())?;
    record.set("active", FonValue::Bool(false))?;
    println!("{}", serialize_to_string(&record));
    Ok(())
}
```

## Reading a file

- `deserialize_from_file` loads all records into an editable `FonDump` and can
  parse them in parallel.
- `IndexedFile` scans the source once and keeps offsets and optional field
  indexes in memory. Read individual records or select the fields you need.
  The library creates no index files.
- [`LazyFile`](https://github.com/FastObjectNotation/FON.rust/blob/master/guide/queries.md#defer-individual-fields)
  scans the file once and leaves selected fields on disk. Choose them by name,
  type or encoded size. Load values on demand, release them, or save edits
  while copying unchanged fields directly from the source.

## Documentation

- [Reading, writing and editing records](https://github.com/FastObjectNotation/FON.rust/blob/master/guide/records.md)
- [Queries and indexed reads](https://github.com/FastObjectNotation/FON.rust/blob/master/guide/queries.md)
- [Format, API and build instructions](https://github.com/FastObjectNotation/FON.rust/blob/master/guide/reference.md)
