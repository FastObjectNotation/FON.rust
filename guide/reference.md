# FON reference for Rust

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
[Editing records](records.md#editing-records).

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
with general variants `Parse`, `Write`, `InvalidArgument` and `Io`, plus the
source and field errors below. Each carries a message. A dump parse error starts
with the line number, for example `line 12: Failed to parse number: 'x'`.

### Deferred fields

[`LazyFile` examples](queries.md#defer-individual-fields) cover file-backed
editing and staged loading. The format and the full-dump API are unchanged.

| Operation | Behavior |
| --- | --- |
| `LazyFile::open(path, &options, defer)` | Scans the entire file. A true predicate defers one top-level value. |
| `LazyFile::from_reader(reader, &options, defer)` | Accepts a caller-owned `Read + Seek` source. |
| `fields(id)` | Returns original names, type codes, array flags, byte ranges and edit flags. |
| `loaded(id)` / `get(id, key)` | Reads resident values without I/O. A deferred key returns `NotLoaded`. |
| `load(id, key)` / `unload(id, key)` | Reads a value by range or releases a clean value. |
| `preload(include, threads)` | Decodes selected outstanding fields in batches and returns the count loaded. |
| `set(id, key, value)` | Replaces an existing value without loading the old one. |
| `verify()` | Checks the entire source against the checksum recorded at open. |
| `write_to(&mut output)` / `save_new(path)` | Streams all records with edits. The path must be new. Discard partial output on failure. |

Keep the source immutable. A missing path reports `SourceUnavailable`, changed
source bytes report `SourceModified` and I/O failures report `ReadFailed`.
Invalid deferred values can report `DataCorrupted` when decoded. Enable
`unpack_raw` to validate Z85 during decoding. Large `RawData` clones share
storage until conversion. Arrays and objects load as whole fields.

`IndexedFile::from_index` verifies length and checksum before reusing a
detached index. A checksum mismatch reports `IndexInvalidated`. Use
`from_trusted_index` only for a snapshot already verified by the caller.

## Build and test

```bash
cargo build --release
cargo clippy --all-targets -- -D warnings
cargo test
```

See the [benchmark examples](../examples/README.md) for performance measurements.
