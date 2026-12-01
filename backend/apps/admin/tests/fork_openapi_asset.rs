//! The fork OpenAPI asset must stay in lockstep with the generated route
//! table. The asset is documentation-only (sys_apis still seeds from
//! ROUTES), but a stale document misleads the module's consumers; this
//! guard turns any route change that forgot `gen-artifacts.sh openapi`
//! into a red test.

use std::collections::BTreeMap;

fn spec() -> serde_yaml::Value {
    serde_yaml::from_str(admin::modules::template::docs::OPENAPI_DATA)
        .expect("fork OpenAPI asset is valid YAML")
}

fn is_operation_method(method: &str) -> bool {
    matches!(
        method,
        "get" | "post" | "put" | "delete" | "patch" | "head" | "options"
    )
}

/// The spec generator renders path variables with their JSON names,
/// while the generated route table keeps the proto field names. Compare
/// the route shape, not the variable spelling.
fn normalize_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    let mut in_variable = false;
    for ch in path.chars() {
        match ch {
            '{' => {
                in_variable = true;
                out.push('{');
            }
            '}' => {
                in_variable = false;
                out.push('}');
            }
            _ if in_variable => {}
            _ => out.push(ch),
        }
    }
    out
}

#[test]
fn fork_openapi_asset_carries_the_generated_document_identity() {
    let doc = spec();
    assert_eq!(
        doc["info"]["title"].as_str(),
        Some("RushWind Notice API"),
        "title comes from notice_doc.proto's gnostic document annotation"
    );
    assert_eq!(doc["info"]["version"].as_str(), Some("1.0"));
}

#[test]
fn fork_openapi_asset_matches_the_generated_routes() {
    let doc = spec();
    let routes = admin::proto::gen::template::routes::ROUTES;

    let mut expected: BTreeMap<(String, String), usize> = BTreeMap::new();
    for route in routes {
        assert!(
            !route.shadowed,
            "the fork face has no shadowed routes: {}",
            route.path
        );
        *expected
            .entry((
                normalize_path(route.path),
                route.method.to_ascii_uppercase(),
            ))
            .or_default() += 1;
    }

    let paths = doc["paths"]
        .as_mapping()
        .expect("OpenAPI document carries a paths mapping");
    let mut actual: BTreeMap<(String, String), usize> = BTreeMap::new();
    for (path, item) in paths {
        let path = path.as_str().expect("path key is a string");
        assert!(
            path.starts_with("/template/v1/"),
            "fork routes stay under the module prefix: {path}"
        );
        for (method, operation) in item.as_mapping().expect("path item is a mapping") {
            let method = method.as_str().expect("method key is a string");
            if !is_operation_method(method) {
                continue;
            }
            let upper = method.to_ascii_uppercase();
            *actual
                .entry((normalize_path(path), upper.clone()))
                .or_default() += 1;

            let expected_operation = routes
                .iter()
                .find(|route| {
                    normalize_path(route.path) == normalize_path(path)
                        && route.method.eq_ignore_ascii_case(method)
                })
                .map(|route| format!("{}_{}", route.service_name, route.method_name))
                .expect("every spec operation has a generated route");
            assert_eq!(
                operation["operationId"].as_str(),
                Some(expected_operation.as_str()),
                "operationId for {method} {path}"
            );
        }
    }

    assert_eq!(
        actual, expected,
        "spec operations must equal generated ROUTES"
    );
    assert_eq!(
        routes.len(),
        5,
        "a new rpc updates this count and the asset"
    );
}
