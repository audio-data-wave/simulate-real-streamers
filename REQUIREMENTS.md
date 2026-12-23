# Requirements

> Proof of concept: a stack of microservices that simulates IoT audio streamers and an admin
> dashboard to manage them. This file holds the business logic. For how it is built, see
> [ARCHITECTURE.md](ARCHITECTURE.md).

## 01 Overview

- **What it is**: a demo stack, not a product.
- **What it does**: launches simulated IoT audio streamers as Docker containers. Each one loops a
  WAV file, encodes it to Opus inside WebM, and pushes it in real time over a WebSocket.
- **Who uses it**: a developer or operator who needs realistic audio traffic without real hardware.
- **Scalability**: one container per simulated streamer. Adding streamers means adding containers;
  no service holds per-streamer state in memory.

## 02 Glossary

| Term                | Meaning                                                                         |
|---------------------|---------------------------------------------------------------------------------|
| Audio streamer      | A simulated IoT device. One Docker container named `<prefix>-<streamer UUID>`.  |
| Streamer ID         | UUID of an audio streamer. Primary key everywhere.                              |
| Audio config        | `sample_rate`, `num_channels`, `chunk_seconds`, `s3_audio_key` of one streamer. |
| Audio file          | A `.wav` object in S3 storage. Its object key is its file name.                 |
| Chunk               | `chunk_seconds` of audio, encoded as one WebM/Opus document, sent as one frame. |
| Session             | One WebSocket connection. Every reconnect starts a new session.                 |
| Audio gateway       | External WebSocket receiver of the audio. Not part of this repository.          |
| Streamer registry   | External service that lists registered streamers. Not part of this repository.  |

## 03 Scope

### In scope

- Launch, stop and stop-all of simulated audio streamers.
- One-time, immutable audio config per audio streamer.
- Audio file storage: upload, list (paginated), play, download.
- Live container logs per audio streamer.
- Health panel for the orchestrator and the audio gateway.

### Out of scope

- Authentication, authorization, JWT, login page.
- PKI or device certificates for simulated audio streamers.
- Audio folders (only flat file names).
- Bulk launch of audio streamers.
- Querying audio streamers by status or name through the orchestrator API.
- Any logic of the external services (audio gateway, streamer registry). This stack only sends to
  them or reads from them.

## 04 Business rules

### Audio streamer lifecycle

- **BR-01**: One audio streamer equals one Docker container named
  `<STREAMER_DCKR_CONTAINER_PREFIX>-<streamer UUID>`.
- **BR-02**: A streamer can launch only if an audio config exists for its UUID.
- **BR-03**: The audio config is written once and never overwritten. A second config for the same
  UUID is rejected with `400`.
- **BR-04**: Config and launch happen in one request (`POST /audio-streamers`). If the container
  fails to start, the config written by that same request is rolled back. A config stored by an
  earlier request is never rolled back.
- **BR-05**: Stop means force-remove the container (`docker rm -f`). The audio config stays, so a
  later launch needs no config.
- **BR-06**: Launching a streamer whose container already exists fails. Remove it first.
- **BR-07**: Containers restart automatically (`unless-stopped`) until removed.
- **BR-08**: Launch and stop never depend on external services. They work while the audio gateway
  and the streamer registry are down.

### Audio config validation

| Field           | Allowed values                                  | Checked by                     |
|-----------------|-------------------------------------------------|--------------------------------|
| `sample_rate`   | `8000`, `12000`, `16000`, `24000`, `48000` (Hz) | API (JSON enum) and DB `CHECK` |
| `num_channels`  | `1` (mono), `2` (stereo)                        | API (JSON enum) and DB `CHECK` |
| `chunk_seconds` | `1` to `60`                                     | API (DB only requires `>= 0`)  |
| `s3_audio_key`  | Name of an existing `.wav` object in S3         | API (name rules + S3 `HEAD`)   |

- **BR-09**: `GET /audio/options` returns the allowed `sample_rate` and `num_channels` values, so
  the dashboard never hardcodes them.
- **BR-10**: Reading a config (`GET /audio-streamers/{id}/config`) uses only the internal
  PostgreSQL. It works while external services are down.

### Audio storage

- **BR-11**: Upload accepts only `.wav` files whose content is a real WAV (magic bytes checked).
- **BR-12**: File names: ASCII letters, digits, `-`, `_`, `.`; no `..`, no `/` or `\`; at most 255
  characters.
- **BR-13**: Upload of an existing name replaces the file (`201`, message says "replaced").
- **BR-14**: Upload is refused with `409` while a `RUNNING` or `RESTARTING` streamer uses that
  file. The response lists those streamer IDs.
- **BR-15**: Maximum upload size is 100 MiB (orchestrator and nginx limits).
- **BR-16**: Download accepts `.mp3`, `.wav`, `.aac`, `.flac`, `.ogg`, `.m4a`, `.opus` names, so
  older non-WAV objects stay downloadable.
- **BR-17**: Listing is paginated. Page sizes: `20` (default), `25`, `50`, `100`. Folders first,
  then files, each sorted ascending.
- **BR-18**: The audio file of any running streamer can be retrieved at any time
  (`GET /audio?file_name=<s3_audio_key>`).

### Simulated audio streamer behavior

- **BR-19**: On start, the streamer downloads its audio file from the orchestrator, never from S3.
- **BR-20**: It converts the file to the configured channel count (mono to stereo duplicates,
  stereo to mono averages) and resamples to the configured sample rate.
- **BR-21**: It plays the file as an endless loop with no padding: a chunk that reaches the end of
  the file continues from the start (circular buffer, see ARCHITECTURE.md).
- **BR-22**: Every `chunk_seconds` it sends one binary WebSocket frame: a 56-byte header followed
  by a WebM document with one Opus track in 20 ms frames.
- **BR-23**: It waits until the audio gateway answers `GET /health/check` with `2xx` before it
  connects.
- **BR-24**: On disconnect it retries every 3 seconds. Each new connection is a new session with a
  new `session_id`, and `session_seq` restarts at `0`.

## 05 Admin dashboard

### Layout

- Sidebar with two tabs: **Audio Streamers** and **Audio Storage**.
- Health panel, refreshed every 10 seconds: streamer registry, orchestrator, audio gateway.

### Audio Streamers tab

- Metric cards: registered audio streamers, running containers, orchestrator status
  (`online`/`offline`).
- Table columns: name and UUID, registry status, audio profile (from the internal PostgreSQL),
  container status, actions.
- Actions: **Logs** (live terminal drawer over SSE), **Launch** / **Stop**, show config.
- Search by name or UUID and filter by status `all`, `active`, `pending`, `offline`, `revoked`.
  Done in the browser, no backend query.
- Register a new streamer by name (sent to the external streamer registry).
- Stop all streamers.

### Launch flow (one-time config)

```mermaid
flowchart TD
    A[Operator clicks Launch] --> B["GET /audio-streamers/{id}/config"]
    B -->|200 config exists| C["POST /audio-streamers<br/>{ streamer_id }"]
    C --> D[Reminder modal shows stored config]
    B -->|404 no config| E[Config modal: file, sample rate, channels, chunk seconds]
    E --> F["POST /audio-streamers<br/>{ streamer_id, audio_config }"]
    F -->|201| G[Acknowledge modal: config is now immutable]
    F -->|400 / 404 / 500| H[Error modal]
    C -->|400 / 404 / 500| H
```

### Audio Storage tab

- **List** and **Grid** views, both paginated.
- Each entry shows duration as `HH:MM:SS` and size in decimal units (`10 MB`, `250 KB`).
- Each entry can be played in the player bar and downloaded.
- Upload modal for `.wav` files.

## 06 Acceptance criteria

- [ ] Launching, stopping and reading the config of a streamer work with every external service
      down.
- [ ] A second config for the same UUID is rejected and the first config is unchanged.
- [ ] A failed container start leaves no config written by that request.
- [ ] Uploading a file used by a running streamer returns `409` with the streamer IDs.
- [ ] A running streamer sends one frame every `chunk_seconds`, and the audio loops seamlessly.
- [ ] Published host ports are in the `3xxx` range and bound to `127.0.0.1` only.
- [ ] `./bootstrap.py` seeds a fresh stack and is safe to run again.
