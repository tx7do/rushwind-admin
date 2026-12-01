//! The vendored admin OpenAPI asset must stay in lockstep with the
//! generated admin route table. The asset is embedded for `/q/openapi.yaml`
//! and drives startup `sync_apis`; the route table drives authz and the
//! differential sweep. A drift between them is a silent authz/documentation
//! split, so this guard compares the full (path, method) multiset.

use std::collections::BTreeMap;

fn is_operation_method(method: &str) -> bool {
    matches!(
        method,
        "get" | "post" | "put" | "delete" | "patch" | "head" | "options"
    )
}

/// The spec generator renders path variables with their JSON names
/// (`{appId}`), while the generated route table keeps the proto field
/// names (`{app_id}`) — the reference backend has the same convention
/// split (PathEQ against the OpenAPI path). Compare the route shape,
/// not the variable spelling.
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
fn admin_openapi_asset_matches_the_generated_routes() {
    let doc: serde_yaml::Value = serde_yaml::from_str(admin::admin::assets::OPENAPI_DATA)
        .expect("admin OpenAPI asset is valid YAML");

    let mut expected: BTreeMap<(String, String), usize> = BTreeMap::new();
    for route in admin::proto::gen::routes::ROUTES {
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
        for (method, _) in item.as_mapping().expect("path item is a mapping") {
            let method = method.as_str().expect("method key is a string");
            if !is_operation_method(method) {
                continue;
            }
            *actual
                .entry((normalize_path(path), method.to_ascii_uppercase()))
                .or_default() += 1;
        }
    }

    assert_eq!(
        actual, expected,
        "the vendored admin spec must carry exactly the generated route bindings"
    );
}
