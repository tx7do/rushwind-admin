//! The guardrails for AI-generated templates (M4-1): an LLM-produced
//! TemplateData must pass this module's validation before returning to the
//! frontend (the preview-confirm flow then saves through the existing
//! Create). The principle matches the NL-query guardrails: fail-closed —
//! an unacceptable shape rejects outright instead of being silently
//! rewritten; but geometry/length items whose semantics survive clamping

/// The AI-generated payload's byte ceiling. The generation face is far
/// smaller than the render face (RenderPdf 8MiB) — a one-sentence prompt
const MAX_PAYLOAD: usize = 512 << 10;

/// The per-template element-count ceiling (real documents top out in the dozens).
const MAX_ELEMENTS: usize = 200;

/// The {field} binding-reference ceiling per template.
const MAX_FIELD_REFS: usize = 300;

/// The JSON nesting-depth ceiling (a legal TemplateData is at most 4 deep:
const MAX_JSON_DEPTH: usize = 8;

/// The character ceiling for AI-generated text values (formatters / names / descriptions).
const MAX_TEXT: usize = 2000;

/// The millimeter ceiling for geometry values (A3 landscape ≈ 420mm; headroom against canvas overflow).
const MAX_MM: f64 = 2000.0;

/// The page-margin clamp ceiling (millimeters).
const MAX_MARGIN: f64 = 50.0;

/// The AI-generated element-type whitelist (the hiprint kernel family's
/// common types, taken conservatively): unknown types always reject
/// (fail-closed) — users can still add them manually in the designer; the
/// generation face offers no arbitrary-element attack surface. html is not
/// on the list: arbitrary HTML belongs on the render-sanitization chain; AI
fn allowed_type(t: &str) -> bool {
    matches!(
        t,
        "text"
            | "longtext"
            | "image"
            | "barcode"
            | "qrcode"
            | "table"
            | "rect"
            | "oval"
            | "line"
            | "customize"
    )
}

fn allowed_paper(p: &str) -> bool {
    matches!(p, "A3" | "A4" | "A5" | "B4" | "B5")
}

/// The TemplateData top-level key whitelist (aligned with the seed
/// templates and the kernel's generateHtml-consumed shape). Any other key
/// during generation → reject (no silent drop: a key the kernel only
fn allowed_top_key(k: &str) -> bool {
    matches!(
        k,
        "unit"
            | "paperSize"
            | "orientation"
            | "schemaVersion"
            | "margins"
            | "header"
            | "footer"
            | "watermark"
            | "guides"
            | "name"
            | "elements"
            | "panels" // the panel container: the panels array when panelCount > 1
    )
}

/// The element-level key whitelist (seed samples: id/type/options/
/// printElementType; tid is the hiprint panel-category key, present in
fn allowed_elem_key(k: &str) -> bool {
    matches!(k, "id" | "type" | "options" | "printElementType" | "tid")
}

/// The field-name collection over {field} binding placeholders:
/// identifiers (letter/underscore start, digits allowed). Paths and
fn collect_field_refs(formatter: &str, fields: &mut std::collections::BTreeSet<String>) {
    let bytes = formatter.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] != b'{' {
            i += 1;
            continue;
        }
        let mut j = i + 1;
        // The field name itself: letter/underscore start (per character, not byte, to avoid splitting multi-byte characters)
        let mut ch = formatter[j..].chars();
        match ch.next() {
            Some(c) if c.is_ascii_alphabetic() || c == '_' => j += c.len_utf8(),
            _ => {
                i += 1;
                continue;
            }
        }
        while let Some(c) = formatter[j..].chars().next() {
            if c.is_ascii_alphanumeric() || c == '_' {
                j += c.len_utf8();
            } else {
                break;
            }
        }
        if j < bytes.len() && bytes[j] == b'}' && j > i + 1 {
            fields.insert(formatter[i + 1..j].to_string());
            i = j + 1;
        } else {
            i += 1;
        }
    }
}

/// Clamps a number into [min,max]; a non-number returns min (the kernel
/// treats missing geometry as defaults — no whole rejection for a model-
/// skipped field). In-range values keep their original numeric form (an
fn clamp_mm(v: serde_json::Value, min: f64, max: f64) -> serde_json::Value {
    let f = match &v {
        serde_json::Value::Number(n) => n.as_f64().filter(|f| f.is_finite()).unwrap_or(min),
        _ => min,
    };
    let clamped = f.clamp(min, max);
    if matches!(v, serde_json::Value::Number(_)) && clamped == f {
        return v;
    }
    serde_json::Number::from_f64(clamped)
        .map(serde_json::Value::Number)
        .unwrap_or(serde_json::Value::Null)
}

/// Validates the AI-generated TemplateData: answers the JSON verbatim (only
/// geometry/text clamping re-serializes) plus the referenced {field} set.
/// Any structural breach (unknown top key / unknown element type / over-
pub fn sanitize_generated_template(raw: &str) -> Result<(String, Vec<String>), String> {
    if raw.len() > MAX_PAYLOAD {
        return Err("generated template too large".into());
    }
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("generated template is empty".into());
    }

    let mut root: serde_json::Map<String, serde_json::Value> = serde_json::from_str(raw)
        .map_err(|_| "generated template is not valid json".to_string())?;

    // The top-level key whitelist
    for k in root.keys() {
        if !allowed_top_key(k) {
            return Err(format!(
                "generated template: unexpected top-level key {k:?}"
            ));
        }
    }
    check_json_depth(&serde_json::Value::Object(root.clone()), 1)?;

    // Required-semantics clamps: unit fixed to mm (the kernel lays out in mm; other units reject)
    match root.get("unit") {
        Some(serde_json::Value::String(u)) if u == "mm" => {}
        _ => return Err("generated template: unit must be \"mm\"".into()),
    }
    // Paper/orientation: fill defaults when missing (the prompt asks for them, but LLMs skip fields routinely; harmless to fill)
    let paper = match root.get("paperSize") {
        Some(serde_json::Value::String(s)) if !s.is_empty() => s.clone(),
        _ => "A4".to_string(),
    };
    if !allowed_paper(&paper) {
        return Err(format!(
            "generated template: unsupported paperSize {paper:?}"
        ));
    }
    root.insert("paperSize".into(), serde_json::Value::String(paper));
    let orient = match root.get("orientation") {
        Some(serde_json::Value::String(s)) if !s.is_empty() => s.clone(),
        _ => "portrait".to_string(),
    };
    if orient != "portrait" && orient != "landscape" {
        return Err("generated template: orientation must be portrait/landscape".into());
    }
    root.insert("orientation".into(), serde_json::Value::String(orient));
    root.insert("schemaVersion".into(), serde_json::json!(1));

    clamp_margins(&mut root)?;
    for zone in ["header", "footer"] {
        if let Some(serde_json::Value::Object(z)) = root.get_mut(zone) {
            let h = z.get("height").cloned().unwrap_or(serde_json::Value::Null);
            z.insert("height".into(), clamp_mm(h, 0.0, MAX_MARGIN));
        }
    }
    if let Some(serde_json::Value::String(name)) = root.get_mut("name") {
        if name.chars().count() > 200 {
            *name = name.chars().take(200).collect();
        }
    }

    // Elements: count ceiling + per-item whitelist + geometry clamps + placeholder collection
    let mut fields = std::collections::BTreeSet::new();
    let mut empty = Vec::new();
    let elems = match root.get_mut("elements") {
        Some(serde_json::Value::Array(a)) => a,
        _ => &mut empty,
    };
    if elems.len() > MAX_ELEMENTS {
        return Err(format!(
            "generated template: too many elements ({} > {MAX_ELEMENTS})",
            elems.len()
        ));
    }
    for (i, e) in elems.iter_mut().enumerate() {
        let serde_json::Value::Object(em) = e else {
            return Err(format!("generated template: element {i} is not an object"));
        };
        for k in em.keys() {
            if !allowed_elem_key(k) {
                return Err(format!(
                    "generated template: element {i} has unexpected key {k:?}"
                ));
            }
        }
        let typ = match em.get("type") {
            Some(serde_json::Value::String(s)) => s.clone(),
            _ => String::new(),
        };
        if !allowed_type(&typ) {
            return Err(format!(
                "generated template: element {i} has disallowed type {typ:?}"
            ));
        }
        // id: a non-empty string (the kernel addresses elements by id); the tighter cap guards abuse
        let id_ok = match em.get("id") {
            Some(serde_json::Value::String(id)) => !id.trim().is_empty(),
            _ => false,
        };
        if !id_ok {
            return Err(format!("generated template: element {i} missing id"));
        }
        if let Some(serde_json::Value::String(id)) = em.get("id") {
            if id.chars().count() > 100 {
                let short: String = id.chars().take(100).collect();
                em.insert("id".into(), serde_json::Value::String(short));
            }
        }
        let Some(serde_json::Value::Object(opts)) = em.get_mut("options") else {
            return Err(format!("generated template: element {i} missing options"));
        };
        for g in ["left", "top", "width", "height"] {
            let v = opts.get(g).cloned().unwrap_or(serde_json::Value::Null);
            opts.insert(g.into(), clamp_mm(v, 0.0, MAX_MM));
        }
        if let Some(serde_json::Value::String(f)) = opts.get("formatter") {
            if f.chars().count() > MAX_TEXT {
                return Err(format!(
                    "generated template: element {i} formatter too long"
                ));
            }
            collect_field_refs(f, &mut fields);
        }
    }
    if fields.len() > MAX_FIELD_REFS {
        return Err(format!(
            "generated template: too many field refs ({} > {MAX_FIELD_REFS})",
            fields.len()
        ));
    }

    let clean = serde_json::to_string(&serde_json::Value::Object(root))
        .map_err(|_| "re-serialize generated template failed".to_string())?;
    // BTreeSet iteration is lexicographic — the reference's stable ordering
    Ok((clean, fields.into_iter().collect()))
}

/// Recursively checks nesting depth (object/array each count one level).
fn check_json_depth(v: &serde_json::Value, depth: usize) -> Result<(), String> {
    if depth > MAX_JSON_DEPTH {
        return Err(format!(
            "generated template: nesting too deep (> {MAX_JSON_DEPTH})"
        ));
    }
    match v {
        serde_json::Value::Object(m) => {
            for vv in m.values() {
                check_json_depth(vv, depth + 1)?;
            }
        }
        serde_json::Value::Array(a) => {
            for vv in a {
                check_json_depth(vv, depth + 1)?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// Validates and clamps margins (default 10; non-numbers reject; negatives clamp to 0; over 50mm clamps to the ceiling).
fn clamp_margins(root: &mut serde_json::Map<String, serde_json::Value>) -> Result<(), String> {
    let Some(serde_json::Value::Object(m)) = root.get_mut("margins") else {
        root.insert(
            "margins".into(),
            serde_json::json!({"top": 10, "right": 10, "bottom": 10, "left": 10}),
        );
        return Ok(());
    };
    for side in ["top", "right", "bottom", "left"] {
        let present = m.get(side).cloned();
        let Some(v) = present else {
            m.insert(side.into(), serde_json::json!(10));
            continue;
        };
        let f = match v.as_f64().filter(|f| f.is_finite()) {
            Some(f) => f,
            None => {
                return Err(format!(
                    "generated template: margins.{side} is not a number"
                ));
            }
        };
        let clamped = if f < 0.0 {
            serde_json::json!(0) // negative margins carry no physical meaning; clamp to 0 like the element geometry
        } else if f > MAX_MARGIN {
            serde_json::Number::from_f64(MAX_MARGIN)
                .map(serde_json::Value::Number)
                .unwrap_or(serde_json::Value::Null)
        } else {
            v
        };
        m.insert(side.into(), clamped);
    }
    Ok(())
}

/// Strips the JSON body out of the model reply: tolerates ```json fences
/// and surrounding chatter (everything between the first { and the last }
/// — TemplateData is a single object, so a "legal bare brace pair in the
pub fn extract_template_payload(raw: &str) -> String {
    let raw = raw.trim();
    let raw = raw.strip_prefix("```json").unwrap_or(raw);
    let raw = raw.strip_prefix("```").unwrap_or(raw);
    let raw = raw.strip_suffix("```").unwrap_or(raw).trim();
    match (raw.find('{'), raw.rfind('}')) {
        (Some(start), Some(end)) if end > start => raw[start..=end].to_string(),
        _ => raw.to_string(),
    }
}

/// The generation call's system prompt: the TemplateData skeleton and
/// constraints are hard-written (millimeter units / the element-type
/// whitelist / geometry in mm / {field} placeholders for text bindings);
/// model overreach falls to sanitize_generated_template's uniform
pub fn build_system_prompt(
    description: &str,
    paper: &str,
    orient: &str,
    resource_key: &str,
) -> String {
    let mut sb = String::new();
    sb.push_str("你是单据打印模板生成引擎，输出 hiprint 风格的 TemplateData JSON（毫米布局）。\n");
    sb.push_str("输出规则：\n");
    sb.push_str("1. 只输出一个 JSON 对象，不要解释、不要 Markdown 代码块；\n");
    sb.push_str("2. 顶层键只用：unit(固定\"mm\")、paperSize、orientation、schemaVersion(固定 1)、margins、header、footer、watermark、guides、name、elements；\n");
    sb.push_str("3. elements 元素只用这些 type：text、longtext、image、barcode、qrcode、table、rect、oval、line；\n");
    sb.push_str("4. 每个元素必须有 id(唯一)、type、options；options 里 left/top/width/height 用毫米数值，文本内容放 options.formatter；\n");
    sb.push_str("5. 数据绑定用 {fieldName} 占位符（如 出库单号：{orderNo}），不要输出表达式、函数或 HTML；\n");
    sb.push_str(
        "6. 表格元素用 type:\"table\"，列定义放 options.columns（每列 {title,field,width}）；\n",
    );
    sb.push_str(
        "7. 布局要符合单据排版惯例：标题居上居中、字段行靠左、明细表在中部、合计/签收在底部。\n\n",
    );
    sb.push_str("用户对单据的描述：\n");
    sb.push_str(description);
    sb.push_str("\n\n");
    if !resource_key.is_empty() {
        sb.push_str(&format!(
            "（该模板将绑定业务资源 {resource_key}，占位符字段名尽量贴合该资源的常见字段语义。）\n\n"
        ));
    }
    let _ = (paper, orient); // paper/orientation ride the user message (same shape as upstream)
    sb
}

/// Truncation for logs (raw model output can be long). By bytes (that is
/// what a log size means), backing the cut off to a character boundary so
pub fn truncate_for_log(s: &str) -> String {
    const MAX: usize = 2000;
    if s.len() <= MAX {
        return s.to_string();
    }
    let mut cut = MAX;
    while cut > 0 && !s.is_char_boundary(cut) {
        cut -= 1;
    }
    format!("{}...(truncated)", &s[..cut])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sanitize_ok(raw: &str) -> (String, Vec<String>) {
        sanitize_generated_template(raw).expect("sanitize should accept")
    }

    #[test]
    fn minimal_valid_template_passes_with_defaults() {
        let (clean, fields) = sanitize_ok(r#"{"unit":"mm","elements":[]}"#);
        let v: serde_json::Value = serde_json::from_str(&clean).unwrap();
        assert_eq!(v["unit"], "mm");
        assert_eq!(v["paperSize"], "A4"); // the default fills in
        assert_eq!(v["orientation"], "portrait");
        assert_eq!(v["schemaVersion"], 1);
        assert_eq!(v["margins"]["top"], 10); // the default 10 fills in
        assert!(fields.is_empty());
    }

    #[test]
    fn structural_violations_rejected() {
        // Unknown top-level key
        assert!(sanitize_generated_template(r#"{"unit":"mm","evil":1}"#).is_err());
        // unit not mm
        assert!(sanitize_generated_template(r#"{"unit":"px"}"#).is_err());
        // Paper out of range
        assert!(sanitize_generated_template(r#"{"unit":"mm","paperSize":"X11"}"#).is_err());
        // Orientation out of range
        assert!(sanitize_generated_template(r#"{"unit":"mm","orientation":"diagonal"}"#).is_err());
        // Not JSON / empty
        assert!(sanitize_generated_template("not json").is_err());
        assert!(sanitize_generated_template("  ").is_err());
    }

    #[test]
    fn element_rules_enforced() {
        // Unknown element type fails closed
        assert!(sanitize_generated_template(
            r#"{"unit":"mm","elements":[{"id":"a","type":"html","options":{}}]}"#
        )
        .is_err());
        // Element-level unknown key
        assert!(sanitize_generated_template(
            r#"{"unit":"mm","elements":[{"id":"a","type":"text","options":{},"script":"x"}]}"#
        )
        .is_err());
        // Missing id / missing options
        assert!(sanitize_generated_template(
            r#"{"unit":"mm","elements":[{"type":"text","options":{}}]}"#
        )
        .is_err());
        assert!(sanitize_generated_template(
            r#"{"unit":"mm","elements":[{"id":"a","type":"text"}]}"#
        )
        .is_err());
        // A legal element passes the gate with clamps working (over-limit to 2000, missing to 0.0)
        let (clean, _) = sanitize_ok(
            r#"{"unit":"mm","elements":[{"id":"t1","type":"text","options":{"left":9999,"width":-5,"formatter":"单号 {orderNo}"}}]}"#,
        );
        let v: serde_json::Value = serde_json::from_str(&clean).unwrap();
        assert_eq!(
            v["elements"][0]["options"]["left"],
            serde_json::json!(2000.0)
        );
        assert_eq!(v["elements"][0]["options"]["width"], serde_json::json!(0.0));
        assert_eq!(
            v["elements"][0]["options"]["height"],
            serde_json::json!(0.0)
        );
    }

    #[test]
    fn field_refs_collected_deduped_sorted() {
        let (_, fields) = sanitize_ok(
            r#"{"unit":"mm","elements":[
                {"id":"a","type":"text","options":{"formatter":"{b} {a} {b}"}},
                {"id":"c","type":"text","options":{"formatter":"{c10_x}"}}]}"#,
        );
        assert_eq!(fields, vec!["a", "b", "c10_x"]);
        // Expression/path forms neither collect nor pass as fields
        let (_, fields) = sanitize_ok(
            r#"{"unit":"mm","elements":[{"id":"a","type":"text","options":{"formatter":"{1abc} {a-b} {}"}}]}"#,
        );
        assert!(fields.is_empty());
    }

    #[test]
    fn margins_and_limits_clamped() {
        // Non-numeric margins reject
        assert!(sanitize_generated_template(r#"{"unit":"mm","margins":{"top":"x"}}"#).is_err());
        // Negative clamps to 0, over-limit clamps to 50
        let (clean, _) = sanitize_ok(r#"{"unit":"mm","margins":{"top":-3,"bottom":500}}"#);
        let v: serde_json::Value = serde_json::from_str(&clean).unwrap();
        assert_eq!(v["margins"]["top"], 0);
        assert_eq!(v["margins"]["bottom"], serde_json::json!(50.0));
        assert_eq!(v["margins"]["left"], 10);
        // header/footer height clamps to 0..=50
        let (clean, _) =
            sanitize_ok(r#"{"unit":"mm","header":{"height":120},"footer":{"height":8}}"#);
        let v: serde_json::Value = serde_json::from_str(&clean).unwrap();
        assert_eq!(v["header"]["height"], serde_json::json!(50.0));
        // In-range values keep their original form (an integer stays an integer — the json.Number verbatim semantics)
        assert_eq!(v["footer"]["height"], serde_json::json!(8));
    }

    #[test]
    fn payload_and_depth_caps_reject() {
        let big = format!(r#"{{"unit":"mm","name":"{}"}}"#, "x".repeat(600 << 10));
        assert!(sanitize_generated_template(&big).is_err());
        // Over-deep nesting (> 8 levels)
        let mut deep = String::from(r#"{"unit":"mm","guides":"#);
        for _ in 0..12 {
            deep.push('[');
        }
        for _ in 0..12 {
            deep.push(']');
        }
        deep.push('}');
        assert!(sanitize_generated_template(&deep).is_err());
    }

    #[test]
    fn extraction_tolerates_fences_and_chatter() {
        assert_eq!(
            extract_template_payload("```json\n{\"a\":1}\n```"),
            r#"{"a":1}"#
        );
        assert_eq!(
            extract_template_payload("好的，这是模板：{\"a\":{\"b\":2}} 请查收"),
            r#"{"a":{"b":2}}"#
        );
        assert_eq!(extract_template_payload("{\"a\":1}"), "{\"a\":1}");
    }

    #[test]
    fn name_truncated_to_200_runes() {
        let long = "汉".repeat(300);
        let (clean, _) = sanitize_ok(&format!(r#"{{"unit":"mm","name":"{long}"}}"#));
        let v: serde_json::Value = serde_json::from_str(&clean).unwrap();
        assert_eq!(v["name"].as_str().unwrap().chars().count(), 200);
    }

    #[test]
    fn log_truncation_is_byte_bounded_and_char_safe() {
        let s = "汉".repeat(1500); // 4500 bytes
        let t = truncate_for_log(&s);
        assert!(t.ends_with("...(truncated)"));
        // The cut lands on a character boundary: no half a multi-byte character at the tail, byte total controlled
        assert!(t.len() <= 2000 + "...(truncated)".len());
        let ascii = "a".repeat(3000);
        let t = truncate_for_log(&ascii);
        assert_eq!(t.len(), 2000 + "...(truncated)".len());
        assert_eq!(truncate_for_log("short"), "short");
    }
}
