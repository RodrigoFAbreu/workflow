# CHANGES_SINCE_REVIEW.md -- reviewer convenience only: outside bundle_id and
# review_content_id. One section per review stage: read the one named for your role.
# Its stage's protected content, previous round -> this round, and that round's
# findings. A round may review only these changes (`Review scope: changes`); any
# APPROVE is a full review of the whole bundle; a role whose section is not
# available reviews the whole bundle.
work_item_id: wi
stage: implementation
review_content_id: cb9143f275ef308308939320a7f551be6d8c9ec459cf1bec6bde9b2e3f2b0e8a
revision: 3
## LOCAL_MODEL_IMPLEMENTATION_REVIEW

previous_review_content_id: e48666ea7949b5b18b290c47fb64431f1ecf038037efb8f072aa300b6aa217ee
previous_revision: 2
previous_reviewed_implementation_head: 67a984e9fb12f92e390d72759ada5c0e98e2c56a

### Previous findings

# Review Decision

Status: REVISE

Reviewer role: MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW
Reviewed bundle ID: 63ecb5548b131d8a93acca4e815acb31a53c84f70a059d6299e1f0d6bccd8d23
Reviewed base commit: ed57fb172d80be8ff97ad8e02cb6cb640c865b2e
Work item: wi
Reviewed review_content_id: e48666ea7949b5b18b290c47fb64431f1ecf038037efb8f072aa300b6aa217ee

## Blocking findings

- a finding that must change

### Changes

```diff
diff --git a/impl.txt b/impl.txt
index 7fa9627..88df679 100644
--- a/impl.txt
+++ b/impl.txt
@@ -1 +1 @@
-fix 3
+fix 4
```

## MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW

previous_review_content_id: e48666ea7949b5b18b290c47fb64431f1ecf038037efb8f072aa300b6aa217ee
previous_revision: 2
previous_reviewed_implementation_head: 67a984e9fb12f92e390d72759ada5c0e98e2c56a

### Previous findings

# Review Decision

Status: REVISE

Reviewer role: MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW
Reviewed bundle ID: 63ecb5548b131d8a93acca4e815acb31a53c84f70a059d6299e1f0d6bccd8d23
Reviewed base commit: ed57fb172d80be8ff97ad8e02cb6cb640c865b2e
Work item: wi
Reviewed review_content_id: e48666ea7949b5b18b290c47fb64431f1ecf038037efb8f072aa300b6aa217ee

## Blocking findings

- a finding that must change

### Changes

```diff
diff --git a/impl.txt b/impl.txt
index 7fa9627..88df679 100644
--- a/impl.txt
+++ b/impl.txt
@@ -1 +1 @@
-fix 3
+fix 4
```
