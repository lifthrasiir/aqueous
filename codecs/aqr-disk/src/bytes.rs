//! Integers read from bytes (the file systems' and containers' fields), panicking where `b` is
//! too short: the callers have checked their structures' sizes.

pub use aqr_common::bytes::{be16, be32, be64, le16, le32, le64};
