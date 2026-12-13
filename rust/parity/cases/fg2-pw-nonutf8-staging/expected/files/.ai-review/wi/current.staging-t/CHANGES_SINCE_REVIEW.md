# CHANGES_SINCE_REVIEW.md -- reviewer convenience only: outside bundle_id and
# review_content_id. One section per review stage: read the one named for your role.
# Its stage's protected content, previous round -> this round, and that round's
# findings. A round may review only these changes (`Review scope: changes`); any
# APPROVE is a full review of the whole bundle; a role whose section is not
# available reviews the whole bundle.
work_item_id: wi
stage: plan
review_content_id: 2222222222222222222222222222222222222222222222222222222222222222
revision: 2
## LOCAL_MODEL_PLAN_REVIEW

previous_review_content_id: 1111111111111111111111111111111111111111111111111111111111111111
previous_revision: 1

### Previous findings

# Review feedback

Status: REVISE
Work item: wi
Reviewer role: LOCAL_MODEL_PLAN_REVIEW
Reviewed review_content_id: 1111111111111111111111111111111111111111111111111111111111111111

## Findings

- local finding

### Changes

```diff
diff --git a/docs/plan.md b/docs/plan.md
index cb66ba0..07d9b26 100644
--- a/docs/plan.md
+++ b/docs/plan.md
@@ -1,4 +1,5 @@
-# Plan (Revision 1)
+# Plan (Revision 2)
 
 Step one.
-Step two.
+Step two, changed.
+Step three.
diff --git a/docs/registry.json b/docs/registry.json
index ea7f844..c724277 100644
--- a/docs/registry.json
+++ b/docs/registry.json
@@ -1 +1 @@
-{"plan_revision": 1}
+{"plan_revision": 2}
diff --git "b/docs/\377.md" "b/docs/\377.md"
new file mode 100644
index 0000000..0cfbf08
--- /dev/null
+++ "b/docs/\377.md"
@@ -0,0 +1 @@
+2
```

## MANUAL_EXTERNAL_PLAN_REVIEW

previous_review_content_id: 88ca278e25480cab72e35fe96d8ddf4d35b7023132211261aba6d8bbc868ff16
previous_revision: 1

### Previous findings

# Review feedback

Status: REVISE
Work item: wi
Reviewer role: MANUAL_EXTERNAL_PLAN_REVIEW
Reviewed review_content_id: 88ca278e25480cab72e35fe96d8ddf4d35b7023132211261aba6d8bbc868ff16

## Findings

- one finding

### Changes

```diff
diff --git a/docs/plan.md b/docs/plan.md
index cb66ba0..07d9b26 100644
--- a/docs/plan.md
+++ b/docs/plan.md
@@ -1,4 +1,5 @@
-# Plan (Revision 1)
+# Plan (Revision 2)
 
 Step one.
-Step two.
+Step two, changed.
+Step three.
diff --git a/docs/registry.json b/docs/registry.json
index ea7f844..c724277 100644
--- a/docs/registry.json
+++ b/docs/registry.json
@@ -1 +1 @@
-{"plan_revision": 1}
+{"plan_revision": 2}
diff --git "b/docs/\377.md" "b/docs/\377.md"
new file mode 100644
index 0000000..0cfbf08
--- /dev/null
+++ "b/docs/\377.md"
@@ -0,0 +1 @@
+2
```
