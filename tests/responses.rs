use give::saved_replies::{Store, get, list, list_project};
use serde_json::json;
use std::path::PathBuf;

#[test]
fn cached_pages_survive_offline_and_apply_deletes_and_reset() {
    let dir = tempfile::tempdir().unwrap();
    let store = || {
        Store::new(
            dir.path().to_owned(),
            Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/response_fixture.py")),
        )
    };
    let file = store();
    let path = dir.path().join("delta.json");
    let record = |id: i64, project: &str, time: &str| json!({"id":id,"title":"Ответ","markdown":"Текст %_","project":project,"saved_at":time,"updated_at":time});
    let mut delta = json!({"library_id":"a","revision":2,"reset":true,"has_more":false,"deleted":[],"upserted":[
        record(2,"other","2026-10-01T10:20:00.001Z"),record(1,"here","2026-10-01T10:20:00.002Z")
    ]});
    std::fs::write(&path, delta.to_string()).unwrap();
    file.sync().unwrap();
    assert_eq!(list(&file, "").unwrap()[0].id, 1);
    assert_eq!(
        list_project(&file, "ТЕКСТ %_", Some("other")).unwrap()[0].id,
        2
    );
    let reopened = store();
    std::fs::write(&path, "offline").unwrap();
    assert!(reopened.sync().is_err());
    assert_eq!(list(&reopened, "").unwrap().len(), 2);
    delta["upserted"] = json!([record(3, "here", "invalid")]);
    std::fs::write(&path, delta.to_string()).unwrap();
    assert!(file.sync().is_err());
    assert_eq!(list(&file, "").unwrap().len(), 2);
    delta["revision"] = json!(3);
    delta["reset"] = json!(false);
    delta["upserted"] = json!([]);
    delta["deleted"] = json!([1]);
    std::fs::write(&path, delta.to_string()).unwrap();
    file.sync().unwrap();
    assert!(get(&file, 1).unwrap().is_none());
    assert!(get(&file, 2).unwrap().is_some());
    delta["reset"] = json!(true);
    delta["library_id"] = json!("b");
    delta["revision"] = json!(0);
    delta["deleted"] = json!([]);
    std::fs::write(&path, delta.to_string()).unwrap();
    file.sync().unwrap();
    assert!(list(&file, "").unwrap().is_empty());
}

#[test]
#[ignore = "read-only smoke test against the configured VPS"]
fn real_response_cache() {
    let dir = tempfile::tempdir().unwrap();
    let file = Store::new(dir.path().to_owned(), None);
    file.sync().unwrap();
    let first = list(&file, "").unwrap();
    file.sync().unwrap();
    assert_eq!(first, list(&file, "").unwrap());
}
