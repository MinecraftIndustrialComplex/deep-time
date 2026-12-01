// SPDX-License-Identifier: MPL-2.0
//! Store-mediated v3 Studio back end (Decision D-10, Round 2 P1-10). The v2 server at the crate
//! root stays intact until the front end moves (strangler cutover).
//!
//! * [`store`]: read-only multi-run viewer over v3 containers with a bounded LRU snapshot cache.
//! * [`launcher`]: simulation runs as isolated `deeptime-cli` child processes.
//! * [`jobs`]: validated interactive run launching on top of the launcher.
//! * [`api`]: typed request/response structs, the schema descriptor and the router.
//! * [`wire`]: DTVA v2 encoding of compiled chunks for the Dual 3D Slicer.
//! * [`server`]: loopback-first HTTP/1.1 server with no CORS grant; state-changing `POST`s only
//!   when started with a launcher, and only from the same origin.
//! * [`ui`]: embedded zero-CDN Scientific Workbench front end served at `/` and `/ui/`.

pub mod api;
pub mod jobs;
pub mod launcher;
pub mod server;
pub mod store;
pub mod ui;
pub mod wire;

#[cfg(test)]
mod tests;

pub use api::{API_VERSION, ApiResponse, ApiSchema, ApiType, handle, schema};
pub use jobs::JobService;
pub use launcher::{
    ChildJobId, ChildJobInfo, ChildRunLauncher, ChildRunLauncherConfig, ChildRunStatus,
};
pub use server::{StudioServerConfig, StudioV3Server};
pub use store::{
    CacheStats, Discovery, RunListing, StudioStoreConfig, StudioStoreService, validate_run_id,
};
