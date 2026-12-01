//! The module docs face serves the generated fork OpenAPI asset under
//! `/template/*` (the admin face's `/q/*` routes stay admin-owned), with
//! the same switch semantics as the admin docs face.

use axum::body::Body;
use axum::http::{header, Request, StatusCode};
use http_body_util::BodyExt;
use tower::ServiceExt;

async fn status_and_content_type(uri: &str) -> (StatusCode, String) {
    let router = admin::modules::template::docs::router(true, true);
    let response = router
        .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
        .await
        .unwrap();
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_string();
    (response.status(), content_type)
}

#[tokio::test]
async fn module_docs_serve_the_generated_spec() {
    let router = admin::modules::template::docs::router(true, true);
    let response = router
        .oneshot(
            Request::builder()
                .uri("/template/openapi.yaml")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(
        response
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok()),
        Some("text/yaml; charset=utf-8")
    );
    let body = response.into_body().collect().await.unwrap().to_bytes();
    assert_eq!(
        std::str::from_utf8(&body).unwrap(),
        admin::modules::template::docs::OPENAPI_DATA,
        "the served body is the embedded generated asset, byte for byte"
    );
}

#[tokio::test]
async fn module_docs_uis_answer_html() {
    for uri in ["/template/swagger-ui", "/template/redoc"] {
        let (status, content_type) = status_and_content_type(uri).await;
        assert_eq!(status, StatusCode::OK, "{uri}");
        assert_eq!(content_type, "text/html; charset=utf-8", "{uri}");
    }
}

#[tokio::test]
async fn module_docs_switches_close_every_route() {
    let router = admin::modules::template::docs::router(false, false);
    for uri in [
        "/template/openapi.yaml",
        "/template/swagger-ui",
        "/template/redoc",
    ] {
        let response = router
            .clone()
            .oneshot(Request::builder().uri(uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
    }
}

#[tokio::test]
async fn module_docs_switches_are_independent() {
    let router = admin::modules::template::docs::router(true, false);
    let spec = router
        .clone()
        .oneshot(
            Request::builder()
                .uri("/template/openapi.yaml")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(spec.status(), StatusCode::OK);
    let redoc = router
        .oneshot(
            Request::builder()
                .uri("/template/redoc")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(redoc.status(), StatusCode::NOT_FOUND);
}

#[test]
fn module_docs_wire_reads_the_business_surface_settings() {
    use admin::modules::template::docs::wire;

    let on = wire(serde_json::json!({
        "enable_swagger": true,
        "enable_redoc": true,
    }))
    .expect("valid switches");
    assert!(on.enable_swagger);
    assert!(on.enable_redoc);

    let off = wire(serde_json::Value::Null).expect("missing node defaults off");
    assert!(!off.enable_swagger);
    assert!(!off.enable_redoc);

    assert!(wire(serde_json::json!({"enable_swagger": "yes"})).is_err());
}
