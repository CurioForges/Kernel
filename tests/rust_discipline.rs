use atelier_kernel::check_constitution;
use std::{fs,path::PathBuf};
struct Fixture(PathBuf);
impl Fixture{
 fn new() -> Self {
     let root = std::env::temp_dir().join(format!("atelier-rust-check-{}", uuid::Uuid::new_v4()));
     fs::create_dir_all(root.join("domains/demo/src")).unwrap();
     fs::write(root.join("Cargo.toml"), "[workspace]\n").unwrap();
     Self(root)
 }
 fn domain(&self)->PathBuf{self.0.join("domains/demo")}
 fn source(&self,s:&str){fs::write(self.domain().join("src/main.rs"),s).unwrap();}
}
impl Drop for Fixture{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
#[test]
fn valid_sdk_and_native_calls(){
 let f=Fixture::new();f.source(r#"use atelier_sdk::AtelierDomain;
use std::fs;
async fn run(d:AtelierDomain){
 let _=d.write_vfs("vfs://out/a",b"hi").await;
 let _=fs::read("config.json"); // native-file: static config
 // rusqlite::Connection::open("kernel.db");
 let text="ordinary rusqlite documentation";
}"#);
 let r=check_constitution(f.domain());assert!(r.is_ok(),"{:?}",r.violations);assert_eq!(r.checked_files,1);
}
#[test]
fn rejects_explicit_violations(){
 let f=Fixture::new();f.source(r#"use rusqlite as db;
use std::{fs as disk,fs::File};
#[path="../../other/secret.rs"] mod secret;
fn run(){
 let _=db::Connection::open("kernel.db");
 let _=std::env::var("ATELIER_IPC_IN");
 let _=option_env!("ATELIER_IPC_OUT");
 let _=disk::write("out.bin",b"bad");
 let _=File::open("vfs://out/a");
 let _=std::fs::OpenOptions::new().write(true).open("bad");
 let _=include_str!("../../other/config");
}"#);
 let r=check_constitution(f.domain());for rule in ["M4","M5","C4"]{assert!(r.violations.iter().any(|v|v.rule==rule),"{rule}: {:?}",r.violations);}
 assert!(r.violations.iter().filter(|v|v.rule=="C4").count()>=3,"{:?}",r.violations);
 assert!(r.violations.iter().any(|v|v.detail.contains("escapes domain root")));
}
#[test]
fn native_exemption_does_not_bypass_m4_m5(){
 let f=Fixture::new();fs::write(f.domain().join(".atelier-c4-native"),"src/**\n").unwrap();
 f.source(r#"use rusqlite::Connection;fn main(){let _=std::fs::read("model.bin");let _=std::env::var("ATELIER_IPC_OUT");}"#);
 let r=check_constitution(f.domain());assert!(r.violations.iter().any(|v|v.rule=="M4"));assert!(r.violations.iter().any(|v|v.rule=="M5"));assert!(!r.violations.iter().any(|v|v.rule=="C4"));
}
#[test]
fn invalid_syntax_is_reported(){let f=Fixture::new();f.source("fn broken(");assert!(check_constitution(f.domain()).violations.iter().any(|v|v.rule=="M6"));}

#[test]
fn external_database_client_is_not_confused_with_sqlite_and_crate_root_resolves(){
 let f=Fixture::new();
 let d=f.0.join("standalone");
 fs::create_dir_all(d.join("src")).unwrap();
 fs::write(d.join("Cargo.toml"),"[package]\nname='example'\nversion='0.1.0'\n").unwrap();
 fs::write(d.join("src/main.rs"),r#"use sqlx::PgPool;
fn main(){let _=include_str!("../config.json");}"#).unwrap();
 let r=check_constitution(&d);assert!(r.is_ok(),"{:?}",r.violations);
 fs::write(d.join("src/main.rs"),"use sqlx::SqlitePool; fn main(){}").unwrap();
 assert!(check_constitution(&d).violations.iter().any(|v|v.rule=="M4"));
}
