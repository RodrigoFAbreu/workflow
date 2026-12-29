//! The commands that start in a deleted folder, and what they say about a relative target there.

#![cfg(unix)]

use std::process::Command;

const COMMANDS: [(&str, i32, &str, &str); 4] = [
    (
        "status",
        0,
        "not a managed repository (no .workflow-manager/installation.json)\n\
         next: run `workflow-manager bootstrap .` to install the Workflow\n",
        "",
    ),
    (
        "doctor",
        2,
        "",
        "error: . is not a managed repository (no .workflow-manager/installation.json)\n\
         next: to install the Workflow there run `workflow-manager bootstrap .`\n",
    ),
    (
        "verify",
        2,
        "",
        "error: . is not a managed repository (no .workflow-manager/installation.json)\n\
         next: to install the Workflow there run `workflow-manager bootstrap .`\n",
    ),
    (
        "uninstall",
        2,
        "",
        "error: . is not a managed repository (no .workflow-manager/installation.json)\n\
         next: there is nothing to uninstall; check the path, or run `workflow-manager status .` \
         to see whether the Manager manages it\n",
    ),
];

#[test]
fn a_target_in_a_deleted_folder_is_not_managed() {
    let folder = std::env::temp_dir().join(format!("wfm-deleted-{}", std::process::id()));
    for (command, status, out, err) in COMMANDS {
        let _ = std::fs::remove_dir(&folder);
        std::fs::create_dir(&folder).unwrap();
        // The shell deletes the folder that it is in and then becomes the program.
        let done = Command::new("/bin/sh")
            .args(["-c", "rmdir \"$PWD\" && exec \"$0\" \"$@\""])
            .args([env!("CARGO_BIN_EXE_workflow-manager"), command, "."])
            .current_dir(&folder)
            .output()
            .unwrap();
        assert!(!folder.exists());
        let shown = [&done.stdout, &done.stderr].map(|text| String::from_utf8_lossy(text));
        // The stand-ins for programs of the host may say that they have no folder either.
        let own = shown.each_ref().map(|text| {
            let own = text.lines().filter(|line| !line.contains("getcwd"));
            own.map(|line| format!("{line}\n")).collect::<String>()
        });
        assert_eq!(own, [out, err], "{command}");
        assert_eq!(done.status.code(), Some(status), "{command}");
    }
}
