use quote::{quote, ToTokens};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{env, fs, path::PathBuf};
use syn::{Attribute, Expr, ImplItem, Item, Lit, Meta, Type, Visibility};

fn entry(name: String, kind: &str, signature: impl ToTokens, attrs: &[Attribute]) -> Value {
    let documentation = attrs
        .iter()
        .filter_map(|attr| match &attr.meta {
            Meta::NameValue(meta) if meta.path.is_ident("doc") => match &meta.value {
                Expr::Lit(expr) => match &expr.lit {
                    Lit::Str(text) => {
                        let text = text.value();
                        Some(text.strip_prefix(' ').unwrap_or(&text).to_owned())
                    }
                    _ => None,
                },
                _ => None,
            },
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    json!({
        "name": name, "kind": kind, "signature": signature.into_token_stream().to_string(),
        "documentation": documentation
    })
}

fn public(visibility: &Visibility) -> bool {
    matches!(visibility, Visibility::Public(_))
}

fn collect(file: syn::File, result: &mut Vec<Value>) {
    for item in file.items {
        match item {
            Item::Fn(f) if public(&f.vis) => {
                let sig = &f.sig;
                result.push(entry(sig.ident.to_string(), "function", sig, &f.attrs));
            }
            Item::Const(c) if public(&c.vis) => {
                let ident = &c.ident;
                let ty = &c.ty;
                result.push(entry(
                    ident.to_string(),
                    "constant",
                    quote!(const #ident: #ty),
                    &c.attrs,
                ));
            }
            Item::Type(t) if public(&t.vis) => {
                result.push(entry(t.ident.to_string(), "type", &t, &t.attrs));
            }
            Item::Struct(s) if public(&s.vis) => {
                let ident = &s.ident;
                let generics = &s.generics;
                result.push(entry(
                    ident.to_string(),
                    "struct",
                    quote!(struct #ident #generics),
                    &s.attrs,
                ));
                for (index, field) in s.fields.iter().enumerate() {
                    if public(&field.vis) {
                        let name = field
                            .ident
                            .as_ref()
                            .map_or_else(|| index.to_string(), ToString::to_string);
                        result.push(entry(
                            format!("{ident}::{name}"),
                            "field",
                            field,
                            &field.attrs,
                        ));
                    }
                }
            }
            Item::Impl(im) if im.trait_.is_none() => {
                let Type::Path(ty) = *im.self_ty else {
                    continue;
                };
                let Some(owner) = ty.path.get_ident() else {
                    continue;
                };
                for item in im.items {
                    if let ImplItem::Fn(f) = item {
                        if public(&f.vis) {
                            result.push(entry(
                                format!("{owner}::{}", f.sig.ident),
                                "method",
                                &f.sig,
                                &f.attrs,
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let mut sources = Vec::new();
    let mut entries = Vec::new();
    for file in [
        "src/lib.rs",
        "src/facilities.rs",
        "src/causal.rs",
        "src/describe.rs",
        "build.rs",
    ] {
        println!("cargo:rerun-if-changed={file}");
        let source = fs::read_to_string(file)
            .expect("SDK source")
            .replace("\r\n", "\n");
        if file.starts_with("src/") {
            collect(
                syn::parse_file(&source).expect("parse SDK declarations"),
                &mut entries,
            );
        }
        sources.push((file, format!("{:x}", Sha256::digest(source))));
    }
    fs::write(out.join("api.json"), serde_json::to_vec(&entries).unwrap()).unwrap();
    fs::write(
        out.join("api-source.json"),
        serde_json::to_vec(&sources).unwrap(),
    )
    .unwrap();
}
