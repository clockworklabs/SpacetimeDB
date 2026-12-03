---
title: Limits
slug: /resources/limits
---


This page lists the limits and timeouts that SpacetimeDB applies to databases and their modules.
Unless a limit says otherwise, it applies both on Maincloud and to self-hosted databases.

## Database memory

| Limit                                         | Value  |
| --------------------------------------------- | ------ |
| Resident memory per database, Free tier       | 1 GiB  |
| Resident memory per database, paid plans      | 24 GiB |

These limits apply on Maincloud. Your database may have a different configured limit.

The limit covers the data that the database's storage engine holds in memory, including table pages and large values stored as blobs.
Files in [File Storage](../00200-core-concepts/00350-file-storage.md) are stored outside the database's tables and don't count toward it.

How much of a table's data counts toward the limit depends on the table's [cache policy](../00200-core-concepts/00300-tables/00700-storage-and-cache-policies.md):

| Cache policy                     | Where its data can live                         | Counts toward the limit       |
| -------------------------------- | ----------------------------------------------- | ----------------------------- |
| `required_in_memory` (default)   | Memory only                                     | All of the table's data       |
| `required_on_disk`               | Memory and local disk                           | Only the data in memory       |
| `no_requirement`                 | Memory, local disk and object storage           | Only the data in memory       |

A table with the default `required_in_memory` policy keeps all of its data in memory, so its full size always counts toward the limit.
When an operation would exceed the limit, SpacetimeDB can make room only by paging out data from tables with the `required_on_disk` or `no_requirement` policy. Their colder data moves to disk or object storage, and is loaded back when it's accessed.
If there isn't enough such data to page out, the operation fails with `Database resident memory budget exceeded`. The database keeps running and can still serve operations that have enough memory to finish.

To store more data than the limit allows, give large tables, or tables whose older rows are rarely read, a `required_on_disk` or `no_requirement` cache policy.
Reading paged-out data is slower than reading data in memory, so keep data that needs consistently fast access in `required_in_memory` tables.
To change an existing table's policy, follow [Changing a table's cache policy](../00200-core-concepts/00100-databases/00500-migrations/00200-automatic-migrations.md#changing-a-tables-cache-policy).

See [Table Storage and Cache Policies](../00200-core-concepts/00300-tables/00700-storage-and-cache-policies.md), [Resident memory limits](../00250-how-to/00100-deploy/00100-maincloud.md#resident-memory-limits) and [Troubleshooting](../00250-how-to/00050-troubleshooting.md#database-resident-memory-budget-exceeded) for more.

## Procedures

| Limit                                 | Value       |
| ------------------------------------- | ----------- |
| HTTP request timeout, default         | 30 seconds  |
| HTTP request timeout, maximum         | 180 seconds |

A procedure can set a shorter or longer timeout on each HTTP request. Longer timeouts are clamped to the maximum.
See [HTTP Requests](../00200-core-concepts/00200-functions/00400-procedures.md#http-requests).

## Environment variables

| Limit                                 | Value     |
| ------------------------------------- | --------- |
| Key length                            | 256 bytes |
| Value length                          | 8 KiB     |
| Declarations per database             | 256       |
| Stored values per database            | 256       |

Lengths count UTF-8 bytes. See [Environment Variables](../00200-core-concepts/00100-databases/00700-environment-variables.md#access-and-limits).

## File Storage

### Uploads

| Limit                                 | Value                            | When exceeded                          |
| ------------------------------------- | -------------------------------- | -------------------------------------- |
| File size                             | 5 GiB                            | `413 Content Too Large`                |
| Concurrent uploads per database       | 256                              | `429 Too Many Requests`, `Retry-After: 1` |
| Time without receiving a byte         | 30 seconds                       | `408 Request Timeout`                  |
| Total upload time                     | 30 minutes                       | `408 Request Timeout`                  |
| Idempotency key length                | 255 printable ASCII characters   | `400 Bad Request`                      |
| Idempotency keys remembered for       | 24 hours                         | A retry after that creates a new file  |

An upload larger than 5 GiB is refused before any of it is received, and before your module's `allow_file_upload` reducer runs. Set a lower limit in `allow_file_upload`, which receives the declared size before any bytes are sent.

An upload must declare its size in `Content-Length` (`411 Length Required` otherwise), and a body longer than that fails with `413 Content Too Large`.
The Rust client SDK retries uploads that fail with `408`, `429` or a `5xx` status.

### Files created by modules

| Limit                                          | Value   | When exceeded       |
| ---------------------------------------------- | ------- | ------------------- |
| Size of one file created with `create`         | 16 MiB  | `FileError::TooLarge` |
| Total size of files created in one transaction | 64 MiB  | `FileError::TooLarge` |
| Created bytes waiting to be stored, per database | 256 MiB | `FileError::Busy`   |

A file that a module creates with `ctx.files().create` travels through the database's commit log with its transaction, which is why its size is limited. Upload larger files from clients instead.

`FileError::Busy` means the database has created more files than it has stored yet. Retry the transaction later.

### Downloads

| Limit                                 | Value  |
| ------------------------------------- | ------ |
| Browser cache lifetime                | 1 hour |

Downloads are sent with `Cache-Control: private, max-age=3600`. A client that downloaded a file before it was deleted may keep using its cached copy for up to an hour.

### Self-hosted configuration

Self-hosted databases can change the file size limit and the limits on created files in the `[file-store]` section of `config.toml`:

```toml
[file-store]
max-upload-bytes = 5368709120    # the largest file a client may upload
max-tx-created-bytes = 67108864  # total size of files created in one transaction
max-staged-bytes = 268435456     # created bytes waiting to be stored, per database
```

The 16 MiB limit on a single file created with `ctx.files().create` can't be changed, and neither can the upload limits on concurrency and time.
