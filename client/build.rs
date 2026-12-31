use quote::ToTokens;
use serde_json::{json, Value};
use std::{env, fs, path::PathBuf};
use syn::{Item, Type};

#[path = "src/delivery.rs"]
mod delivery;

fn main() {
    generate_header(&PathBuf::from(
        env::var_os("OUT_DIR").expect("Cargo OUT_DIR"),
    ));
}

// Derive the C declarations from the actual exports. Unsupported ABI types fail the build.
fn generate_header(out: &std::path::Path) {
    use syn::{FnArg, ReturnType};
    fn c_type(ty: &Type) -> &'static str {
        match ty.to_token_stream().to_string().as_str() {
            "Foreign" | "Option < Foreign >" => "atelier_callback",
            "u32" => "uint32_t",
            "u64" => "uint64_t",
            "* const c_char" => "const char *",
            "* mut c_char" => "char *",
            other => panic!("unsupported ABI type {other}"),
        }
    }
    println!("cargo:rerun-if-changed=src/abi.rs");
    println!("cargo:rerun-if-changed=src/abi/direct.rs");
    println!("cargo:rerun-if-changed=src/delivery.rs");
    let source = fs::read_to_string("src/abi.rs").unwrap()
        + &fs::read_to_string("src/abi/direct.rs").unwrap();
    let mut header = String::from(
        "/* Generated from Rust C exports. UTF-8 inputs are borrowed for the call.\n\
         * Release each output once with atelier_free or transfer it as a callback result. */\n\
         #ifndef ATELIER_CLIENT_H\n#define ATELIER_CLIENT_H\n#include <stdint.h>\n\
         #ifdef __cplusplus\nextern \"C\" {\n#endif\n",
    );
    let items = syn::parse_file(&source).unwrap().items;
    let callback = items
        .iter()
        .find_map(|item| {
            let Item::Type(alias) = item else { return None };
            if alias.ident != "Foreign" {
                return None;
            }
            let Type::BareFn(f) = &*alias.ty else {
                unreachable!()
            };
            Some(f)
        })
        .unwrap();
    assert_eq!(
        callback
            .abi
            .as_ref()
            .unwrap()
            .name
            .as_ref()
            .unwrap()
            .value(),
        "C"
    );
    let ReturnType::Type(_, ret) = &callback.output else {
        unreachable!()
    };
    let args = callback
        .inputs
        .iter()
        .map(|arg| c_type(&arg.ty))
        .collect::<Vec<_>>();
    header.push_str(&format!("/* Borrow scope and JSON until return. Return NULL or transfer one owned result. */\ntypedef {}(*atelier_callback)({});\n",c_type(ret),args.join(", ")));
    let callback_return = c_type(ret);
    let mut functions = Vec::new();
    for item in items {
        let Item::Fn(f) = item else { continue };
        if !f.attrs.iter().any(|a| a.path().is_ident("no_mangle")) {
            continue;
        }
        assert_eq!(f.sig.abi.unwrap().name.unwrap().value(), "C");
        let result = match f.sig.output {
            ReturnType::Default => "void",
            ReturnType::Type(_, ty) => c_type(&ty),
        };
        let mut args = Vec::new();
        let mut parameters = Vec::new();
        let name = f.sig.ident.to_string();
        let has_delivery = matches!(name.as_str(), "atelier_request" | "atelier_begin" | "atelier_fanout");
        for arg in f.sig.inputs {
            let FnArg::Typed(arg) = arg else {
                unreachable!()
            };
            let kind = c_type(&arg.ty);
            let param = arg.pat.to_token_stream().to_string();
            args.push(format!("{kind} {param}"));
            parameters.push(parameter(&name, &param, kind));
        }
        if args.is_empty() {
            args.push("void".into());
        }
        if has_delivery {
            let spec = delivery::MessageDelivery::describe();
            let values = spec["enum"].as_array().unwrap().iter()
                .map(|value| value.as_str().unwrap()).collect::<Vec<_>>().join(", ");
            header.push_str(&format!(
                "/* Optional JSON delivery: {values}. Default: {}. */\n",
                spec["default"].as_str().unwrap(),
            ));
        }
        header.push_str(&format!("{result} {}({});\n", f.sig.ident, args.join(", ")));
        let ownership = match (name.as_str(), result) {
            ("atelier_ok" | "atelier_fail" | "atelier_defer", "char *") => "callback_result",
            (_, "char *") => "owned_envelope",
            (_, _) => "value",
        };
        let mut export = json!({"name": name, "return": result, "ownership": ownership, "params": parameters});
        if has_delivery {
            export["delivery"] = delivery::MessageDelivery::describe();
        }
        functions.push(export);
    }
    header.push_str("#ifdef __cplusplus\n}\n#endif\n#endif\n");
    fs::write(out.join("atelier.h"), &header).unwrap();
    let mut metadata = json!({"abi_major": 2, "package_version": env!("CARGO_PKG_VERSION"), "callback": {"return": callback_return, "params": args, "ownership": "borrowed scope/UTF-8 until return; transfer owned result or null", "async": "return defer then finish exactly once", "retention": "retain until atelier_close returns and all calls finish"}, "exports": functions});
    // Keep the distributed artifact independent of transitive serde_json map-order features.
    metadata.sort_all_objects();
    let description = serde_json::to_string_pretty(&metadata).unwrap() + "\n";
    fs::write(out.join("atelier-abi.json"), &description).unwrap();
    if env::var_os("ATELIER_GENERATE_HEADER").is_some() {
        fs::write("include/atelier.h", header).unwrap();
        fs::write("include/atelier-abi.json", description).unwrap();
    }
    println!("cargo:rerun-if-env-changed=ATELIER_GENERATE_HEADER");
    println!("cargo:rerun-if-changed=include/atelier.h");
    println!("cargo:rerun-if-changed=include/atelier-abi.json");
}

// Only non-inferable FFI semantics belong here. Kernel message schemas stay in atelier_describe.
fn parameter(function: &str, name: &str, kind: &str) -> Value {
    let (encoding, nullable, lifetime) = match kind {
        "uint64_t" | "uint32_t" => ("integer", false, "value"),
        "char *" => ("owned", true, "consumed"),
        "atelier_callback" => {
            let nullable = matches!(name, "chunk" | "start" | "close");
            let lifetime = match (function, name) {
                ("atelier_handler" | "atelier_on", _) => "handle",
                ("atelier_run", _) => "run",
                ("atelier_request" | "atelier_period", _) => "call",
                ("atelier_begin" | "atelier_begin_period", "done") => "completion",
                ("atelier_begin" | "atelier_begin_period", _) => "operation",
                _ => panic!("missing callback lifetime: {function}.{name}"),
            };
            ("callback", nullable, lifetime)
        }
        "const char *" => {
            let encoding = if matches!(
                name,
                "input" | "options" | "contract" | "body" | "value" | "fields" | "targets" | "json"
            ) {
                "json"
            } else {
                "text"
            };
            let nullable = matches!(name, "owner" | "options" | "body" | "fields")
                || name == "input" && function != "atelier_open";
            (encoding, nullable, "borrowed_call")
        }
        _ => panic!("missing parameter rule: {function}.{name}: {kind}"),
    };
    json!({"name": name, "type": kind, "encoding": encoding, "nullable": nullable, "lifetime": lifetime})
}
