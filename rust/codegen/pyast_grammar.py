"""The PEG grammar model of CPython's parser generator (Tools/peg_generator),
rebuilt for the workflow-pyast port: the metagrammar parser for
Grammar/python.gram, the grammar node classes with pegen's string forms, the
keyword numbering, the synthetic-rule collection (`_tmp_N`, `_loop0_N`,
`_loop1_N`, `_gather_N`) and the left-recursion analysis.

Nothing here is imported from CPython: the C generator is not in the reference
checkout, so its behaviour is reconstructed from the generated Parser/parser.c
and checked against grammar/parser_c_rules.txt (`gen_pyast_parser.py
--check` and the freshness test fail on any difference). Standard library only.
"""
from __future__ import annotations

import ast
import re
from dataclasses import dataclass, field
from typing import Iterator, Optional, Union


# ------------------------------------------------------------------ nodes


class Leaf:
    def __init__(self, value: str):
        self.value = value

    def __iter__(self) -> Iterator["Node"]:
        return iter(())


class NameLeaf(Leaf):
    def __str__(self) -> str:
        return "$" if self.value == "ENDMARKER" else self.value


class StringLeaf(Leaf):
    def __str__(self) -> str:
        return self.value


class Rhs:
    def __init__(self, alts: list["Alt"]):
        self.alts = alts

    def __str__(self) -> str:
        return " | ".join(str(a) for a in self.alts)

    def __iter__(self):
        return iter(self.alts)

    @property
    def can_be_inlined(self) -> bool:
        if len(self.alts) != 1 or len(self.alts[0].items) != 1:
            return False
        # If the alternative has an action we cannot inline
        if getattr(self.alts[0], "action", None) is not None:
            return False
        return True


class Alt:
    def __init__(self, items: list["NamedItem"], action: Optional[str] = None):
        self.items = items
        self.action = action

    def __str__(self) -> str:
        return " ".join(str(i) for i in self.items)

    def __iter__(self):
        return iter(self.items)


class NamedItem:
    def __init__(self, name: Optional[str], item, type: Optional[str] = None):
        self.name = name
        self.item = item
        self.type = type

    def __str__(self) -> str:
        return str(self.item)

    def __iter__(self):
        yield self.item


class Forced:
    def __init__(self, node):
        self.node = node

    def __str__(self) -> str:
        return f"&&{self.node}"

    def __iter__(self):
        yield self.node


class Lookahead:
    sign = ""

    def __init__(self, node):
        self.node = node

    def __str__(self) -> str:
        return f"{self.sign}{self.node}"

    def __iter__(self):
        yield self.node


class PositiveLookahead(Lookahead):
    sign = "&"


class NegativeLookahead(Lookahead):
    sign = "!"


class Opt:
    def __init__(self, node):
        self.node = node

    def __str__(self) -> str:
        s = str(self.node)
        return f"[{s}]" if " " in s else f"{s}?"

    def __iter__(self):
        yield self.node


class Repeat:
    def __init__(self, node):
        self.node = node

    def __iter__(self):
        yield self.node


def repeat_str(node, suffix: str) -> str:
    s = str(node)
    return f"({s}){suffix}" if " " in s else f"{s}{suffix}"


class Repeat0(Repeat):
    def __str__(self) -> str:
        return repeat_str(self.node, "*")


class Repeat1(Repeat):
    def __str__(self) -> str:
        return repeat_str(self.node, "+")


class Gather(Repeat):
    def __init__(self, separator, node):
        self.separator = separator
        self.node = node

    def __str__(self) -> str:
        return f"{self.separator}.{self.node}+"

    def __iter__(self):
        yield self.separator
        yield self.node


class Group:
    def __init__(self, rhs: Rhs):
        self.rhs = rhs

    def __str__(self) -> str:
        return f"({self.rhs})"

    def __iter__(self):
        yield self.rhs


class Cut:
    def __str__(self) -> str:
        return "~"

    def __iter__(self):
        return iter(())


class Rule:
    def __init__(self, name: str, type: Optional[str], rhs: Rhs, memo: bool = False):
        self.name = name
        self.type = type
        self.rhs = rhs
        self.memo = memo
        self.left_recursive = False
        self.leader = False

    def is_loop(self) -> bool:
        return self.name.startswith("_loop")

    def is_gather(self) -> bool:
        return self.name.startswith("_gather")

    def __str__(self) -> str:
        res = f"{self.name}: {self.rhs}"
        if len(res) < 88:
            return res
        lines = [res.split(":")[0] + ":"]
        lines += [f"    | {alt}" for alt in self.rhs.alts]
        return "\n".join(lines)

    def flatten(self) -> Rhs:
        rhs = self.rhs
        if (not self.is_loop() and len(rhs.alts) == 1 and len(rhs.alts[0].items) == 1
                and isinstance(rhs.alts[0].items[0].item, Group)):
            rhs = rhs.alts[0].items[0].item.rhs
        return rhs

    def __iter__(self):
        yield self.rhs


def key(node) -> str:
    """The artificial-rule cache key. pegen's cache treats nodes with the same
    printed form as one (both `('.' | '...')*` and `('.' | '...')+` call
    `_tmp_158`, and `('as' NAME)` is one rule wherever it appears), so the
    printed form plus the node class is the key."""
    return f"{type(node).__name__}:{node}"


# ------------------------------------------------------------------ parsing


TOKEN_RE = re.compile(r"""
    (?P<ws>[ \t\r\n]+|\#[^\n]*)
  | (?P<name>[A-Za-z_][A-Za-z_0-9]*)
  | (?P<string>'[^'\n]*'|"[^"\n]*")
  | (?P<op>&&|[()\[\]|:?*+.&!~=$]|\{)
""", re.X)


@dataclass
class Grammar:
    rules: dict[str, Rule]
    metas: dict[str, str] = field(default_factory=dict)


class GrammarParser:
    """The metagrammar (Tools/peg_generator/pegen/metagrammar.gram) over the
    rule text; actions and annotations are kept as raw text."""

    def __init__(self, text: str):
        self.text = text
        self.pos = 0

    def error(self, msg: str):
        line = self.text.count("\n", 0, self.pos) + 1
        raise SyntaxError(f"python.gram line {line}: {msg}")

    def skip(self):
        while True:
            m = TOKEN_RE.match(self.text, self.pos)
            if m and m.lastgroup == "ws":
                self.pos = m.end()
            else:
                return

    def peek(self) -> tuple[str, str]:
        self.skip()
        if self.pos >= len(self.text):
            return ("eof", "")
        m = TOKEN_RE.match(self.text, self.pos)
        if not m:
            self.error(f"bad character {self.text[self.pos]!r}")
        return (m.lastgroup, m.group())

    def next(self) -> tuple[str, str]:
        tok = self.peek()
        if tok[0] != "eof":
            self.pos += len(tok[1])
        return tok

    def expect(self, value: str):
        tok = self.next()
        if tok[1] != value:
            self.error(f"expected {value!r}, got {tok[1]!r}")

    def balanced(self, open_: str, close: str) -> str:
        """Raw text up to the matching close bracket (the open one consumed)."""
        depth = 1
        start = self.pos
        i = self.pos
        while i < len(self.text):
            c = self.text[i]
            if c in "\"'":
                j = i + 1
                while self.text[j] != c:
                    j += 2 if self.text[j] == "\\" else 1
                i = j + 1
                continue
            if c == open_:
                depth += 1
            elif c == close:
                depth -= 1
                if depth == 0:
                    self.pos = i + 1
                    return self.text[start:i]
            i += 1
        self.error("unbalanced brackets")

    def parse(self) -> Grammar:
        metas = {}
        rules: dict[str, Rule] = {}
        # Metas: @name followed by a triple-quoted string, a string or a name.
        while True:
            self.skip()
            if not self.text.startswith("@", self.pos):
                break
            m = re.compile(r"@(\w+)\s+('''.*?'''|\"\"\".*?\"\"\"|'[^']*'|\w+)", re.S).match(self.text, self.pos)
            if not m:
                self.error("bad meta")
            metas[m.group(1)] = m.group(2)
            self.pos = m.end()
        while self.peek()[0] != "eof":
            rule = self.rule()
            rules[rule.name] = rule
        return Grammar(rules, metas)

    def rule(self) -> Rule:
        kind, name = self.next()
        if kind != "name":
            self.error("rule name expected")
        typ = None
        memo = False
        if self.peek()[1] == "[":
            self.next()
            typ = self.balanced("[", "]").strip()
        if self.peek()[1] == "(":
            self.next()
            self.expect("memo")
            self.expect(")")
            memo = True
        self.expect(":")
        if self.peek()[1] == "|":
            self.next()
        alts = [self.alt()]
        while self.peek()[1] == "|":
            self.next()
            alts.append(self.alt())
        return Rule(name, typ, Rhs(alts), memo)

    def at_rule_start(self) -> bool:
        """A NAME at column 0 starts the next rule."""
        self.skip()
        return self.pos == 0 or self.text[self.pos - 1] == "\n"

    def alt(self) -> Alt:
        items = []
        action = None
        while True:
            tok = self.peek()
            if tok[0] == "eof" or tok[1] in ("|", ")", "]") or (tok[0] == "name" and self.at_rule_start()):
                break
            if tok[1] == "{":
                self.next()
                action = self.balanced("{", "}").strip()
                break
            if tok[1] == "$":
                self.next()
                items.append(NamedItem(None, NameLeaf("ENDMARKER")))
                continue
            items.append(self.named_item())
        if not items:
            self.error("empty alternative")
        return Alt(items, action)

    def named_item(self) -> NamedItem:
        tok = self.peek()
        if tok[0] == "name":
            save = self.pos
            self.next()
            typ = None
            if self.peek()[1] == "[":
                self.next()
                typ = self.balanced("[", "]").strip()
            if self.peek()[1] == "=":
                self.next()
                return NamedItem(tok[1], self.item(), typ)
            self.pos = save
        if tok[1] == "&&":
            self.next()
            return NamedItem(None, Forced(self.atom()))
        if tok[1] == "&":
            self.next()
            return NamedItem(None, PositiveLookahead(self.atom()))
        if tok[1] == "!":
            self.next()
            return NamedItem(None, NegativeLookahead(self.atom()))
        if tok[1] == "~":
            self.next()
            return NamedItem(None, Cut())
        return NamedItem(None, self.item())

    def item(self):
        if self.peek()[1] == "[":
            self.next()
            rhs = self.alts_until("]")
            return Opt(rhs)
        atom = self.atom()
        nxt = self.peek()[1]
        if nxt == "?":
            self.next()
            return Opt(atom)
        if nxt == "*":
            self.next()
            return Repeat0(atom)
        if nxt == "+":
            self.next()
            return Repeat1(atom)
        if nxt == ".":
            save = self.pos
            self.next()
            node = self.atom()
            if self.peek()[1] == "+":
                self.next()
                return Gather(atom, node)
            self.pos = save
        return atom

    def alts_until(self, close: str) -> Rhs:
        alts = [self.alt()]
        while self.peek()[1] == "|":
            self.next()
            alts.append(self.alt())
        self.expect(close)
        return Rhs(alts)

    def atom(self):
        kind, value = self.next()
        if value == "(":
            return Group(self.alts_until(")"))
        if kind == "name":
            return NameLeaf(value)
        if kind == "string":
            return StringLeaf(value)
        self.error(f"unexpected {value!r}")


def parse_grammar(text: str) -> Grammar:
    return GrammarParser(text).parse()


# ------------------------------------------------------------------ analysis


def walk(node) -> Iterator:
    """Pre-order traversal in pegen's GrammarVisitor order."""
    yield node
    for child in node:
        yield from walk(child)


def is_keyword(value: str) -> bool:
    return bool(re.match(r"[a-zA-Z_]\w*\Z", ast.literal_eval(value)))


class Generator:
    """The parts of pegen's ParserGenerator and CCallMakerVisitor that decide
    names and numbers: keyword types, artificial rules, rule types."""

    def __init__(self, grammar: Grammar):
        self.grammar = grammar
        self.all_rules: dict[str, Rule] = dict(grammar.rules)
        self.keywords: dict[str, int] = {}
        self.soft_keywords: list[str] = []
        self.keyword_counter = 499
        self.counter = 0
        self.cache: dict[str, str] = {}
        self.collect_keywords()
        self.collect_rules()
        self.compute_left_recursives()

    # KeywordCollectorVisitor: a number per keyword *occurrence* (pegen compares
    # the quoted value with unquoted keys, so every occurrence draws a number and
    # the last one wins).
    def collect_keywords(self):
        for rule in list(self.all_rules.values()):
            for node in walk(rule):
                if isinstance(node, StringLeaf):
                    val = ast.literal_eval(node.value)
                    if re.match(r"[a-zA-Z_]\w*\Z", val):
                        if node.value.endswith("'"):
                            self.keyword_counter += 1
                            self.keywords[val] = self.keyword_counter
                        elif val not in self.soft_keywords:
                            self.soft_keywords.append(val)

    # RuleCollectorVisitor + CCallMakerVisitor: artificial rules.
    def collect_rules(self):
        done: set[str] = set()
        while True:
            todo = [n for n in list(self.all_rules) if n not in done]
            if not todo:
                break
            done = set(self.all_rules)
            for name in todo:
                for alt in self.all_rules[name].flatten().alts:
                    for item in alt.items:
                        self.call(item.item)

    def call(self, node) -> Optional[str]:
        """Visit an item as the call maker does; returns the artificial rule
        it calls, if any."""
        if isinstance(node, (NameLeaf, StringLeaf, Cut)):
            return None
        if isinstance(node, (Opt, Forced)):
            if isinstance(node, Forced) and isinstance(node.node, Group):
                return self.call_rhs(node.node.rhs)
            return self.call(node.node)
        if isinstance(node, Lookahead):
            return self.call(node.node)
        if isinstance(node, Group):
            return self.call_rhs(node.rhs)
        if isinstance(node, Rhs):
            return self.call_rhs(node)
        if isinstance(node, (Repeat0, Repeat1)) and not isinstance(node, Gather):
            k = key(node)
            if k not in self.cache:
                self.counter += 1
                prefix = "_loop1_" if isinstance(node, Repeat1) else "_loop0_"
                name = f"{prefix}{self.counter}"
                self.all_rules[name] = Rule(name, None, Rhs([Alt([NamedItem(None, node.node)])]))
                self.cache[k] = name
            return self.cache[k]
        if isinstance(node, Gather):
            k = key(node)
            if k not in self.cache:
                self.counter += 1
                loop = f"_loop0_{self.counter}"
                self.all_rules[loop] = Rule(loop, None, Rhs([Alt(
                    [NamedItem(None, node.separator), NamedItem("elem", node.node)], action="elem")]))
                self.counter += 1
                name = f"_gather_{self.counter}"
                self.all_rules[name] = Rule(name, None, Rhs([Alt(
                    [NamedItem("elem", node.node), NamedItem("seq", NameLeaf(loop))])]))
                self.cache[k] = name
            return self.cache[k]
        raise TypeError(f"unexpected node {node!r}")

    def call_rhs(self, rhs: Rhs) -> Optional[str]:
        k = key(rhs)
        if k in self.cache:
            return self.cache[k]
        if rhs.can_be_inlined:
            return self.call(rhs.alts[0].items[0].item)
        self.counter += 1
        name = f"_tmp_{self.counter}"
        self.all_rules[name] = Rule(name, None, rhs)
        self.cache[k] = name
        return name

    # Left recursion: pegen's NullableVisitor and InitialNamesVisitor, quirks
    # included (their visit_LookAhead methods never match the PositiveLookahead
    # and NegativeLookahead classes, so a lookahead is visited generically: not
    # nullable, and its names count as initial names).
    def nullables(self) -> set[int]:
        visited: set[str] = set()
        nullable: set[int] = set()  # rule names and id() of NamedItems

        def visit(node) -> bool:
            if isinstance(node, Rule):
                if node.name in visited:
                    return False
                visited.add(node.name)
                if visit(node.rhs):
                    nullable.add(id(node))
                return id(node) in nullable
            if isinstance(node, Rhs):
                return any(visit(a) for a in node.alts)
            if isinstance(node, Alt):
                for item in node.items:
                    if not visit(item):
                        return False
                return True
            if isinstance(node, NamedItem):
                if visit(node.item):
                    nullable.add(id(node))
                return id(node) in nullable
            if isinstance(node, (Forced, Opt, Repeat0)) and not isinstance(node, Gather):
                return True
            if isinstance(node, (Repeat1, Gather, Cut)):
                return False
            if isinstance(node, Group):
                return visit(node.rhs)
            if isinstance(node, NameLeaf):
                if node.value in self.all_rules:
                    return visit(self.all_rules[node.value])
                return False
            if isinstance(node, StringLeaf):
                return not node.value
            # Lookaheads: generic_visit visits the children and returns None.
            for child in node:
                visit(child)
            return False

        for rule in self.all_rules.values():
            visit(rule)
        return nullable

    def first_graph(self) -> dict[str, set[str]]:
        nullable = self.nullables()

        def names(node) -> set[str]:
            if isinstance(node, Alt):
                out: set[str] = set()
                for item in node.items:
                    out |= names(item)
                    if id(item) not in nullable:
                        break
                return out
            if isinstance(node, (Forced, Cut)):
                return set()
            if isinstance(node, NameLeaf):
                return {node.value}
            if isinstance(node, StringLeaf):
                return set()
            out = set()
            for child in node:
                out |= names(child)
            return out

        return {name: names(rule) for name, rule in self.all_rules.items()}

    def compute_left_recursives(self):
        graph = self.first_graph()
        for scc in strongly_connected_components(list(graph), graph):
            if len(scc) > 1:
                for name in scc:
                    self.all_rules[name].left_recursive = True
                # A leader every cycle goes through; the smallest name of the candidates.
                leaders = set(scc)
                for start in sorted(scc):
                    for cycle in find_cycles_in_scc(graph, scc, start):
                        leaders -= scc - set(cycle)
                if not leaders:
                    raise ValueError(f"SCC {scc} has no leadership candidate")
                self.all_rules[min(leaders)].leader = True
                continue
            name = next(iter(scc))
            if name in graph[name]:
                self.all_rules[name].left_recursive = True
                self.all_rules[name].leader = True

    def rule_types(self) -> dict[str, int]:
        return {name: 1000 + i for i, name in enumerate(self.all_rules)}


def find_cycles_in_scc(graph: dict[str, set[str]], scc: set[str], start: str) -> Iterator[list[str]]:
    """The simple cycles through `start` inside `scc` (pegen's sccutils)."""
    def dfs(node: str, path: list[str]):
        for child in sorted(graph.get(node, ())):
            if child not in scc:
                continue
            if child == start:
                yield path + [child]
            elif child not in path:
                yield from dfs(child, path + [child])
    yield from dfs(start, [start])


def strongly_connected_components(vertices, edges) -> list[set[str]]:
    """Tarjan's algorithm, iterative."""
    index: dict[str, int] = {}
    low: dict[str, int] = {}
    stack: list[str] = []
    on_stack: set[str] = set()
    out: list[set[str]] = []
    counter = 0
    for root in vertices:
        if root in index:
            continue
        work = [(root, iter(sorted(edges.get(root, ()))))]
        index[root] = low[root] = counter
        counter += 1
        stack.append(root)
        on_stack.add(root)
        while work:
            v, it = work[-1]
            advanced = False
            for w in it:
                if w not in edges:
                    continue
                if w not in index:
                    index[w] = low[w] = counter
                    counter += 1
                    stack.append(w)
                    on_stack.add(w)
                    work.append((w, iter(sorted(edges.get(w, ())))))
                    advanced = True
                    break
                if w in on_stack:
                    low[v] = min(low[v], index[w])
            if advanced:
                continue
            work.pop()
            if work:
                low[work[-1][0]] = min(low[work[-1][0]], low[v])
            if low[v] == index[v]:
                comp = set()
                while True:
                    w = stack.pop()
                    on_stack.discard(w)
                    comp.add(w)
                    if w == v:
                        break
                out.append(comp)
    return out


def manifest(gen: Generator) -> str:
    """The text tools/extract_parser_c_manifest.py extracts from parser.c,
    rebuilt from the generator's own decisions."""
    out = []
    by_len: dict[int, list[tuple[str, int]]] = {}
    for word, num in gen.keywords.items():
        by_len.setdefault(len(word), []).append((word, num))
    n_lists = max(by_len) + 1 if by_len else 0
    for length in range(n_lists):
        for word, num in by_len.get(length, []):
            out.append(f"K {length} {word} {num}")
    for word in sorted(gen.soft_keywords):
        out.append(f"S {word}")
    for name, num in gen.rule_types().items():
        out.append(f"T {name} {num}")
    for name, rule in gen.all_rules.items():
        if rule.left_recursive:
            out.append(f"L {name}")
        text = str(rule)
        if "\n" in text:
            first, *rest = text.split("\n")
            body = " ".join(x.strip() for x in rest)
            out.append(f"R {first} {body}")
        else:
            out.append(f"R {text}")
    return "\n".join(out) + "\n"
