//! Only LSP-specific error codes; the rest are defined by the JSON RPC specification.

/// The request was syntactically correct, e.g. the method was known and the parameters were valid.
pub const REQUEST_FAILED: i64 = -32803;

/// Only used for requests that explicitly support being server cancellable.
pub const SERVER_CANCELLED: i64 = -32802;

/// A document changed outside normal conditions; clients should cancel requests whose result is
/// no longer useful.
pub const CONTENT_MODIFIED: i64 = -32801;
