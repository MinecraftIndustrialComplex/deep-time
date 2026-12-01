// SPDX-License-Identifier: MPL-2.0
//! Embedded v3 Scientific Workbench front end (Lane C).
//!
//! Every asset is compiled into the binary with `include_str!`, so the workbench works fully
//! offline on `127.0.0.1` and never references a CDN. Assets are plain ES modules with no build
//! step; each one reads the API contract from `GET /api/v3/schema` at start-up.
//!
//! Only the exact names in [`ASSETS`] are served. Any other path under `/ui/` (including every
//! traversal attempt, encoded or not) is a `404`, because lookup is an exact string match against
//! a fixed table and never touches the file system.

use super::api::ApiResponse;

/// `Content-Type` of HTML documents.
pub const HTML: &str = "text/html; charset=utf-8";
/// `Content-Type` of style sheets.
pub const CSS: &str = "text/css; charset=utf-8";
/// `Content-Type` of ES modules.
pub const JS: &str = "text/javascript; charset=utf-8";

/// Content Security Policy sent with every UI asset: only same-origin scripts, styles and
/// fetches, so even a modified asset cannot load or send anything off the loopback origin.
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'none'; script-src 'self'; \
     style-src 'self'; connect-src 'self'; img-src 'self' data: blob:; font-src 'self'; \
     base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

/// One embedded asset.
#[derive(Clone, Copy, Debug)]
pub struct Asset {
    /// File name under `/ui/` (the shell is also served at `/` and `/index.html`).
    pub name: &'static str,
    pub content_type: &'static str,
    pub body: &'static str,
}

/// The workbench shell.
pub const INDEX: Asset = Asset {
    name: "index.html",
    content_type: HTML,
    body: include_str!("index.html"),
};

/// The static allowlist served under `/ui/`.
pub const ASSETS: &[Asset] = &[
    INDEX,
    Asset {
        name: "styles.css",
        content_type: CSS,
        body: include_str!("styles.css"),
    },
    Asset {
        name: "app.js",
        content_type: JS,
        body: include_str!("app.js"),
    },
    Asset {
        name: "api_client.js",
        content_type: JS,
        body: include_str!("api_client.js"),
    },
    Asset {
        name: "dtva_decoder.js",
        content_type: JS,
        body: include_str!("dtva_decoder.js"),
    },
    Asset {
        name: "dom.js",
        content_type: JS,
        body: include_str!("dom.js"),
    },
    Asset {
        name: "sphere.js",
        content_type: JS,
        body: include_str!("sphere.js"),
    },
    Asset {
        name: "colormaps.js",
        content_type: JS,
        body: include_str!("colormaps.js"),
    },
    Asset {
        name: "raster.js",
        content_type: JS,
        body: include_str!("raster.js"),
    },
    Asset {
        name: "planets.js",
        content_type: JS,
        body: include_str!("planets.js"),
    },
    Asset {
        name: "plates.js",
        content_type: JS,
        body: include_str!("plates.js"),
    },
    Asset {
        name: "viewport.js",
        content_type: JS,
        body: include_str!("viewport.js"),
    },
    Asset {
        name: "slicer_view.js",
        content_type: JS,
        body: include_str!("slicer_view.js"),
    },
    Asset {
        name: "diff_and_failures.js",
        content_type: JS,
        body: include_str!("diff_and_failures.js"),
    },
    Asset {
        name: "time_player.js",
        content_type: JS,
        body: include_str!("time_player.js"),
    },
    Asset {
        name: "run_launcher.js",
        content_type: JS,
        body: include_str!("run_launcher.js"),
    },
    Asset {
        name: "legends.js",
        content_type: JS,
        body: include_str!("legends.js"),
    },
    Asset {
        name: "events.js",
        content_type: JS,
        body: include_str!("events.js"),
    },
    Asset {
        name: "sites.js",
        content_type: JS,
        body: include_str!("sites.js"),
    },
    Asset {
        name: "section_view.js",
        content_type: JS,
        body: include_str!("section_view.js"),
    },
    Asset {
        name: "rivers.js",
        content_type: JS,
        body: include_str!("rivers.js"),
    },
    Asset {
        name: "census.js",
        content_type: JS,
        body: include_str!("census.js"),
    },
    Asset {
        name: "worldmap.js",
        content_type: JS,
        body: include_str!("worldmap.js"),
    },
];

/// Looks up an allowlisted asset by its exact file name.
pub fn find(name: &str) -> Option<&'static Asset> {
    ASSETS.iter().find(|a| a.name == name)
}

/// `200` response for `asset` with the UI hardening headers.
pub fn response(asset: &Asset) -> ApiResponse {
    ApiResponse {
        status: 200,
        content_type: asset.content_type,
        headers: vec![
            (
                "Content-Security-Policy".to_string(),
                CONTENT_SECURITY_POLICY.to_string(),
            ),
            ("X-Frame-Options".to_string(), "DENY".to_string()),
            ("Referrer-Policy".to_string(), "no-referrer".to_string()),
        ],
        body: asset.body.as_bytes().to_vec(),
    }
}
