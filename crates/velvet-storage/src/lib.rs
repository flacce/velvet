//! SQLite WAL persistence layer, authentication helpers, and timeline danmaku index
//! for `velvet`.

#![feature(btree_cursors)]

pub mod auth;
pub mod danmaku_index;
pub mod db;
pub mod repos;

pub use auth::{
    JwtClaims, JwtService, generate_random_password, hash_password, verify_password,
};
pub use danmaku_index::DanmakuTimelineIndex;
pub use db::Storage;
pub use velvet_common::{AppError, AppResult};
