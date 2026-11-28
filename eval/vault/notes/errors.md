# Error catalog

Known error strings and what they mean.

## Network

`E_CONN_RESET`: upstream timeout after 30s. Retry with backoff, then page.
`E_DNS_FAIL`: resolver returned NXDOMAIN for the sync endpoint.

## Storage

`E_DISK_FULL`: the vault volume is over 95 percent. Stop indexing and alert.
`E_LOCK_TIMEOUT`: SQLite WAL lock could not be acquired in 5s.
