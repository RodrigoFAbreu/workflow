# CHANGES_SINCE_REVIEW.md -- reviewer convenience only: outside bundle_id and
# review_content_id. One section per review stage: read the one named for your role.
# Its stage's protected content, previous round -> this round, and that round's
# findings. A round may review only these changes (`Review scope: changes`); any
# APPROVE is a full review of the whole bundle; a role whose section is not
# available reviews the whole bundle.
work_item_id: wi
stage: plan
review_content_id: 9f5b223cdd1b2b0c22fe398a502fe56695412d9c5339cee49fa8a0ad0f6ad49a
revision: 1
## LOCAL_MODEL_PLAN_REVIEW

previous_review_content_id: 950d177a07ba41b3bdf485f2b78e5980aadf53ec01c4d53eaafe446eccfdeb42
previous_revision: 1

### Previous findings

# Review Decision

Status: REVISE

Reviewer role: MANUAL_EXTERNAL_PLAN_REVIEW
Reviewed bundle ID: fb7e80ed758949bff19e7c1cbc7e1028d2b46bfdb8d78b5aefc66f87d80fe558
Reviewed base commit: ed57fb172d80be8ff97ad8e02cb6cb640c865b2e
Work item: wi
Reviewed review_content_id: 950d177a07ba41b3bdf485f2b78e5980aadf53ec01c4d53eaafe446eccfdeb42

## Blocking findings

- a finding that must change

### Changes

```diff
diff --git a/docs/ai-workflow/WORKFLOW_V2_PLAN.md b/docs/ai-workflow/WORKFLOW_V2_PLAN.md
index 614cc07..5d062c8 100644
--- a/docs/ai-workflow/WORKFLOW_V2_PLAN.md
+++ b/docs/ai-workflow/WORKFLOW_V2_PLAN.md
@@ -11,3 +11,4 @@ CP2 -- CP2.
 <!-- /CP2 -->
 
 applied finding 1
+applied finding 2
```

## MANUAL_EXTERNAL_PLAN_REVIEW

previous_review_content_id: 950d177a07ba41b3bdf485f2b78e5980aadf53ec01c4d53eaafe446eccfdeb42
previous_revision: 1

### Previous findings

# Review Decision

Status: REVISE

Reviewer role: MANUAL_EXTERNAL_PLAN_REVIEW
Reviewed bundle ID: fb7e80ed758949bff19e7c1cbc7e1028d2b46bfdb8d78b5aefc66f87d80fe558
Reviewed base commit: ed57fb172d80be8ff97ad8e02cb6cb640c865b2e
Work item: wi
Reviewed review_content_id: 950d177a07ba41b3bdf485f2b78e5980aadf53ec01c4d53eaafe446eccfdeb42

## Blocking findings

- a finding that must change

### Changes

```diff
diff --git a/docs/ai-workflow/WORKFLOW_V2_PLAN.md b/docs/ai-workflow/WORKFLOW_V2_PLAN.md
index 614cc07..5d062c8 100644
--- a/docs/ai-workflow/WORKFLOW_V2_PLAN.md
+++ b/docs/ai-workflow/WORKFLOW_V2_PLAN.md
@@ -11,3 +11,4 @@ CP2 -- CP2.
 <!-- /CP2 -->
 
 applied finding 1
+applied finding 2
```
