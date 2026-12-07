//! PROTOTYPE: checks the real crate graph (cargo metadata) against ADR-0003's tier table.
use std::collections::BTreeMap;
use std::process::Command;

fn main() {
    let out = Command::new("cargo").args(["metadata", "--format-version", "1", "--no-deps"]).output().unwrap();
    let meta: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    let tier = |n: &str| match n {
        "studio-app" => 6,
        "studio-ui" => 5,
        "studio-agent" => 4,
        "studio-3d" | "studio-audio" | "studio-editing" | "studio-vfx" | "studio-biz" => 3,
        "studio-ml" | "studio-render" | "studio-media" => 2,
        "studio-wasm" => 1,
        "studio-core" => 0,
        _ => -1,
    };
    let allowed = |from: &str, to: &str| -> bool {
        match (tier(from), tier(to)) {
            (6, _) => true,
            (5, _) => matches!(to, "studio-core" | "studio-render" | "studio-agent"),
            (4, _) | (1, _) | (2, _) => to == "studio-core",
            (3, t) => t == 0 || t == 2,
            (0, _) => false,
            _ => false,
        }
    };
    let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut bad = 0;
    for p in meta["packages"].as_array().unwrap() {
        let name = p["name"].as_str().unwrap();
        for d in p["dependencies"].as_array().unwrap() {
            let dn = d["name"].as_str().unwrap();
            if dn.starts_with("studio-") {
                let ok = allowed(name, dn);
                if !ok {
                    bad += 1;
                }
                edges.entry(name.to_string()).or_default().push(format!("{dn}{}", if ok { "" } else { " ✗ FORBIDDEN" }));
            }
        }
        edges.entry(name.to_string()).or_default();
    }
    for (k, v) in &edges {
        println!("{k:<15} (tier {}) -> {}", tier(k), if v.is_empty() { "(no studio-* deps)".into() } else { v.join(", ") });
    }
    println!("\n{} forbidden edges; cargo itself rejects cycles, so a successful build proves acyclicity.", bad);
    std::process::exit(if bad == 0 { 0 } else { 1 });
}
