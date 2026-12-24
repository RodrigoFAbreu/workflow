"""The Manager's own normalizers (../../README.md, "Components")."""

NORMALIZERS = {
    # `.<dest name>.<random>`, the directory beside the destination that a package is unpacked in.
    "staging-name": r"(?<=/)\.[^/]+\.[a-z0-9_]{8}(?=/tree)",
    # A release's snapshot, or the directory in the cache that it is fetched into.
    "temporary-name": r"(?<=/)(?:workflow-release-|\.\d+\.\d+\.\d+\.)[a-z0-9_]{8}(?=[/'])",
}
