use super::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StorageAssociationMember {
    pub domain: String,
    pub record_id: String,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StorageAssociationDeclaration {
    pub group_id: String,
    pub members: Vec<StorageAssociationMember>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StorageAssociationWriteOptions {
    pub expected_revision: Option<BTreeMap<String, String>>,
    pub initialize_associations: Option<bool>,
}

impl AtelierDomain {
    async fn call(&self,target:&str,kind:&str,params:Value,data:Value) -> Result<Value> {
        Ok(self.request(target,kind,params,data,None).await?.data)
    }
    pub async fn storage_insert(&self,id:&str,category:&str,data:Value,upsert:bool)->Result<Value>{
        self.storage_insert_with_associations(id, category, data, upsert, Default::default()).await
    }
    pub async fn storage_update(&self,id:&str,data:Value,patch:bool)->Result<Value>{
        self.storage_update_with_associations(id, data, patch, Default::default()).await
    }
    pub async fn storage_insert_with_associations(
        &self, id: &str, category: &str, data: Value, upsert: bool,
        options: StorageAssociationWriteOptions,
    ) -> Result<Value> {
        self.storage_association_write(
            "StorageInsert", json!({"record_id": id, "category": category, "upsert": upsert}),
            data, options,
        ).await
    }
    pub async fn storage_update_with_associations(
        &self, id: &str, data: Value, patch: bool, options: StorageAssociationWriteOptions,
    ) -> Result<Value> {
        self.storage_association_write(
            "StorageUpdate", json!({"record_id": id, "patch": patch}), data, options,
        ).await
    }
    async fn storage_association_write(
        &self, kind: &str, mut params: Value, data: Value, options: StorageAssociationWriteOptions,
    ) -> Result<Value> {
        if let Some(revision) = options.expected_revision {
            params["expected_revision"] = json!(revision);
        }
        if let Some(initialize) = options.initialize_associations {
            params["initialize_associations"] = json!(initialize);
        }
        self.call("kernel.storage", kind, params, data).await
    }
    pub async fn storage_association_query(&self, group_id: &str) -> Result<Value> {
        self.call("kernel.storage", "StorageAssociationQuery",
            json!({"group_id": group_id}), json!({})).await
    }
    pub async fn storage_delete(&self,params:Value)->Result<Value>{self.call("kernel.storage","StorageDelete",params,json!({})).await}
    /// Pass `{"aggregate":"count"}` or `{"aggregate":"exists"}` with optional selectors
    /// and no paging options. Returns the domain and the requested field without items.
    pub async fn storage_query(&self,params:Value)->Result<Value>{self.call("kernel.storage","StorageQuery",params,json!({})).await}
    pub async fn query_logs(&self,params:Value)->Result<Value>{self.call("kernel.logger","QueryLogs",params,json!({})).await}
    /// Queries the shared handler catalog. An empty object returns full business contracts.
    /// Supports view, scope, domain, target, handler, message_type and include_inactive.
    /// Returns the kernel's count/routes/handlers/description JSON object.
    /// Directory rows report literal message_types and may include frame_types,
    /// caller_defined_message_types or accepts_other_message_types.
    pub async fn query_handlers(&self, params: Value) -> Result<Value> {
        self.call("kernel.registry", "QueryHandlers", params, json!({})).await
    }
    pub async fn query_runtime(&self,params:Value)->Result<Value>{self.call("kernel.runtime","QueryRuntime",params,json!({})).await}
    pub async fn query_observer(&self,params:Value)->Result<Value>{self.call("kernel.observer","QueryObserver",params,json!({})).await}
    pub async fn query_progress(&self)->Result<Value>{self.call("kernel.logger","QueryProgress",json!({}),json!({})).await}
    pub async fn supervisor_start(&self,params:Value)->Result<Value>{self.call("kernel.supervisor","StartDomain",params,json!({})).await}
    pub async fn supervisor_stop(&self,domain:&str)->Result<Value>{self.call("kernel.supervisor","StopDomain",json!({"domain":domain}),json!({})).await}
    pub async fn supervisor_restart(&self,domain:&str)->Result<Value>{self.call("kernel.supervisor","RestartDomain",json!({"domain":domain}),json!({})).await}
    pub async fn supervisor_update(&self,params:Value)->Result<Value>{self.call("kernel.supervisor","UpdateDomain",params,json!({})).await}
    pub async fn notify(&self,level:&str,message:&str,title:&str,details:Value)->Result<Value>{
        self.call("kernel.notify",if title.is_empty(){"Notification"}else{title},json!({"severity":level,"level":level}),json!({"title":title,"message":message,"details":details})).await
    }
    pub async fn subscribe_logs(&self)->Result<Value>{self.call("kernel.logger","SubscribeLogs",json!({}),json!({})).await}
    pub async fn unsubscribe_logs(&self)->Result<Value>{self.call("kernel.logger","UnsubscribeLogs",json!({}),json!({})).await}
    pub async fn subscribe_telemetry(&self)->Result<Value>{self.call("kernel.telemetry","SubscribeTelemetry",json!({}),json!({})).await}
    pub async fn unsubscribe_telemetry(&self)->Result<Value>{self.call("kernel.telemetry","UnsubscribeTelemetry",json!({}),json!({})).await}
    pub async fn subscribe_notify(&self)->Result<Value>{self.call("kernel.notify","SubscribeNotify",json!({}),json!({})).await}
    pub async fn unsubscribe_notify(&self)->Result<Value>{self.call("kernel.notify","UnsubscribeNotify",json!({}),json!({})).await}
    pub async fn subscribe_observer(&self)->Result<Value>{self.call("kernel.observer","SubscribeObserver",json!({}),json!({})).await}
    pub async fn unsubscribe_observer(&self)->Result<Value>{self.call("kernel.observer","UnsubscribeObserver",json!({}),json!({})).await}
    pub async fn log(&self,level:&str,message:&str,fields:Value)->Result<()>{
        let mut record=fields.as_object().cloned().unwrap_or_default();
        record.entry("layer").or_insert(json!("DOMAIN"));
        record.entry("component").or_insert(json!(self.domain()));
        record.insert("level".into(),json!(level));
        record.insert("message".into(),json!(message));
        self.write_frame(json!({"frame_type":"log","record":record})).await
    }
    pub async fn get_object(&self,path:&str,owner:Option<&str>)->Result<Value>{
        self.call("kernel.storage","StorageObjectGet",object_params(path,owner),json!({})).await
    }
    pub async fn delete_object(&self,path:&str,owner:Option<&str>)->Result<Value>{
        self.call("kernel.storage","StorageObjectDelete",object_params(path,owner),json!({})).await
    }
    pub async fn list_objects(&self,owner:Option<&str>)->Result<Value>{
        self.call("kernel.storage","StorageObjectList",owner.map(|o|json!({"owner":o})).unwrap_or_else(||json!({})),json!({})).await
    }
    /// Explicit Rust C4 bridge. A successful result means kernel adoption completed.
    /// On error the staging file is retained; callers must reconcile before retrying.
    pub async fn put_object(&self,path:&str,staging:&Path)->Result<Value>{
        let p=staging.to_str().ok_or_else(||DomainRequestError::local("invalid_request",json!({"reason":"staging path is not UTF-8"})))?;
        self.call("kernel.storage","StorageObjectPut",json!({"virtual_path":virtual_path(path),"staging_path":p}),json!({})).await
    }
    pub async fn new_staging_file(&self)->Result<(PathBuf,tokio::fs::File)>{
        let root=std::env::var_os("ATELIER_FILES_ROOT").map(PathBuf::from).ok_or_else(||DomainRequestError::local("invalid_request",json!({"reason":"ATELIER_FILES_ROOT missing"})))?;
        let parent=root.parent().ok_or_else(||DomainRequestError::local("invalid_request",json!({"reason":"invalid files root"})))?;
        let owner=root.file_name().ok_or_else(||DomainRequestError::local("invalid_request",json!({"reason":"invalid files root"})))?;
        let dir=parent.join(".staging").join(owner);
        tokio::fs::create_dir_all(&dir).await.map_err(file_error)?;
        let p=dir.join(format!("{}.part",uuid::Uuid::new_v4().simple()));
        let file=tokio::fs::OpenOptions::new().write(true).create_new(true).open(&p).await.map_err(file_error)?;
        Ok((p,file))
    }
    pub async fn write_vfs(&self,path:&str,bytes:&[u8])->Result<Value>{
        let (p,mut f)=self.new_staging_file().await?;
        f.write_all(bytes).await.map_err(file_error)?;
        f.flush().await.map_err(file_error)?;
        drop(f);
        self.put_object(path,&p).await
    }
    pub async fn open_vfs(&self,path:&str,owner:Option<&str>)->Result<tokio::fs::File>{
        let m=self.get_object(path,owner).await?;
        let p=m["physical_path"].as_str().ok_or_else(||DomainRequestError::local("invalid_response",m.clone()))?;
        tokio::fs::File::open(p).await.map_err(file_error)
    }
    /// Resolve a C4 wire marker explicitly to a native read handle; JSON stays JSON.
    pub async fn open_file_reference(&self,value:&Value)->Result<tokio::fs::File>{
        let invalid=||DomainRequestError::local("invalid_request",json!({"reason":"invalid C4 file reference"}));
        let map=value.as_object().filter(|m|m.len()==1).ok_or_else(invalid)?;
        let r=map.get("__atelier_file__").and_then(Value::as_object).ok_or_else(invalid)?;
        let owner=r.get("owner").and_then(Value::as_str).filter(|s|!s.is_empty()).ok_or_else(invalid)?;
        let path=r.get("virtual_path").and_then(Value::as_str).filter(|s|!s.is_empty()).ok_or_else(invalid)?;
        self.open_vfs(path,Some(owner)).await
    }
    pub fn file_reference(&self,path:&str,owner:Option<&str>)->Value{
        json!({"__atelier_file__":{"owner":owner.unwrap_or(self.domain()),"virtual_path":virtual_path(path)}})
    }
}
fn file_error(e:io::Error)->DomainRequestError{DomainRequestError::local("file_io",json!({"reason":e.to_string()}))}
fn virtual_path(path:&str)->&str{path.strip_prefix("vfs://").unwrap_or(path).trim_start_matches('/')}
fn object_params(path:&str,owner:Option<&str>)->Value{
    let mut p=json!({"virtual_path":virtual_path(path)});
    if let Some(owner)=owner{p["owner"]=json!(owner);}
    p
}
