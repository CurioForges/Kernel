use super::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct StorageAssociationDeclaration {
    pub group_id: String,
    pub record_id: String,
    pub path: String,
}

/// Optional conditions for a storage write involving declared associations.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct StorageAssociationWriteOptions {
    /// Require these group revisions to match the kernel's current revisions.
    pub expected_revision: Option<BTreeMap<String, String>>,
}

impl AtelierDomain {
    async fn call(&self,target:&str,kind:&str,params:Value,data:Value) -> Result<Value> {
        Ok(self.request(target,kind,params,data,None).await?.data)
    }
    /// Insert in the calling domain's store. Set upsert to allow replacing an
    /// existing ID. Returns the record ID and the insertion, upsert or replay status.
    /// An ID written by another message with upsert disabled returns an error.
    pub async fn storage_insert(&self,id:&str,category:&str,data:Value,upsert:bool)->Result<Value>{
        self.storage_insert_with_associations(id, category, data, upsert, Default::default()).await
    }
    /// Recursively patch stored data with patch=true or replace it with patch=false.
    /// The response includes updated_count and the resulting data when updated.
    pub async fn storage_update(&self,id:&str,data:Value,patch:bool)->Result<Value>{
        self.storage_update_with_associations(id, data, patch, Default::default()).await
    }
    /// Insert or upsert with optional expected group revisions.
    /// A revision conflict rejects the entire write.
    /// Returns the same response as storage_insert.
    pub async fn storage_insert_with_associations(
        &self, id: &str, category: &str, data: Value, upsert: bool,
        options: StorageAssociationWriteOptions,
    ) -> Result<Value> {
        self.storage_write(true, json!({"record_id":id, "category":category, "upsert":upsert}),
            data, options.expected_revision.map(|v|json!(v))).await
    }
    /// Patch or replace data with optional association controls. The kernel
    /// applies active association changes atomically. A revision conflict rejects
    /// the entire write. Returns the same response as storage_update.
    pub async fn storage_update_with_associations(
        &self, id: &str, data: Value, patch: bool, options: StorageAssociationWriteOptions,
    ) -> Result<Value> {
        self.storage_write(false, json!({"record_id":id, "patch":patch}),
            data, options.expected_revision.map(|v|json!(v))).await
    }
    // Dynamic callers preserve JSON types. Only the kernel validates write options.
    pub(super) async fn storage_write(
        &self, insert: bool, mut params: Value, data: Value, revision: Option<Value>,
    ) -> Result<Value> {
        let mut fields = json!({"record_id": params["record_id"].take()});
        let (kind, flag) = if insert {
            fields["category"] = params["category"].take();
            ("StorageInsert", "upsert")
        } else {
            ("StorageUpdate", "patch")
        };
        fields[flag] = params.get_mut(flag).map(Value::take).unwrap_or(json!(true));
        if let Some(expected) = revision {
            fields["expected_revision"] = expected;
        }
        self.call("kernel.storage", kind, fields, data).await
    }
    /// Discover all groups as `{"groups": [...]}` with None. Use Some(group_id)
    /// for one group's state, revision and member bindings. An unknown group
    /// returns association_not_found in the error data.
    pub async fn storage_association_query(&self, group_id: Option<&str>) -> Result<Value> {
        let params = match group_id {
            Some(id) => json!({"group_id": id}),
            None => json!({}),
        };
        self.call("kernel.storage", "StorageAssociationQuery", params, json!({}))
            .await
    }
    /// Delete matches from the calling domain and return deleted_count. Supply
    /// record_id or category, with record_id taking precedence. A match protected
    /// by an association rejects the whole delete.
    pub async fn storage_delete(&self,params:Value)->Result<Value>{self.call("kernel.storage","StorageDelete",params,json!({})).await}
    /// Read records or aggregate all matches. The Rust SDK forwards params as supplied.
    /// For non-aggregate queries the kernel defaults to limit=500 and returns domain,
    /// count and items. count is the number of returned items. Paging adds
    /// has_more and next_cursor.
    ///
    /// Pass `json!({"aggregate":"count","category":"jobs"})` to count all matches,
    /// or choose exists. The result contains the domain and the requested field.
    /// Omit limit, page, order_by and cursor in aggregate mode. Invalid combinations
    /// or cursors return invalid_storage_query in the error data.
    pub async fn storage_query(&self,params:Value)->Result<Value>{self.call("kernel.storage","StorageQuery",params,json!({})).await}
    /// Read persisted logs newest-first with a kernel default limit of 200.
    /// Returns logs, total, has_more and next_before_id. To continue, pass that
    /// ID as before_id when has_more is true.
    pub async fn query_logs(&self,params:Value)->Result<Value>{self.call("kernel.logger","QueryLogs",params,json!({})).await}
    /// Queries the shared handler catalog. An empty object returns full business contracts.
    /// Supports view, scope, domain, target, handler, message_type and include_inactive.
    /// Returns the kernel's count/routes/handlers/description JSON object.
    /// Directory rows report literal message_types and may include frame_types,
    /// caller_defined_message_types or accepts_other_message_types. A business row can
    /// report streaming_message_types and session_message_types for operations
    /// with those modes.
    pub async fn query_handlers(&self, params: Value) -> Result<Value> {
        self.call("kernel.registry", "QueryHandlers", params, json!({})).await
    }
    /// Read topology, process state and runtime counts. Supply domain or domain_id to select a domain.
    pub async fn query_runtime(&self,params:Value)->Result<Value>{self.call("kernel.runtime","QueryRuntime",params,json!({})).await}
    /// Read recent observations as count and events. The kernel defaults to 100 events and caps the limit at 1000.
    pub async fn query_observer(&self,params:Value)->Result<Value>{self.call("kernel.observer","QueryObserver",params,json!({})).await}
    /// Read currently active progress records as progress and count.
    pub async fn query_progress(&self)->Result<Value>{self.call("kernel.logger","QueryProgress",json!({}),json!({})).await}
    /// Start the requested domain from params.spec or use the saved spec when omitted.
    /// Returns the PID and started status. Spec-bearing starts on persistent hosts report assembly_status pending.
    pub async fn supervisor_start(&self,params:Value)->Result<Value>{self.call("kernel.supervisor","StartDomain",params,json!({})).await}
    /// Stop the managed process and keep its spec. The result includes was_running.
    pub async fn supervisor_stop(&self,domain:&str)->Result<Value>{self.call("kernel.supervisor","StopDomain",json!({"domain":domain}),json!({})).await}
    /// Respawn the process with its saved spec. Returns the PID and restarted status or an error.
    pub async fn supervisor_restart(&self,domain:&str)->Result<Value>{self.call("kernel.supervisor","RestartDomain",json!({"domain":domain}),json!({})).await}
    /// Update a domain using params.spec when supplied. The spec must include
    /// domain_id and command. params.domain or params.domain_id supplies the
    /// effective identity. Without spec, the kernel uses the saved specification.
    /// Params are forwarded unchanged. The kernel ignores probe_handler and uses
    /// candidate readiness, with a default timeout_ms of 5000.
    /// Changing an active public port binding returns an error. Success includes
    /// status, new_pid, old_pid and instance_id, plus association_warnings when
    /// present. Persistent updates wait for commit. A stopped domain can return started. A failed candidate returns
    /// an error and leaves the active process in place.
    pub async fn supervisor_update(&self,params:Value)->Result<Value>{self.call("kernel.supervisor","UpdateDomain",params,json!({})).await}
    /// Deliver a notification and return the kernel's delivery result. Pass
    /// an empty title to use Notification as the message type. details is forwarded.
    pub async fn notify(&self,level:&str,message:&str,title:&str,details:Value)->Result<Value>{
        self.call("kernel.notify",if title.is_empty(){"Notification"}else{title},json!({"severity":level,"level":level}),json!({"title":title,"message":message,"details":details})).await
    }
    /// Enable live logs and progress with default filters. Returns subscribed status.
    pub async fn subscribe_logs(&self)->Result<Value>{self.call("kernel.logger","SubscribeLogs",json!({}),json!({})).await}
    /// Stop live logs and progress. on_log callbacks remain registered locally.
    pub async fn unsubscribe_logs(&self)->Result<Value>{self.call("kernel.logger","UnsubscribeLogs",json!({}),json!({})).await}
    /// Enable live telemetry and return subscribed status.
    pub async fn subscribe_telemetry(&self)->Result<Value>{self.call("kernel.telemetry","SubscribeTelemetry",json!({}),json!({})).await}
    /// Stop live telemetry. on_telemetry callbacks remain registered locally.
    pub async fn unsubscribe_telemetry(&self)->Result<Value>{self.call("kernel.telemetry","UnsubscribeTelemetry",json!({}),json!({})).await}
    /// Enable live notifications and return subscribed status.
    pub async fn subscribe_notify(&self)->Result<Value>{self.call("kernel.notify","SubscribeNotify",json!({}),json!({})).await}
    /// Stop live notifications. on_notify callbacks remain registered locally.
    pub async fn unsubscribe_notify(&self)->Result<Value>{self.call("kernel.notify","UnsubscribeNotify",json!({}),json!({})).await}
    /// Enable observations and receive the current domain-state snapshot.
    /// Register on_observation before subscribing.
    pub async fn subscribe_observer(&self)->Result<Value>{self.call("kernel.observer","SubscribeObserver",json!({}),json!({})).await}
    /// Stop observations. on_observation callbacks remain registered locally.
    pub async fn unsubscribe_observer(&self)->Result<Value>{self.call("kernel.observer","UnsubscribeObserver",json!({}),json!({})).await}
    /// Subscribe this generation to its object snapshot and committed changes.
    pub async fn subscribe_domain_events(&self) -> Result<Value> {
        self.call("kernel.events", "SubscribeDomainEvents", json!({}), json!({})).await
    }
    /// Stop accepting new domain events. Local callbacks remain registered.
    pub async fn unsubscribe_domain_events(&self) -> Result<Value> {
        self.call("kernel.events", "UnsubscribeDomainEvents", json!({}), json!({})).await
    }
    /// Write a log frame. Absent layer and component default to DOMAIN and
    /// the domain ID. Success confirms a transport write. Log frames have no delivery receipt.
    pub async fn log(&self,level:&str,message:&str,fields:Value)->Result<()>{
        let mut record=fields.as_object().cloned().unwrap_or_default();
        record.entry("layer").or_insert(json!("DOMAIN"));
        record.entry("component").or_insert(json!(self.domain()));
        record.insert("level".into(),json!(level));
        record.insert("message".into(),json!(message));
        self.write_frame(json!({"frame_type":"log","record":record,"context":self.causal_context()})).await
    }
    /// Resolve a logical path to object metadata. None uses the calling domain as owner.
    pub async fn get_object(&self,path:&str,owner:Option<&str>)->Result<Value>{
        self.call("kernel.storage","StorageObjectGet",object_params(path,owner),json!({})).await
    }
    /// Remove an indexed object from the selected owner or caller. A missing object returns deleted=false.
    pub async fn delete_object(&self,path:&str,owner:Option<&str>)->Result<Value>{
        self.call("kernel.storage","StorageObjectDelete",object_params(path,owner),json!({})).await
    }
    /// Return the objects list for the selected owner. None selects the caller.
    pub async fn list_objects(&self,owner:Option<&str>)->Result<Value>{
        self.call("kernel.storage","StorageObjectList",owner.map(|o|json!({"owner":o})).unwrap_or_else(||json!({})),json!({})).await
    }
    /// Explicit Rust C4 bridge. A successful result means kernel adoption completed.
    /// Supply a UTF-8 staging path below the calling domain's staging directory.
    /// On error, reconcile the adoption outcome before retrying. This helper does
    /// not remove the staging file locally.
    pub async fn put_object(&self,path:&str,staging:&Path)->Result<Value>{
        let p=staging.to_str().ok_or_else(||DomainRequestError::local("invalid_request",json!({"reason":"staging path is not UTF-8"})))?;
        self.call("kernel.storage","StorageObjectPut",json!({"virtual_path":virtual_path(path),"staging_path":p}),json!({})).await
    }
    /// Create a new writable staging file under ATELIER_FILES_ROOT's sibling
    /// .staging directory and return its path and handle. Missing configuration
    /// returns invalid_request. Local filesystem failures return file_io.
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
    /// Stage, flush and close the bytes, then request adoption at the logical
    /// path. Returns published metadata. Local write failures return file_io.
    pub async fn write_vfs(&self,path:&str,bytes:&[u8])->Result<Value>{
        let (p,mut f)=self.new_staging_file().await?;
        f.write_all(bytes).await.map_err(file_error)?;
        f.flush().await.map_err(file_error)?;
        drop(f);
        self.put_object(path,&p).await
    }
    /// Look up the object and open a native read handle. None selects the caller.
    /// Missing physical_path returns invalid_response. Local open failures return file_io.
    pub async fn open_vfs(&self,path:&str,owner:Option<&str>)->Result<tokio::fs::File>{
        let m=self.get_object(path,owner).await?;
        let p=m["physical_path"].as_str().ok_or_else(||DomainRequestError::local("invalid_response",m.clone()))?;
        tokio::fs::File::open(p).await.map_err(file_error)
    }
    /// Resolve a C4 wire marker explicitly to a native read handle; JSON stays JSON.
    /// A marker with a missing or empty owner or virtual_path returns invalid_request.
    pub async fn open_file_reference(&self,value:&Value)->Result<tokio::fs::File>{
        let invalid=||DomainRequestError::local("invalid_request",json!({"reason":"invalid C4 file reference"}));
        let map=value.as_object().filter(|m|m.len()==1).ok_or_else(invalid)?;
        let r=map.get("__atelier_file__").and_then(Value::as_object).ok_or_else(invalid)?;
        let owner=r.get("owner").and_then(Value::as_str).filter(|s|!s.is_empty()).ok_or_else(invalid)?;
        let path=r.get("virtual_path").and_then(Value::as_str).filter(|s|!s.is_empty()).ok_or_else(invalid)?;
        self.open_vfs(path,Some(owner)).await
    }
    /// Build a JSON file reference without reading or creating an object.
    /// Use None for this domain as owner. A leading vfs:// prefix and leading slashes are stripped.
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
