//! Qobuz for Chilpa: a process plugin that answers the host's JSON-RPC calls.
//!
//! The Qobuz protocol details (bundle tokens, request signing, the OAuth
//! exchange and stream resolution) follow the QBZ player's `qbz-qobuz` crate.

pub mod account;
pub mod api;
pub mod bundle;
pub mod catalog;
pub mod error;
pub mod items;
pub mod links;
pub mod service;
pub mod store;
pub mod stream;
