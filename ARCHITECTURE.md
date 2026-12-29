# Architecture

> Blueprint of the stack: services, how they talk, data formats and deployment. Business rules
> (BR-xx) live in [REQUIREMENTS.md](REQUIREMENTS.md).

## 01 System Overview

Five services run in `docker-compose.yml`. The orchestrator creates N extra streamer containers at
runtime through the Docker socket. External services are black boxes: this document describes only
what this stack sends to them and reads from them.

```mermaid
flowchart LR
    OP(["Operator browser"])

    subgraph stack["docker-compose.yml"]
        FE["frontend<br/>nginx + React SPA"]
        ORCH["orchestrator<br/>Rust / Axum"]
        PG[("postgres<br/>audio_configs, audio_files")]
        S3[("rustfs<br/>S3 bucket")]
    end

    subgraph dyn["Created at runtime by orchestrator"]
        S1["opus-streamer-&lt;uuid 1&gt;"]
        SN["opus-streamer-&lt;uuid n&gt;"]
    end

    subgraph ext["External (not in this repo)"]
        REG["streamer registry API"]
        GW["audio gateway"]
    end

    DOCK{{"Docker Engine<br/>/var/run/docker.sock"}}

    OP -->|"HTTP :3000"| FE
    FE -->|"/api/orchestrator/*"| ORCH
    FE -->|"/api/analyzer/*"| REG
    ORCH -->|SeaORM| PG
    ORCH -->|S3 API| S3
    ORCH -->|bollard| DOCK
    DOCK -.->|create / start / rm| S1
    DOCK -.-> SN
    ORCH -->|"GET /health/check every 5 s"| GW
    S1 -->|"GET /audio (once)"| ORCH
    SN -->|"GET /audio (once)"| ORCH
    S1 -->|"WS binary frames"| GW
    SN -->|"WS binary frames"| GW
```

| Service       | Source           | Role                                                                |
|---------------|------------------|---------------------------------------------------------------------|
| frontend      | `frontend/`      | Admin dashboard. nginx serves the SPA and reverse-proxies APIs.     |
| orchestrator  | `orchestrator/`  | REST API. Docker lifecycle, audio configs, audio storage, health.   |
| postgres      | image only       | Stores `audio_configs`, `audio_files`. Schema: orchestrator migrations. |
| rustfs        | image only       | S3-compatible object storage for audio files.                       |
| streamer      | `streamer/`      | Simulated IoT device. Loops a WAV, sends Opus/WebM over WebSocket.  |

## 02 Tech Stack

| Area          | Technology (from manifests)                                                        |
|---------------|------------------------------------------------------------------------------------|
| orchestrator  | Rust 2024, Tokio, Axum 0.8, utoipa + Swagger UI, SeaORM 2 + migrations, bollard,   |
|               | aws-sdk-s3, reqwest, infer (magic bytes)                                           |
| streamer      | Rust 2024, Tokio, hound (WAV), rubato (resample), audiopus (Opus), webm (mux),     |
|               | tokio-tungstenite (WebSocket, rustls), reqwest                                     |
| frontend      | React 19, TypeScript 5.7, Vite 6, lucide-react, ansi-to-react, plain CSS, nginx    |
| storage       | PostgreSQL `postgres:19.0-bookworm`, RustFS `rustfs/rustfs:1.0.4-glibc`            |
| runtime       | Docker, Docker Compose, Docker Engine API via mounted socket                       |

## 03 Project Structure

```text
simulate-real-streamers/
├── docker-compose.yml          # postgres, rustfs, orchestrator, frontend
├── docker-compose.build.yml    # builds streamer, orchestrator, frontend images
├── docker-compose.streamer.yml # runs one streamer by hand (manual testing)
├── .env.example                # credentials, bucket, IMAGE_REGISTRY_URL, IMAGE_TAG
├── bootstrap.py                # idempotent seed: upload church-bells.wav + launch one streamer
├── church-bells.wav            # sample audio for bootstrap
├── docs/adr/                   # architecture decision records (ADR-001..004)
├── orchestrator/
│   ├── src/main.rs             # env, AppState, web server, health worker
│   ├── src/endpoints.rs        # all HTTP handlers + OpenAPI doc
│   ├── src/entities/           # SeaORM entities: audio_configs, audio_files
│   ├── src/migrations/         # SeaORM migrations, run at startup
│   ├── src/utils/              # db_utils, docker_utils, s3_utils
│   ├── migrations/*.sql        # SQL used by the migrations
│   └── docs/openapi.{json,md}  # generated API reference
├── streamer/
│   ├── src/main.rs             # env config, download WAV, wait for gateway
│   ├── src/audio_provision.rs  # WAV decode, resample, circular buffer, Opus/WebM encode
│   └── src/stream.rs           # WebSocket session loop and packet framing
└── frontend/
    ├── nginx.conf              # production reverse proxy
    ├── vite.config.ts          # dev server + dev proxy
    └── src/
        ├── features/           # audio-streamers, orchestrator, audio, dashboard
        ├── components/         # ui/ primitives, modals/
        ├── context/            # ModalContext (global error / message modals)
        └── services/           # httpClient, errorParser, pagination
```

Standard Rust service layout. Create each new service's `Dockerfile` from
`Dockerfile.template-rs` at the repository root (see "New Rust services" in the root `AGENTS.md`):


## 04 Orchestrator

### Startup

```mermaid
sequenceDiagram
    participant O as orchestrator
    participant PG as postgres
    participant D as Docker Engine
    participant S3 as rustfs

    loop every 3 s until connected
        O->>PG: connect DATABASE_URL
    end
    O->>PG: run pending migrations (panic on failure)
    loop every 3 s until ping OK
        O->>D: ping
    end
    loop every 3 s until OK or already owned
        O->>S3: CreateBucket S3_AUDIO_BUCKET
    end
    par
        O->>O: serve HTTP on 0.0.0.0:API_PORT
    and
        loop every 5 s
            O->>O: GET AUDIO_GATEWAY_URL/health/check, store result in AtomicBool
        end
    end
```

### REST API

Swagger UI: `/swagger-ui`. Spec: `/api-doc/openapi.json`. Full reference:
[orchestrator/docs/openapi.md](orchestrator/docs/openapi.md).

| Method | Path                               | Uses              | Purpose                                         |
|--------|------------------------------------|-------------------|-------------------------------------------------|
| GET    | `/health/check`                    | none              | Liveness                                        |
| GET    | `/health/check/stream-analyzer`    | cached flag       | `audio_gateway_ok` from the 5 s worker          |
| GET    | `/audio/options`                   | none              | Allowed `sample_rate` / `num_channels`          |
| GET    | `/audio-streamers`                 | Docker            | `[{streamer_id, status}]` of prefixed containers|
| POST   | `/audio-streamers`                 | S3, PG, Docker    | Optional config insert + launch                 |
| DELETE | `/audio-streamers`                 | Docker            | Force-remove all; returns removed UUIDs         |
| DELETE | `/audio-streamers/{id}`            | Docker            | Force-remove one; `404` if absent               |
| GET    | `/audio-streamers/{id}/config`     | PG                | Stored config or `404`                          |
| GET    | `/audio-streamers/{id}/logs`       | Docker            | SSE, `follow` + timestamps, stderr tagged       |
| POST   | `/audio`                           | Docker, PG, S3    | Multipart upload, field `file`                  |
| GET    | `/audio?file_name=<key>`           | S3                | Download; MIME sniffed from bytes               |
| GET    | `/audio/list?page=&page_size=`     | PG                | Paginated `{metadata, items}`, with file size and duration |

Error body: `{"err": "<message>"}`. Success message body: `{"msg": "<message>"}`.

Log stream events: unnamed for log lines, `stream-error` for a Docker failure, and a final `end`. Clients
must close the connection on `end`, otherwise `EventSource` reconnects and replays the full log.

### Create and launch (`POST /audio-streamers`)

Body: `{"streamer_id": UUID, "audio_config"?: {sample_rate, num_channels, chunk_seconds,
s3_audio_key}}`. Unknown fields are rejected. Design rationale: [ADR-001](docs/adr/adr-01.md).

```mermaid
sequenceDiagram
    participant FE as frontend
    participant O as orchestrator
    participant S3 as rustfs
    participant PG as postgres
    participant D as Docker Engine

    FE->>O: POST /audio-streamers
    opt audio_config present
        O->>O: validate chunk_seconds 1..60, .wav name
        O->>S3: HEAD s3_audio_key
        S3-->>O: missing -> 400
        O->>PG: INSERT audio_configs
        PG-->>O: PK violation -> 400 (immutable)
    end
    O->>PG: SELECT by streamer_id
    PG-->>O: none -> 404
    O->>D: create container opus-streamer-<uuid> + env
    O->>D: start container
    alt start fails
        O->>D: remove container
        opt config inserted by this request
            O->>PG: DELETE audio_configs row (compensation)
        end
        O-->>FE: 500
    else
        O-->>FE: 201 {"msg": "container '...' was successfully created"}
    end
```

Container created by `docker_utils::launch_container`:

| Setting          | Value                                                              |
|------------------|--------------------------------------------------------------------|
| Image            | `STREAMER_DCKR_IMG_NAME` (compose: `<registry>/streamer:<tag>`)    |
| Name             | `STREAMER_DCKR_CONTAINER_PREFIX-<uuid>` (compose: `opus-streamer`) |
| Restart policy   | `unless-stopped`                                                   |
| Extra hosts      | `host.docker.internal:host-gateway`                                |
| Network          | `STREAMERS_DCKR_NETWORK` (compose: `simulate-streamers-network`)   |
| Env              | see streamer environment below                                     |

### Upload (`POST /audio`)

```mermaid
flowchart TD
    A[multipart field] --> B{name valid .wav?}
    B -->|no| X400[400]
    B -->|yes| C[list prefixed containers]
    C --> D{"any RUNNING/RESTARTING<br/>with config.s3_audio_key == name?"}
    D -->|yes| X409["409 {msg, streamer_ids}"]
    D -->|no| E{bytes non-empty<br/>and WAV magic?}
    E -->|no| X400
    E -->|yes| T[begin transaction<br/>UPSERT audio_files: size, duration]
    T --> F[PutObject key = file name]
    F -->|fails| X500[rollback, 500]
    F -->|ok| H[commit]
    H --> G["201 created / replaced"]
```

## 05 Data Model

### PostgreSQL

```mermaid
erDiagram
    audio_configs {
        UUID streamer_id PK "default gen_random_uuid()"
        INTEGER sample_rate "IN (8000,12000,16000,24000,48000)"
        SMALLINT num_channels "IN (1,2)"
        BIGINT chunk_seconds ">= 0"
        TEXT s3_audio_key "S3 object key"
    }
    audio_files {
        TEXT s3_audio_key PK "S3 object key"
        BIGINT size_bytes ">= 0"
        DOUBLE_PRECISION duration_seconds "nullable, >= 0"
    }
```

- Created by SeaORM migrations `m001_create_audio_configs` and `m002_create_audio_files` at startup
  (`CREATE TABLE IF NOT EXISTS`). Applied migrations are tracked in `seaql_migrations`.
- No foreign key to S3: `s3_audio_key` is checked with `HEAD` only at insert time.
- `audio_files` is written by `POST /audio` and is the only source of `GET /audio/list`. Files added to
  or deleted from S3 directly are not reflected in it. `duration_seconds` is `NULL` when the WAV
  header doesn't allow computing it.
- Decision records: [ADR-003](docs/adr/adr-03.md), [ADR-004](docs/adr/adr-04.md) (status: Proposed).

### S3 (rustfs)

- One bucket, `S3_AUDIO_BUCKET` (default `audio`), created by the orchestrator.
- Flat keys: object key equals file name. Path-style addressing.
- Only the orchestrator reads or writes S3. Streamers never do
  ([ADR-002](docs/adr/adr-02.md)).

## 06 Simulated Audio Streamer

### Environment (set by the orchestrator)

| Variable                 | Example                                       |
|--------------------------|-----------------------------------------------|
| `STREAMER_ID`            | UUID                                          |
| `SAMPLE_RATE`            | `48000`                                       |
| `NUM_CHANNELS`           | `1`                                           |
| `CHUNK_DURATION_SECONDS` | `1`                                           |
| `AUDIO_GATEWAY_URL`      | `http://host.docker.internal:4003`            |
| `GET_AUDIO_FILE_EP_URL`  | `http://orchestrator:<API_PORT>/audio`        |
| `S3_AUDIO_KEY`           | `church-bells.wav`                            |

### Runtime flow

```mermaid
sequenceDiagram
    participant S as streamer
    participant O as orchestrator
    participant GW as audio gateway

    S->>O: GET /audio?file_name=S3_AUDIO_KEY
    O-->>S: WAV bytes (panic and container restart on error)
    S->>S: decode WAV, fix channels, resample, keep PCM f32 in memory
    loop every 3 s until 2xx
        S->>GW: GET /health/check
    end
    loop forever
        S->>GW: WebSocket connect ws(s)://<gateway>/audio/ingest
        Note over S: new session_id (UUIDv4), session_start = now, session_seq = 0
        loop every CHUNK_DURATION_SECONDS
            S->>S: take next chunk from circular buffer
            S->>S: encode 20 ms Opus frames, mux into one WebM document
            S->>GW: Binary frame (header + WebM)
            Note over S: session_seq += 1
        end
        Note over S: on Close / error: sleep 3 s, reconnect
    end
```

- URL mapping: `http://` becomes `ws://`, `https://` becomes `wss://`; path `/audio/ingest` is
  appended.
- The streamer answers server `Ping` with `Pong`. It ignores other incoming messages.

### Binary frame sent per chunk

All integers little-endian. Header length: 56 bytes.

| Offset | Size | Field             | Type     | Meaning                                       |
|--------|------|-------------------|----------|-----------------------------------------------|
| 0      | 16   | `streamer_id`     | UUID     | Raw 16 UUID bytes                             |
| 16     | 16   | `session_id`      | UUID     | New per WebSocket connection                  |
| 32     | 8    | `session_start`   | `i64`    | Unix seconds when the connection opened       |
| 40     | 8    | `session_seq`     | `u64`    | Chunk index within the session, from `0`      |
| 48     | 8    | `start_timestamp` | `i64`    | Unix seconds when this chunk was produced     |
| 56     | n    | WebM payload      | bytes    | One complete WebM document, one Opus track    |

WebM payload:

- One audio track, codec Opus, `CodecPrivate` = `OpusHead` (RFC 7845, 19 bytes, mapping family 0).
- `OpusHead.pre_skip` = encoder lookahead converted to 48 kHz samples.
- Frames of 20 ms; `frame_size = sample_rate * 0.02` samples per channel.
- Encoder application mode: `Audio`.

### Circular buffer

The whole PCM file stays in memory. Each tick copies
`chunk_seconds * sample_rate * num_channels` samples, wrapping to index 0 at the end of the file.
The read index persists across chunks, so playback is seamless. It does not reset on reconnect.

```mermaid
flowchart LR
    P["file_len = 5, chunk_len = 3"]
    T0["t0: idx 0,1,2"] --> T1["t1: idx 3,4,0"] --> T2["t2: idx 1,2,3"] --> T3["t3: idx 4,0,1"]
    P --> T0
```

## 07 Frontend

### Request routing

The browser only talks to its own origin. nginx (production) and Vite (dev) strip the prefix and
forward.

| Prefix              | nginx target (`nginx.conf`)        | Vite dev default (`vite.config.ts`) |
|---------------------|------------------------------------|-------------------------------------|
| `/api/orchestrator/`| `http://orchestrator:3002/`        | `ORCHESTRATOR_URL` or `:8000`       |
| `/api/analyzer/`    | `http://host.docker.internal:4004/`| `STREAM_ANALYZER_URL` or `:3030`    |

The orchestrator route disables buffering and allows 24 h reads, for SSE logs. Upload limit:
`client_max_body_size 100m`.

### Calls made by the frontend

| Feature folder     | Calls                                                                        |
|--------------------|------------------------------------------------------------------------------|
| `audio-streamers`  | external `GET /streamers`, `POST /streamers {name}`                          |
| `orchestrator`     | `GET /audio-streamers`, `POST /audio-streamers`, `DELETE /audio-streamers`,  |
|                    | `DELETE /audio-streamers/{id}`, `GET /audio-streamers/{id}/config`,          |
|                    | SSE `GET /audio-streamers/{id}/logs`                                         |
| `audio`            | `GET /audio/list`, `GET /audio?file_name=`, `POST /audio` (multipart)        |
| `dashboard`        | every 10 s: external `GET /health`, `GET /health/check`,                     |
|                    | `GET /health/check/stream-analyzer`                                          |

The table merges two lists by streamer UUID: registry entries (name, status) and orchestrator
container statuses. The audio profile column comes from the orchestrator only.

## 08 Deployment

### Networks and ports

```mermaid
flowchart LR
    H(["host 127.0.0.1"])
    H -->|3000 -> 80| FE[frontend]
    H -->|3001 -> 9001| S3[rustfs console]
    H -->|3002 -> 3002| ORCH[orchestrator]

    subgraph frontend-net
        FE --- ORCH
    end
    subgraph postgres-net
        ORCH --- PG[postgres :5432]
    end
    subgraph s3-net
        ORCH --- S3API[rustfs :9000]
    end
    subgraph streamers-net
        ORCH --- STR["opus-streamer-&lt;uuid&gt;"]
    end
```

- Ports are bound to `127.0.0.1` only. Postgres and the rustfs S3 API are not published.
- The orchestrator attaches streamer containers to `streamers-net` (Docker name
  `simulate-streamers-network`). They reach the orchestrator at `http://orchestrator:3002`.
- Streamers reach the audio gateway through `host.docker.internal`. See
  [container networks and host ports](docs/concepts/docker-networks-and-host-ports.md).

### Images and commands

```bash
docker compose -f docker-compose.build.yml build
```

```bash
docker compose up -d
```

```bash
./bootstrap.py
```

- `IMAGE_REGISTRY_URL` is required by every compose file. `IMAGE_TAG` is required by
  `docker-compose.yml` and `docker-compose.build.yml`.
- The orchestrator mounts `/var/run/docker.sock`, so it can create containers on the host.

### Environment (orchestrator)

| Variable                          | Purpose                                     |
|-----------------------------------|---------------------------------------------|
| `API_PORT`                        | HTTP port (code default `8080`, compose `3002`) |
| `DATABASE_URL`                    | Postgres connection string                  |
| `S3_ADMIN_USER`, `S3_ADMIN_PASSWORD` | S3 credentials                           |
| `S3_ENDPOINT_URL`, `S3_REGION`, `S3_AUDIO_BUCKET` | S3 target                   |
| `STREAMER_DCKR_IMG_NAME`          | Image for new streamer containers           |
| `STREAMER_DCKR_CONTAINER_PREFIX`  | Container name prefix (fallback `STREAMER_DCKR_SVC_PREFIX`) |
| `STREAMERS_DCKR_NETWORK`          | Docker network streamer containers join     |
| `AUDIO_GATEWAY_URL`               | Passed to streamers, polled for health      |

## 09 Scalability and Known Limits

- Stateless orchestrator: all state is in Docker, Postgres and S3.
- Each streamer holds its whole PCM file in memory. Memory grows with file length times streamer
  count.
- Each streamer downloads its file once per container start. The orchestrator proxies those bytes,
  so mass restarts load the orchestrator.
- Containers run on the single Docker host behind the mounted socket. There is no multi-host
  scheduling.
- `GET /audio-streamers` and upload conflict checks scan all prefixed containers on every call.
- Timestamps in the frame header have 1-second resolution.
