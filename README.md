# FON — Fast Object Notation

[![CI](https://github.com/FastObjectNotation/FON.rust/actions/workflows/ci.yml/badge.svg)](https://github.com/FastObjectNotation/FON.rust/actions/workflows/ci.yml)

A fast, human-readable, line-oriented serialization format — a compact
alternative to JSON for record-style data; each line is one record; values are
typed and can nest.

## Features

- **Compact, readable wire format** — `key=type:value` pairs, one record per line.
- **Typed values** — numbers, bool, strings, binary blobs, nested objects, and
  arrays of any of them.
- **Nested objects and arrays of objects**, with a configurable maximum depth.
- **Parallel** dump serialization and deserialization via [Rayon](https://crates.io/crates/rayon).
- **Byte-oriented parsing** — reads straight from `&[u8]`, tolerates a UTF-8 BOM.
- **Editable in memory** — add, replace and remove records and fields, then save.
- **Indexed file access** — scan line offsets once and load individual records on demand.
- **Single-dump queries** — select fields, filter shapes and edit matching records.
- **Z85 encoding** for raw blobs (5 ASCII characters per 4 bytes).

## Format

Each line is one record: a comma-separated list of `key=type:value` pairs. A
`.fon` file is a sequence of records, indexed by line number (0-based). An empty
line is an empty record. A line ends with `\n`, `\r\n` or `\r`; the last line
needs no terminator.

```
name=s:"John",age=i:30,balance=d:1234.56
scores=i:[95,87,92],tags=s:["admin","user"]
user=o:{id=i:42,name=s:"Bob",addr=o:{city=s:"NY",zip=i:10001}}
items=o:[{id=i:1,qty=i:5},{id=i:2,qty=i:3}]
blob=r:"?MsJX"
```

### Type codes

| Code | Rust type       | Example                       |
|------|-----------------|-------------------------------|
| `e`  | `u8`            | `count=e:255`                 |
| `t`  | `i16`           | `year=t:2024`                 |
| `i`  | `i32`           | `id=i:42`                     |
| `u`  | `u32`           | `flags=u:12345`               |
| `l`  | `i64`           | `ts=l:1700000000`             |
| `g`  | `u64`           | `big=g:18446744073709551615`  |
| `f`  | `f32`           | `ratio=f:3.14`                |
| `d`  | `f64`           | `pi=d:3.141592653589793`      |
| `s`  | `String`        | `name=s:"Hello"`              |
| `b`  | `bool`          | `active=b:1`                  |
| `r`  | `RawData` (Z85) | `data=r:"?MsJX"`              |
| `o`  | `FonCollection` | `user=o:{id=i:1}`             |

Every primitive and string type also has an array form (`xs=i:[1,2,3]`). `r`
has no array form. `o` supports both nested objects (`{...}`) and arrays of
objects (`[{...},{...}]`). Bool is written as `0` or `1`; floats may be `nan`,
`inf` and `-inf`.

Strings are double-quoted and may contain any character, including U+0000. The
escapes `\n \r \t \b \f \" \\` are used, and every other character below U+0020
is written as `\uXXXX` (for example `\u0000` or `\u001B`). Parsing decodes
`\uXXXX` as well and rejects any other escape. Keys are not escaped; see
[Editing records](#editing-records).

Parsing is strict. Text that does not follow the format is an error, never a
guess:

- An integer must be the whole value: `12abc`, a lone sign and an out-of-range
  number are errors. A float that overflows (`1e400`) is an error.
- A bool is exactly `0` or `1`.
- Pairs and array items are separated by exactly one comma, with no comma after
  the last one and no spaces around separators (whitespace is part of a key or
  a value).
- A key may appear only once in a record.
- A UTF-8 byte order mark is skipped at the very start of the input only.

## Install

```bash
cargo add FastObjectNotation
```

The crate is published as `FastObjectNotation` and imported as `fon`.

## Usage

### A single record

```rust
use fon::types::{FonCollection, FonValue};
use fon::{serialize_to_string, deserialize_line, DeserializeOptions};

let mut record = FonCollection::new();
record.add("id", FonValue::Int(42));
record.add("name", FonValue::String("Test Item".into()));
record.add("price", FonValue::Double(99.99));
record.add("tags", FonValue::StringArray(vec!["sale".into(), "new".into()]));

let line = serialize_to_string(&record);
// id=i:42,name=s:"Test Item",price=d:99.99,tags=s:["sale","new"]

let parsed = deserialize_line(line.as_bytes(), &DeserializeOptions::default()).unwrap();
assert!(matches!(parsed.get("id"), Some(FonValue::Int(42))));
```

### Many records

```rust
use std::path::Path;
use fon::types::{FonCollection, FonDump, FonValue};
use fon::{serialize_to_file, deserialize_from_file, DeserializeOptions};

let mut dump = FonDump::new();
for id in 0..1000u64 {
    let mut r = FonCollection::new();
    r.add("id", FonValue::ULong(id));
    r.add("text", FonValue::String(format!("row {id}")));
    dump.add(id, r);
}

// threads = 0 uses all cores (see "Binary data and parse options").
serialize_to_file(&dump, Path::new("data.fon"), 0).unwrap();

let loaded = deserialize_from_file(Path::new("data.fon"), 0, &DeserializeOptions::default()).unwrap();
for (id, record) in loaded.iter() {
    if let Some(FonValue::String(text)) = record.get("text") {
        println!("{id}: {text}");
    }
}
```

### Nested objects and arrays of objects

```rust
use fon::serialize_to_string;
use fon::types::{FonCollection, FonValue};

let mut addr = FonCollection::new();
addr.add("city", FonValue::String("NY".into()));
addr.add("zip", FonValue::Int(10001));

let mut user = FonCollection::new();
user.add("id", FonValue::Int(42));
user.add("addr", FonValue::Object(Box::new(addr)));

let mut first = FonCollection::new();
first.add("qty", FonValue::Int(5));
let mut second = FonCollection::new();
second.add("qty", FonValue::Int(3));
user.add("items", FonValue::ObjectArray(vec![Box::new(first), Box::new(second)]));

println!("{}", serialize_to_string(&user));
// id=i:42,addr=o:{city=s:"NY",zip=i:10001},items=o:[{qty=i:5},{qty=i:3}]
```

### Editing records

A record is a `FonCollection`; a dump is a `FonDump` (id to record). Both can
be changed in place.

Collection methods:

- `add_field(key, value)` appends a field. It returns an error if the key
  already exists or contains a reserved character.
- `set(key, value)` overwrites an existing field, and the type may change. It
  returns an error if the key is absent.
- `remove_field(key)` removes a field and returns `true` if it existed.
- `add(key, value)` appends a field without checking the key. Prefer
  `add_field` for keys that did not come from your own code.

Keys are written without escaping, so a key may not contain `=`, `"`, `{`, `}`,
`[`, `]`, CR or LF, and may not start with `,`. `fon::types::validate_key`
performs this check; `add_field` and the parser apply it.

Dump methods:

- `add(id, record)` stores a record under `id`. A record already at that id is
  replaced.
- `replace(id, record)` replaces the record at `id`. It returns an error if
  `id` has no record.
- `remove(id)` returns `true` if a record was removed.
- `remove_many(&ids)` removes several records and returns how many existed.
  Absent and duplicate ids are not counted.
- `get_mut(id)` edits a record in place.

Ids are stable in memory: removing a record never changes the ids of the
others. Saving writes the remaining records in ascending id order with no gaps,
so the ids are renumbered from 0 when the file is loaded again. A removed id
keeps a small placeholder until the dump is dropped, so a long-lived dump that
keeps adding new ids and removing old ones grows; save and reload it to compact.

`FonCollection`, `FonValue` and `RawData` implement `Clone`, which makes a deep
copy. `FonDump` does not implement `Clone`.

```rust
use fon::types::{validate_key, FonCollection, FonDump, FonValue};

let mut record = FonCollection::new();
record.add_field("qty", FonValue::Int(1)).unwrap();
assert!(record.add_field("qty", FonValue::Int(2)).is_err()); // already exists
record.set("qty", FonValue::Int(5)).unwrap();
assert!(record.set("missing", FonValue::Int(0)).is_err());   // not a field yet
assert!(validate_key("a=b").is_err());                        // reserved character
let copy = record.clone();                                    // deep copy

let mut dump = FonDump::new();
for id in 0..4u64 {
    let mut r = FonCollection::new();
    r.add("n", FonValue::Int(id as i32));
    dump.add(id, r);
}
assert!(dump.remove(1));                        // true: record 1 existed
assert_eq!(dump.remove_many(&[0, 0, 7, 2]), 2); // 0 and 2 removed; duplicate 0 and absent 7 not counted

let mut r = FonCollection::new();
r.add("n", FonValue::Int(30));
dump.replace(3, r).unwrap();                    // errors if id 3 had no record
```

### Opening large drawings

`deserialize_from_file` returns the complete, editable dump. For large files it
overlaps reading with parallel parsing in the same worker budget. It keeps two
input buffers of about 8 MiB each, growing them for long records. The resulting
records still occupy memory. Leave `unpack_raw` off to defer Z85 decoding.

Use `IndexedFile` for a read-only preview or direct access to selected records.

```rust
use std::path::Path;

use fon::{DeserializeOptions, FonCollection, IndexedFile};


let mut canvas: IndexedFile = IndexedFile::open(Path::new("canvas.fon"), &DeserializeOptions::default())?;
let first: Option<FonCollection> = canvas.get(0)?;
```

Opening the index scans the file once and keeps one `u64` byte offset per record
plus an end marker. The offset table stays in memory. There is no sidecar file.
`get` reads and validates the requested line, including any embedded assets, and
returns an independent record. An absent ID returns `Ok(None)`. Errors in other
rows are deferred until those rows are read. Keep the file unchanged while it is
open and reopen the index after a save, checkout or merge.

### Choosing which records to load

Index a field that identifies a group of records, such as a drawing's
`canvasId`. The library treats the field like any other scalar key.
The application decides what to load and when.

```rust
use std::io::Cursor;

use fon::{DeserializeOptions, FonCollection, IndexedFile};


let source: &[u8] = b"canvasId=i:1,x=i:10\ncanvasId=i:37,x=i:100\ncanvasId=i:37,x=i:200\n";
let opts: DeserializeOptions = DeserializeOptions::default();
let mut drawing: IndexedFile<Cursor<&[u8]>> =
    IndexedFile::from_reader(Cursor::new(source), &["canvasId"], &opts)?;

let shapes: Vec<(u64, FonCollection)> = drawing.select("SELECT * WHERE canvasId = 37", 0)?;
assert_eq!(shapes.len(), 2);
assert_eq!(shapes[0].0, 1);
```

- Pass any `Read + Seek` source, including a borrowed reader, or use
  `IndexedFile::open_with_indexes(path, &["canvasId", "layer"], &opts)`.
  The initial scan reads all bytes once and collects only the requested
  scalar keys and row offsets. Each indexed scalar adds one ID per match
  and storage for the distinct keys. No cache or sidecar is written.
- For best locality, put the group key before large payloads and store
  records from each group together. This lets the scanner discard large
  continuations after finding the keys. A key after a long payload may
  require buffering the entire line during indexing.
- Equality and `IN` on indexed top-level fields narrow the candidate IDs.
  Consecutive candidate rows share bounded reads. An unindexed filter can
  scan every record. A query reads whole candidate lines but parses only
  the required values. Unrequested images are not decoded. Use a full
  parse when every value must be validated.
- `IndexedFile::select` returns owned pairs of original ID and projection
  in query order. Missing fields are omitted. A path like `meta.x` becomes
  a literal key named `meta.x` in the projection. Use `SELECT *` for the
  original structure. The result holds all matches in memory, and sorting
  can materialize all matches before a limit is applied.
- For direct access without a query string, use
  `drawing.index().lookup("canvasId", &FonValue::Int(37))` to borrow
  matching IDs and `drawing.index().byte_range(id)` for the source range.
  `drawing.get(id)` reads a single record.
- `drawing.into_parts()` returns the reader and the in-memory `RecordIndex`.
  `IndexedFile::from_index(reader, index, &opts)` reuses it without scanning.
  It checks length only. The caller must guarantee identical content, including
  line endings, or rebuild the index.
- `drawing.create_index("layer")` and `drawing.execute("CREATE INDEX ON layer")`
  add an index with another scan. Give all known keys at open time to avoid
  extra passes. The source remains read-only. Use an owned `FonDump` for edits.

### Single-dump queries

```rust
use fon::{deserialize_dump_from_bytes, DeserializeOptions, FonDump, FonValue, Selection};


let text: &[u8] = b"kind=s:\"path\",width=f:20,visible=b:1\nkind=s:\"guide\",visible=b:0\n";
let mut drawing: FonDump = deserialize_dump_from_bytes(text, 0, &DeserializeOptions::default())?;
let paths: Selection<'_> = drawing.select(
    "SELECT width WHERE kind = 'path' AND visible = true LIMIT 100",
    0
)?;
assert_eq!(paths.ids(), &[0]);
assert_eq!(paths.rows().next().unwrap().get("width"), Some(&FonValue::Float(20.0)));

drawing.execute("UPDATE SET width = width * 1.5 WHERE kind = 'path'", 0)?;
drawing.execute("DELETE WHERE kind = 'guide' AND visible = false", 0)?;
```

```text
SELECT (* | field [, field ...]) [FROM dump] [WHERE condition] [ORDER BY field [ASC | DESC]] [LIMIT n]
UPDATE [dump] SET assignment [, assignment ...] WHERE condition [LIMIT n]
assignment = field = literal | field = field (+ | - | * | /) number
DELETE [FROM dump] WHERE condition [LIMIT n]
```

```sql
SELECT x, width WHERE kind IN ('path', 'circle') AND width BETWEEN 5 AND 40 ORDER BY z DESC LIMIT 100
SELECT name WHERE EXISTS(image)
UPDATE SET x = x + 10, y = y - 5 WHERE layer = 3
```

- Keywords ignore case. Field names are case-sensitive and use letters, digits
  and underscores, starting with a letter or underscore. Use paths like
  `bounds.x` in projections and filters. A trailing semicolon is optional.
- Compare a field with a literal using `=`, `!=`, `<>`, `<`, `<=`, `>` or `>=`.
  `IN` accepts a nonempty list of literals. `BETWEEN` includes both boundaries.
  `EXISTS(path)` checks the presence of any value. `AND` binds before `OR`.
  Parentheses can nest up to 32 levels.
- Literals include integers, finite decimal or exponential numbers, `true`,
  `false`, single-quoted strings with doubled quotes (`'Bob''s path'`) and
  double-quoted FON strings. Numeric widths can differ. Integer comparisons
  preserve all 64 bits. Missing fields, incompatible types, NaN and non-scalar
  fields never satisfy a comparison, including `!=`.
- Matches follow ascending record ID unless ordered by a field. `ORDER BY`
  uses ascending order by default, with record ID breaking ties. Booleans,
  numbers and strings sort in that order for ascending queries. Missing,
  non-scalar and NaN values always sort last. `LIMIT` applies after ordering.
  `rows()` borrows the stored values, including images and arrays. Missing
  projected values appear as `None` in `row.fields()`. Use `row.to_collection()`
  for an independent record with the same keys as an indexed projection.
  It omits missing fields and keeps each requested path once. Use `into_ids()` to
  release the dump borrow before editing. A record's ID is separate from
  any field named `id`.
- To reuse a query, call `Select::parse(text)?` and then `query.run(&drawing, 0)`
  for an in-memory dump or `file.run_select(&query, 0)?` for an indexed source.
  `query.matches(&record)` evaluates just the predicate on one record, including
  records loaded with `IndexedFile`. Large, unrestricted scans run in parallel.
  A positive second argument limits worker threads.
- Edits require `WHERE` and return the matched count. Assignments target
  distinct existing top-level scalars and keep their types. Each expression
  uses its own original field value. Integer arithmetic requires
  integer operands and divides toward zero. A missing target, incompatible type,
  overflow, non-finite result or division by zero aborts the whole edit.
  Call `serialize_to_file` separately to save.

### Git and drawings

Keep independently editable shapes and assets on separate lines. Store stable
object IDs in fields, since line numbers can change after a merge. Use
`RawData` for binary images and avoid NUL bytes in keys. Add this rule to
the drawing repository's `.gitattributes` to request text diffs, LF endings
and Git's normal line-based merge driver.

```gitattributes
*.fon text eol=lf diff merge=text
```

Changes to the same line can conflict. Even a one-pixel image change can
replace a long Z85 line. Keep each shared asset in its own record and
reference it from shapes by a stable field.

### Binary data and parse options

```rust
use fon::serialize_to_string;
use fon::types::{FonCollection, FonValue};
use fon::{deserialize_line, DeserializeOptions, RawData};

let mut record = FonCollection::new();
record.add("blob", FonValue::Raw(Box::new(RawData::from_bytes(vec![0xDE, 0xAD, 0xBE, 0xEF]))));
let line = serialize_to_string(&record);
// blob=r:"?MsJX"

// Defaults: max_depth = 64, unpack_raw = false.
// `max_depth` bounds {}/[] nesting (too deep -> FonError::Parse). Values above
// fon::MAX_NESTING_DEPTH (128) are treated as 128.
// `unpack_raw: false` keeps a blob as Z85 text (RawData::encoded());
// `unpack_raw: true` decodes it to bytes during parsing (RawData::data()).
let opts = DeserializeOptions { max_depth: 32, unpack_raw: true };
let parsed = deserialize_line(line.as_bytes(), &opts).unwrap();
```

A record built through the API can nest deeper than the parser accepts. Such a
record is written without complaint but cannot be read back, and a tree
thousands of levels deep can exhaust the stack when it is written, cloned or
dropped.

The `threads` argument of the serialize and deserialize functions: `0` or a
negative value uses all cores. A value greater than `0` caps the worker threads
for that call; it is never more than the number of cores the machine has.

## API

The value and collection types are in `fon::types` and are also re-exported
from the crate root.

Collection (`FonCollection`):

| Item | Purpose |
|------|---------|
| `FonCollection::new()` | An empty record. |
| `add(key, value)` | Append a field without checking the key. |
| `add_field(key, value) -> Result<(), FonError>` | Append a field; rejects an existing key or a reserved character. |
| `set(key, value) -> Result<(), FonError>` | Overwrite an existing field; error if absent. |
| `get(key) -> Option<&FonValue>` | Read a field. |
| `get_mut(key) -> Option<&mut FonValue>` | Edit a field in place. |
| `remove_field(key) -> bool` | Remove a field. |
| `len()`, `is_empty()` | Number of fields. |
| `iter()` | `(&Arc<str>, &FonValue)` pairs in insertion order. |

Dump (`FonDump`):

| Item | Purpose |
|------|---------|
| `FonDump::new()`, `with_capacity(n)` | An empty dump. |
| `from_records(Vec<FonCollection>)` | A dump with records at ids `0..n`. |
| `add(id, record)` | Store a record; replaces one already at `id`. |
| `replace(id, record) -> Result<(), FonError>` | Replace an existing record; error if absent. |
| `get(id) -> Option<&FonCollection>` | Read a record. |
| `get_mut(id) -> Option<&mut FonCollection>` | Edit a record in place. |
| `remove(id) -> bool` | Remove one record. |
| `remove_many(&[u64]) -> usize` | Remove several records; returns how many existed. |
| `select(text, threads)` | Return the IDs and borrowed columns of matching records. |
| `execute(text, threads)` | Update or remove matches, returning the affected count. |
| `len()`, `is_empty()` | Number of records. |
| `iter()` | `(u64, &FonCollection)` pairs; order is not guaranteed. |

Functions:

| Function | Purpose |
|----------|---------|
| `serialize_to_string(&FonCollection) -> String` | One record to a line. |
| `serialize_dump_to_string(&FonDump, threads) -> String` | A whole dump to text, one line per record. |
| `serialize_dump_lines(&FonDump, threads) -> Vec<String>` | A dump as one string per record, in ascending id order. |
| `serialize_to_file(&FonDump, &Path, threads) -> Result<(), FonError>` | A dump to a `.fon` file. |
| `deserialize_line(&[u8], &DeserializeOptions) -> Result<FonCollection, FonError>` | Parse one record. |
| `deserialize_dump_from_bytes(&[u8], threads, &DeserializeOptions) -> Result<FonDump, FonError>` | Parse a buffer of records. |
| `deserialize_from_file(&Path, threads, &DeserializeOptions) -> Result<FonDump, FonError>` | Parse a `.fon` file. |
| `fon::types::validate_key(&str) -> Result<(), FonError>` | Check a key for reserved characters. |

Other public types: `FonValue` (the value enum; `type_char()` returns its
code), `RawData` (`from_bytes`, `from_encoded`, `data`, `encoded`, `pack`,
`unpack`), `DeserializeOptions` (`max_depth`, `unpack_raw`), and `FonError`
with the variants `Parse`, `Write`, `InvalidArgument` and `Io` (a file that
could not be read), each carrying a message. A parse error from a dump starts
with the line number, for example `line 12: Failed to parse number: 'x'`.

## Build and test

```bash
cargo build --release
cargo clippy --all-targets -- -D warnings
cargo test
```

For warm-cache measurements, run `cargo run --release --example canvas -- 128 5`
for vector and mixed files, or append `layers` after the arguments to interleave
shapes and image records. The two numbers set the approximate size in MiB and
sample count. The benchmark reports median full open, index plus first record,
and in-memory selection times separately.

Run `cargo run --release --example first_canvas -- 20 5` to measure building
an index and selecting one of 50 groups from a caller-owned memory buffer.
The arguments set MiB per group and sample count. This example does no file I/O.
