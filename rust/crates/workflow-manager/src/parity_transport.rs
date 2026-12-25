//! The parity shim's operation for `transport`. `transport_wrappers.py` is its Python side, and
//! `fixtures/web.py` starts the servers for both.

use std::time::Duration;

use workflow_pyvalue::value::Value;

use crate::parity_ops::Op;
use crate::parity_source;
use crate::transport::UrlTransport;

pub(crate) const OPS: &[(&str, Op)] = &[("transport.run", |args| {
    let mut transport = UrlTransport::new(std::env::vars_os());
    if let Some(Value::Int(seconds)) = args.required(0, "defaults")?.get("timeout") {
        transport.timeout = Duration::from_secs(seconds.parse().unwrap_or_default());
    }
    parity_source::run(args, &transport, &|| Value::None)
})];
