//! 以故障事件为线索组织观测、研判、变更和验证。
mod access;
pub(crate) mod analysis;
pub(crate) mod desktop;
pub(crate) mod incident;
mod investigate;
pub(crate) mod mcp;
mod probes;
mod runtime;
pub(crate) mod topology;
pub(crate) use investigate::watch;
pub(crate) mod recovery;
pub(crate) mod report;
pub(crate) use access::Duty;
pub(crate) use runtime::{cancelled, signal, Runtime};
