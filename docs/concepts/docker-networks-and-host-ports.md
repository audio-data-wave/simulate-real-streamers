# Docker networks and host ports

## Can a streamer be on a Docker network and the host network?

No. Docker rejects it. Host mode means the container has no network namespace of its own, so there
is nothing to attach a second network to.

- At create: `conflicting options: cannot attach both user-defined and non-user-defined network-modes`
- On `docker network connect`: `container sharing network namespace with another container or host
  cannot be connected to any other network`

Several bridge networks on one container are fine. The orchestrator uses four.

## Can a streamer on a Docker network still call host ports?

Yes. It does not need host mode. It needs two things:

1. A name for the host: `extra_hosts: host.docker.internal:host-gateway`. The streamer has it.
   Here it resolves to `172.17.0.1`, the host's address on the default bridge.
2. A host port that listens on that address. `127.0.0.1` does not count: it is the host's own
   loopback, and container traffic does not arrive there.

| Host port bound to    | Bridge container, `host.docker.internal` | Host-mode container, `127.0.0.1` |
|-----------------------|------------------------------------------|----------------------------------|
| `127.0.0.1:PORT`      | refused                                  | works                            |
| `172.17.0.1:PORT`     | works                                    | not tested                       |
| `0.0.0.0:PORT`        | expected to work, not tested             | expected to work, not tested     |

Binding to `0.0.0.0` also exposes the port to the LAN. Avoid it for services without auth.

## What streamers use

- **Orchestrator**: shared network `simulate-streamers-network`, `http://orchestrator:3002`. Docker
  DNS resolves the name. No published port is involved.
- **Audio gateway**: `http://host.docker.internal:4003`, because it runs outside this compose
  project. It must listen on an address that containers can reach, not only on `127.0.0.1`.

Host mode for streamers would lose Docker DNS: the name `orchestrator` does not resolve there.

Checked on native Linux, Docker Engine 29.7.2. Docker Desktop behaves differently.
