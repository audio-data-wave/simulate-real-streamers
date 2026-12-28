# ADR-004: Store audio file metadata in PostgreSQL and list files from it

## Status
Proposed

## Date
2026-12-28

## Context
The Audio Storage page displays the duration and size of each audio file. `GET /audio/list` listed
the S3 bucket, then sent one `HEAD` request per file of the requested page to read the duration
from the S3 user metadata.

[ADR-002](adr-02.md) states that S3 is the single source of truth and that the orchestrator keeps no
file database. This decision departs from that statement for listing. The rest of ADR-002 (audio
delivery to audio streamers) still applies.

## Decision
Store the metadata of each uploaded file in a table owned by the orchestrator, and serve
`GET /audio/list` only from that table:

```sql
CREATE TABLE audio_files (
    s3_audio_key TEXT COLLATE "C" PRIMARY KEY,
    size_bytes BIGINT NOT NULL CHECK (size_bytes >= 0),
    duration_seconds DOUBLE PRECISION CHECK (duration_seconds >= 0)
);
```

- `POST /audio` upserts the row in a transaction that is committed only after S3 accepted the file.
- `duration_seconds` is `NULL` when it cannot be computed from the WAV header.
- Files uploaded before this change are not backfilled: storage volumes are considered empty.
- The duration is no longer written to the S3 user metadata.

## Alternatives Considered

### List names from S3, read metadata from PostgreSQL
- Pros: Consistent with ADR-002; files written directly to S3 are listed.
- Cons: Every request still lists the whole bucket, because pagination happens in the orchestrator.
- Rejected: The developer chose to serve the list entirely from PostgreSQL.

### Keep the metadata in S3
- Cons: One `HEAD` request per listed file.
- Rejected: Metadata must be read from PostgreSQL.

## Consequences

### Positive
- Listing takes two SQL queries (count and page), with no S3 request.
- Listing works while S3 is unavailable.

### Negative
- PostgreSQL and S3 can diverge: files added to or deleted from S3 directly are not reflected in the
  list, and neither is losing only one of the two volumes.
- If the commit fails after S3 accepted the file, the object exists without up-to-date metadata.
  The upload returns `500`, and uploading the file again repairs it.
- An upload holds a database connection while the file is sent to S3.
- Folders are never listed. They are out of scope.
