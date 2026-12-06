//! Step 5h: `_forget_inherited_guard_locks` releases this process's holder locks. It clears the
//! process-wide table, so it runs in its own test binary, away from every other guard test.

use std::path::Path;

use serde_json::json;
use workflow_core::plan_guard::{guard_held_by_another_process, publish_plan_approval_guard};
use workflow_core::state_io::{forget_inherited_guard_locks, guard_lock_ids, held_primitives};
use workflow_core::temp::FixedRootTemp;

#[test]
fn forgetting_the_holder_locks_releases_them_and_keeps_the_primitives() {
    let dir = std::env::temp_dir().join(format!("wc-5h-forget-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let guard = Path::new(".ai-review/runtime/PLAN_APPROVAL_MUTATION.lease");
    let body = json!({"lease_id": "p1", "holder_owner_token": "tok", "stage": "plan",
                      "step": "step-5-declaration-pin", "step_class": "ordinary",
                      "acquired_at": "t"});
    let temp = FixedRootTemp::new(&dir);
    publish_plan_approval_guard(&dir, &body, guard, &temp).unwrap();
    let file = dir.join(guard);
    assert_eq!(guard_lock_ids(), vec!["p1".to_owned()]);
    // another open file description of the same inode sees the lock, even in this process
    assert!(guard_held_by_another_process(&file, "other", None).unwrap());
    assert!(!guard_held_by_another_process(&file, "p1", None).unwrap());
    forget_inherited_guard_locks();
    assert!(guard_lock_ids().is_empty());
    assert!(!guard_held_by_another_process(&file, "other", None).unwrap());
    // `_held_primitives` is not the table's: primitive "1" stays noted
    assert!(held_primitives().contains(&("1".to_owned(), "p1".to_owned())));
    forget_inherited_guard_locks(); // idempotent
    let _ = std::fs::remove_dir_all(&dir);
}
