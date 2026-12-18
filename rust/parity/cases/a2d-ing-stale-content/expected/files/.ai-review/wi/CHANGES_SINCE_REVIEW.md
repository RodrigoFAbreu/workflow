# CHANGES_SINCE_REVIEW.md -- reviewer convenience only: outside bundle_id and
# review_content_id. One section per review stage: read the one named for your role.
# Its stage's protected content, previous round -> this round, and that round's
# findings. A round may review only these changes (`Review scope: changes`); any
# APPROVE is a full review of the whole bundle; a role whose section is not
# available reviews the whole bundle.
work_item_id: wi
stage: implementation
review_content_id: e48666ea7949b5b18b290c47fb64431f1ecf038037efb8f072aa300b6aa217ee
revision: 2
## LOCAL_MODEL_IMPLEMENTATION_REVIEW

previous_review_content_id: c77e9beb9934873dc251ab770834ce4cf3d435ea9d64e74def9d8d0843747048
previous_revision: 1
previous_reviewed_implementation_head: d3ffe50884f4632efe4787a4d0d068d0524dfc3e

### Previous findings

# Review Decision

Status: REVISE

Reviewer role: LOCAL_MODEL_IMPLEMENTATION_REVIEW
Reviewed bundle ID: 976a6cbe90bd4827400b49a249e882d44b1fc8a4e4800d5af0f7a9a5882fe31e
Reviewed base commit: ed57fb172d80be8ff97ad8e02cb6cb640c865b2e
Work item: wi
Reviewed review_content_id: c77e9beb9934873dc251ab770834ce4cf3d435ea9d64e74def9d8d0843747048

## Blocking findings

- a finding that must change

### Changes

```diff
diff --git a/impl.txt b/impl.txt
index 1178f53..7fa9627 100644
--- a/impl.txt
+++ b/impl.txt
@@ -1 +1 @@
-CP2
+fix 3
```

## MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW

not available (no previous review of this stage is recorded): review the whole bundle.
