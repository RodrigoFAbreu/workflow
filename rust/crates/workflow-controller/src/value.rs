//! Python's JSON and TOML values, with exact integers and floats (D-032).
//!
//! `workflow-core` refuses floats (D-008); its value type is not used for documents that hold them.

/// A Python value as `json.loads` returns it. A dict keeps insertion order.
#[derive(Clone, Debug)]
pub enum Value {
    None,
    Bool(bool),
    /// The canonical decimal text of an arbitrary-precision integer.
    Int(String),
    Float(f64),
    Str(String),
    List(Vec<Value>),
    Dict(Vec<(String, Value)>),
}
