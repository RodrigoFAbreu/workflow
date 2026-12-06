//! The AST: an arena of nodes whose kinds and fields come from `Python.asdl`
//! (`generated/ast.rs`), and `walk`, the order `ast.walk` visits them in.
//!
//! Nodes live in one vector and refer to each other by index, so neither
//! dropping nor walking a deep tree (a long `a + b + ...` chain is as deep as
//! it is long) recurses.

use std::collections::VecDeque;
use std::fmt;
use std::sync::Arc;

pub use crate::generated::ast::Kind;
use crate::generated::ast::{FIELDS, KIND_NAMES, KIND_TYPES, LOCATED, SIMPLE};

/// The index of a node in its [`Ast`].
pub type NodeId = u32;

/// How a field's value is typed in `Python.asdl`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ty {
    /// Another AST node (expr, stmt, arg, ...).
    Node,
    /// A member of a simple sum (`Load`, `Add`, `Eq`, ...).
    Simple,
    /// `identifier`.
    Ident,
    /// `int`.
    Int,
    /// `string`.
    Str,
    /// `constant`.
    Constant,
}

/// One field of a kind.
#[derive(Clone, Copy, Debug)]
pub struct FieldSpec {
    /// The field name.
    pub name: &'static str,
    /// Its type.
    pub ty: Ty,
    /// `?`: may be absent.
    pub opt: bool,
    /// `*`: a list.
    pub seq: bool,
}

impl Kind {
    /// The Python class name.
    pub fn name(self) -> &'static str {
        KIND_NAMES[self as usize]
    }

    /// The ASDL type the kind belongs to (`expr`, `stmt`, `arg`, ...).
    pub fn type_name(self) -> &'static str {
        KIND_TYPES[self as usize]
    }

    /// The fields, in `_fields` order.
    pub fn fields(self) -> &'static [FieldSpec] {
        FIELDS[self as usize]
    }

    /// Whether the kind has location attributes.
    pub fn located(self) -> bool {
        LOCATED[self as usize]
    }

    /// Whether the kind is a simple-sum singleton.
    pub fn simple(self) -> bool {
        SIMPLE[self as usize]
    }
}

/// A `str` value: code points, so that the lone surrogates an escape such as
/// `"\ud800"` produces are representable.
#[derive(Clone, PartialEq, Eq, Default)]
pub struct PyStr(pub Arc<[u32]>);

impl PyStr {
    /// From text.
    pub fn from_text(s: &str) -> PyStr {
        PyStr(s.chars().map(|c| c as u32).collect())
    }

    /// From code points.
    pub fn from_cps(cps: Vec<u32>) -> PyStr {
        PyStr(cps.into())
    }

    /// The length in code points.
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether the string is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// UTF-8 with surrogates encoded as three bytes (`surrogatepass`).
    pub fn to_utf8_surrogatepass(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.0.len());
        for &cp in self.0.iter() {
            match char::from_u32(cp) {
                Some(c) => {
                    let mut b = [0; 4];
                    out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
                }
                None => {
                    out.push(0xE0 | (cp >> 12) as u8);
                    out.push(0x80 | ((cp >> 6) & 0x3F) as u8);
                    out.push(0x80 | (cp & 0x3F) as u8);
                }
            }
        }
        out
    }

    /// The text, with any surrogate replaced by U+FFFD.
    pub fn to_string_lossy(&self) -> String {
        self.0
            .iter()
            .map(|&cp| char::from_u32(cp).unwrap_or('\u{FFFD}'))
            .collect()
    }
}

impl fmt::Debug for PyStr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.to_string_lossy())
    }
}

/// A `constant` value.
#[derive(Clone, Debug, PartialEq)]
pub enum Const {
    /// `None`.
    None,
    /// `True`.
    True,
    /// `False`.
    False,
    /// `...`.
    Ellipsis,
    /// An `int`, as its literal (underscores removed).
    Int(Arc<str>),
    /// A `float`, as its literal (underscores removed).
    Float(Arc<str>),
    /// A `complex`, as its literal (underscores removed).
    Complex(Arc<str>),
    /// A `str`.
    Str(PyStr),
    /// A `bytes`.
    Bytes(Arc<[u8]>),
}

impl Const {
    /// The Python type name of the value.
    pub fn type_name(&self) -> &'static str {
        match self {
            Const::None => "NoneType",
            Const::True | Const::False => "bool",
            Const::Ellipsis => "ellipsis",
            Const::Int(_) => "int",
            Const::Float(_) => "float",
            Const::Complex(_) => "complex",
            Const::Str(_) => "str",
            Const::Bytes(_) => "bytes",
        }
    }
}

/// A field value.
#[derive(Clone, Debug, PartialEq)]
pub enum F {
    /// `None` (an absent optional field).
    Null,
    /// A node.
    Node(NodeId),
    /// A simple-sum singleton.
    Simple(Kind),
    /// A list.
    Seq(Vec<F>),
    /// An identifier.
    Ident(Arc<str>),
    /// An int.
    Int(i64),
    /// A string field (`type_comment`, `kind`, `tag`).
    Str(PyStr),
    /// A constant.
    Const(Const),
}

/// A source span: lines from 1, columns as UTF-8 byte offsets, as CPython's AST
/// stores them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Loc {
    /// `lineno`.
    pub lineno: i32,
    /// `col_offset`.
    pub col_offset: i32,
    /// `end_lineno`.
    pub end_lineno: i32,
    /// `end_col_offset`.
    pub end_col_offset: i32,
}

/// One node.
#[derive(Clone, Debug)]
pub struct Node {
    /// The kind.
    pub kind: Kind,
    /// The field values, in `_fields` order.
    pub fields: Vec<F>,
    /// The location (all zero for a kind without location attributes).
    pub loc: Loc,
}

/// The node arena.
#[derive(Default)]
pub struct Ast {
    /// The nodes; a [`NodeId`] indexes this.
    pub nodes: Vec<Node>,
}

impl Ast {
    /// Add a node.
    pub fn push(&mut self, node: Node) -> NodeId {
        let id = self.nodes.len() as NodeId;
        self.nodes.push(node);
        id
    }

    /// A node.
    pub fn node(&self, id: NodeId) -> &Node {
        &self.nodes[id as usize]
    }

    /// A field of a node by name.
    pub fn field(&self, id: NodeId, name: &str) -> Option<&F> {
        let n = self.node(id);
        n.kind
            .fields()
            .iter()
            .position(|f| f.name == name)
            .map(|i| &n.fields[i])
    }

    /// `ast.walk(root)`: breadth first through `iter_child_nodes`.
    pub fn walk(&self, root: NodeId) -> Walk<'_> {
        let mut todo = VecDeque::new();
        todo.push_back(Item::Node(root));
        Walk { ast: self, todo }
    }
}

/// What `ast.walk` yields: a node, or a simple-sum singleton (`Load`, `Add`, ...),
/// which is an AST instance too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Item {
    /// A node of the arena.
    Node(NodeId),
    /// A simple-sum singleton.
    Simple(Kind),
}

impl Item {
    /// The kind.
    pub fn kind(self, ast: &Ast) -> Kind {
        match self {
            Item::Node(id) => ast.node(id).kind,
            Item::Simple(k) => k,
        }
    }
}

/// The iterator of [`Ast::walk`].
pub struct Walk<'a> {
    ast: &'a Ast,
    todo: VecDeque<Item>,
}

impl Iterator for Walk<'_> {
    type Item = Item;

    fn next(&mut self) -> Option<Item> {
        let item = self.todo.pop_front()?;
        if let Item::Node(id) = item {
            for f in &self.ast.node(id).fields {
                match f {
                    F::Node(c) => self.todo.push_back(Item::Node(*c)),
                    F::Simple(k) => self.todo.push_back(Item::Simple(*k)),
                    F::Seq(items) => {
                        for x in items {
                            match x {
                                F::Node(c) => self.todo.push_back(Item::Node(*c)),
                                F::Simple(k) => self.todo.push_back(Item::Simple(*k)),
                                _ => {}
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Some(item)
    }
}
