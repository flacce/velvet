//! Shared domain models, errors, provider traits, WebSocket protocol, and REST DTOs
//! for `velvet`.

#![feature(duration_constructors)]
#![feature(impl_trait_in_assoc_type)]

pub mod constants;
pub mod dto;
pub mod error;
pub mod models;
pub mod provider;
pub mod ws;

pub use constants::*;
pub use dto::*;
pub use error::{AppError, AppResult, ErrorResponse, HttpStatus};
pub use models::*;
pub use provider::{DynMediaProvider, MediaProvider};
pub use ws::{WsClientMsg, WsServerMsg};
