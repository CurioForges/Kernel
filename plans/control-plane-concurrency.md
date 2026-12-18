# Control plane concurrency

Stacked on supervisor lifecycle identity fix. Synchronize parent branch before implementation and validation; after parent merges, retarget and align with latest master. #21 and #22 must merge before parent. Preserve existing protocol and thin translation boundary.

Inspect endpoint semantics on Unix and Windows. Implement bounded concurrent client sessions and persistent listener availability, independent session authentication, resource limits and clean shutdown. Preserve supervisor per-domain lifecycle serialization; avoid new scheduling or async runtime unless justified. Test idle clients, slow update with concurrent queries, cross-domain parallel updates, same-domain serialization, connection churn, shutdown and both platforms. Verify business message path remains unaffected. Do not merge before parent and review.
