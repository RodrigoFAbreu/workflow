# CHANGES_SINCE_REVIEW.md -- reviewer convenience only: outside bundle_id and
# review_content_id. One section per review stage: read the one named for your role.
# Its stage's protected content, previous round -> this round, and that round's
# findings. A round may review only these changes (`Review scope: changes`); any
# APPROVE is a full review of the whole bundle; a role whose section is not
# available reviews the whole bundle.
work_item_id: wi
stage: plan
review_content_id: 950d177a07ba41b3bdf485f2b78e5980aadf53ec01c4d53eaafe446eccfdeb42
revision: 1
## LOCAL_MODEL_PLAN_REVIEW

previous_review_content_id: 84c8482390c9a5080ce75dbcc22f28cb640390f385f3347ec4c83ba39a729106
previous_revision: 1

### Previous findings

# Review Decision

Status: REVISE

Reviewer role: LOCAL_MODEL_PLAN_REVIEW
Reviewed bundle ID: 31ba1d8b4a8cd2edd5554a373d6514797858d7bbe0e6061637201b907bed2ce7
Reviewed base commit: ed57fb172d80be8ff97ad8e02cb6cb640c865b2e
Work item: wi
Reviewed review_content_id: 84c8482390c9a5080ce75dbcc22f28cb640390f385f3347ec4c83ba39a729106

## Blocking findings

- a finding that must change

### Changes

```diff
diff --git a/docs/ai-workflow/WORKFLOW_V2_PLAN.md b/docs/ai-workflow/WORKFLOW_V2_PLAN.md
index 2dd8d6f..614cc07 100644
--- a/docs/ai-workflow/WORKFLOW_V2_PLAN.md
+++ b/docs/ai-workflow/WORKFLOW_V2_PLAN.md
@@ -10,3 +10,4 @@ CP1 -- CP1.
 CP2 -- CP2.
 <!-- /CP2 -->
 
+applied finding 1
```

## MANUAL_EXTERNAL_PLAN_REVIEW

not available (no previous review of this stage is recorded): review the whole bundle.
