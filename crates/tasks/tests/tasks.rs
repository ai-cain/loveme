use loveme_tasks::{TaskError, TaskList, TaskStatus};

#[test]
fn create_list_and_complete() {
    let mut tasks = TaskList::default();
    tasks
        .create("one", "Review dataset", Some("notes"))
        .unwrap();
    tasks.create("two", "Ship", None).unwrap();
    assert_eq!(tasks.list(None, 10).len(), 2);
    tasks.complete("one").unwrap();
    let completed = tasks.list(Some(TaskStatus::Completed), 10);
    assert_eq!(completed.len(), 1);
    assert_eq!(completed[0].id, "one");
    assert_eq!(completed[0].notes.as_deref(), Some("notes"));
    assert_eq!(tasks.list(Some(TaskStatus::Pending), 1)[0].id, "two");
    assert!(tasks.list(None, 0).is_empty());
}

#[test]
fn rejects_invalid_and_duplicate_tasks() {
    let mut tasks = TaskList::default();
    assert_eq!(tasks.create("", "Title", None), Err(TaskError::InvalidId));
    assert_eq!(
        tasks.create("one", "  ", None),
        Err(TaskError::InvalidTitle)
    );
    tasks.create("one", "Title", None).unwrap();
    assert_eq!(
        tasks.create("one", "Other", None),
        Err(TaskError::DuplicateId)
    );
    assert_eq!(tasks.complete("missing"), Err(TaskError::NotFound));
    assert_eq!(tasks.list(None, 10).len(), 1);
}

#[test]
fn completing_twice_is_idempotent() {
    let mut tasks = TaskList::default();
    tasks.create("one", "Title", None).unwrap();
    assert_eq!(tasks.complete("one"), Ok(()));
    assert_eq!(tasks.complete("one"), Ok(()));
    assert_eq!(tasks.list(Some(TaskStatus::Completed), 10).len(), 1);
}
