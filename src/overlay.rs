use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::error::SpecError;
use crate::types::OpenApiSpec;

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum OverlayError {
    #[error("overlay document is not an object")]
    NotAnObject,
    #[error("overlay version {0:?} is not 1.x")]
    Version(String),
    #[error("overlay action {index} has no target")]
    MissingTarget { index: usize },
    #[error("overlay action {index} target {target:?}: {reason}")]
    Target {
        index: usize,
        target: String,
        reason: String,
    },
    #[error("overlay action {index} target {target:?} selects nothing")]
    NoMatch { index: usize, target: String },
    #[error("overlay action {index} has neither update nor remove")]
    EmptyAction { index: usize },
    #[error("failed to read {path}")]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("failed to parse {path}: {message}")]
    Parse { path: PathBuf, message: String },
    #[error(transparent)]
    Spec(#[from] SpecError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    Key(String),
    Index(usize),
}

pub fn parse_target(target: &str) -> Result<Vec<Segment>, String> {
    let rest = target
        .strip_prefix('$')
        .ok_or_else(|| "a target starts with `$`".to_string())?;
    let chars: Vec<char> = rest.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < chars.len() {
        match chars[i] {
            '.' => {
                if chars.get(i + 1) == Some(&'.') {
                    return Err("recursive descent `..` is not supported".into());
                }
                let start = i + 1;
                let mut j = start;
                while j < chars.len() && chars[j] != '.' && chars[j] != '[' {
                    j += 1;
                }
                let key: String = chars[start..j].iter().collect();
                if key.is_empty() {
                    return Err("an empty member name".into());
                }
                if key == "*" {
                    return Err("wildcards are not supported".into());
                }
                out.push(Segment::Key(key));
                i = j;
            }
            '[' => {
                let quote = chars.get(i + 1).copied();
                if quote == Some('\'') || quote == Some('"') {
                    let q = quote.unwrap_or('\'');
                    let start = i + 2;
                    let mut j = start;
                    while j < chars.len() && chars[j] != q {
                        j += 1;
                    }
                    if j + 1 >= chars.len() || chars[j + 1] != ']' {
                        return Err("an unterminated bracket name".into());
                    }
                    out.push(Segment::Key(chars[start..j].iter().collect()));
                    i = j + 2;
                } else {
                    let start = i + 1;
                    let mut j = start;
                    while j < chars.len() && chars[j] != ']' {
                        j += 1;
                    }
                    let inner: String = chars[start..j].iter().collect();
                    if j >= chars.len() {
                        return Err("an unterminated bracket".into());
                    }
                    let n = inner
                        .parse::<usize>()
                        .map_err(|_| format!("selector [{inner}] is not supported"))?;
                    out.push(Segment::Index(n));
                    i = j + 1;
                }
            }
            c => return Err(format!("unexpected {c:?}")),
        }
    }
    Ok(out)
}

fn select<'a>(doc: &'a mut Value, path: &[Segment]) -> Option<&'a mut Value> {
    path.iter().try_fold(doc, |node, seg| match seg {
        Segment::Key(k) => node.as_object_mut()?.get_mut(k),
        Segment::Index(n) => node.as_array_mut()?.get_mut(*n),
    })
}

pub fn merge(target: &mut Value, update: &Value) {
    match (target, update) {
        (Value::Object(t), Value::Object(u)) => {
            for (k, v) in u {
                match t.get_mut(k) {
                    Some(existing) if existing.is_object() && v.is_object() => merge(existing, v),
                    _ => {
                        t.insert(k.clone(), v.clone());
                    }
                }
            }
        }
        (Value::Array(t), u) => t.push(u.clone()),
        (t, u) => *t = u.clone(),
    }
}

fn remove_at(doc: &mut Value, path: &[Segment]) -> bool {
    let Some((last, parent)) = path.split_last() else {
        return false;
    };
    match (select(doc, parent), last) {
        (Some(Value::Object(m)), Segment::Key(k)) => m.remove(k).is_some(),
        (Some(Value::Array(a)), Segment::Index(n)) if *n < a.len() => {
            a.remove(*n);
            true
        }
        _ => false,
    }
}

pub fn apply_overlay(doc: &mut Value, overlay: &Value) -> Result<(), OverlayError> {
    let o = overlay.as_object().ok_or(OverlayError::NotAnObject)?;
    let version = o.get("overlay").and_then(Value::as_str).unwrap_or("");
    if !version.starts_with("1.") {
        return Err(OverlayError::Version(version.to_string()));
    }
    let actions = o.get("actions").and_then(Value::as_array).cloned().unwrap_or_default();
    for (index, action) in actions.iter().enumerate() {
        let target = action
            .get("target")
            .and_then(Value::as_str)
            .ok_or(OverlayError::MissingTarget { index })?;
        let path = parse_target(target).map_err(|reason| OverlayError::Target {
            index,
            target: target.to_string(),
            reason,
        })?;
        let remove = action.get("remove").and_then(Value::as_bool).unwrap_or(false);
        let no_match = || OverlayError::NoMatch {
            index,
            target: target.to_string(),
        };
        if remove {
            if !remove_at(doc, &path) {
                return Err(no_match());
            }
            continue;
        }
        let update = action.get("update").ok_or(OverlayError::EmptyAction { index })?;
        let node = select(doc, &path).ok_or_else(no_match)?;
        merge(node, update);
    }
    Ok(())
}

fn read_value(path: &Path) -> Result<Value, OverlayError> {
    let content = std::fs::read_to_string(path).map_err(|source| OverlayError::Read {
        path: path.to_path_buf(),
        source,
    })?;
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let parsed = if ext == "yaml" || ext == "yml" {
        serde_norway::from_str::<Value>(&content).map_err(|e| e.to_string())
    } else {
        serde_json::from_str::<Value>(&content)
            .or_else(|_| serde_norway::from_str::<Value>(&content))
            .map_err(|e| e.to_string())
    };
    parsed.map_err(|message| OverlayError::Parse {
        path: path.to_path_buf(),
        message,
    })
}

pub fn load_spec_with_overlay(
    spec: impl AsRef<Path>,
    overlay: Option<&Path>,
) -> Result<OpenApiSpec, OverlayError> {
    let spec = spec.as_ref();
    let mut doc = read_value(spec)?;
    if let Some(o) = overlay {
        apply_overlay(&mut doc, &read_value(o)?)?;
    }
    serde_json::from_value(doc).map_err(|source| {
        OverlayError::Spec(SpecError::ParseJson {
            path: spec.to_path_buf(),
            source,
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn spec() -> Value {
        json!({
            "openapi": "3.0.0",
            "info": {"title": "t", "version": "1"},
            "paths": {"/a/{id}": {"get": {"operationId": "getA", "responses": {}}}},
            "components": {"schemas": {"A": {"type": "object", "properties": {"id": {"type": "string"}}}}}
        })
    }

    fn overlay(actions: Value) -> Value {
        json!({"overlay": "1.0.0", "info": {"title": "o", "version": "1"}, "actions": actions})
    }

    #[test]
    fn empty_overlay_is_identity() {
        let mut d = spec();
        apply_overlay(&mut d, &overlay(json!([]))).unwrap();
        assert_eq!(d, spec());
    }

    #[test]
    fn update_merges_into_bracket_and_dot_targets() {
        let mut d = spec();
        apply_overlay(
            &mut d,
            &overlay(json!([
                {"target": "$.paths['/a/{id}'].get", "update": {"x-teom-family": {"family": "a", "role": "read"}}},
                {"target": "$.components.schemas.A.properties.id", "update": {"x-teom-data": ["identity"]}}
            ])),
        )
        .unwrap();
        assert_eq!(d["paths"]["/a/{id}"]["get"]["x-teom-family"]["role"], "read");
        assert_eq!(d["paths"]["/a/{id}"]["get"]["operationId"], "getA");
        assert_eq!(d["components"]["schemas"]["A"]["properties"]["id"]["x-teom-data"][0], "identity");
        assert_eq!(d["components"]["schemas"]["A"]["properties"]["id"]["type"], "string");
    }

    #[test]
    fn a_target_that_selects_nothing_is_refused() {
        let mut d = spec();
        let e = apply_overlay(&mut d, &overlay(json!([{"target": "$.paths['/b'].get", "update": {}}])));
        assert!(matches!(e, Err(OverlayError::NoMatch { index: 0, .. })));
    }

    #[test]
    fn unsupported_selectors_are_refused_not_skipped() {
        for t in ["$..get", "$.paths.*", "$.paths[?(@.x)]", "paths.a"] {
            let mut d = spec();
            let e = apply_overlay(&mut d, &overlay(json!([{"target": t, "update": {}}])));
            assert!(matches!(e, Err(OverlayError::Target { .. })), "{t}");
        }
    }

    #[test]
    fn remove_deletes_the_member() {
        let mut d = spec();
        apply_overlay(
            &mut d,
            &overlay(json!([{"target": "$.components.schemas.A.properties.id", "remove": true}])),
        )
        .unwrap();
        assert!(d["components"]["schemas"]["A"]["properties"].as_object().unwrap().is_empty());
    }

    #[test]
    fn another_major_is_refused() {
        let mut d = spec();
        let mut o = overlay(json!([]));
        o["overlay"] = json!("2.0.0");
        assert!(matches!(apply_overlay(&mut d, &o), Err(OverlayError::Version(_))));
    }

    #[test]
    fn the_overlaid_spec_loads_with_the_extension() {
        let dir = std::env::temp_dir().join(format!("sekkei-overlay-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = dir.join("spec.json");
        let o = dir.join("overlay.json");
        std::fs::write(&s, spec().to_string()).unwrap();
        std::fs::write(
            &o,
            overlay(json!([{"target": "$.paths['/a/{id}'].get", "update": {"x-teom-family": {"family": "a", "role": "read"}}}]))
                .to_string(),
        )
        .unwrap();
        let loaded = load_spec_with_overlay(&s, Some(&o)).unwrap();
        let op = loaded.paths["/a/{id}"].get.as_ref().unwrap();
        assert!(op.extensions.contains_key("x-teom-family"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
