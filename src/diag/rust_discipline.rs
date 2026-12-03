//! Rust domain source checks. Syntax only, not a compiler resolver or sandbox.
use super::{ConstitutionReport, ConstitutionViolation};
use std::{collections::{BTreeSet, HashMap}, path::{Path, PathBuf}};
use syn::{spanned::Spanned, visit::{self, Visit}, Expr, Lit, UseTree};
fn parts(p:&syn::Path)->Vec<String>{p.segments.iter().map(|s|s.ident.to_string()).collect()}
fn forbidden(n:&str)->bool{matches!(n,"rusqlite"|"libsqlite3_sys"|"sqlite"|"sqlite3"|"atelier_kernel")}
fn forbidden_path(p:&[String])->bool {
    p.first().is_some_and(|x|forbidden(x)) ||
        (p.first().is_some_and(|x|x=="sqlx") &&
         p.iter().skip(1).any(|x|x=="sqlite"||x.starts_with("Sqlite")))
}
fn ipc(s:&str)->bool{s.starts_with("ATELIER_IPC_")}
fn imports(t:&UseTree,mut p:Vec<String>,out:&mut Vec<(String,Vec<String>)>){
    match t{
        UseTree::Path(x)=>{p.push(x.ident.to_string());imports(&x.tree,p,out);}
        UseTree::Name(x)=>{let n=x.ident.to_string();if n=="self"{if let Some(last)=p.last(){out.push((last.clone(),p.clone()));}}else{p.push(n.clone());out.push((n,p));}}
        UseTree::Rename(x)=>{if x.ident!="self"{p.push(x.ident.to_string());}out.push((x.rename.to_string(),p));}
        UseTree::Group(x)=>for t in &x.items{imports(t,p.clone(),out)},
        UseTree::Glob(_)=>out.push(("*".into(),p)),
    }
}
#[derive(Default)]
struct Imports{aliases:HashMap<String,Vec<String>>,bad:Vec<(proc_macro2::Span,String)>}
impl<'ast> Visit<'ast> for Imports{
    fn visit_item_use(&mut self,n:&'ast syn::ItemUse){
        let mut entries=Vec::new();imports(&n.tree,vec![],&mut entries);
        for (a,p) in entries{
            if forbidden_path(&p){self.bad.push((n.span(),p.join("::")));}
            if a!="*"{self.aliases.entry(a).or_insert(p);}
        }
        visit::visit_item_use(self,n);
    }
}
struct Check<'a>{path:&'a Path,root:&'a Path,source:&'a str,native:bool,aliases:HashMap<String,Vec<String>>,report:&'a mut ConstitutionReport,seen:BTreeSet<(String,usize,String)>}
impl Check<'_>{
    fn issue(&mut self,rule:&str,span:proc_macro2::Span,detail:String){
        let line=span.start().line;
        if self.seen.insert((rule.into(),line,detail.clone())){self.report.violations.push(ConstitutionViolation{rule:rule.into(),location:format!("{}:{}",self.path.display(),line),detail});}
    }
    fn resolve(&self,p:&syn::Path)->Vec<String>{
        let v=parts(p);if let Some(a)=v.first().and_then(|f|self.aliases.get(f)){let mut q=a.clone();q.extend(v.into_iter().skip(1));q}else{v}
    }
    fn exempt(&self,s:proc_macro2::Span)->bool{self.native||self.source.lines().nth(s.start().line.saturating_sub(1)).is_some_and(|l|l.contains("native-file:"))}
    fn inclusion(&mut self,s:&syn::LitStr){
        fn norm(p:&Path)->PathBuf{let mut out=PathBuf::new();for c in p.components(){match c{std::path::Component::ParentDir=>{out.pop();},std::path::Component::CurDir=>{},_=>out.push(c.as_os_str())}}out}
        let v=s.value();
        let target=self.path.parent().unwrap_or(self.root).join(&v);
        if !norm(&target).starts_with(norm(self.root)){self.issue("M4",s.span(),format!("source inclusion escapes domain root: {v}"));}
    }
}
fn literal(e:&Expr)->Option<&syn::LitStr>{match e{Expr::Lit(x)=>if let Lit::Str(s)=&x.lit{Some(s)}else{None},Expr::Reference(x)=>literal(&x.expr),Expr::Paren(x)=>literal(&x.expr),_=>None}}
fn native_call(p:&[String])->bool{
    let fs=p.first().is_some_and(|x|matches!(x.as_str(),"std"|"tokio"|"fs"))&&p.iter().any(|x|x=="fs");
    let f=p.iter().any(|x|matches!(x.as_str(),"File"|"OpenOptions"));
    (fs||f)&&p.last().is_some_and(|x|matches!(x.as_str(),"open"|"create"|"create_new"|"read"|"read_to_string"|"write"|"copy"|"rename"|"remove_file"|"remove_dir"|"remove_dir_all"))
}
impl<'ast> Visit<'ast> for Check<'_>{
    fn visit_path(&mut self,p:&'ast syn::Path){let v=self.resolve(p);if forbidden_path(&v){self.issue("M4",p.span(),format!("direct database/kernel path: {}",v.join("::")));}visit::visit_path(self,p);}
    fn visit_item_extern_crate(&mut self,n:&'ast syn::ItemExternCrate){if forbidden(&n.ident.to_string()){self.issue("M4",n.span(),format!("forbidden crate: {}",n.ident));}visit::visit_item_extern_crate(self,n);}
    fn visit_lit_str(&mut self,s:&'ast syn::LitStr){if ipc(&s.value()){self.issue("M5",s.span(),"IPC environment is SDK-private".into());}visit::visit_lit_str(self,s);}
    fn visit_expr_call(&mut self,e:&'ast syn::ExprCall){
        if let Expr::Path(p)=&*e.func{let v=self.resolve(&p.path);if native_call(&v)&&!self.exempt(e.span()){
            for arg in e.args.iter().take(if matches!(v.last().map(String::as_str),Some("copy"|"rename")){2}else{1}){
                if let Some(s)=literal(arg){self.issue("C4",s.span(),format!("native Rust file operation {} does not adopt VFS objects; use SDK or native-file exemption",v.join("::")));}
            }
        }}
        visit::visit_expr_call(self,e);
    }
    fn visit_expr_method_call(&mut self,e:&'ast syn::ExprMethodCall){
        if e.method=="open"&&!self.exempt(e.span()){
            let mut r=&*e.receiver;while let Expr::MethodCall(m)=r{r=&m.receiver;}
            if let Expr::Call(c)=r{if let Expr::Path(p)=&*c.func{if self.resolve(&p.path).iter().any(|x|x=="OpenOptions"){if let Some(s)=e.args.first().and_then(literal){self.issue("C4",s.span(),"native OpenOptions path must use SDK or native-file exemption".into());}}}}
        }
        visit::visit_expr_method_call(self,e);
    }
    fn visit_macro(&mut self,m:&'ast syn::Macro){
        let n=m.path.segments.last().map(|s|s.ident.to_string()).unwrap_or_default();
        if matches!(n.as_str(),"env"|"option_env"|"include"|"include_str"|"include_bytes"){if let Ok(s)=syn::parse2::<syn::LitStr>(m.tokens.clone()){
            if ipc(&s.value()){self.issue("M5",s.span(),"IPC environment is SDK-private".into());}
            if n.starts_with("include"){self.inclusion(&s);}
        }}
        visit::visit_macro(self,m);
    }
    fn visit_attribute(&mut self,a:&'ast syn::Attribute){if a.path().is_ident("path"){if let syn::Meta::NameValue(v)=&a.meta{if let Some(s)=literal(&v.value){self.inclusion(s);}}}visit::visit_attribute(self,a);}
}
pub(super) fn scan(path:&Path,root:&Path,source:&str,native:bool,report:&mut ConstitutionReport){
    let file=match syn::parse_file(source){Ok(f)=>f,Err(e)=>{report.violations.push(ConstitutionViolation{rule:"M6".into(),location:format!("{}:{}",path.display(),e.span().start().line),detail:format!("Rust parse error: {e}")});return;}};
    let mut imports=Imports::default();imports.visit_file(&file);
    let mut c=Check{path,root,source,native,aliases:imports.aliases,report,seen:BTreeSet::new()};
    for (span,p) in imports.bad{c.issue("M4",span,format!("direct database/kernel import: {p}"));}
    c.visit_file(&file);
}
