# CHANGES_SINCE_REVIEW.md -- reviewer convenience only: outside bundle_id and
# review_content_id. One section per review stage: read the one named for your role.
# Its stage's protected content, previous round -> this round, and that round's
# findings. A round may review only these changes (`Review scope: changes`); any
# APPROVE is a full review of the whole bundle; a role whose section is not
# available reviews the whole bundle.
work_item_id: wi
stage: plan
review_content_id: 6f85d810362990c798d351a5e562c9dcb030907fd411ee78637dfa99ea8b45e4
revision: 2
## LOCAL_MODEL_PLAN_REVIEW

previous_review_content_id: 9f5b223cdd1b2b0c22fe398a502fe56695412d9c5339cee49fa8a0ad0f6ad49a
previous_revision: 1

### Previous findings

# Review Decision

Status: APPROVE

Reviewer role: MANUAL_EXTERNAL_PLAN_REVIEW
Reviewed bundle ID: 61d692941ba887766cf5733981c5b7a9a852c67210c4d620c8c3297780b345f3
Reviewed base commit: ed57fb172d80be8ff97ad8e02cb6cb640c865b2e
Work item: wi
Reviewed review_content_id: 9f5b223cdd1b2b0c22fe398a502fe56695412d9c5339cee49fa8a0ad0f6ad49a

## Blocking findings

None.

### Changes

```diff
diff --git a/docs/ai-workflow/WORKFLOW_V2_PLAN.md b/docs/ai-workflow/WORKFLOW_V2_PLAN.md
index 5d062c8..87fbf0e 100644
--- a/docs/ai-workflow/WORKFLOW_V2_PLAN.md
+++ b/docs/ai-workflow/WORKFLOW_V2_PLAN.md
@@ -1,6 +1,6 @@
-# Plan (Revision 1)
+# Plan (Revision 2)
 
-plan v1
+plan v2 amended
 
 <!-- CP1 -->
 CP1 -- CP1.
diff --git a/docs/ai-workflow/registry/wi-registry.json b/docs/ai-workflow/registry/wi-registry.json
index 6f04f10..4eb8605 100644
--- a/docs/ai-workflow/registry/wi-registry.json
+++ b/docs/ai-workflow/registry/wi-registry.json
@@ -1 +1 @@
-{"schema_version": 1, "work_item_id": "wi", "plan_revision": 1, "checkpoints": [{"id": "CP1", "depends_on": []}, {"id": "CP2", "depends_on": ["CP1"]}]}
+{"schema_version": 1, "work_item_id": "wi", "plan_revision": 2, "checkpoints": [{"id": "CP1", "depends_on": []}, {"id": "CP2", "depends_on": ["CP1"]}]}
```

## MANUAL_EXTERNAL_PLAN_REVIEW

previous_review_content_id: 9f5b223cdd1b2b0c22fe398a502fe56695412d9c5339cee49fa8a0ad0f6ad49a
previous_revision: 1

### Previous findings

# Review Decision

Status: APPROVE

Reviewer role: MANUAL_EXTERNAL_PLAN_REVIEW
Reviewed bundle ID: 61d692941ba887766cf5733981c5b7a9a852c67210c4d620c8c3297780b345f3
Reviewed base commit: ed57fb172d80be8ff97ad8e02cb6cb640c865b2e
Work item: wi
Reviewed review_content_id: 9f5b223cdd1b2b0c22fe398a502fe56695412d9c5339cee49fa8a0ad0f6ad49a

## Blocking findings

None.

### Changes

```diff
diff --git a/docs/ai-workflow/WORKFLOW_V2_PLAN.md b/docs/ai-workflow/WORKFLOW_V2_PLAN.md
index 5d062c8..87fbf0e 100644
--- a/docs/ai-workflow/WORKFLOW_V2_PLAN.md
+++ b/docs/ai-workflow/WORKFLOW_V2_PLAN.md
@@ -1,6 +1,6 @@
-# Plan (Revision 1)
+# Plan (Revision 2)
 
-plan v1
+plan v2 amended
 
 <!-- CP1 -->
 CP1 -- CP1.
diff --git a/docs/ai-workflow/registry/wi-registry.json b/docs/ai-workflow/registry/wi-registry.json
index 6f04f10..4eb8605 100644
--- a/docs/ai-workflow/registry/wi-registry.json
+++ b/docs/ai-workflow/registry/wi-registry.json
@@ -1 +1 @@
-{"schema_version": 1, "work_item_id": "wi", "plan_revision": 1, "checkpoints": [{"id": "CP1", "depends_on": []}, {"id": "CP2", "depends_on": ["CP1"]}]}
+{"schema_version": 1, "work_item_id": "wi", "plan_revision": 2, "checkpoints": [{"id": "CP1", "depends_on": []}, {"id": "CP2", "depends_on": ["CP1"]}]}
```
