//! Every `/api/v1` path the console or the AI tools call must be served by the router.
//! Source-level check: it compares string literals, not HTTP methods.

use regex::Regex;
use std::path::{Path, PathBuf};

fn files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "__tests__") {
                files(&path, out);
            }
        } else {
            out.push(path);
        }
    }
}

fn read(path: &Path) -> String {
    let source = std::fs::read_to_string(path).unwrap_or_default();
    match path.extension().and_then(|e| e.to_str()) {
        Some("rs") => source.split("#[cfg(test)]").next().unwrap().to_string(),
        _ => source,
    }
}

/// Path segments with every interpolation collapsed to `{}`.
fn segments(path: &str) -> Vec<String> {
    let path = path.split('?').next().unwrap();
    let path = path.strip_prefix("/api/v1").unwrap_or(path);
    let path = path.strip_prefix("/veyron").unwrap_or(path);
    path.trim_matches('/')
        .split('/')
        .map(|s| match s.split_once("{}") {
            Some(("", _)) => "{}".to_string(),
            // A literal followed by a placeholder is a query-string suffix.
            Some((literal, _)) => literal.to_string(),
            None => s.to_string(),
        })
        .collect()
}

fn served(routes: &[Vec<String>], call: &[String]) -> bool {
    routes.iter().any(|route| {
        route.len() == call.len()
            && route
                .iter()
                .zip(call)
                .all(|(r, c)| r.starts_with(':') || r == c || c == "{}")
    })
}

#[test]
fn console_and_ai_tool_paths_exist_in_the_router() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut rust = Vec::new();
    files(&root.join("src"), &mut rust);

    let route = Regex::new(r#"\.(?:route|route_service|nest|nest_service)\(\s*"([^"]+)""#).unwrap();
    let routes: Vec<Vec<String>> = rust
        .iter()
        .flat_map(|f| {
            let source = std::fs::read_to_string(f).unwrap_or_default();
            route
                .captures_iter(&source)
                .map(|c| segments(&c[1]))
                .collect::<Vec<_>>()
        })
        .collect();
    assert!(routes.len() > 100, "route scan found too little");

    let mut callers = Vec::new();
    files(&root.join("frontend/src"), &mut callers);
    callers.retain(|f| {
        let name = f.to_string_lossy();
        (name.ends_with(".js") || name.ends_with(".jsx")) && !name.contains(".test.")
    });
    files(&root.join("src/ai"), &mut callers);
    files(&root.join("src/copilot"), &mut callers);
    files(&root.join("src/mcp"), &mut callers);

    // `${…}` (JS, one level of nesting) and `{…}` (Rust format!) become `{}`.
    let js_expr = Regex::new(r"\$\{(?:[^{}]|\{[^{}]*\})*\}").unwrap();
    let rust_expr = Regex::new(r"\{[^{}]*\}").unwrap();
    let vm_helper = Regex::new(r"\$\{vmPath\([^}]*\)\}").unwrap();
    let literal = Regex::new(r#"["'`](/api/v1/[^"'`\s]*)"#).unwrap();
    let vm_suffix = Regex::new(r#"vm_path\("(/[^"]*)"\)"#).unwrap();

    let mut missing = Vec::new();
    let mut checked = 0;
    for file in &callers {
        let source = read(file);
        let rs = file.extension().is_some_and(|e| e == "rs");
        let source = if rs {
            source
        } else {
            let expanded = vm_helper.replace_all(&source, "/api/v1/vms/{}/{}");
            js_expr.replace_all(&expanded, "{}").into_owned()
        };
        let paths = literal
            .captures_iter(&source)
            .map(|c| c[1].to_string())
            .chain(
                vm_suffix
                    .captures_iter(&source)
                    .map(|c| format!("/api/v1/vms/{{}}/{{}}{}", &c[1])),
            );
        for path in paths {
            // Prefix literals such as `starts_with("/api/v1/vms/")` are not calls.
            if path.ends_with('/') {
                continue;
            }
            let normal = if rs {
                rust_expr.replace_all(&path, "{}").into_owned()
            } else {
                path.clone()
            };
            let call = segments(&normal);
            // `const COPILOT = '/api/v1/…'` style bases are completed at the call site.
            if source.contains(&format!("= '{path}';")) {
                continue;
            }
            checked += 1;
            if !served(&routes, &call) {
                missing.push(format!("{}: {path}", file.display()));
            }
        }
    }
    assert!(checked > 200, "caller scan found only {checked} paths");
    assert!(
        missing.is_empty(),
        "unserved paths:\n{}",
        missing.join("\n")
    );
}
