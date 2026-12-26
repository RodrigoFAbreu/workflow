//! This process as the parent of a worker's orphans.

use std::sync::Mutex;

use workflow_core::sys_access;

use super::locked;

/// How many launches want it, and what it was before the first.
struct Users {
    count: u32,
    previous: Option<bool>,
}

static USERS: Mutex<Users> = Mutex::new(Users {
    count: 0,
    previous: None,
});

impl Users {
    /// Whether the caller can count on it. As in Python, only the first user sees that it could
    /// not be set.
    fn enter(
        &mut self,
        get: impl FnOnce() -> Option<bool>,
        set: impl FnOnce(bool) -> bool,
    ) -> bool {
        let enabled = if self.count == 0 {
            self.previous = get();
            self.previous.is_some() && set(true)
        } else {
            self.previous.is_some()
        };
        self.count += 1;
        enabled
    }

    fn leave(&mut self, set: impl FnOnce(bool) -> bool) {
        self.count -= 1;
        if let (0, Some(previous)) = (self.count, self.previous) {
            set(previous);
        }
    }
}

fn set(on: bool) -> bool {
    sys_access::set_child_subreaper(on).is_ok()
}

/// Makes this process a child subreaper until the last of these is dropped. Where the system
/// refuses, a launch goes on without it: the tag is the authority.
#[derive(Debug)]
pub struct ChildSubreaper {
    enabled: bool,
}

impl ChildSubreaper {
    pub fn enter() -> ChildSubreaper {
        let enabled = locked(&USERS).enter(|| sys_access::child_subreaper().ok(), set);
        ChildSubreaper { enabled }
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }
}

impl Drop for ChildSubreaper {
    fn drop(&mut self) {
        locked(&USERS).leave(set);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NONE: Users = Users {
        count: 0,
        previous: None,
    };

    #[test]
    fn nested_launches_set_it_once_and_the_last_restores_it() {
        for before in [false, true] {
            let (mut users, mut calls) = (NONE, Vec::new());
            let mut set = |on| {
                calls.push(on);
                true
            };
            assert!(users.enter(|| Some(before), &mut set));
            assert!(users.enter(|| unreachable!(), &mut set));
            users.leave(&mut set);
            users.leave(&mut set);
            assert_eq!(calls, [true, before]);
        }
    }

    #[test]
    fn without_the_system_call_nothing_is_set() {
        let mut users = NONE;
        assert!(!users.enter(|| None, |_| unreachable!()));
        assert!(!users.enter(|| unreachable!(), |_| unreachable!()));
        users.leave(|_| unreachable!());
        users.leave(|_| unreachable!());

        assert!(!users.enter(|| Some(false), |_| false));
        assert!(users.enter(|| unreachable!(), |_| unreachable!()));
    }
}
