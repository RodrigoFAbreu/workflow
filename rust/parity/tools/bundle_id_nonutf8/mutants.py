#!/usr/bin/env python3
"""Mutants of the exact bundle-id keys (`BundleKey`, `bundle_entries_canonical_json`,
`ascii_string_of_code_points`, the `compute_bundle_id` op frame). For each mutant: apply it to a
copy of the source file, run the unit tests named in TESTS and `parity.py check --require-rust`
over the cases listed in CASES_FILE (the `fp-bundle-id-nonutf8-*` cases and the two
`fp-man-archived-*` cases with a name that is not UTF-8), restore the file and report
KILLED (a test or a case failed) or SURVIVED. Builds into the checkout's `rust/target`; run it
under the D-013 memory cap with nothing else building there.
Usage: mutants.py CASES_FILE [NAME...]"""
import pathlib
import subprocess
import sys

REPO = pathlib.Path(__file__).resolve().parents[4]
SRC = REPO / "rust/crates/workflow-core/src"
TESTS = ["bundle_id", "code_points", "foreign_field", "surrogate"]

MUTANTS = [
    ("key-from-str-text", "fingerprint_manifest.rs",
     "let key = BundleKey::from_os_bytes(py_normalize(&relative).as_os_str().as_bytes());",
     "let key = BundleKey::from_text(&rel); let _ = py_normalize(&relative).as_os_str().as_bytes();"),
    ("key-lossy", "fingerprint.rs",
     "Self(crate::pyfmt::os::str_units(bytes))",
     "Self::from_text(&String::from_utf8_lossy(bytes))"),
    ("surrogate-upper-hex", "json.rs",
     'None if (0xd800..=0xdfff).contains(&u) => out.push_str(&format!("\\\\u{u:04x}")),',
     'None if (0xd800..=0xdfff).contains(&u) => out.push_str(&format!("\\\\u{u:04X}")),'),
    ("surrogate-as-replacement", "json.rs",
     'None if (0xd800..=0xdfff).contains(&u) => out.push_str(&format!("\\\\u{u:04x}")),',
     "None if (0xd800..=0xdfff).contains(&u) => push_escaped_char(&mut out, '\\u{fffd}', true),"),
    ("sort-by-escaped-text", "fingerprint.rs",
     "    for (i, (key, entry)) in entries.iter().enumerate() {\n        if i > 0 {\n            out.push(',');",
     "    let mut sorted: Vec<_> = entries.iter().collect();\n"
     "    sorted.sort_by_key(|(k, _)| crate::json::ascii_string_of_code_points(k.code_points()));\n"
     "    for (i, (key, entry)) in sorted.into_iter().enumerate() {\n        if i > 0 {\n            out.push(',');"),
    ("sort-by-utf16", "fingerprint.rs",
     "#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]\npub struct BundleKey(Vec<u32>);",
     "#[derive(Debug, Clone, PartialEq, Eq, Hash)]\npub struct BundleKey(Vec<u32>);\n"
     "impl BundleKey { fn utf16(&self) -> Vec<u32> { self.0.iter().flat_map(|&u| if u > 0xffff "
     "{ let v = u - 0x10000; vec![0xd800 + (v >> 10), 0xdc00 + (v & 0x3ff)] } else { vec![u] }).collect() } }\n"
     "impl PartialOrd for BundleKey { fn partial_cmp(&self, o: &Self) -> Option<std::cmp::Ordering> "
     "{ Some(self.cmp(o)) } }\n"
     "impl Ord for BundleKey { fn cmp(&self, o: &Self) -> std::cmp::Ordering { self.utf16().cmp(&o.utf16()) } }"),
    ("foreign-repr-of-str-text", "fingerprint.rs",
     'format!("({}, {})", rel.repr(), py_int_list(&matches)),',
     'format!("({}, {})", py_repr_str(&rel.code_points().iter().map(|&u| char::from_u32(u)'
     '.map_or(format!("\\\\u{u:04x}"), String::from)).collect::<String>()), py_int_list(&matches)),'),
    ("frame-run-always-one", "fingerprint_ops.rs",
     "let message = if run == 1 {",
     "let message = if run >= 1 {"),
    # The ones below come from the cross-review of #384 (its mutants 10, 26, 27, 14, 15, 22, 16).
    ("special-name-ignores-surrogates", "fingerprint.rs",
     "self.0.iter().copied().eq(name.chars().map(u32::from))",
     "self.0.iter().copied().filter(|u| !(0xd800..=0xdfff).contains(u)).eq(name.chars().map(u32::from))"),
    ("override-match-ignores-surrogates", "fingerprint_manifest.rs",
     "        let content = match (key.as_text().as_deref(), manifest_content_override) {",
     "        let lossy: String = key.code_points().iter().filter_map(|&u| char::from_u32(u)).collect();\n"
     "        let content = match (Some(lossy.as_str()), manifest_content_override) {"),
    ("walk-sorted-by-bytes", "fingerprint_manifest.rs",
     "walked.sort_by_key(|p| py_path_sort_key(p));",
     "walked.sort_by_key(|p| p.as_os_str().as_bytes().split(|b| *b == b'/')"
     ".map(<[u8]>::to_vec).collect::<Vec<_>>());"),
    ("frame-position-utf16", "fingerprint_ops.rs",
     "let run = text[start..].iter().take_while(|u| surrogate(u)).count();",
     "let run = text[start..].iter().take_while(|u| surrogate(u)).count();\n"
     "    let start = start + text[..start].iter().filter(|u| **u > 0xffff).count();"),
    ("frame-key-escape-not-expanded", "fingerprint_ops.rs",
     "text.extend(&quoted[1..quoted.len() - 1]);",
     "text.push(quoted[quoted.len() - 2]);"),
    ("override-replaces-disk-manifest", "fingerprint.rs",
     "        if let std::collections::btree_map::Entry::Vacant(slot) = entries.entry(manifest) {\n"
     "            let stripped = strip_manifest_self_reference(over)?;\n"
     "            slot.insert(entry_value(false, &stripped));\n        }\n",
     "        {\n            let stripped = strip_manifest_self_reference(over)?;\n"
     "            entries.insert(manifest, entry_value(false, &stripped));\n        }\n"),
    ("from-text-utf16-units", "fingerprint.rs",
     "Self(text.chars().map(u32::from).collect())",
     "Self(text.encode_utf16().map(u32::from).collect())"),
    ("frame-position-off-by-one", "fingerprint_ops.rs",
     'text.extend(",{".chars().map(u32::from));',
     'text.extend(",{ ".chars().map(u32::from));'),
]


def run(cmd):
    return subprocess.run(cmd, cwd=REPO, capture_output=True, text=True)


def main(argv):
    if len(argv) < 2:
        sys.exit(__doc__)
    cases_file, only = argv[1], set(argv[2:])
    results = []
    for name, rel, old, new in MUTANTS:
        if only and name not in only:
            continue
        path = SRC / rel
        original = path.read_text()
        if original.count(old) != 1:
            results.append((name, "STALE (the text to mutate is not there exactly once)"))
            continue
        try:
            path.write_text(original.replace(old, new))
            build = run(["cargo", "build", "--manifest-path", "rust/Cargo.toml", "-p", "workflow-core",
                         "--bin", "workflow-core-parity-shim"])
            if build.returncode:
                results.append((name, "KILLED (does not compile)"))
                continue
            tests = run(["cargo", "test", "--manifest-path", "rust/Cargo.toml", "-p", "workflow-core",
                         "--lib", "--", *TESTS])
            check = run([sys.executable, "rust/parity/parity.py", "check", "rust/parity/cases",
                         "--cases-from", cases_file, "--require-rust", "--jobs", "4"])
            failed = [ln.split()[1].rstrip(":") for ln in check.stdout.splitlines() if ln.startswith(("FAIL", "ERROR"))]
            how = []
            if tests.returncode:
                how.append("unit tests")
            if failed:
                how.append("%d case(s), e.g. %s" % (len(failed), failed[0]))
            results.append((name, "KILLED by " + " and ".join(how) if how else "SURVIVED"))
        finally:
            path.write_text(original)
    run(["cargo", "build", "--manifest-path", "rust/Cargo.toml", "-p", "workflow-core",
         "--bin", "workflow-core-parity-shim"])
    for name, verdict in results:
        print("%-28s %s" % (name, verdict))
    return 1 if any(v.startswith(("SURVIVED", "STALE")) for _, v in results) else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
