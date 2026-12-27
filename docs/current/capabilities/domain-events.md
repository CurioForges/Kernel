# Directed domain events

`kernel.events` delivers authoritative runtime facts to the domain generations that participate in them. One explicit subscription covers all related objects. Register the callback before subscribing.

| SDK | Callback | Subscribe | Unsubscribe |
| --- | --- | --- | --- |
| Python | `on_domain_event` | `subscribe_domain_events` | `unsubscribe_domain_events` |
| Node.js | `onDomainEvent` | `subscribeDomainEvents` | `unsubscribeDomainEvents` |
| Rust | `on_domain_event` | `subscribe_domain_events` | `unsubscribe_domain_events` |

The subscription receipt returns `subscription_id`. The first `DomainEvent` frames contain zero or more `snapshot_item` entries followed by one `snapshot_complete` marker. Then `change` frames deliver subsequent commits. A successful repeat subscribe returns the same ID and continues the stream. A new subscription after unsubscribe gets a new ID and starts from current state. Already accepted frames can still arrive after the unsubscribe receipt and carry the original ID. The receipt acknowledges the subscription operation. Use the snapshot marker to identify its delivery boundary.

Each frame carries `event_id`, `subscription_id`, `sequence`, `timestamp` (Unix milliseconds) and `recipient` (`domain_id`, `instance_id`). Sequence starts at one and increases in delivery order within a subscription. Snapshot items and changes carry `object` with `type` and `id`, plus the object `state`. Changes include the producer's `event_type` and `cause`. A fact delivered to several participants has one event ID and each subscription assigns its own sequence. Async callbacks can overlap and finish in a different order. Apply state in sequence if callback completion order matters.

A rolling candidate can subscribe during its SDK startup hook. Its snapshot begins at the state installed by the successful cutover. A failed candidate has no snapshot, and the new generation needs its own subscription. Exit and retirement end the generation's subscription. Event delivery uses the shared Outbox and physical transport failure path. After reconnecting, subscribe to get current state. There is no history, cross-generation replay, or application completion acknowledgment.

## Managed port bindings

The initial producer is [managed port bindings](port-bindings.md). Each current backend for the subscribing generation appears as a `port_binding` object. The ID is `{domain_id, name}`. State includes `name`, `service_listen`, `internal_bind` and the backend's `instance_id`. After a relay acknowledges initial backend activation, the owner generation's established subscription gets `PortBindingChanged` with cause `backend_activated`. During rolling replacement, the new subscribed generation sees the committed new backends in its initial snapshot. A relay recovering its existing target does not change the binding. Stopping or losing the owner ends its stream. An unrelated domain's subscription does not receive these objects.

## Handler sessions and cancellation

An active session appears as a `session` object for its two bound participants.
The session state identifies the originating and execution generations, target route
and status. `SessionCreated` marks successful open. `SessionDestroyed` marks the
committed removal and carries its cause. Both facts use the same session ID.
A self-call reaches the single subscribed generation once. Failed opens and failed
rolling candidates do not create an active session in the event stream.

For a session invocation, `MessageCancelled` carries an object of type `message` with the affected message ID,
source domain, target and terminal status. The execution generation receives the event
if it still has a reachable subscription. Old subscriptions can receive cancellation
for their own work until retirement. New generations never inherit an earlier
generation's event or subscription. Delivery and the terminal receipt do not establish
that the application has stopped executing or rolled back its side effects.

The [Observer](observation.md) serves the existing separate log and lifecycle observation contracts.
Issue [#56](https://github.com/CurioForges/Kernel/issues/56) tracks acceptance across producers, including associations.

## Storage associations

A subscribing generation sees its committed groups as `storage_association`
objects with the group ID as the object ID. Their state contains `group_id`,
`state`, and `revision`. The group itself is the association fact; read the
current member list and revision using `StorageAssociationQuery`.

| Change | Commit and participants |
| --- | --- |
| `AssociationCreated` | First valid group commit, sent to its members |
| `AssociationChanged` | Membership or confirmation commit, including the previous participants when members leave |
| `AssociationSuspended` | A committed release leaves the retained group without an effective confirmation |
| `AssociationRestored` | First successful confirmation for a suspended group |
| `AssociationDestroyed` | Fifth completed empty cycle deletes the group metadata. It pertains to the previous members and is never replayed after startup |
| `AssociatedDataChanged` | A successful value change is sent to the current members after the authority and replicas commit |

Events use the same subscription as port and session facts. A failed declaration
or storage transaction emits no change. A ready candidate that already received
a successful subscription receipt and then cannot read the initial snapshot
receives one `snapshot_failed` marker with the same subscription ID and a reason.
That marker ends the subscription. It can subscribe again after cutover.
A first subscription that fails before its receipt completes with `ExecutionFailed`.
