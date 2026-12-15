//! Writes engine-rs/learn/schema.json: the encoding's dimensions and every
//! feature name in order; and, beside it, policy_schema.json: the policy
//! head's candidate features (learn/policy.rs).
//!
//!   cargo run --release --bin schema [-- <path>]
use ti4_engine::learn::encode::schema;

fn main() {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| concat!(env!("CARGO_MANIFEST_DIR"), "/../learn/schema.json").to_string());
    let json = serde_json::to_string_pretty(schema()).unwrap();
    std::fs::write(&path, json + "\n").unwrap();
    let s = schema();
    println!("wrote {path}: F_sys {} F_pl {} F_obj {} F_g {}", s.f_sys, s.f_pl, s.f_obj, s.f_g);
    let policy_path = std::path::Path::new(&path).with_file_name("policy_schema.json");
    let names = ti4_engine::learn::policy::candidate_names();
    let policy = serde_json::json!({
        "policy_version": ti4_engine::learn::policy::POLICY_VERSION,
        "C_MAX": ti4_engine::learn::policy::C_MAX,
        "F_cand": names.len(),
        "candidates": names,
    });
    std::fs::write(&policy_path, serde_json::to_string_pretty(&policy).unwrap() + "\n").unwrap();
    println!("wrote {}: F_cand {}", policy_path.display(), names.len());
}
