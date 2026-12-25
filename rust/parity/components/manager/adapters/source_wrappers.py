"""Wrappers for `workflow_manager.source`; the rules are in `manager_wrappers.py`."""
import hashlib
import json
import os
import subprocess
from pathlib import Path


def constants():
    from workflow_manager import source

    names = ("PINS_SCHEMA_VERSION", "SOURCE_ENV", "CACHE_ENV", "DEFAULT_SOURCE", "PINNED_ONLY_ENV", "GITHUB_LISTING_URL",
             "LISTING_PAGE_SIZE", "FETCH_TIMEOUT_SECONDS", "MAX_ASSET_BYTES", "MAX_REDIRECTS",
             "DISCOVERY_TIMEOUT_SECONDS", "DISCOVERY_DEADLINE_SECONDS", "MAX_LISTING_BYTES", "MAX_SUMS_BYTES",
             "MAX_MANIFEST_ASSET_BYTES", "COMPLETE_NAME", "TREE_NAME", "SOURCE_NAME", "TRUST_PINNED",
             "TRUST_DISCOVERED", "AVAILABILITY_KINDS")
    return {name: getattr(source, name) for name in names}


def _pins(pins):
    return {"repository": pins.repository, "releases": pins.releases, "versions": pins.versions()}


def published_pins():
    from workflow_manager import source

    return _pins(source.load_pins())


def load_pins(path):
    from workflow_manager import source

    return _pins(source.load_pins(Path(path)))


def pinned_only(flag, environ):
    from workflow_manager import source

    return source.pinned_only(flag, environ)


def is_strict_version(texts):
    from workflow_manager import source

    return [source.is_strict_version(text) for text in texts]


def not_a_version(version, origin):
    from workflow_manager import source

    raise source.not_a_version(version, origin=origin)


def incompatible(version, needs, manager):
    from workflow_manager import source

    raise source.incompatible(version, needs, manager)


def log_once(messages):
    """`None` stands for `reset_logged_once()`."""
    from workflow_manager import source

    for message in messages:
        source.reset_logged_once() if message is None else source._log_once(message)


def select(option, environ):
    from workflow_manager import source

    found = source.ReleaseSource.select(option, environ)
    return {"value": found.value, "directory": None if found.directory is None else str(found.directory)}


def location(value, version, name):
    from workflow_manager import source

    return source.ReleaseSource(value).location(version, name)


def check_urls(urls):
    from workflow_manager import source

    return [_outcome(lambda: source._check_url(url)) for url in urls]


def cache_root(option, environ):
    from workflow_manager import source

    return str(source.cache_root(option, environ))


def parse_github_listing(text):
    from workflow_manager import source

    return source.parse_github_listing(text.encode("utf-8"))


def derive_pin(version, sums_text):
    from workflow_manager import source

    return source.derive_pin(version, sums_text)


def parse_sums_text(text, name):
    """Sorted: the order of the lines is not part of what is ported, since nothing uses it."""
    from workflow_manager import source

    return dict(sorted(source._parse_sums_text(text, name).items()))


def deadline(seconds):
    from workflow_manager import source

    return source.Deadline(seconds).timeout() == source.DISCOVERY_TIMEOUT_SECONDS


def _outcome(function):
    """What `function` did, as {frame tag: payload}."""
    import py_call

    tag, payload = py_call.outcome(function, [], {})
    if tag == "bytes":
        return {tag: hashlib.sha256(payload).hexdigest()}
    return {tag: py_call.decode(json.loads(payload)) if tag in ("json", "refusal") else payload.decode("utf-8")}


def _shell(command, *arguments):
    return subprocess.run(["sh", "-c", command, "sh", *map(str, arguments)], stdout=subprocess.PIPE,
                          stdin=subprocess.DEVNULL, check=True).stdout.decode("utf-8")


class _Web:
    """The answers that a case gives for its URLs, and what was asked."""

    def __init__(self, answers):
        self.answers, self.asked = answers, []

    def read(self, where, cap, deadline, headers=None):
        from workflow_manager import source

        self.asked.append([where, cap, (headers or {}).get("Accept")])
        answer = self.answers.get(where)
        if isinstance(answer, str):
            return answer.encode("utf-8")
        for kind, reason in (answer or {}).items():
            raise source.DiscoveryFailure(reason, expired=kind == "expired")
        raise source.ReleaseUnavailableError(f"cannot fetch {where}: no answer", kind="fetch-url", source=where)


def run(defaults, steps):
    """`run_steps`, with the case's own answers instead of a network."""
    from workflow_manager import source

    web = _Web(defaults.get("web") or {})
    source._http_read = web.read
    return run_steps(defaults, steps, web)


def run_steps(defaults, steps, web=None):
    """Calls in the working directory, one after the other. Each gives its outcome and the lines
    that changed in what the shell command `listing` prints; a snapshot is removed after that.
    The shell command `start` comes first, and `finally` empties the directory."""
    import tempfile

    # The shim gets the same from its command line.
    os.umask(0o022)
    os.environ["TMPDIR"], tempfile.tempdir = os.path.abspath("tmp"), None
    _shell(defaults["start"])
    results, before = [], _shell(defaults["listing"]).splitlines()
    for step in steps:
        held = []
        outcome = _outcome(lambda: _call({**defaults, **step}, web, held))
        after = _shell(defaults["listing"]).splitlines()
        results.append({"outcome": outcome, "changed": [f"- {line}" for line in before if line not in after]
                        + [f"+ {line}" for line in after if line not in before]})
        for release in held:
            release.close()
        before = after
    _shell(defaults["finally"])
    return results


def _call(step, web, held):
    from workflow_manager import source

    name, get = step["call"], step.get
    if name == "sh":
        return _shell(step["command"])
    pins = source.load_pins(Path(step["pins"]))
    parent = None if get("parent") is None else Path(step["parent"])

    def snapshot(release):
        held.append(release)
        return {"parent": os.path.relpath(release.root.parent), "version": release.version, "source": release.source}

    if name == "local_release":
        return snapshot(source.local_release(Path(step["directory"]), get("version"), pins, parent))

    def admit(release):
        if get("at_admit") is not None:
            _shell(step["at_admit"])
        if get("needs") is not None:
            raise source.incompatible(repr(release.version), step["needs"], "1.23.2")

    origin = None if step["source"] is None else source.ReleaseSource(step["source"])
    cache = source.ReleaseCache(step["root"], origin, pins, discover=step["discover"], admit=admit)
    if get("after_copy") is not None:
        cache._after_snapshot_copy = lambda copy, entry: _shell(step["after_copy"], copy, entry)
    version, deadline = get("version"), source.Deadline(get("seconds"))
    if name == "resolve":
        return snapshot(cache.resolve(version, snapshot_parent=parent, read_only=bool(get("read_only"))))
    if name == "ensure":
        return str(cache.ensure(version))
    if name == "cached":
        return cache.cached(version)
    if name == "cached_manifest":
        manifest = cache.cached_manifest(version)
        return None if manifest is None else hashlib.sha256(manifest).hexdigest()
    if name == "known_local":
        return cache.known_local()
    if name == "identity":
        return cache.identity()
    if name == "choose":
        chooser, offered = source.Chooser(cache, local=get("local") or (), floor=get("floor")), []
        walk = chooser.candidates()
        while len(offered) != get("take") and (found := next(walk, None)) is not None:
            offered.append(found)
        return {"offered": offered, "cut_by_floor": chooser.cut_by_floor, "offline": chooser.offline,
                "skipped": chooser.skipped}
    if name == "listing":
        return origin.listing(pins.repository, deadline)
    if name == "inspect":
        found = origin.inspect(version, deadline)
        return {"version": found.version, "pin": found.pin, "manifest": hashlib.sha256(found.manifest).hexdigest()}
    if name == "read":
        return hashlib.sha256(origin.read(version, step["name"], step["cap"], deadline)).hexdigest()
    if name == "fetch":
        return origin.fetch(version, step["name"], Path(step["dest"]))
    if name == "asked":
        asked, web.asked = web.asked, []
        return asked
    raise ValueError(f"no such call: {name}")
