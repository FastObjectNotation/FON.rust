// Included from the query module of each FON native binding.
// Handles are opaque, single-owner resources. Returned collections are independent snapshots.
use fon::{FieldInfo, LazyFile};
use std::path::Path;


type Lazy = LazyFile<Source>;


struct Rules<'a> {
    types: &'a [u8],
    keys: Vec<&'a str>,
    limit: Option<u64>,
}


impl<'a> Rules<'a> {
    fn parse(text: &'a str, limit: i64) -> Result<Self, Failure> {
        let mut parts = text.split('\n');
        let types: &[u8] = parts.next().unwrap_or_default().as_bytes();
        let keys: Vec<&str> = parts.collect();
        if limit < -1 || types.iter().any(|b| !b"etiulgfdbsro".contains(b))
            || keys.iter().any(|k| k.is_empty() || k.contains('\r')) {
            return Err(invalid("invalid lazy field rules"));
        }
        Ok(Self { types, keys, limit: u64::try_from(limit).ok() })
    }


    fn matches(&self, info: &FieldInfo) -> bool {
        self.types.contains(&info.kind) || self.keys.contains(&info.key.as_ref())
    }


    fn defer(&self, info: &FieldInfo) -> bool {
        self.matches(info) || self.limit.is_some_and(|n| info.size() > n)
    }


    fn preload(&self, info: &FieldInfo) -> bool {
        (self.types.is_empty() && self.keys.is_empty() || self.matches(info))
            && self.limit.is_none_or(|n| info.size() <= n)
    }
}


unsafe fn lazy_mut<'a>(handle: *mut c_void) -> Result<&'a mut Lazy, Failure> {
    handle.cast::<Lazy>().as_mut().ok_or_else(|| invalid("lazy file is null"))
}


#[no_mangle]
pub extern "C" fn fon_lazy_open(
    data: *const u8,
    len: i64,
    source_kind: i32,
    rules: *const u8,
    rules_len: i64,
    limit: i64,
    error: *mut FonError
) -> *mut c_void {
    let result: Result<*mut c_void, Failure> = unsafe {
        str_arg(rules, rules_len).and_then(|text| {
            let policy: Rules = Rules::parse(text, limit)?;
            let opts: DeserializeOptions = deserialize_options();
            let doc: Lazy = if source_kind == 1 {
                let path: &Path = Path::new(str_arg(data, len)?);
                Lazy::open_with(path, &opts, |f| policy.defer(f), |file| Box::new(file) as Source)?
            } else {
                let (reader, _) = source_arg(data, len, source_kind)?;
                Lazy::from_reader(reader, &opts, |f| policy.defer(f))?
            };
            Ok(owned(doc))
        })
    };
    unsafe { handle_or_report(error, result) }
}


#[no_mangle]
pub extern "C" fn fon_lazy_free(handle: *mut c_void) {
    unsafe { release::<Lazy>(handle) }
}


#[no_mangle]
pub extern "C" fn fon_lazy_size(handle: *mut c_void) -> i64 {
    unsafe { handle.cast::<Lazy>().as_ref().map_or(0, |doc| to_i64(doc.len())) }
}


fn describe(doc: &Lazy, id: u64) -> Result<FonCollection, Failure> {
    let mut metadata: FonCollection = FonCollection::new();
    let loaded: &FonCollection = doc.loaded(id)?;
    for field in doc.fields(id)? {
        let mut info: FonCollection = FonCollection::new();
        info.add("offset", FonValue::ULong(field.range.start));
        info.add("size", FonValue::ULong(field.size()));
        info.add("type", FonValue::String(char::from(field.kind).to_string()));
        info.add("array", FonValue::Bool(field.array));
        info.add("loaded", FonValue::Bool(loaded.get(&field.key).is_some()));
        info.add("dirty", FonValue::Bool(field.dirty));
        metadata.add(field.key.clone(), FonValue::Object(Box::new(info)));
    }
    Ok(metadata)
}


#[no_mangle]
pub extern "C" fn fon_lazy_get(
    handle: *mut c_void,
    id: u64,
    key: *const u8,
    len: i64,
    mode: i32,
    error: *mut FonError
) -> *mut c_void {
    let result: Result<*mut c_void, Failure> = unsafe {
        lazy_mut(handle).and_then(|doc| {
            let record: FonCollection = match mode {
                0 => doc.loaded(id)?.clone(),
                1 | 3 => {
                    let name: &str = str_arg(key, len)?;
                    let value: &FonValue = if mode == 1 {
                        doc.load(id, name)?
                    } else {
                        doc.get(id, name)?
                    };
                    let mut one: FonCollection = FonCollection::new();
                    one.add(name, value.clone());
                    one
                }
                2 => describe(doc, id)?,
                _ => return Err(invalid("invalid field read mode")),
            };
            Ok(owned(record))
        })
    };
    unsafe { handle_or_report(error, result) }
}


#[no_mangle]
pub extern "C" fn fon_lazy_update(
    handle: *mut c_void,
    id: u64,
    patch: *mut c_void,
    error: *mut FonError
) -> i32 {
    let result: Result<(), Failure> = unsafe {
        lazy_mut(handle).and_then(|doc| {
            let changes: &FonCollection = collection_ref(patch)?;
            let fields: &[FieldInfo] = doc.fields(id)?;
            for (key, _) in changes.iter() {
                if !fields.iter().any(|f| f.key == *key) {
                    return Err(invalid(format!("no field '{key}'")));
                }
            }
            for (key, value) in changes.iter() {
                doc.set(id, key, value.clone())?;
            }
            Ok(())
        })
    };
    unsafe { finish(error, result) }
}


#[no_mangle]
pub extern "C" fn fon_lazy_unload(
    handle: *mut c_void,
    id: u64,
    key: *const u8,
    len: i64,
    error: *mut FonError
) -> i32 {
    let result: Result<(), Failure> = unsafe {
        lazy_mut(handle).and_then(|doc| Ok(doc.unload(id, str_arg(key, len)?)?))
    };
    unsafe { finish(error, result) }
}


#[no_mangle]
pub extern "C" fn fon_lazy_preload(
    handle: *mut c_void,
    rules: *const u8,
    len: i64,
    limit: i64,
    threads: i32,
    count: *mut i64,
    error: *mut FonError
) -> i32 {
    let result: Result<(), Failure> = unsafe {
        lazy_mut(handle).and_then(|doc| {
            let policy: Rules = Rules::parse(str_arg(rules, len)?, limit)?;
            let n: usize = doc.preload(|f| policy.preload(f), threads)?;
            write_out(count, to_i64(n))
        })
    };
    unsafe { finish(error, result) }
}


#[no_mangle]
pub extern "C" fn fon_lazy_verify(handle: *mut c_void, error: *mut FonError) -> i32 {
    let result: Result<(), Failure> = unsafe {
        lazy_mut(handle).and_then(|doc| Ok(doc.verify()?))
    };
    unsafe { finish(error, result) }
}


#[no_mangle]
pub extern "C" fn fon_lazy_save_new(
    handle: *mut c_void,
    path: *const u8,
    len: i64,
    error: *mut FonError
) -> i32 {
    let result: Result<(), Failure> = unsafe {
        lazy_mut(handle).and_then(|doc| Ok(doc.save_new(Path::new(str_arg(path, len)?))?))
    };
    unsafe { finish(error, result) }
}


#[no_mangle]
pub extern "C" fn fon_lazy_serialize(
    handle: *mut c_void,
    out: *mut *mut u8,
    len: *mut i64,
    error: *mut FonError
) -> i32 {
    let result: Result<(), Failure> = unsafe {
        lazy_mut(handle).and_then(|doc| {
            crate::serialize::check_out(out, len)?;
            let mut bytes: Vec<u8> = Vec::new();
            doc.write_to(&mut bytes)?;
            crate::serialize::hand_out(bytes, out, len);
            Ok(())
        })
    };
    unsafe { finish(error, result) }
}
