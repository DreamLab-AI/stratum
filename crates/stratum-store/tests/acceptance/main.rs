//! Acceptance tests for `stratum-store` against real SQLite files.
//!
//! Each module covers part of the Step 1 contract: opening and versioning,
//! the node identity and bootstrap token, challenges, the claim (E1.7,
//! E1.8), config apply (E1.4), the audit chain (E1.14), snapshots (E1.15)
//! and restore support (E1.16). Step 2 adds the migration (E2.26) and
//! invitations, redemption and member transitions (E2.1 to E2.7). Step 3a
//! adds the schema 3 migration (E3a.23) and the membership lifecycle:
//! suspension, removal, purge, re-admission and the quota flag. Step 3b-1
//! adds the schema 4 migration and application keys; Step 3b-2 adds the
//! catalogue, installations and the grant record (`catalogue`), and jobs
//! and leases (`jobs`). Step 3b-3 adds workspace slots (`slots`: E3b.28,
//! E3b.29 and the slot transitions of E3b.30). Step 4e adds the schema 6
//! migration and memory grants (`memory`: MG5 to MG8). Step 4f adds the
//! schema 7 migration (`migration_v7`: SJ29) and calendar schedules with
//! the fair limits (`schedules`: the store half of SJ6 to SJ25).

mod app_keys;
mod apply;
mod audit;
mod catalogue;
mod challenge;
mod claim;
mod common;
mod egress_records;
mod forum_tier;
mod identity;
mod jobs;
mod lifecycle;
mod membership;
mod memory;
mod migration;
mod migration_v12;
mod migration_v3;
mod migration_v4;
mod migration_v7;
mod migration_v8;
mod open;
mod receipts;
mod review_fixes;
mod review_fixes_3b1;
mod schedules;
mod secret_records;
mod slots;
mod snapshot;
