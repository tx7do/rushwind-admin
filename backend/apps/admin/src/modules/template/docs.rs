//! The module docs face — serves the fork-generated OpenAPI document.
//!
//! The spec is generated from the fork contract tree by
//! `api/gen-artifacts.sh openapi` and committed at
//! `assets/fork/<proto-root>.openapi.yaml`; it is a documentation artifact
//! only. The module's `sys_apis` rows still come from the generated
//! `ROUTES` table (`seed::sync_apis`), never from this document — that
//! keeps the admin face's global-delete sync from touching fork rows.
//!
//! Paths live under `/template/*`, deliberately away from the admin docs
//! face's `/q/*` routes; both packs merge into one axum router, so reusing
//! `/q/*` would panic on duplicate routes.

use axum::http::header;
use axum::response::IntoResponse;
use axum::routing::get;
use axum::Router;
use serde::Deserialize;

/// The generated fork OpenAPI document (YAML).
pub const OPENAPI_DATA: &str = include_str!("../../../assets/fork/notice.openapi.yaml");

/// The docs switches wire (the business route pack's settings node): one
/// mount flag per docs surface. A missing node or field leaves its switch
/// off.
#[derive(Debug, Default, Deserialize)]
pub struct Wire {
    /// Whether the Swagger UI mounts.
    #[serde(default)]
    pub enable_swagger: bool,
    /// Whether Redoc mounts.
    #[serde(default)]
    pub enable_redoc: bool,
}

/// Parses the docs switches from the pack's settings node. A missing
/// node leaves both switches off.
pub fn wire(settings: serde_json::Value) -> Result<Wire, rushwind_bootstrap::BootstrapError> {
    crate::admin::server::settings_or_default(settings, "module docs switches")
}

/// The raw OpenAPI document (YAML).
pub async fn openapi_yaml() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/yaml; charset=utf-8")],
        OPENAPI_DATA.to_string(),
    )
}

/// Swagger UI shell: the widget loads the spec from `/template/openapi.yaml`.
pub async fn swagger_ui() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        SWAGGER_UI_HTML.to_string(),
    )
}

/// Redoc shell: the widget loads the spec from `/template/openapi.yaml`.
pub async fn redoc() -> impl IntoResponse {
    (
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        REDOC_HTML.to_string(),
    )
}

/// Assembles the docs routes. The spec mounts when either UI is enabled;
/// each UI mounts under its own switch.
pub fn router(enable_swagger: bool, enable_redoc: bool) -> Router {
    let mut router = Router::new();
    if enable_swagger || enable_redoc {
        router = router.route("/template/openapi.yaml", get(openapi_yaml));
    }
    if enable_swagger {
        router = router.route("/template/swagger-ui", get(swagger_ui));
    }
    if enable_redoc {
        router = router.route("/template/redoc", get(redoc));
    }
    router
}

const SWAGGER_UI_HTML: &str = r##"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8"/>
  <title>Notice API — Swagger UI</title>
  <link rel="stylesheet" href="https://unpkg.com/swagger-ui-dist@5/swagger-ui.css"/>
</head>
<body>
<div id="swagger-ui"></div>
<script src="https://unpkg.com/swagger-ui-dist@5/swagger-ui-bundle.js"></script>
<script>
  SwaggerUIBundle({
    url: "/template/openapi.yaml",
    dom_id: "#swagger-ui",
    deepLinking: true,
    withCredentials: true,
  });
</script>
</body>
</html>"##;

const REDOC_HTML: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8"/>
  <title>Notice API — Redoc</title>
  <style>body { margin: 0; padding: 0; }</style>
</head>
<body>
<redoc spec-url="/template/openapi.yaml"></redoc>
<script src="https://cdn.redoc.ly/redoc/latest/bundles/redoc.standalone.js"></script>
</body>
</html>"#;
