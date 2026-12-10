# Bundle Manifest

stage: implementation
bundle_id: 6ef8ca19ace54dcfe8cf4222a95ed368c0bd856db418e92d2bde71aa7c999eb0
review_content_id: 10acbdd948cbcade88881af4001162f8bda3a6a2b92289462767c901119f0004
work_item_id: wi
work_item_type: process
base_commit: 58732b562ea617603899facb2fd0b18df8caee50
reviewed_implementation_head: fc59b740d74bdbe4b69abc3b745f491383caad6b
implementation_revision: 2
generation_head: 6fe997da6f12fe108818406760723b1feefe2659

## Protected paths
- `docs/ai-workflow/registry/wi-artifacts.json` — this file's own concrete, spelled-out path -- an editable-under-no-approval declarations file would let someone widen an exclusion and re-bless the resulting digest in the same session, with no gate ever having seen the classification change (OPUS-R25-006, OPUS-R26-004)
- `impl.txt` — test fixture content

## Protected prefixes (directories)
- `.claude/commands/` — this repository's own workflow command files -- process deliverable
- `scripts/` — this repository's own workflow tooling scripts -- process deliverable

## Excluded paths (exact match)
- `.gitignore` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)
- `AGENTS.md` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)
- `CLAUDE.md` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)
- `README.md` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)
- `build.gradle.kts` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)
- `docs/ACTIVE_MILESTONE.md` — written by this workflow's own commands (state/config persistence, the registry/requirements artifacts, the functional-review checklist, the roadmap/milestone archival) -- excluded so the machinery's own bookkeeping writes can never stale this item's approvals
- `docs/DOMAIN_GLOSSARY.md` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)
- `docs/PROJECT_BRIEF.md` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)
- `docs/ROADMAP.md` — written by this workflow's own commands (state/config persistence, the registry/requirements artifacts, the functional-review checklist, the roadmap/milestone archival) -- excluded so the machinery's own bookkeeping writes can never stale this item's approvals
- `docs/TECHNICAL_DECISIONS.md` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)
- `docs/UX_FLOWS.md` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)
- `docs/ai-workflow/WORKFLOW_CONFIG.json` — written by this workflow's own commands (state/config persistence, the registry/requirements artifacts, the functional-review checklist, the roadmap/milestone archival) -- excluded so the machinery's own bookkeeping writes can never stale this item's approvals
- `docs/ai-workflow/WORKFLOW_STATE.json` — written by this workflow's own commands (state/config persistence, the registry/requirements artifacts, the functional-review checklist, the roadmap/milestone archival) -- excluded so the machinery's own bookkeeping writes can never stale this item's approvals
- `docs/ai-workflow/WORKFLOW_V2_PLAN.md` — plan-stage-governed content for this or another work item -- reviewed and bound at the plan stage, never an implementation deliverable in its own right
- `docs/ai-workflow/registry/wi-registry.json` — plan-stage-governed content for this or another work item -- reviewed and bound at the plan stage, never an implementation deliverable in its own right
- `docs/ai-workflow/requirements/wi-mapping.json` — plan-stage-governed content for this or another work item -- reviewed and bound at the plan stage, never an implementation deliverable in its own right
- `gradle.properties` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)
- `gradlew` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)
- `gradlew.bat` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)
- `settings.gradle.kts` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)

## Excluded prefixes (directories)
- `.github/` — repository-wide territory neither work_item_type owns exclusively -- agent instructions, CI configuration, the agent-context inventory and the improvement backlog; a concurrent work item of either type may write here, so it is excluded for both rather than protected by one (salvage audit I8). An item whose deliverable genuinely is one of these must move that exact path into implementation_stage.protected_paths during SELF_REVIEWING_PLAN.
- `.workflow-manager/` — workflow_manager's own installation-record bookkeeping (which release is installed, managed/generated/merged file digests) -- tooling identity, never this or any other work item's own implementation-stage deliverable (workflow-2.5.0 CP9, symmetric with the plan-stage exclusion above)
- `app/` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)
- `config/` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)
- `docs/adr/` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)
- `docs/agent-context/` — repository-wide territory neither work_item_type owns exclusively -- agent instructions, CI configuration, the agent-context inventory and the improvement backlog; a concurrent work item of either type may write here, so it is excluded for both rather than protected by one (salvage audit I8). An item whose deliverable genuinely is one of these must move that exact path into implementation_stage.protected_paths during SELF_REVIEWING_PLAN.
- `docs/ai-workflow/` — the gate policy file lives here
- `docs/ai-workflow/archive/` — written by this workflow's own commands (state/config persistence, the registry/requirements artifacts, the functional-review checklist, the roadmap/milestone archival) -- excluded so the machinery's own bookkeeping writes can never stale this item's approvals
- `docs/ai-workflow/registry/` — written by this workflow's own commands (state/config persistence, the registry/requirements artifacts, the functional-review checklist, the roadmap/milestone archival) -- excluded so the machinery's own bookkeeping writes can never stale this item's approvals
- `docs/ai-workflow/requirements/` — written by this workflow's own commands (state/config persistence, the registry/requirements artifacts, the functional-review checklist, the roadmap/milestone archival) -- excluded so the machinery's own bookkeeping writes can never stale this item's approvals
- `docs/improvements/` — repository-wide territory neither work_item_type owns exclusively -- agent instructions, CI configuration, the agent-context inventory and the improvement backlog; a concurrent work item of either type may write here, so it is excluded for both rather than protected by one (salvage audit I8). An item whose deliverable genuinely is one of these must move that exact path into implementation_stage.protected_paths during SELF_REVIEWING_PLAN.
- `docs/milestones/` — written by this workflow's own commands (state/config persistence, the registry/requirements artifacts, the functional-review checklist, the roadmap/milestone archival) -- excluded so the machinery's own bookkeeping writes can never stale this item's approvals
- `gradle/` — outside this work item's own deliverable tree -- a concurrent work item of the other work_item_type may write here; excluded so it never stales this item's technical_approval (the implementation-stage counterpart of PRODUCT_SCOPE_JUSTIFICATION's own plan-stage reasoning)
