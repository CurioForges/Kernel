use super::{Invocation, KernelHandlers, Outcome};
use crate::StorageError;
use crate::core::protocol::*;
use crate::services::objects::{DeleteOutcome, FileObject, GetOutcome};
use serde_json::{Value, json};

fn file_object_json(file: &FileObject) -> Value {
    json!({
        "owner": file.owner,
        "virtual_path": file.virtual_path,
        "access_path": file.access_path,
        "size": file.size,
        "file_type": file.file_type,
        "created_at": file.created_at,
        "updated_at": file.updated_at,
    })
}

impl KernelHandlers {
    pub(super) fn storage(&self, invocation: &Invocation<'_>) -> Outcome {
        let msg = invocation.message;
        let source_domain = msg.source_domain.as_str();
        // Emit Stage 1 (Sent), Stage 2 (Received), Stage 3 (Started)

        // C4 对象接口：虚拟路径 → 唯一 id → 平铺物理文件（内核只索引，域拿 id 引用）。
        match msg.message_type.as_str() {
            MSG_STORAGE_OBJECT_PUT => {
                // 创建/覆盖：先索引、后原子替换；object_id 完全由内核分配。
                let Some(virtual_path) = msg.params.get("virtual_path").and_then(Value::as_str)
                else {
                    return (
                        ContractStatus::ContractInvalid,
                        Some(json!({"error": "missing_virtual_path"})),
                    );
                };
                let Some(staging_path) = msg.params.get("staging_path").and_then(Value::as_str)
                else {
                    return (
                        ContractStatus::ContractInvalid,
                        Some(json!({"error": "missing_staging_path"})),
                    );
                };
                let result = crate::ObjectHub::put_for_generation(
                    &self.objects, source_domain, invocation.generation,
                    msg.params.get("owner").and_then(Value::as_str).unwrap_or(source_domain), virtual_path, staging_path,
                );
                match result {
                    Ok(file) => return (ContractStatus::Completed, Some(file_object_json(&file))),
                    Err(error) => {
                        return (
                            ContractStatus::ExecutionFailed,
                            Some(json!({"error": "object_put_failed", "reason": error})),
                        );
                    }
                }
            }
            MSG_STORAGE_OBJECT_GET => {
                // 跨域读取：owner 缺省为调用域。
                let Some(virtual_path) = msg.params.get("virtual_path").and_then(Value::as_str)
                else {
                    return (
                        ContractStatus::ContractInvalid,
                        Some(json!({"error": "missing_virtual_path"})),
                    );
                };
                let owner = msg
                    .params
                    .get("owner")
                    .and_then(Value::as_str)
                    .unwrap_or(source_domain);
                let outcome = self.objects.lock().get(owner, virtual_path);
                match outcome {
                    GetOutcome::Found(file) => {
                        return (ContractStatus::Completed, Some(file_object_json(&file)));
                    }
                    GetOutcome::FileMissing => {
                        return (
                            ContractStatus::ExecutionFailed,
                            Some(json!({"error": "object_file_missing"})),
                        );
                    }
                    GetOutcome::Unknown => {
                        return (
                            ContractStatus::ExecutionFailed,
                            Some(json!({"error": "object_not_found"})),
                        );
                    }
                    GetOutcome::IndexUpdateFailed(reason) => {
                        return (
                            ContractStatus::ExecutionFailed,
                            Some(json!({"error": "object_get_failed", "reason": reason})),
                        );
                    }
                }
            }
            MSG_STORAGE_OBJECT_DELETE => {
                // 跨域删除允许；删除对象 = 删物理文件 + 删索引行，幂等。
                let Some(virtual_path) = msg.params.get("virtual_path").and_then(Value::as_str)
                else {
                    return (
                        ContractStatus::ContractInvalid,
                        Some(json!({"error": "missing_virtual_path"})),
                    );
                };
                let owner = msg
                    .params
                    .get("owner")
                    .and_then(Value::as_str)
                    .unwrap_or(source_domain);
                let outcome = self.objects.lock().delete(owner, virtual_path);
                match outcome {
                    DeleteOutcome::Deleted => {
                        return (ContractStatus::Completed, Some(json!({"deleted": true})));
                    }
                    DeleteOutcome::Unknown => {
                        return (
                            ContractStatus::Completed,
                            Some(json!({"deleted": false, "reason": "object_not_found"})),
                        );
                    }
                    DeleteOutcome::UnlinkFailed(reason) => {
                        return (
                            ContractStatus::ExecutionFailed,
                            Some(json!({"error": "object_unlink_failed", "reason": reason})),
                        );
                    }
                    DeleteOutcome::IndexDeleteFailed(reason) => {
                        return (
                            ContractStatus::ExecutionFailed,
                            Some(json!({"error": "object_delete_failed", "reason": reason})),
                        );
                    }
                }
            }
            MSG_STORAGE_OBJECT_LIST => {
                let owner = msg
                    .params
                    .get("owner")
                    .and_then(Value::as_str)
                    .unwrap_or(source_domain);
                let objects: Vec<_> = self
                    .objects
                    .lock()
                    .list(owner)
                    .into_iter()
                    .map(|file| file_object_json(&file))
                    .collect();
                return (ContractStatus::Completed, Some(json!({"objects": objects})));
            }
            _ => {
                match self.router.storage().execute_message_for_generation(
                    &self.router,
                    msg,
                    invocation.generation,
                ) {
                    Ok(result_data) => {
                        return (ContractStatus::Completed, Some(result_data));
                    }
                    Err(err) => {
                        let (status, code) = match err {
                            StorageError::InvalidStorageQuery(_) => {
                                (ContractStatus::ContractInvalid, "invalid_storage_query")
                            }
                            StorageError::InvalidPermanent => {
                                (ContractStatus::ContractInvalid, "invalid_storage_permanent")
                            }
                            StorageError::InvalidAssociation(_) => (
                                ContractStatus::ContractInvalid,
                                "invalid_storage_association",
                            ),
                            StorageError::AssociationRejected { code, .. } => {
                                (ContractStatus::ExecutionFailed, code)
                            }
                            StorageError::ResourceExhausted(_) => {
                                (ContractStatus::ExecutionFailed, "resource_exhausted")
                            }
                            _ => (ContractStatus::ExecutionFailed, "storage_execution_failed"),
                        };
                        return (
                            status,
                            Some(json!({"error": code, "reason": err.to_string()})),
                        );
                    }
                }
            }
        }
    }
}
