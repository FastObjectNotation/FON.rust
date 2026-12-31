# Records in Rust

## A single record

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

## Many records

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

## Nested objects and arrays of objects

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

## Editing records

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

## Binary data and parse options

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

## Using FON with Git

Keep independently editable records on separate lines. Store stable IDs in fields because line numbers can change after a merge. Encode binary data as `RawData` and avoid NUL bytes in keys. To use line-based merges, add this rule to `.gitattributes`.

```gitattributes
*.fon text eol=lf diff merge=text
```

Edits to the same line can conflict. If several records share a large binary value, store it once in a separate record and reference its ID.
