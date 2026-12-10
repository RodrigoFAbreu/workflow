# CHANGES_SINCE_REVIEW.md -- reviewer convenience only: outside bundle_id and
# review_content_id. One section per review stage: read the one named for your role.
# Its stage's protected content, previous round -> this round, and that round's
# findings. A round may review only these changes (`Review scope: changes`); any
# APPROVE is a full review of the whole bundle; a role whose section is not
# available reviews the whole bundle.
work_item_id: wi
stage: implementation
review_content_id: db4f225205abde29f9f7655245989ab201634299f391a44d5c5152a846dfd82e
revision: 2
## LOCAL_MODEL_IMPLEMENTATION_REVIEW

previous_review_content_id: 90806be2c0614a682641764692141ada411fcd810d5c05b06386c52ead935f50
previous_revision: 1
previous_reviewed_implementation_head: 11a75faf8e9735601d7b56680b5e6fa140cac2cd

### Previous findings

# Review Decision

Status: APPROVE

Reviewer role: MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW
Reviewed bundle ID: 441ee86501b92174992a94e3e1893cff5447dba4efe6100c18b1a382c4a33a5a
Reviewed base commit: 668e12aa08f01f7d29c759c29a5caef4b63934e6
Work item: wi
Reviewed review_content_id: 90806be2c0614a682641764692141ada411fcd810d5c05b06386c52ead935f50

## Blocking findings

None.

### Changes

```diff
diff --git a/impl.txt b/impl.txt
index a6a84aa..a609090 100644
--- a/impl.txt
+++ b/impl.txt
@@ -1 +1 @@
-implement
+fix
```

## MANUAL_EXTERNAL_IMPLEMENTATION_REVIEW

not available (no previous review of this stage is recorded): review the whole bundle.
