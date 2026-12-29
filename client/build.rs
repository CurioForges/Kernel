use quote::ToTokens;
use std::{env, fs, path::PathBuf};
use syn::{Item, Type};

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
        for arg in f.sig.inputs {
            let FnArg::Typed(arg) = arg else {
                unreachable!()
            };
            args.push(format!("{} {}", c_type(&arg.ty), arg.pat.to_token_stream()));
        }
        if args.is_empty() {
            args.push("void".into());
        }
        header.push_str(&format!("{result} {}({});\n", f.sig.ident, args.join(", ")));
    }
    header.push_str("#ifdef __cplusplus\n}\n#endif\n#endif\n");
    fs::write(out.join("atelier.h"), &header).unwrap();
    if env::var_os("ATELIER_GENERATE_HEADER").is_some() {
        fs::write("include/atelier.h", header).unwrap();
    }
    println!("cargo:rerun-if-env-changed=ATELIER_GENERATE_HEADER");
    println!("cargo:rerun-if-changed=include/atelier.h");
}
