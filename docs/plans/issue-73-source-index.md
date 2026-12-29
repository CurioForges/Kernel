# Issue #73 · 基线函数与类型索引

对应[审计和方案](issue-73-construction.md)。基线为主干 2d94c9007a58795d39d2c6f70621dcee15b08676。数字为声明起始行，同名方法可按行号区分。索引含源码可见的模块、类型、常量及函数声明（包括平台分支、嵌套函数和 FFI）。函数体内的条件测试钩子随所属函数阅读，内联闭包见正文调用链。

## src/router.rs

[基线源码](../../src/router.rs) · 2984 行 · blob 05a9e175dfbe6f645325a46b178c9e01651eac7b · 运行时及平台声明 126 项，测试声明 11 项。

**运行时与平台分支**

- mod `sessions` 4、struct `ControlPermit` 37、struct `DomainGates` 42、`drop` 48、struct `LogSubscriptionFilter` 55
- `level_to_weight` 60、`new` 72、`matches` 96、struct `CandidateEntry` 115、struct `DrainingEntry` 125
- `generation_pipe` 131、struct `DomainEntry` 159、struct `LockedSession` 173、struct `CutoverSessions` 178、struct `KernelRouter` 186
- `new` 224、`finish_shutdown` 414、`spawn_lifecycle` 426、`set_supervisor` 442、`supervisor` 450
- `observer_subscribers_count` 457、`log_subscribers_count` 461、`telemetry_subscribers_count` 465、`notify_subscribers_count` 469、`ledger` 473
- `observer` 477、`storage` 481、`logger` 485、`domain_events` 489、`domain_gate` 494
- `association_generation_gate` 498、`registration_publication_gate` 502、`gates_for_domain` 506、`attach_domain_pipe` 523、`attach_builtin_pipe` 531
- `attach_domain_pipe_inner` 535、`attach_candidate_pipe` 593、`is_candidate_ready` 632、`commit_candidate` 644、`publish_managed_candidate_locked` 685
- `observe_candidate_publication` 700、`commit_candidate_locked` 715、`activate_domain_events` 779、`with_candidate_association_snapshot` 796、`claim_association_commit` 809
- `publish_association_facts` 816、`finish_cutover_sessions` 828、`stage_association_declaration` 834、`confirm_association_declaration` 861、`send_association_ready_result` 877
- `association_worker_failed` 892、`abort_candidate` 903、`cleanup_draining_instance` 934、`is_valid_instance_for_domain` 976、`admission_open` 994
- `domain_instance_id` 1004、`domain_status` 1009、`active_routes` 1014、`sorted_domain_routes` 1022、`domain_ids` 1028
- `domain_handler_details` 1032、`association_write_context` 1041、`subscriber_pipe` 1054、`change_stream_subscription` 1058、`stream_subscribers` 1093
- `unsubscribe_domain_events_for_generation` 1102、`subscribe_domain_events_for_generation` 1113、`send_system_event` 1151、`reject_candidate_registration` 1155、`process_diagnostics` 1166
- `on_candidate_registered` 1170、`register_handlers_for_generation` 1179、`unregister_handlers_for_generation` 1219、`domain_routes` 1232、`all_domains` 1239
- `available_handlers` 1253、`handler_snapshot` 1271、`query_handlers` 1291、`handler_description` 1301、`handle_raw_pipe_line_for_instance` 1312
- `handle_pipe_line` 1321、`handle_raw_pipe_line` 1336、`handle_raw_pipe_line_inner` 1346、`handle_frame_for_instance` 1412、`handle_packet_for_instance` 1421
- `handle_frame` 1435、`handle_frame_inner` 1450、`handle_outbound_message` 1505、`handle_outbound_message_inner` 1513、`emit_internal_stages` 1733
- `dispatch_domain_target` 1803、`handle_inbound_receipt` 2018、`handle_inbound_receipt_for_instance` 2023、`handle_inbound_receipt_inner` 2031、`session_fence` 2066
- `settle_opening` 2077、`publish_inbound_receipt_locked` 2093、`publish_delivery_receipt` 2133、`publish_receipt_payload` 2137、`cancel_invocation` 2159
- `fail_interaction_locked` 2175、`close_session` 2185、`reject_session_close` 2217、`publish_session_destroyed` 2227、`invalidate_generation_sessions` 2233
- `cancel_sessions_deliveries` 2249、`delivery_is_live` 2264、`finish_cancellation` 2282、`publish_message_cancelled` 2309、`handle_stream_chunk` 2322
- `handle_stream_credit` 2358、`mark_domain_faulted` 2386、`mark_domain_faulted_for_instance` 2393、`record_spawn_failure` 2404、`mark_domain_stopped_for_instance` 2430
- `remove_domain` 2444、`mark_domain_faulted_locked` 2488、`mark_domain_disconnected_locked` 2501、`failed_output_queues` 2629、`remove_subscriptions` 2647
- `pipe_for_instance` 2655、`send_to_instance` 2674、`send_to_instance_inner` 2678、`send_to_domain_pipe` 2701、`send_domain_payload` 2705
- `drop` 2726

**测试声明与夹具**

- `commit_candidate_declaration` 663、mod `control_generation_tests` 2738、`old_control_completion_cannot_enter_replacement_pipe` 2742、mod `generation_acceptance_tests` 2775、`register` 2777
- `ready_declarations_stage_while_the_frame_gate_is_held` 2798、`candidate_sequence_registration_and_receipts_are_isolated_from_old_generation` 2842、`candidate_eof_removes_candidate_readiness_without_revoking_active_routes` 2921、mod `receipt_publication_failure_tests` 2946、`failed_unpersisted_terminal_send_retains_live_failure_identity` 2949
- mod `association_publication_tests` 2984

## src/router/sessions.rs

[基线源码](../../src/router/sessions.rs) · 82 行 · blob 3e031f9c28d0c77e3e1fb9a13005d75d18c77038 · 运行时及平台声明 8 项，测试声明 0 项。

**运行时与平台分支**

- struct `Participant` 8、struct `Session` 13、`participants` 22、`includes` 29、`object` 33
- `publish` 46、type `Sessions` 70、`snapshot` 72

## src/supervisor/mod.rs

[基线源码](../../src/supervisor/mod.rs) · 2831 行 · blob 98466e320d1e78230419336f1124ca25c09f2780 · 运行时及平台声明 105 项，测试声明 27 项。

**运行时与平台分支**

- mod `client` 24、mod `config` 25、mod `assembly` 26、mod `job` 27、mod `linux_guard` 29
- mod `linux_launcher` 31、`configure_process_group` 52、`fcntl` 72、`nonblocking` 76、const `NONBLOCK` 78
- const `NONBLOCK` 80、`cancel_worker` 90、`CancelSynchronousIo` 94、`bind_process_endpoint` 100、`accept_stream` 110
- `accept_writer` 141、`accept_reader` 154、`wait_ready` 176、struct `DomainReader` 186、`read` 194
- `pump_frames` 224、const `MAX_DIAGNOSTIC_LINE` 237、const `FAILURE_DRAIN_BYTES` 238、`pump_lines_lossy` 241、`write_frame` 281
- `write_section` 293、struct `ManagedProcess` 323、struct `ExitObservation` 346、`should_drain` 354、`exited` 360
- `poll_exit` 365、`apply_exit` 374、`observe_exit` 397、`poll_child` 402、`observe_child` 409
- `terminate` 441、`terminate_for` 445、`join_worker_bounded` 528、`drop` 544、struct `DomainState` 548
- `operation_id` 564、`take_for_cleanup` 568、`pid` 574、`spec` 578、`restart_count` 582
- `stopped` 586、`active_managed_ports` 590、`port_event_snapshot` 603、`managed_port` 611、`port_event_object` 615
- struct `DomainControl` 621、enum `DetachOutcome` 627、struct `RetiringProcess` 635、struct `DomainSupervisorInner` 640、`control` 652
- `is_current` 655、`lock_operation` 661、`validate_spec` 669、`ensure` 676、`ensure_control` 681
- `spawn_child_endpoint` 708、`launch` 789、`launch_process` 799、`stop_owned` 1173、`discard_candidate` 1222
- `reap_retiring` 1253、`monitor` 1289、`launch_supervised` 1470、struct `DomainSupervisor` 1486、`new` 1491
- `with_assembly` 1495、`shutdown_signal` 1531、`is_shutting_down` 1534、`persists_assembly` 1538、`shutdown` 1541
- `require_running` 1561、`require_assembly_access` 1571、`recover_assembly` 1587、`finish_pending_assembly` 1616、`fence_assembly` 1634
- `router` 1639、`is_stopped` 1642、`restart_count` 1647、`respawn_domain` 1652、`respawn_operation` 1661
- `get_spec` 1683、`inspect_domain` 1686、`managed_domain_ids` 1694、`list_specs` 1700、`spawn_process_domain` 1709
- `start_operation` 1718、`attach_process_domain` 1728、`with_spawn_operation` 1743、`spawn_locked` 1759、`stop_process_domain` 1809
- `stop_operation` 1813、`stop_locked` 1830、`detach_process_domain` 1858、`detach_process_domain_result` 1866、`attach_in_process_domain` 1923
- `get_pid` 1929、`update_process_domain` 1935、`update_operation` 1950、`commit_candidate` 2089、`drop` 2294

**测试声明与夹具**

- mod `transaction_cutover` 34、type `BeforeCutover` 37、struct `CutoverFixture` 41、mod `domain_resource_acceptance` 2306、`dynamic_domain_metadata_has_explicit_limit_without_breaking_existing_control` 2309
- mod `exit_drain_regression` 2346、`exited_child_must_not_cancel_its_buffered_receipts` 2349、mod `bounded_transport_drain_test` 2410、`failed_transport_drains_available_frames_without_waiting_for_inherited_writer` 2416、mod `log_decode_tests` 2442
- `log_pump_keeps_its_existing_line_limit` 2446、`log_pump_keeps_lines_with_invalid_utf8_but_ipc_pump_rejects_them` 2459、mod `diagnostic_pipe_tests` 2487、`broken_pipe_preserves_operating_system_error` 2490、mod `process_reaping_tests` 2513
- `registry_accepts_more_than_1024_managed_specs_without_spawning` 2517、`lifecycle_workers_cross_old_admission_limit_and_wait_on_the_domain_lock` 2533、`domain_operation_requires_current_registry_ownership` 2568、const `IPC_HOLD` 2622、`check_cleanup` 2639
- `endpoint_bind_failure_is_queryable_before_process_creation` 2746、`cleanup_wait_failure_returns_correlated_detach_receipt` 2768、`stopped_pid_remains_visible_until_cleanup_completes` 2812、`detached_control_stays_registered_until_cleanup_completes` 2816、`restarted_pid_remains_visible_until_cleanup_completes` 2820
- `faulted_pid_remains_visible_until_cleanup_completes` 2824、`automatic_restart_waits_for_cleanup` 2828

## src/supervisor/client.rs

[基线源码](../../src/supervisor/client.rs) · 281 行 · blob da71234cb0eab31fe0ba4a066f3eba66d139562e · 运行时及平台声明 23 项，测试声明 0 项。

**运行时与平台分支**

- struct `DomainPipeClient` 22、`new` 32、`domain_id` 48、`instance_id` 52、`next_seq` 56
- `register_handlers` 61、`send` 72、`send_with_seq` 85、`submit_frame` 112、`submit_packet` 116
- `send_one` 121、`send_one_with_seq` 135、`report_receipt` 151、`report_execution` 161、`execute_handler` 176
- `storage_insert` 193、`storage_query` 203、`storage_update` 213、`storage_delete` 223、`recv_frame` 233
- `recv_frame_timeout` 246、`recv_packet` 253、`drain_frames` 267

## src/supervisor/config.rs

[基线源码](../../src/supervisor/config.rs) · 200 行 · blob e77a3e1405c481092a265c224a327380b704dd5d · 运行时及平台声明 14 项，测试声明 0 项。

**运行时与平台分支**

- enum `SupervisorError` 9、`assembly_code` 32、`requires_recovery` 41、`default_windows_job` 46、`default_auto_restart` 50
- `default_max_restarts` 54、`default_restart_delay_ms` 58、struct `DomainProcessSpec` 65、`fmt` 90、`default` 96
- `valid_id` 113、`validate` 117、`new` 170、struct `DomainUpdateResult` 192

## src/supervisor/assembly.rs

[基线源码](../../src/supervisor/assembly.rs) · 127 行 · blob db032cf8844b9e4b9f94457fdba687c4d2b5ea47 · 运行时及平台声明 7 项，测试声明 1 项。

**运行时与平台分支**

- const `TABLE` 11、const `COLUMNS` 12、struct `AssemblyStore` 14、`open` 22、`load` 42
- `change` 59、`write_error` 120

**测试声明与夹具**

- `lose_next_commit_result` 115

## src/supervisor/job.rs

[基线源码](../../src/supervisor/job.rs) · 254 行 · blob 9c62ce491bdce4925625c3f7891f4ca22eee5382 · 运行时及平台声明 21 项，测试声明 2 项。

**运行时与平台分支**

- mod `imp` 20、struct `DomainTree` 40、`attach` 50、`release` 62、`has_job` 66
- `detached` 71、`terminate` 76、`create_job` 85、`assign` 107、`terminate_descendants` 116
- mod `imp` 169、struct `DomainTree` 175、`attach` 182、`guard_failure` 191、`release` 199
- `terminate` 205、mod `imp` 217、struct `DomainTree` 221、`attach` 226、`terminate` 236
- `terminate_group` 246

**测试声明与夹具**

- `detached` 187、`detached` 231

## src/supervisor/linux_guard.rs

[基线源码](../../src/supervisor/linux_guard.rs) · 431 行 · blob 06f252f08a5e408b0f8caaac7a0cf5f1326a475a · 运行时及平台声明 24 项，测试声明 2 项。

**运行时与平台分支**

- const `READY` 14、const `SET_GROUP` 15、const `KEEP_DESCRIPTOR` 16、const `PROBE_LOCK` 17、const `WAIT_LOCK` 18
- const `FORK_GUARD` 19、const `WAIT_READY` 20、const `GUARD_START_TIMEOUT` 21、`operation` 23、`spawn` 35
- `preserve_across_stdio` 111、`fork` 123、`start_guard` 127、`start_in_guard_group` 154、`await_ready` 179
- `reap` 220、`guard_group` 236、`lock_region` 266、`receive` 281、`send` 311
- `report_failure` 324、`exit_error` 329、`startup_error` 333、`failure` 341

**测试声明与夹具**

- mod `tests` 353、`blocking_lock_setup_error_is_reported_before_domain_exec` 357

## src/supervisor/linux_launcher.rs

[基线源码](../../src/supervisor/linux_launcher.rs) · 76 行 · blob aa78845d041c8f580e3644f941260e9478a56dd2 · 运行时及平台声明 5 项，测试声明 0 项。

**运行时与平台分支**

- type `Launch` 13、type `Request` 14、struct `DomainLauncher` 17、`spawn` 22、`spawn_group` 53

## src/services/ledger.rs

[基线源码](../../src/services/ledger.rs) · 2208 行 · blob caadbd69173c4e0bc96331b18bc01d4c322c5253 · 运行时及平台声明 92 项，测试声明 16 项。

**运行时与平台分支**

- mod `causal` 5、const `KERNEL_LEDGER_TABLE` 29、const `KERNEL_LEDGER_COLUMNS` 30、const `AUDIT_TABLE` 44、const `AUDIT_COLUMNS` 45
- const `SCHEMA` 60、`policy_str` 73、`status_str` 81、`parse_policy` 94、`parse_status` 99
- struct `DeliveryRecord` 106、`to_receipt` 122、enum `ReceiptTransition` 139、enum `StreamChunkTransition` 149、struct `StreamBinding` 159
- struct `CancelledDelivery` 164、struct `Binding` 176、struct `LedgerState` 192、struct `KernelLedger` 200、`default` 219
- `live_data` 224、`record_from_message` 228、`message_metadata` 234、`record_from_audit` 250、`new` 267
- `open_with_db` 271、`take_recovery_facts` 387、`set_logger` 391、`database_owner` 395、`database_path` 399
- `message_gate` 408、`counters` 422、`instance_id` 430、`generate_message_id` 434、`allocate_submission` 443
- `try_allocate_submission` 455、`finish_submission_child` 501、`bind_origin` 541、`source_instance` 548、`accepts_channel` 552
- `accept_stream_chunk_locked` 560、`release_stream_credit_locked` 604、`active_submission_ids` 632、`session_context` 636、`stream_is_live` 640
- `session_deliveries` 644、`cancel_interaction_locked` 654、`has_unpersisted_failure` 687、`finish_publication` 694、`clear_session_dedup_for_domain` 707
- `retention_counts` 737、`record_initial_target_state` 776、`record_initial_target_state_locked` 795、`record_delivery` 872、`advance_status` 953
- `advance_status_locked` 971、`commit_advance` 1051、`mark_binding_terminal` 1092、`maybe_retire_binding` 1101、`get_record` 1107
- `get_persisted_record` 1111、`persisted_count` 1115、`receipts_for_message` 1126、`receipts_for_replay` 1134、`receipts_for_logical` 1151
- `fail_inflight_for_domain` 1195、`fail_inflight_for_generation` 1203、`fail_live` 1214、`delivery_owned_by` 1269、`record_for_message` 1278
- `read_audit` 1290、`read_audit_payload` 1296、`read_disk` 1308、`persist_live` 1333、`persist_advance` 1339
- `append_audit_disk` 1362、`set_persistence_failed` 1368、`mark_unpersisted_failure` 1376、`failure` 1387、`write_submission_identity` 1402
- `table_present` 1431、`live_row_violation` 1442、`audit_row_violation` 1457、`verify_row_integrity` 1475、`messages_row_to_record` 1485
- `audit_row_to_record` 1507、`audit_metadata` 1514、`to_sql_error` 1531、`to_sql_json_error` 1535、`write_messages_tx` 1539
- `encoded_data` 1563、`insert_audit_tx` 1570

**测试声明与夹具**

- mod `tests` 1591、`live_ledger_crosses_the_old_admission_limit_and_reclaims_terminal_rows` 1595、`terminal_ingress_durable_lands_in_audit_only` 1626、`ephemeral_submission_retires_dedup_after_all_terminal` 1653、`durable_replay_survives_terminal_and_reads_audit` 1679
- `terminal_at_ingress` 1696、`issue69_registration_and_mixed_terminal_order` 1719、`issue69_registered_but_undispatched_children_do_not_get_expired_receipts` 1754、`issue69_history_open_and_initialization_failures_keep_identity` 1793、`issue69_retired_candidate_and_draining_source_drop_only_their_history` 1824
- `issue69_temporary_identity_does_not_reopen_with_durable_audit` 1904、`issue69_write_failure_keeps_identity_and_reports_without_replacing_audit` 1936、`issue69_read_failure_is_rejected_without_allocating_or_dispatching` 2006、`issue69_durable_failures_at_ingress_record_and_advance_settle_identity` 2070、`issue69_transfer_lookup_and_retirement_are_serialized` 2139
- `domain_receipt_cannot_claim_internal_delivery_without_channel` 2199

## src/services/ledger/causal.rs

[基线源码](../../src/services/ledger/causal.rs) · 264 行 · blob 8aabe8d6b41914fad06e816e8891af28b141e9b8 · 运行时及平台声明 12 项，测试声明 0 项。

**运行时与平台分支**

- struct `HandlerScope` 7、`owns` 16、`fact` 20、`period_fields` 24、`finish` 32
- `bind_causal_node` 46、`live_execution` 54、`causal_parent` 71、`causal_log` 108、`retire_execution_scopes` 207
- `capture_transition` 224、`transition_fact` 238

## 外置测试和协作入口

| 模块 | 外置测试 | 直接相邻实现 |
| --- | --- | --- |
| Router | [关联与发布](../../tests/cases/lifecycle/association_publication.rs)、[会话与流](../../tests/cases/sdk/strict_contracts.rs)、[定向事件](../../tests/cases/sdk/domain_events.rs)、[命令行调用](../../tests/cases/lifecycle/invocation.rs) | [进程内内置域](../../src/kernel_domain/mod.rs)、[注册](../../src/kernel_domain/registry.rs)、[运行查询](../../src/kernel_domain/runtime.rs)、[契约编译](../../src/handler_contracts.rs)、[发现](../../src/handler_discovery.rs)、[事件](../../src/services/events.rs)、[关联存储](../../src/services/storage/associations.rs)、[观察](../../src/services/observer.rs) |
| Supervisor | [事务切换](../../tests/cases/lifecycle/transaction_cutover.rs)、[事务参与者](../../tests/cases/lifecycle/atomic_transactions.rs)、[生命周期](../../tests/cases/lifecycle/integration.rs)、[端口](../../tests/cases/lifecycle/ports.rs)、[进程树](../../tests/cases/lifecycle/process_tree.rs)、[控制面](../../tests/cases/lifecycle/control_detach.rs) | [端点](../../src/edge/endpoint.rs)、[控制](../../src/frontend/control.rs)、[本机业务调用](../../src/frontend/invocation.rs)、[共享 wire](../../sdk/rust/src/wire.rs)、[事务](../../src/transactions.rs)、[Ports](../../src/services/ports.rs) |
| Ledger | [持久账本](../../tests/cases/reliability/ledger.rs)、[失败边界](../../tests/cases/reliability/adversarial.rs)、[载荷与恢复](../../tests/cases/transport/payload.rs)、[因果](../../tests/cases/sdk/causal.rs) | [Nucleus](../../src/core/nucleus.rs)、[Packet](../../src/core/packet.rs)、[Outbox](../../src/services/outbox.rs)、[DatabaseOwner](../../src/services/database.rs)、[日志](../../src/services/logs/mod.rs) |
