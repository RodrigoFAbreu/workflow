"""Reference implementation steps for slice A2c."""
from step import Opt, Step, ws


def entry_check(ctx):
    status = ws.implementing_entry_status(ctx.repo_root, ctx.work_item, ctx.work_item["base_commit"])
    return "checked", {"status": status}, None


STEPS = (Step("impl", "entry-check", {"--work-item": Opt()}, entry_check),)
