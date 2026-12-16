# local-llm-keyring

[![ci](https://github.com/josephgarrigan/local-llm-keyring/actions/workflows/ci.yml/badge.svg)](https://github.com/josephgarrigan/local-llm-keyring/actions/workflows/ci.yml)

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

## Status, and what has been verified

Early (0.1.0), and exercised end to end against **one** Diverge install. That is evidence, not a
promise beyond it.

Verified on Diverge 1.0.5 (`diverge-sdk` 1.0.5), image published as
`ghcr.io/hal-fm/local-llm-keyring`, against Ollama 0.40.22 serving `gpt-oss:20b` on a LAN host:

| Path | Observed |
|---|---|
| `health_check` | `reachable: true`, `ready: true`; `root`, `version` and `models` all `200`, from inside the tool container |
| `list_models` | `gpt-oss:20b` |
| `chat_completion` | a real completion from the GPU (89 completion tokens, `finish: stop`) |
| `set_api_key` | stored; answers `{}` — the key is never echoed |
| `get_connection` after set | `api_key_set: true`, `api_key_ending: "abcd"` — the last four only |
| `clear_api_key` | `{"was_set": true}`, then `api_key_set: false` |
| called by an agent | a Diverge agent called `chat_completion` and answered with the model's reply |

Not yet observed, and worth knowing before relying on it:

- **`POST /api/connection` from a real agent's program** — the daemon-attested handoff that keeps the
  key out of the model's context. Every path above was driven through Diverge, but this one was not.
- A keyed backend end to end: a LiteLLM virtual key set, then rejected when wrong.
- Backends other than Ollama (LiteLLM, vLLM, llama.cpp, LM Studio). `auto` detection is unit-tested,
  not exercised against those servers.
- `allow_private_urls: false` refusing a private address inside a live container.

Two deployment facts learned the hard way:

- A provider pulls registries **anonymously**, so the image must be public.
- The provider needs `images` enabled and a Store before its document is readable; `images read --info`
  otherwise fails with "the image could not be obtained to be read" even for a perfectly reachable
  image, and `images push` with `"source":"daemon"` is what lands it.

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
