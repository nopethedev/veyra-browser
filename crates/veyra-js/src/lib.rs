//! Veyra's own JavaScript engine: lexer, parser, interpreter, built-ins and
//! an embedding host interface.

pub mod ast;
mod bytecode;
pub mod builtins;
pub mod fasthash;
pub mod host;
pub mod lexer;
pub mod parser;
pub mod runtime;
mod scan;
pub mod trace;
pub mod typed;
pub mod value;

pub use bytecode::profile_report;
pub use host::{EsEvent, FetchResponse, Host, NullHost, WsEvent};
pub use runtime::{Interp, Timer};
pub use value::{JsError, ObjRef, Value};
