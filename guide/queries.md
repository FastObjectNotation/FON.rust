# Queries and indexed reads in Rust

## Full and indexed reads

`deserialize_from_file` returns the complete, editable dump. For large files it
overlaps reading with parallel parsing in the same worker budget. It keeps two
input buffers of about 8 MiB each, growing them for long records. The resulting
records still occupy memory. Leave `unpack_raw` off to defer Z85 decoding.

Use `IndexedFile` for a read-only preview or direct access to selected records.

```rust
use std::path::Path;

use fon::{DeserializeOptions, FonCollection, IndexedFile};


let mut records: IndexedFile = IndexedFile::open(Path::new("records.fon"), &DeserializeOptions::default())?;
let first: Option<FonCollection> = records.get(0)?;
```

Opening the index scans the file once and keeps one `u64` byte offset per record
plus an end marker. The offset table stays in memory. There is no sidecar file.
`get` reads and validates the requested line, including any binary fields, and
returns an independent record. An absent ID returns `Ok(None)`. Errors in other
rows are deferred until those rows are read. Keep the file unchanged while it is
open and reopen the index after a save, checkout or merge.

## Choosing which records to load

Index a top-level scalar that identifies a group of records. Here, `groupId` is an ordinary integer field supplied by the application.

```rust
use std::io::Cursor;

use fon::{DeserializeOptions, FonCollection, IndexedFile};


let source: &[u8] = b"groupId=i:1,score=i:10\ngroupId=i:37,score=i:100\ngroupId=i:37,score=i:200\n";
let opts: DeserializeOptions = DeserializeOptions::default();
let mut records: IndexedFile<Cursor<&[u8]>> =
    IndexedFile::from_reader(Cursor::new(source), &["groupId"], &opts)?;

let matches: Vec<(u64, FonCollection)> = records.select("SELECT * WHERE groupId = 37", 0)?;
assert_eq!(matches.len(), 2);
assert_eq!(matches[0].0, 1);
```

- Pass any `Read + Seek` source, including a borrowed reader, or use
  `IndexedFile::open_with_indexes(path, &["groupId", "category"], &opts)`.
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
  the required values. Unrequested binary values are not decoded. Use a full
  parse when every value must be validated.
- `IndexedFile::select` returns owned pairs of original ID and projection
  in query order. Missing fields are omitted. A path like `meta.score` becomes
  a literal key named `meta.score` in the projection. Use `SELECT *` for the
  original structure. The result holds all matches in memory, and sorting
  can materialize all matches before a limit is applied.
- For direct access without a query string, use
  `records.index().lookup("groupId", &FonValue::Int(37))` to borrow
  matching IDs and `records.index().byte_range(id)` for the source range.
  `records.get(id)` reads a single record.
- `records.into_parts()` returns the reader and the in-memory `RecordIndex`.
  `IndexedFile::from_index(reader, index, &opts)` checks the length and reads
  the source to compare an XXH3 checksum before reusing it. For an immutable
  snapshot already verified by the caller, `from_trusted_index` checks length
  only and avoids the content pass. Include the original line endings and BOM.
- `records.create_index("category")` and `records.execute("CREATE INDEX ON category")`
  add an index with another scan. Give all known keys at open time to avoid
  extra passes. The source remains read-only. Use an owned `FonDump` for edits.

## Defer individual fields

`LazyFile` scans one seekable source and stores the ranges of top-level values.
Returning true from the opening predicate leaves that value on the source.
Nested objects and arrays are loaded as a unit. A first scan still reads every
byte. The scanner uses a 1 MiB buffer and retains up to 64 KiB of a token for
immediate parsing. Larger eager values are read back by range.

```rust
use std::path::Path;

use fon::{DeserializeOptions, FonValue, LazyFile};


let opts: DeserializeOptions = DeserializeOptions { unpack_raw: true, ..Default::default() };
let mut file: LazyFile = LazyFile::open(Path::new("records.fon"), &opts, |field| {
    field.kind == b'r' || field.key.as_ref() == "history" || field.size() > 1_048_576
})?;
let first = file.loaded(0)?;
let count: usize = file.preload(|field| field.size() <= 65_536, 0)?;
let value: &FonValue = file.load(0, "payload")?;
file.unload(0, "payload")?;
file.set(0, "score", FonValue::Int(42))?;
file.save_new(Path::new("updated.fon"))?;
```

Use `fields(id)` for the original names, type codes and byte ranges. Sizes
include quotes and brackets, measured in encoded bytes. `get` performs no I/O
and reports `NotLoaded` for a deferred key. `loaded` exposes only resident
values. Load failures leave earlier successful batches usable. Unloading
rejects edited values. Schedule preload calls on the application's executor
and serialize access to the same document. The library creates no cache files.

Use `write_to` or `save_new` for a complete result. Untouched bytes, including
unknown deferred payload contents, pass through unchanged. Only existing
top-level values can be replaced. Keep the original immutable and discard
partial stream output on failure. The application publishes the new version.
File-backed reads check path metadata, length and the requested token checksum.
`verify` and saving check all source bytes, including skipped fields. XXH3
detects accidental changes and does not authenticate untrusted data. Syntax
and RAW decoding errors in deferred values can surface on first access.

## Single-dump queries

```rust
use fon::{deserialize_dump_from_bytes, DeserializeOptions, FonDump, FonValue, Selection};


let text: &[u8] = b"kind=s:\"book\",price=f:20,active=b:1\nkind=s:\"album\",active=b:0\n";
let mut records: FonDump = deserialize_dump_from_bytes(text, 0, &DeserializeOptions::default())?;
let products: Selection<'_> = records.select(
    "SELECT price WHERE kind = 'book' AND active = true LIMIT 100",
    0
)?;
assert_eq!(products.ids(), &[0]);
assert_eq!(products.rows().next().unwrap().get("price"), Some(&FonValue::Float(20.0)));

records.execute("UPDATE SET price = price * 1.5 WHERE kind = 'book'", 0)?;
records.execute("DELETE WHERE kind = 'album' AND active = false", 0)?;
```

```text
SELECT (* | field [, field ...]) [FROM dump] [WHERE condition] [ORDER BY field [ASC | DESC]] [LIMIT n]
UPDATE [dump] SET assignment [, assignment ...] WHERE condition [LIMIT n]
assignment = field = literal | field = field (+ | - | * | /) number
DELETE [FROM dump] WHERE condition [LIMIT n]
```

```sql
SELECT name, price WHERE kind IN ('book', 'album') AND price BETWEEN 5 AND 40 ORDER BY price DESC LIMIT 100
SELECT name WHERE EXISTS(data)
UPDATE SET stock = stock + 10, price = price - 5 WHERE groupId = 3
```

- Keywords ignore case. Field names are case-sensitive and use letters, digits
  and underscores, starting with a letter or underscore. Use paths like
  `meta.score` in projections and filters. A trailing semicolon is optional.
- Compare a field with a literal using `=`, `!=`, `<>`, `<`, `<=`, `>` or `>=`.
  `IN` accepts a nonempty list of literals. `BETWEEN` includes both boundaries.
  `EXISTS(path)` checks the presence of any value. `AND` binds before `OR`.
  Parentheses can nest up to 32 levels.
- Literals include integers, finite decimal or exponential numbers, `true`,
  `false`, single-quoted strings with doubled quotes (`'Bob''s book'`) and
  double-quoted FON strings. Numeric widths can differ. Integer comparisons
  preserve all 64 bits. Missing fields, incompatible types, NaN and non-scalar
  fields never satisfy a comparison, including `!=`.
- Matches follow ascending record ID unless ordered by a field. `ORDER BY`
  uses ascending order by default, with record ID breaking ties. Booleans,
  numbers and strings sort in that order for ascending queries. Missing,
  non-scalar and NaN values always sort last. `LIMIT` applies after ordering.
  `rows()` borrows the stored values, including binary values and arrays. Missing
  projected values appear as `None` in `row.fields()`. Use `row.to_collection()`
  for an independent record with the same keys as an indexed projection.
  It omits missing fields and keeps each requested path once. Use `into_ids()` to
  release the dump borrow before editing. A record's ID is separate from
  any field named `id`.
- To reuse a query, call `Select::parse(text)?` and then `query.run(&records, 0)`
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
