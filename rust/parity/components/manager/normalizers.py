"""The Manager's own normalizers (../../README.md, "Components")."""

NORMALIZERS = {
    # `.<dest name>.<random>`, the directory beside the destination that a package is unpacked in.
    "staging-name": r"(?<=/)\.[^/]+\.[a-z0-9_]{8}(?=/tree)",
}
