"""Which cases of a component use which of its helper files (README.md, "Components").

A helper is a file under a component's `adapters/`, `fixtures/` or `tools/`. A case uses the
helpers that its own files name, the ones those name, and so on. A name is the file's name, with
or without its ending, or a folder that holds the file inside one of the three, in any import
(whatever it is called afterwards) or any string: an argument list, a path, a shell script, a
program in a string. Comments and docstrings of a module do not count. A name with a gap in it,
such as f"{kind}_wrappers", names every helper that fits. A module that imports or runs something
whose name an expression makes on the spot may use any helper, so each of its cases uses every one.

A name that a helper only receives (`__import__(plan["module"])`, f"{stem}.py") needs no rule of its
own: whoever wrote it down is itself a file of the case. What stays invisible is a name put together
from pieces too short to tell, and a file found by listing a folder. `tools/trace_uses.py` finds
those: it compares this module with the files that the cases really open.
"""
import ast
import json
import re
import subprocess
from functools import lru_cache

FOLDERS = ("adapters/", "fixtures/", "tools/")
#: `function` cases run this without naming it (`parity.Case.command`).
CALLER = "adapters/py_call.py"
#: A gap in a name: `{x}`, `%s`, `$x`, `${x}`, `*`, or an expression in a string.
GAP = "\0"
_GAP_RX = re.compile(r"\{[^{}\s]*\}|%[sdr]|\$\{\w+\}|\$\w+|\*+")
_WORD_RX = re.compile(r"[\w.\0-]+", re.ASCII)
_STEM_RX = re.compile(r"\w+", re.ASCII)
#: What a word with a gap must still say, besides its ending, to name anything. `*.json` says
#: nothing: the rest of a file's name counts wherever it is written.
_TELLING_RX = re.compile(r"\w{4}", re.ASCII)
_ENDING_RX = re.compile(r"(?<=.)(\.tar)?\.[A-Za-z]\w*$", re.ASCII)
#: Calls that import or run what an argument names, and those that run a program in a string.
_NAMED = {"__import__", "import_module", "run_module", "run_path", "spec_from_file_location"}
_TEXTS = {"eval", "exec", "compile"}


class Unreadable(Exception):
    """The uses cannot be told: every case counts."""


def names_in(text):
    """The names in a text: its words, and the words with a gap in them."""
    found = set()
    # Also as it stands: what looks like a gap may be a name, as in `{"module":"name"}`.
    for word in _WORD_RX.findall(text) + _WORD_RX.findall(_GAP_RX.sub(GAP, text)):
        word = word.strip(".-")
        found.add(word)
        if GAP not in word:
            found.update(_STEM_RX.findall(word))
    return found


def _joined(node):
    """The text of a string expression, with a GAP for each part that is not constant; None for
    any other expression."""
    if isinstance(node, ast.Constant):
        if isinstance(node.value, bytes):
            return node.value.decode("latin-1")
        return node.value if isinstance(node.value, str) else None
    if isinstance(node, ast.JoinedStr):
        return "".join(_joined(part) or GAP for part in node.values)
    if isinstance(node, ast.BinOp) and isinstance(node.op, ast.Add):
        left, right = _joined(node.left), _joined(node.right)
        return None if left is None and right is None else (left or GAP) + (right or GAP)
    return None


def _docstrings(tree):
    return {id(node.body[0].value) for node in ast.walk(tree)
            if isinstance(node, (ast.Module, ast.ClassDef, ast.FunctionDef, ast.AsyncFunctionDef)) and node.body
            and isinstance(node.body[0], ast.Expr) and isinstance(node.body[0].value, ast.Constant)}


def _made_up(node):
    """Whether an expression makes a name on the spot: not a constant, and not a value that
    somebody else wrote down (a variable, an attribute or an item)."""
    return not isinstance(node, (ast.Constant, ast.Name, ast.Attribute, ast.Subscript))


def module_names(source):
    """(names, open): what a Python helper names, and whether it may run a helper that nothing
    names."""
    from parity import _getattr_alias, _getattr_modules, _renamed_imports

    try:
        tree = ast.parse(source)
    except (SyntaxError, ValueError) as exc:
        raise Unreadable(str(exc)) from exc
    parents = {child: node for node in ast.walk(tree) for child in ast.iter_child_nodes(node)}
    skipped, names, open_ = _docstrings(tree), set(), False
    for node in ast.walk(tree):
        if isinstance(node, ast.Import):
            names.update(part for alias in node.names for part in alias.name.split("."))
            open_ |= any(_renamed_imports(node))
        elif isinstance(node, ast.ImportFrom):
            names.update((node.module or "").split("."))
            names.update(alias.name for alias in node.names)
            open_ |= any(_renamed_imports(node)) or any(alias.name in _NAMED and alias.asname
                                                        for alias in node.names)
        elif isinstance(node, ast.Call):
            called = getattr(node.func, "id", getattr(node.func, "attr", None))
            if called in _NAMED:
                open_ |= not node.args or any(_made_up(arg) for arg in node.args[:2])
            elif called in _TEXTS and isinstance(node.func, ast.Name):
                open_ |= any(GAP in (_joined(arg) or "") for arg in node.args[:1])
            open_ |= bool(_getattr_modules(node))
        elif isinstance(node, ast.Subscript):
            if isinstance(node.value, ast.Attribute) and node.value.attr == "modules":
                open_ |= _made_up(node.slice)
        elif isinstance(node, ast.Name) and node.id == "__import__":
            parent = parents[node]
            open_ |= not (isinstance(parent, ast.Call) and parent.func is node)
        if not isinstance(node, (ast.Constant, ast.JoinedStr, ast.BinOp)) or id(node) in skipped:
            continue
        text = _joined(node)
        if text:
            names |= names_in(text)
    return names, open_ or any(_getattr_alias(node, parents) and "importlib" in names for node in ast.walk(tree))


def as_text(data):
    """A data file's text; an archive or another binary file names nothing."""
    return "" if b"\0" in data else data.decode("utf-8", "replace")


def known_as(path):
    """The names of a helper: its file name, that without its ending, and the folders that hold it."""
    _, *folders, name = path.split("/")
    name = name.strip(".-")
    return {name, _ENDING_RX.sub("", name), *(folder.strip(".-") for folder in folders)} - {""}


def helper_names(path, data):
    """`module_names` of any helper: the text of a file that is not Python counts as it stands."""
    if not path.endswith(".py"):
        return names_in(as_text(data)), False
    try:
        return module_names(data.decode("utf-8"))
    except (UnicodeDecodeError, Unreadable) as exc:
        raise Unreadable("%s cannot be read: %s" % (path, exc)) from exc


@lru_cache(maxsize=None)
def _gap_rx(word):
    return re.compile(".*".join(map(re.escape, re.split(GAP + "+", word))), re.DOTALL)


class Uses:
    """The uses of one component's files at one revision. `helpers` is {path inside the component:
    bytes} and `cases` {case id: {path inside the case: bytes}}: `case.json` and `input/`.
    `gone` holds the ids of cases that are no more."""

    def __init__(self, helpers, cases, gone=()):
        self.cases = set(cases)
        self.ids = self.cases | set(gone)
        self.paths = {}
        for path in helpers:
            for known in known_as(path):
                self.paths.setdefault(known, set()).add(path)
        self.known, self.fitting = frozenset(self.paths), {}
        self.named, self.whole = {}, set()
        self.helper_names_cases = {}
        for path, data in sorted(helpers.items()):
            words, open_ = helper_names(path, data)
            self.named[path] = (set(helpers) if open_ else self.fits(words)) - {path}
            self.helper_names_cases[path] = words & self.ids
            if open_:
                self.whole.add(path)
        self.start, self.calls, self.cases_named = {}, {}, {}
        for case, files in cases.items():
            self.start[case] = self._case(case, files)

    def fits(self, words):
        found = set()
        for word in words:
            if GAP not in word:
                found |= self.paths.get(word, set())
                continue
            if word not in self.fitting:
                self.fitting[word] = {path for name in self.known if _TELLING_RX.search(_ENDING_RX.sub("", word))
                                      and _gap_rx(word).fullmatch(name) for path in self.paths[name]}
            found |= self.fitting[word]
        return found

    def _case(self, case, files):
        found, others = set(), self.cases_named.setdefault(case, set())
        for path, data in files.items():
            text = as_text(data)
            if path == "case.json":
                try:
                    spec = json.loads(data.decode("utf-8"))
                except ValueError as exc:
                    raise Unreadable("%s/case.json cannot be read: %s" % (case, exc)) from exc
                if not isinstance(spec, dict):
                    raise Unreadable("%s/case.json is not an object" % case)
                function = spec.pop("function", None)
                spec = {key: value for key, value in spec.items() if key not in ("id", "note", "defect")}
                if function is not None:
                    called = str((function or {}).get("python")).split(".") + [""]
                    self.calls[case] = (called[0], called[1])
                    found.add(CALLER)
                    found |= self.fits(called[:-1]) | self.fits(names_in(json.dumps(function, ensure_ascii=False)))
                text = json.dumps(spec, ensure_ascii=False)
                # JSON writes a tab or a line break as a letter that would grow onto a name.
                text = re.sub(r"\\[bfnrt]", " ", text)
            words = names_in(text)
            found |= self.fits(words)
            others |= words & self.ids
        return found

    def reached(self, start):
        found, todo = set(), list(start)
        while todo:
            path = todo.pop()
            if path not in found:
                found.add(path)
                todo.extend(self.named.get(path, ()))
        return found

    @property
    def of_case(self):
        """{case: the helpers it uses}."""
        if not hasattr(self, "_of_case"):
            closure = {path: self.reached([path]) for path in self.named}
            self._of_case = {case: set().union(*(closure.get(path, {path}) for path in start))
                             for case, start in self.start.items()}
        return self._of_case

    def users(self, path):
        """The cases that use a helper."""
        return {case for case, used in self.of_case.items() if path in used}

    def readers(self, case_id):
        """The other cases that name a case, themselves or in a helper they use: they may read
        its files."""
        naming = {path for path, ids in self.helper_names_cases.items() if case_id in ids}
        return {case for case, used in self.of_case.items()
                if case != case_id and (naming & used or case_id in self.cases_named[case])}

    def only_calling(self, path):
        """{case: the name it calls} of the cases that use a module of `adapters/` only because
        their `function.python` calls a name in it."""
        module, out = path[len("adapters/"):-3], {}
        for case, (called, name) in self.calls.items():
            others = self.start[case] - {path}
            if called == module and path not in self.reached(others):
                out[case] = name
        return out


def read(repo, revision, folder, gone=()):
    """The `Uses` of the component folder (repository path with a final slash) at a revision."""
    def git(*args, data=None):
        proc = subprocess.run(["git", "-C", str(repo), *args], capture_output=True,
                              **({"input": data} if data is not None else {"stdin": subprocess.DEVNULL}))
        if proc.returncode:
            raise Unreadable("git %s failed: %s" % (args[0], proc.stderr.decode("utf-8", "replace").strip()))
        return proc.stdout

    wanted, helpers, cases = [], {}, {}
    listing = git("ls-tree", "-r", "-z", revision, "--", *(folder + name for name in (*FOLDERS, "cases/")))
    for entry in listing.split(b"\0"):
        if not entry:
            continue
        head, _, name = entry.partition(b"\t")
        mode, kind, digest = head.split()
        path = name.decode("utf-8", "surrogateescape")[len(folder):]
        if path.startswith(FOLDERS):
            if mode == b"120000" or kind != b"blob":
                raise Unreadable("%s is not a regular file" % path)
            wanted.append((digest, helpers, path))
        elif kind == b"blob":
            before, found, rest = path[len("cases/"):].partition("/input/")
            if found or before.endswith("/case.json"):
                case = before if found else before[:-len("/case.json")]
                wanted.append((digest, cases.setdefault(case.rsplit("/", 1)[-1], {}),
                               "input/" + rest if found else "case.json"))
    out, position = git("cat-file", "--batch", data=b"".join(digest + b"\n" for digest, _, _ in wanted)), 0
    for _, target, path in wanted:
        end = out.index(b"\n", position)
        size = int(out[position:end].split()[2])
        target[path] = out[end + 1:end + 1 + size]
        position = end + size + 2
    for case, files in cases.items():
        if "case.json" not in files:
            raise Unreadable("%s holds an input without a case.json" % case)
    return Uses(helpers, cases, gone)
