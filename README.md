# local-llm-keyring

[![ci](https://github.com/HAL-fm/local-llm-keyring/actions/workflows/ci.yml/badge.svg)](https://github.com/HAL-fm/local-llm-keyring/actions/workflows/ci.yml)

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

**Setting the key.** `set_api_key` takes the key as a tool-call argument, and the daemon's tool log for
this tool keeps every call's arguments as they were sent. So the key is in that log, readable by anyone
with `logs` over this tool. Set it as a client (`tools connect call-tool`), not through an agent, which
would also put it in the model's context. Do not grant `logs` over this tool to anything you would not
give the key, and do not record this tool's log with content included (for example in diverge-ledger
with `include_content: true`).

API for an agent's program (`dependency-tools api`, caller read from the daemon's stamp): `POST /api/connection`
(agents only; includes the key), `POST /api/status` (agent or client; no key), `POST /api/reports`, and three
reads for a board or a console — `GET /api/wards`, `GET /api/wards/{name}`, `GET /api/profiles`.

## The estate: wards and leases

The same container is also the estate's read surface and its lease authority: the wards the inference lanes
are (each with a `hospital.profile/v1` contract), and the leases on them. Because both live in one tool,
a ward's `active_leases` is a query rather than a call to a second container.

| MCP tool | | |
|---|---|---|
| `list_wards` | the board: every ward, its contract, whether it is really answering (and `reason` when not), drain, capacity, leases out. Each read probes every ward, all at once. |
| `get_ward` | one ward **as registered** — the record, not the board |
| `refresh` | probe now and answer the board |
| `set_contract` | replace the contract of a ward that is there; a name that is no ward is refused, not made |
| `profiles` | capacity, live leases and draining, per profile |
| `lease` | one slot on a profile until T — a slot, not a permission |
| `lease_get` / `renew` / `release` | read, extend, or give back a lease |
| `set_capacity` | change a capacity, drain a profile, or both |

Capacity is counted from live leases inside one transaction holding `pg_advisory_xact_lock(hashtext(profile))`,
so two callers cannot both take the last slot, and expired leases are swept before every count. A lease
records the `agent` that took it, and only that agent may renew or release it: a lease id alone is not an
identity in a container every agent with the tool shares.

`set_contract` and `set_capacity` are estate-wide controls — whoever may use the tool may change what a ward
admits or drain a profile. The gate on them is who is given the tool, so declare an estate board apart from a
single agent's keyring.

A ward's endpoint is judged by the same address policy as `base_url`: private networks allowed, and
link-local, unspecified, multicast and the `169.254.169.254` metadata address refused. A ward's document
arrives from the database rather than from an argument, so the probe must not be aimable at the metadata
service by whoever can write it.

## Status, and what has been verified

Early (0.1.0), and exercised end to end against **one** Diverge install. That is evidence, not a
promise beyond it.

Verified on Diverge 1.0.5 (`diverge-sdk` 1.0.5), built from the same source and Containerfile that
release to `registry.diverge.network/joeberg/local-llm-keyring`, against Ollama 0.40.22 serving `gpt-oss:20b`:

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

To be an estate board as well, it can carry the registry and the capacities it starts from — read once, while
its database holds none — and the gateway whose routes decide whether an external pool is served:

```json
{ "base_url": "http://192.168.1.80:11434/v1", "backend_type": "ollama",
  "wards": { "ollama": { "profile": "http://192.168.1.80:11434/v1", "local": true,
                         "contract": { "schema": "hospital.profile/v1", "pool_id": "ollama",
                                       "agent_allowlist": ["tars"], "concurrency": 2,
                                       "accepted_model_classes": ["local"],
                                       "fallback_policy": "deny" } } },
  "profiles": { "ollama": { "capacity": 2 } },
  "gateway": "http://192.168.1.80:4000" }
```

`base_url` is required **unless** `config` names where the settings are: `{"config": "db:keyring/default",
"version": 3}` (or `file:/config/keyring.json`) keeps the template's identity while the settings behind it
change, since arguments are hashed into that identity. A `bao:` reference is refused by name until a vault
backs it. The API key is **not** an argument: arguments are readable by whoever can read the template, so the
key is set with `set_api_key` and kept in the tool's database.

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

## Known limitations (planned for 0.2)

- **Any declaring agent can set or clear the shared key.** The tool is of scope `template`: one container,
  one key, for every agent that declares it with the same arguments, and every one of them is served
  `set_api_key` and `clear_api_key`. One agent can replace the key the others use, or clear it. Planned:
  only a client (by the caller the daemon attests) may set or clear the key.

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

Releases go to [registry.diverge.network](https://registry.diverge.network) as one multi-platform image
(`linux/amd64` and `linux/arm64`), by hand only (`workflow_dispatch`), through a registry trusted
publisher. No registry secret is stored in this repository: each run proves which GitHub repository it is
to `identity.diverge.network` (GitHub OIDC, `id-token: write`) and gets a publisher token good for an hour.
The workflows are Diverge's own, from `diverge-skills/diverge-development/assets/github/`:

| file | what it is |
|---|---|
| `.github/workflows/release-local-llm-keyring.yml` | run by hand; names the image, its folder and the registry namespace |
| `.github/workflows/release-image.yml` | the release itself: version, build per platform, publish |
| `.github/actions/sign-in/action.yml` | signs `docker` in to the registry as this repository |
| `.github/scripts/diverge_version.py` | reads the Diverge version the image is built for from `diverge-sdk` |

What a release publishes:

- `registry.diverge.network/<namespace>/local-llm-keyring:<version>` and `:latest`, where `<version>` is
  the `version` in `local-llm-keyring/Cargo.toml`.
- The image's `diverge_version` at the registry is the exact `diverge-sdk` version in the workspace
  `Cargo.toml` (currently `1.0.5`).

One-time setup, by the owner of the registry namespace:

1. Sign in at `identity.diverge.network` and set the account's username (permanent): it is the namespace.
   The namespace is `joeberg` (set in `release-local-llm-keyring.yml`).
2. Create the public registry repository `<namespace>/local-llm-keyring` (`"is_private":false`).
3. Add this GitHub repository as its trusted publisher, by GitHub's numeric `owner_id` and
   `repository_id` (`gh api repos/HAL-fm/local-llm-keyring --jq '{owner_id: .owner.id, repository_id: .id}'`).

Each release:

1. Raise `version` in `local-llm-keyring/Cargo.toml` (and `diverge-sdk` when Diverge releases a new
   version), run `cargo check`, and commit `Cargo.lock` with it.
2. Build and test the image on a Diverge installation (`diverge run images build`, then call its tools).
3. `gh workflow run release-local-llm-keyring.yml`, then `gh run watch`. The run summary gives the digest.

Templates name the image by digest, never by tag:

```json
{"digest": "sha256:TODO", "references": [{"registry": "registry.diverge.network", "name": "joeberg/local-llm-keyring"}]}
```

**TODO(image-reference):** fill in the digest and namespace after the first release, with the Diverge
version it is built for.

MIT licensed.
