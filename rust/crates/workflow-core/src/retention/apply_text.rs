use std::fmt::Write;

use serde_json::Value;

use crate::pyfmt::{py_str_value, py_truthy};

use super::cli::{array, sized, text};

fn item_header(verb: &str, result: &Value) -> String {
    let pr = &result["pull_request"];
    format!(
        "Retention {verb} for {}: {} ({}, {})\nMerged pull request: #{} {}\n",
        text(&result["repository"]),
        text(&result["work_item_id"]),
        text(&result["mode"]),
        text(&result["generated_at"]),
        py_str_value(&pr["number"]),
        py_str_value(&pr["url"])
    )
}

fn write_entries(out: &mut String, folder: &Value) {
    writeln!(
        out,
        "  {} file(s), {}; entries:",
        folder["files"],
        sized(&folder["bytes"])
    )
    .unwrap();
    let entries = array(&folder["entries"]);
    if entries.is_empty() {
        out.push_str("    none\n");
    }
    for entry in entries {
        writeln!(
            out,
            "    {:<8} {:>12}  {}",
            text(&entry["type"]),
            entry["bytes"].to_string(),
            text(&entry["path"])
        )
        .unwrap();
    }
}

pub fn render_archive_text(result: &Value) -> String {
    let mut out = item_header("archive", result);
    let folder = &result["review_folder"];
    let target = &result["target"];
    writeln!(out, "Review folder: {}", text(&folder["path"])).unwrap();
    write_entries(&mut out, folder);
    writeln!(
        out,
        "Archive:   {}\nTemporary: {}\nIndex:     {}\nzstd:      {}",
        text(&target["archive"]),
        text(&target["temporary"]),
        text(&target["index"]),
        text(&result["zstd"])
    )
    .unwrap();
    if py_truthy(&result["result"]["archived"]) {
        writeln!(
            out,
            "archived {}; the review folder was not touched",
            sized(&result["result"]["bytes"])
        )
        .unwrap();
    } else {
        out.push_str("dry run: nothing was written; pass --apply to archive\n");
    }
    out
}

pub fn render_remove_text(result: &Value) -> String {
    let mut out = item_header("remove", result);
    let folder = &result["review_folder"];
    writeln!(
        out,
        "Review folder ({}): {}",
        text(&folder["state"]).replace('_', " "),
        text(&folder["path"])
    )
    .unwrap();
    write_entries(&mut out, folder);
    writeln!(out, "Archive:   {} ({}, indexed)\nMoved to:  {} (the folder is renamed there, verified, then deleted)\nzstd:      {}\ncontents match the archive",
        text(&result["archive"]["path"]), sized(&result["archive"]["bytes"]), text(&result["target"]["removing"]), text(&result["zstd"])).unwrap();
    let status = &result["result"];
    if py_truthy(&status["removed"]) {
        writeln!(
            out,
            "removed {} file(s), {}; the archive holds them",
            status["files"],
            sized(&status["bytes"])
        )
        .unwrap();
    } else {
        out.push_str("dry run: nothing was written; pass --apply to remove\n");
    }
    out
}

pub fn render_prune_text(result: &Value) -> String {
    let mut out = format!("Retention prune for {} ({}, {})\nArchive directory: {}\nTime to live: {} days\nArchives:\n",
        text(&result["repository"]), text(&result["mode"]), text(&result["generated_at"]), text(&result["archive_dir"]), result["ttl_days"]);
    for entry in array(&result["archives"]) {
        writeln!(
            out,
            "  {}: {}, {} days old, {}",
            text(&entry["name"]),
            sized(&entry["bytes"]),
            entry["age_days"],
            text(&entry["item"])
        )
        .unwrap();
    }
    writeln!(
        out,
        "Index:     {} (not touched; it keeps every line)",
        text(&result["index"])
    )
    .unwrap();
    let status = &result["result"];
    if result["mode"] == "apply" {
        writeln!(
            out,
            "removed {} archive(s), {}",
            array(&status["removed"]).len(),
            sized(&status["bytes"])
        )
        .unwrap();
    } else {
        out.push_str("dry run: nothing was written; pass --apply to remove\n");
    }
    out
}
