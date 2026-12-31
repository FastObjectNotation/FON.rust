use fon::{
    deserialize_dump_from_bytes, serialize_dump_to_string, DeserializeOptions, FonCollection, FonDump,
    FonValue, Row, Select, Selection
};


fn drawing() -> FonDump {
    let source: &str = concat!(
        "kind=s:\"path\",width=i:20,visible=b:1,at=o:{x=d:12.5},pixels=r:\"HelloWorld\"\n",
        "kind=s:\"path\",width=i:4,visible=b:0,at=o:{x=d:-1}\n",
        "kind=s:\"image\",width=i:100,visible=b:1,name=s:\"Bob's cat\"\n",
        "\n"
    );
    deserialize_dump_from_bytes(source.as_bytes(), 1, &DeserializeOptions::default()).unwrap()
}


#[test]
fn select_borrows_projected_fields_and_handles_missing_paths() {
    let dump: FonDump = drawing();
    let matches: Selection<'_> = dump.select("select pixels, at.x FROM dump WHERE visible = true;", 0).unwrap();
    assert_eq!(matches.ids(), &[0, 2]);
    let row: Row<'_> = matches.rows().next().unwrap();
    assert_eq!(row.id, 0);
    assert_eq!(row.get("at.x"), Some(&FonValue::Double(12.5)));
    assert!(row.get("width").is_none());
    assert!(std::ptr::eq(row.get("pixels").unwrap(), dump.get(0).unwrap().get("pixels").unwrap()));
    assert_eq!(matches.rows().last().unwrap().fields().collect::<Vec<_>>(), [("pixels", None), ("at.x", None)]);
    assert_eq!(dump.select("SELECT *", 1).unwrap().rows().next().unwrap().fields().count(), 5);
}


#[test]
fn conditions_have_precedence_and_compare_only_compatible_values() {
    let dump: FonDump = drawing();
    for (condition, expected) in [
        ("width < 10 OR width >= 20 AND kind = 'image'", vec![1, 2]),
        ("(width < 10 OR width >= 20) AND kind = 'image'", vec![2]),
        ("kind <> 'image' AND at.x <= -1.0", vec![1]),
        ("width != 4 AND visible = true", vec![0, 2]),
        ("name = 'Bob''s cat'", vec![2]),
        ("kind = \"path\" AND at.x > 1e1", vec![0]),
        ("width != 'image' OR pixels != 0", vec![]),
        ("missing != 0 OR visible = false", vec![1]),
    ] {
        let text: String = format!("SELECT * WHERE {condition}");
        assert_eq!(dump.select(&text, 0).unwrap().ids(), expected, "{condition}");
    }
}


#[test]
fn comparisons_keep_full_integer_precision() {
    let mut row: FonCollection = FonCollection::new();
    row.add("key", FonValue::ULong(u64::MAX));
    row.add("small", FonValue::Long(i64::MIN));
    row.add("big", FonValue::Double(9007199254740992.0));
    row.add("nan", FonValue::Float(f32::NAN));
    let dump: FonDump = FonDump::from_records(vec![row]);
    for condition in [
        "key = 18446744073709551615", "key > 18446744073709551614", "small = -9223372036854775808",
        "big < 9007199254740993", "key < 18446744073709551616.0", "small < -0.5"
    ] {
        assert_eq!(dump.select(&format!("SELECT * WHERE {condition}"), 1).unwrap().ids(), &[0]);
    }
    assert!(dump.select("SELECT * WHERE nan != 1", 1).unwrap().ids().is_empty());
}


#[test]
fn sparse_and_parallel_queries_return_live_ids_in_order() {
    let mut dump: FonDump = FonDump::new();
    for id in (0..10000).rev() {
        let mut row: FonCollection = FonCollection::new();
        row.add("layer", FonValue::ULong(id % 3));
        dump.add(id, row);
    }
    dump.remove(1);
    let expected: Vec<u64> = (2..10000).filter(|id| id % 3 == 1).collect();
    for threads in [1, 2, 0] {
        assert_eq!(dump.select("SELECT * WHERE layer = 1", threads).unwrap().ids(), expected);
        assert_eq!(dump.select("SELECT * WHERE layer = 1 LIMIT 2", threads).unwrap().ids(), &[4, 7]);
    }
    let mut dense: FonDump = FonDump::from_records(vec![FonCollection::new(); 10000]);
    assert_eq!(dense.select("SELECT *", 2).unwrap().ids(), (0..10000).collect::<Vec<u64>>());
    dense.remove(1);
    assert_eq!(dense.select("SELECT *", 0).unwrap().ids()[1], 2);
    assert_eq!(dense.select("SELECT * LIMIT 2", 0).unwrap().ids(), &[0, 2]);
    assert!(dense.select("SELECT * LIMIT 0", 2).unwrap().ids().is_empty());
}


#[test]
fn invalid_syntax_and_unbounded_nesting_are_rejected() {
    let dump: FonDump = drawing();
    for text in [
        "", "SELECT", "SELECT * FROM other", "SELECT x, WHERE x = 1", "SELECT * WHERE x == 3",
        "SELECT * WHERE x = 1e500", "SELECT x WHERE x = 'unfinished", "SELECT * WHERE x = 1 OR",
        "SELECT * WHERE (width < 3", "SELECT * WHERE x = 1 junk", "SELECT * LIMIT -1",
        "SELECT * LIMIT 1.5", "SELECT *; DELETE FROM dump", "SELECT a..b", "SELECT * WHERE x = 1e"
    ] {
        assert!(dump.select(text, 0).is_err(), "{text}");
    }
    let deep: String = format!("SELECT * WHERE {}width > 0{}", "(".repeat(2000), ")".repeat(2000));
    assert!(dump.select(&deep, 0).is_err());
}


#[test]
fn edits_preserve_types_ids_and_tree_generations() {
    let mut dump: FonDump = drawing();
    assert_eq!(dump.execute("UPDATE dump SET width = width * 2 WHERE kind = 'path'", 0).unwrap(), 2);
    assert_eq!(dump.get(0).unwrap().get("width"), Some(&FonValue::Int(40)));
    assert_eq!(dump.tree_gen(0), Some(1));
    assert_eq!(dump.tree_gen(2), Some(0));
    assert_eq!(dump.record_gen(0), Some(0));
    assert_eq!(dump.execute("UPDATE SET visible = false WHERE width > 10 LIMIT 1", 1).unwrap(), 1);
    assert_eq!(dump.execute("UPDATE SET kind = 'group' WHERE width = 8", 1).unwrap(), 1);
    assert_eq!(dump.execute("DELETE FROM dump WHERE visible = false", 0).unwrap(), 2);
    assert_eq!(dump.select("SELECT *", 0).unwrap().ids(), &[2, 3]);
    assert_eq!(dump.execute("DELETE WHERE width > 200", 1).unwrap(), 0);
}


#[test]
fn failed_edits_are_atomic() {
    let mut dump: FonDump = drawing();
    let before: String = serialize_dump_to_string(&dump, 1);
    for command in [
        "UPDATE SET width = width * 100000000 WHERE visible = true",
        "UPDATE SET width = width / 0 WHERE visible = true",
        "UPDATE SET width = '100' WHERE visible = true",
        "UPDATE SET width = 1.5 WHERE visible = true",
        "UPDATE SET name = 'x' WHERE visible = true",
        "UPDATE SET width = 1", "DELETE", "DELETE FROM dump WHERE width > 1; SELECT *",
        "UPDATE SET width = unknown + 1 WHERE visible = true", "SELECT *"
    ] {
        assert!(dump.execute(command, 0).is_err(), "{command}");
        assert_eq!(serialize_dump_to_string(&dump, 1), before);
        assert_eq!(dump.tree_gen(0), Some(0));
    }
}


#[test]
fn reusable_selects_borrow_values_and_can_release_the_dump_before_removal() {
    let mut dump: FonDump = drawing();
    let query: Select = Select::parse("SELECT width WHERE kind = 'path' LIMIT 1").unwrap();
    assert!(query.matches(dump.get(1).unwrap()));
    let ids: Vec<u64> = query.run(&dump, 1).into_ids();
    assert_eq!(dump.remove_many(&ids), 1);
    assert_eq!(query.run(&dump, 1).ids(), &[1]);
}


#[test]
fn arithmetic_respects_width_sign_division_and_non_finite_results() {
    let text: &[u8] = b"x=f:1.5,y=d:2.5,count=e:7,layer=t:-2,order=u:0,key=g:18446744073709551615";
    let mut dump: FonDump = deserialize_dump_from_bytes(text, 0, &DeserializeOptions::default()).unwrap();
    for (expression, field, expected) in [
        ("x = x + 0.25", "x", FonValue::Float(1.75)),
        ("y = y / 2", "y", FonValue::Double(1.25)),
        ("count = count / 2", "count", FonValue::Byte(3)),
        ("layer = layer - 5", "layer", FonValue::Short(-7)),
        ("key = key - 1", "key", FonValue::ULong(u64::MAX - 1)),
    ] {
        let command: String = format!("UPDATE SET {expression} WHERE order = 0");
        assert_eq!(dump.execute(&command, 2).unwrap(), 1);
        assert_eq!(dump.get(0).unwrap().get(field), Some(&expected));
    }
    for expression in ["x = 1e40", "y = y / 0.0", "count = 256", "order = order - 1", "key = key * 2"] {
        let command: String = format!("UPDATE SET {expression} WHERE order = 0");
        assert!(dump.execute(&command, 1).is_err());
    }
    assert_eq!(dump.tree_gen(0), Some(5));
}


#[test]
fn an_edit_changes_only_one_line_and_keeps_the_packed_asset_intact() {
    let mut dump: FonDump = drawing();
    let before: String = serialize_dump_to_string(&dump, 1);
    let affected: usize = dump.execute("UPDATE SET width = width + 1 WHERE at.x > 0", 0).unwrap();
    assert_eq!(affected, 1);
    let after: String = serialize_dump_to_string(&dump, 0);
    assert_eq!(after, before.replacen("width=i:20", "width=i:21", 1));
    let options: DeserializeOptions = DeserializeOptions {
        unpack_raw: true,
        ..DeserializeOptions::default()
    };
    let loaded: FonDump = deserialize_dump_from_bytes(after.as_bytes(), 0, &options).unwrap();
    let Some(FonValue::Raw(asset)) = loaded.get(0).unwrap().get("pixels") else {
        panic!("missing asset");
    };
    assert_eq!(asset.data(), &[0x86, 0x4f, 0xd2, 0x6f, 0xb5, 0x59, 0xf7, 0x5b]);
}
