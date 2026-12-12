# CHANGES_SINCE_REVIEW.md -- reviewer convenience only: outside bundle_id and
# review_content_id. One section per review stage: read the one named for your role.
# Its stage's protected content, previous round -> this round, and that round's
# findings. A round may review only these changes (`Review scope: changes`); any
# APPROVE is a full review of the whole bundle; a role whose section is not
# available reviews the whole bundle.
work_item_id: wi
stage: implementation
review_content_id: 2222222222222222222222222222222222222222222222222222222222222222
revision: 3
## LOCAL_MODEL_IMPLEMENTATION_REVIEW

previous_review_content_id: 1111111111111111111111111111111111111111111111111111111111111111
previous_revision: 2
previous_reviewed_implementation_head: 0a4124b06802afb07280476d799418dc84ec74e7

### Previous findings

# Review feedback

Status: REVISE
Work item: wi
Reviewer role: LOCAL_MODEL_IMPLEMENTATION_REVIEW
Reviewed review_content_id: 1111111111111111111111111111111111111111111111111111111111111111

## Findings

- impl finding

### Changes

```diff
diff --git a/src/app.py b/src/app.py
index 8c1384d..c694117 100644
--- a/src/app.py
+++ b/src/app.py
@@ -1 +1 @@
-v2
+v4
diff --git a/src/new.py b/src/new.py
new file mode 100644
index 0000000..3e75765
--- /dev/null
+++ b/src/new.py
@@ -0,0 +1 @@
+new
```

## MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW

previous_review_content_id: 216b385ebd3f5f218cb7c7d9d2d130a1a275ed5fbaccf4f562a75527a2ba070e
previous_revision: 1
previous_reviewed_implementation_head: 0a4124b06802afb07280476d799418dc84ec74e7

### Previous findings

# Review feedback

Status: REVISE
Work item: wi
Reviewer role: MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW
Reviewed review_content_id: 216b385ebd3f5f218cb7c7d9d2d130a1a275ed5fbaccf4f562a75527a2ba070e

## Findings

- one finding

### Changes

```diff
diff --git a/src/app.py b/src/app.py
index 8c1384d..c694117 100644
--- a/src/app.py
+++ b/src/app.py
@@ -1 +1 @@
-v2
+v4
diff --git a/src/new.py b/src/new.py
new file mode 100644
index 0000000..3e75765
--- /dev/null
+++ b/src/new.py
@@ -0,0 +1 @@
+new
```
