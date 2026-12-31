use fon::{deserialize_dump_from_bytes, serialize_dump_to_string, DeserializeOptions, FonDump, FonValue};


fn drawing() -> FonDump {
    let source: &str = concat!(
        "kind=s:\"path\",z=i:3,x=i:1,y=e:20,bounds=o:{width=f:9}\n",
        "kind=s:\"path\",z=d:3,x=i:5,y=e:254,bounds=o:{width=f:10}\n",
        "kind=s:\"image\",z=g:20,x=i:9,y=e:80,asset=r:\"HelloWorld\"\n",
        "kind=s:\"guide\",z=l:-2,x=i:11,y=e:0\n",
        "kind=s:\"path\"\n"
    );
    deserialize_dump_from_bytes(source.as_bytes(), 0, &DeserializeOptions::default()).unwrap()
}


#[test]
fn filters_accept_lists_inclusive_ranges_and_presence_checks() {
    let dump: FonDump = drawing();
    for (condition, ids) in [
        ("kind IN ('path', 'guide') AND x BETWEEN 5 AND 11", vec![1, 3]),
        ("EXISTS(bounds.width) OR EXISTS(asset)", vec![0, 1, 2]),
        ("kind BETWEEN 'guide' AND 'image' AND x IN (9, 12, 9)", vec![2]),
        ("missing IN (true, 0) OR x BETWEEN 20 AND 0", vec![]),
    ] {
        assert_eq!(dump.select(&format!("SELECT * WHERE {condition}"), 0).unwrap().ids(), ids);
    }
}


#[test]
fn ordering_happens_before_limit_with_id_ties_and_missing_values_last() {
    let dump: FonDump = drawing();
    assert_eq!(dump.select("SELECT x ORDER BY z", 0).unwrap().ids(), &[3, 0, 1, 2, 4]);
    assert_eq!(dump.select("SELECT * ORDER BY z DESC LIMIT 3", 1).unwrap().ids(), &[2, 0, 1]);
    assert_eq!(dump.select("SELECT x ORDER BY bounds.width DESC", 1).unwrap().ids(), &[1, 0, 2, 3, 4]);
    assert_eq!(dump.select("SELECT z ORDER BY kind ASC LIMIT 1", 1).unwrap().ids(), &[3]);
}


#[test]
fn multiple_assignments_are_checked_as_one_edit() {
    let mut dump: FonDump = drawing();
    let before: String = serialize_dump_to_string(&dump, 1);
    for command in [
        "UPDATE SET x=x+1, y=y+5 WHERE kind='path' AND EXISTS(x)",
        "UPDATE SET x=5,x=7 WHERE kind='path'",
        "UPDATE SET x=x+1, y=2 WHERE kind='path'",
    ] {
        assert!(dump.execute(command, 0).is_err());
        assert_eq!(serialize_dump_to_string(&dump, 1), before);
        assert_eq!(dump.tree_gen(0), Some(0));
    }
    let count: usize = dump.execute("UPDATE SET x=x+10,y=y-2 WHERE x IN (1,5)", 0).unwrap();
    assert_eq!(count, 2);
    assert_eq!(dump.get(0).unwrap().get("x"), Some(&FonValue::Int(11)));
    assert_eq!(dump.get(1).unwrap().get("y"), Some(&FonValue::Byte(252)));
    assert_eq!(dump.tree_gen(0), Some(1));
    assert_eq!(dump.execute("DELETE WHERE x BETWEEN 10 AND 15", 0).unwrap(), 3);
}


#[test]
fn malformed_extensions_are_rejected() {
    let dump: FonDump = drawing();
    for suffix in [
        "WHERE EXISTS()", "WHERE EXISTS(x", "WHERE x IN ()", "WHERE x IN (1,)",
        "WHERE x BETWEEN 1 OR 3", "ORDER x", "ORDER BY x SIDEWAYS", "LIMIT 2 ORDER BY z",
    ] {
        assert!(dump.select(&format!("SELECT * {suffix}"), 0).is_err());
    }
}
