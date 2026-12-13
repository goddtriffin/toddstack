//! The web server: builder, shared state, bootstrap, graceful shutdown.
//!
//! The application owns `main`. [`bootstrap`] sets up the things that are
//! process-global and easy to order wrongly — error monitoring, the runtime,
//! signal handling — and hands back a [`Shutdown`] handle. Everything after
//! that is ordinary code, so one binary can run several [`WebServer`]s on
//! different ports and drain them together.

mod bootstrap;
#[cfg(test)]
mod compression_tests;
mod connections;
mod error;
#[cfg(feature = "pages")]
mod frontend;
#[cfg(all(test, feature = "pages"))]
mod into_router_tests;
#[cfg(feature = "pages")]
mod not_found;
mod outbound;
mod overload;
#[cfg(feature = "pages")]
mod pages;
mod security;
mod server;
mod shutdown;
mod state;
mod static_site;
pub(crate) mod telemetry;

pub use bootstrap::{bootstrap_with_release, bootstrap_with_release_and};
pub use connections::{ConnectionLimits, DEFAULT_HEADER_READ_TIMEOUT, DEFAULT_MAX_CONNECTIONS};
pub use error::WebServerError;
#[cfg(feature = "pages")]
pub use frontend::{Frontend, FrontendParams, WellKnown};
pub use outbound::{OutboundCall, record_outbound};
pub use overload::{DeliberateOverload, overloaded};
pub use security::{
    ContentSecurityPolicy, CspMode, NONCE_PLACEHOLDER, SecurityHeaders, current_nonce,
};
pub use server::{API_PREFIX, DEFAULT_BODY_LIMIT, DEFAULT_PORT, ENV_HOST, ENV_PORT, WebServer};
pub use shutdown::{AppShutdown, DEFAULT_DRAIN_TIMEOUT, Shutdown};
pub use state::WebServerState;
pub use static_site::{StaticSite, StaticSiteError};
pub use telemetry::{METRICS_PORT, REQUEST_ID_HEADER};

#[cfg(feature = "pages")]
pub use not_found::NotFound;
#[cfg(feature = "pages")]
pub use pages::Pages;
