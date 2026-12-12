# local-llm-keyring

A [Diverge](https://diverge.network) tool image that holds the **connection to one local OpenAI-compatible
model server** and lets agents test and use it: a **LiteLLM proxy**, **vLLM**, **llama.cpp** (`llama-server`),
**Ollama**, **LM Studio**, or anything that serves `/v1/models` and `/v1/chat/completions`.

Diverge's existing keyrings (OpenRouter, Codex, Claude Code) only cover cloud providers. This one is for
models you run yourself. Not affiliated with any of the projects named.

## What it does

It follows the same shape as the other Diverge keyrings: a `tool` image of scope `template` (one container for
every agent that declares it with the same arguments), whose MCP tools **never return the credential**, and
which hands the credential to an agent's *program* only through a daemon-attested API.

| MCP tool | |
|---|---|
| `get_connection` | base URL, backend type, default model, timeout, whether a key is set (last 4 characters for a long key) |
| `health_check` | LiteLLM: `/health/liveliness` + `/health/readiness` (never the deep `/health`); vLLM / llama.cpp: `/health`; Ollama: `/`, `/api/version`; all: `GET {base_url}/models`. `auto` detects the kind. |
| `list_models` | `GET {base_url}/models` |
| `chat_completion` | one short non-streamed completion, as a smoke test or to use the model as a sub-model |
| `set_api_key` / `clear_api_key` | manage the key (a LiteLLM virtual key `sk-...`, or none) |
| `list_runs` | runs agents reported on the connection |

API for an agent's program (`dependency-tools api`, caller read from the daemon's stamp): `POST /api/connection`
(agents only; includes the key), `POST /api/status` (agent or client; no key), `POST /api/reports`.

## Arguments

```json
{ "base_url": "http://localhost:4000/v1", "backend_type": "auto", "default_model": "my-model",
  "name": "default", "allow_private_urls": true, "timeout_seconds": 10 }
```

Only `base_url` is required. The API key is **not** an argument: arguments are hashed into the tool's identity
and readable by whoever can read the template, so the key is set with `set_api_key` and kept in the tool's
database.

| server | typical `base_url` |
|---|---|
| LiteLLM proxy | `http://localhost:4000/v1` |
| vLLM | `http://localhost:8000/v1` |
| llama.cpp | `http://localhost:8080/v1` |
| Ollama | `http://localhost:11434/v1` |
| LM Studio | `http://localhost:1234/v1` |

### `localhost` is the container

Inside a tool's container, `localhost` is the container itself. To reach a server on the host, use the host's
address (with podman, `host.containers.internal`), and make the server listen on that interface rather than only
on `127.0.0.1`. `health_check` says so when a loopback address refuses connections.

### Safety

- Link-local (including `169.254.169.254`), unspecified and multicast addresses are always refused;
  loopback/private ranges are allowed unless `allow_private_urls` is `false`.
- Hostnames are resolved once, judged, and the connection is pinned to the judged addresses. Redirects are not
  followed; no proxy is used; answers are capped at 4 MiB.
- Text a server returns is shown with the API key redacted. No tool returns the key.

## Develop

```bash
cargo test                      # 28 tests; the end-to-end one needs a Postgres:
LLK_TEST_DATABASE_URL=postgres://user@127.0.0.1:5432/db cargo test
cargo build && python3 scripts/gen_diverge_md.py   # regenerate .diverge/DIVERGE.md after changing arguments
```

A unit test fails if `.diverge/DIVERGE.md` and the program's `--schema` disagree.

Container: `podman build -f local-llm-keyring/Containerfile .` (from the repository root).
Test on a Diverge installation: `diverge run images build`, then declare the image in an agent template's
`dependencies` (the image's `DIVERGE.md` body shows the entry) and call its tools through the agent.

## Release

By hand only (`workflow_dispatch`), through a registry trusted publisher. The release workflows are not
in the repository yet; they will be added later. Until then, build and test locally (`cargo test`, and the
container build above).

MIT licensed.
