#![forbid(unsafe_code)]

pub mod api;
pub mod auth;
pub mod cli;
pub mod config;
pub mod error;
pub mod modules;
pub mod pma_web;
pub mod state;
pub mod system;
pub mod ui;
pub mod web;
pub mod webserver;

use crate::state::AppState;
use actix_web::web::{FormConfig, JsonConfig};

/// Maximum allowed JSON payload size (1 MiB).
pub const MAX_JSON_PAYLOAD_BYTES: usize = 1024 * 1024;
/// Maximum allowed URL-encoded form payload size (256 KiB).
pub const MAX_FORM_PAYLOAD_BYTES: usize = 256 * 1024;

/// Registers shared extractors, `/api` routes (with auth middleware), and embedded SPA routes.
pub fn configure_app(cfg: &mut actix_web::web::ServiceConfig, state: actix_web::web::Data<AppState>) {
    cfg.app_data(state)
        .app_data(JsonConfig::default().limit(MAX_JSON_PAYLOAD_BYTES))
        .app_data(FormConfig::default().limit(MAX_FORM_PAYLOAD_BYTES))
        .configure(api::configure_api)
        .configure(web::configure_web);
}
