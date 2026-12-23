---
{
  "type": "tool",
  "name": "local-llm-keyring",
  "description": "Holds one local model server's connection, the estate's wards, and the leases on them.",
  "schema": {
    "$schema": "https://json-schema.org/draft/2020-12/schema",
    "title": "Arguments",
    "description": "The arguments the tool is made with.\n\nThe keyring holds the connection to **one** local OpenAI-compatible\nmodel server: where it is, which kind it is, and the API key to it\nwhere it needs one. It is a dependency tool, one container for\nevery agent that declares it with the same arguments, so another\nserver is another declaration (give it its own `name`).\n\nIt is also the estate: the wards its lanes are, and the leases on\nthem. A declaration may carry those directly (below), or name them\nwith `config`, which is the form that keeps the template's identity\nstill while the settings behind it move.\n\nNothing secret is an argument: arguments are hashed into the\ntool's identity and are readable by whoever may read the template.\nThe API key is set with the `set_api_key` tool instead, kept in the\ntool's database, and never returned by any tool.",
    "type": "object",
    "properties": {
      "base_url": {
        "description": "The server's OpenAI-compatible base URL, as a client library takes it, usually ending in `/v1`:\n`http://localhost:4000/v1` (LiteLLM), `http://localhost:8000/v1` (vLLM),\n`http://localhost:8080/v1` (llama.cpp), `http://localhost:11434/v1` (Ollama),\n`http://localhost:1234/v1` (LM Studio). Note that `localhost` inside a tool's container is the\ncontainer itself, not the machine it runs on: see this image's document. Required unless\n`config` names where the settings are; absent with `config`, the document supplies it, and\nabsent from both, this keyring has no model server to reach and says so.",
        "type": [
          "string",
          "null"
        ],
        "default": null
      },
      "config": {
        "description": "A reference to the settings instead of the settings themselves: `scheme:path`, as\n`db:keyring/default` (a row of this tool's own template database) or\n`file:/config/keyring.json` (an absolute path in the container, mounted read-only).\nArguments are hashed into the template's id, so a declaration by reference keeps its\nidentity while what it points at changes. Refused together with `base_url` and the rest:\ngive one form or the other.",
        "type": [
          "string",
          "null"
        ],
        "default": null
      },
      "version": {
        "description": "The version of `config` to read. Absent follows it: the newest is read at every start.\nA version pins it, so the tool's identity is reproducible while the slot moves on.",
        "type": [
          "integer",
          "null"
        ],
        "format": "int64",
        "default": null
      },
      "name": {
        "description": "A label for this keyring, so that two keyrings for two servers are two distinct ones.\nLetters, digits, `.`, `_` and `-`, at most 64 characters. Absent is `default`.",
        "type": [
          "string",
          "null"
        ],
        "maxLength": 64,
        "default": null
      },
      "backend_type": {
        "description": "Which kind of server it is. Absent is `auto`.",
        "$ref": "#/$defs/BackendType",
        "default": "auto"
      },
      "default_model": {
        "description": "The model an agent is to use when it names none. Absent is none: the caller names one.",
        "type": [
          "string",
          "null"
        ],
        "default": null
      },
      "allow_private_urls": {
        "description": "Whether the tool may connect to loopback and private-network addresses (`127.0.0.0/8`,\n`10.0.0.0/8`, `172.16.0.0/12`, `192.168.0.0/16`, `100.64.0.0/10`, `fc00::/7`). A local model\nserver is usually exactly that, so absent is `true`. Link-local addresses (including the\n`169.254.169.254` cloud metadata address), unspecified and multicast addresses are\nrefused whatever this says. Set `false` to allow only public addresses.",
        "type": "boolean",
        "default": true
      },
      "timeout_seconds": {
        "description": "How long one request to the server may take, in seconds: 1 to 300. Absent is 10. A\n`chat_completion` waits up to six times as long, since a model may be loading.",
        "type": "integer",
        "format": "uint64",
        "minimum": 1,
        "maximum": 300,
        "default": 10
      },
      "wards": {
        "description": "The initial ward registry, used once: when this tool's database holds no wards yet.\n`{name: {profile, local, contract, \u2026}}`, where each ward's `contract` is a\n`hospital.profile/v1` contract. After that the database is the registry and this is ignored.",
        "default": {}
      },
      "profiles": {
        "description": "The capacities to seed, used once: when this tool's database holds no profiles yet.\n`{name: {capacity, draining}}`. After that the database is the authority.",
        "default": {}
      },
      "gateway": {
        "description": "A gateway whose routes decide whether an external pool is actually served. Absent, routes\nare not checked and a reachable socket reads as ready \u2014 which is not the same thing.",
        "type": [
          "string",
          "null"
        ],
        "default": null
      }
    },
    "additionalProperties": false,
    "$defs": {
      "BackendType": {
        "description": "Which kind of local model server answers at `base_url`.\n\nEvery kind speaks the OpenAI-compatible API under `base_url`. The\nkind decides only which *health* endpoints are probed. `auto`\nworks it out from what answers.",
        "oneOf": [
          {
            "description": "Work it out by probing: LiteLLM, then llama.cpp / vLLM, then Ollama, then any OpenAI-compatible server.",
            "type": "string",
            "const": "auto"
          },
          {
            "description": "A LiteLLM proxy (`/health/liveliness`, `/health/readiness`, virtual keys `sk-...`).",
            "type": "string",
            "const": "litellm"
          },
          {
            "description": "vLLM's OpenAI-compatible server (`/health`).",
            "type": "string",
            "const": "vllm"
          },
          {
            "description": "llama.cpp's `llama-server` (`/health`).",
            "type": "string",
            "const": "llama.cpp"
          },
          {
            "description": "Ollama (`/`, `/api/version`) and its `/v1` compatibility layer.",
            "type": "string",
            "const": "ollama"
          },
          {
            "description": "LM Studio's local server (only `/v1/models` to go on).",
            "type": "string",
            "const": "lmstudio"
          },
          {
            "description": "Anything else that speaks `/v1/models` and `/v1/chat/completions`.",
            "type": "string",
            "const": "openai-compatible"
          }
        ]
      }
    }
  },
  "memory": 134217728,
  "disk": 268435456,
  "mode": "lazy",
  "scope": "template",
  "api": true
}
---
# Local LLM keyring

The tool that holds the **connection to one local OpenAI-compatible model server**: where it is, what kind
it is, and the API key to it where it needs one. It speaks to a LiteLLM proxy, vLLM, llama.cpp
(`llama-server`), Ollama, LM Studio, or anything else that serves `/v1/models` and `/v1/chat/completions`.

It is also **the estate**: the wards the inference lanes are, each with its `hospital.profile/v1` contract,
and the leases on them. One board of what is really serving, and the authority that keeps two runs off the
last slot. The two live in one container, so a ward's `active_leases` is a query rather than a call to a
second tool.

This image is not made, endorsed or supported by any of those projects.

## Arguments

| member | required | meaning |
|---|---|---|
| `base_url` | unless `config` | The server's OpenAI-compatible base URL, usually ending in `/v1`: `http://localhost:4000/v1` (LiteLLM), `:8000/v1` (vLLM), `:8080/v1` (llama.cpp), `:11434/v1` (Ollama), `:1234/v1` (LM Studio). Absent with `config`, the document supplies it. |
| `config` | no | A reference to the settings instead of the settings themselves: `scheme:path`. `db:keyring/default` reads a row of this tool's own template database; `file:/config/keyring.json` reads a document mounted read-only. A `bao:` reference is refused by name until it is implemented. Arguments are hashed into the template's id, so a declaration by reference keeps its identity while what it points at changes. |
| `version` | no | The version of `config` to read. Absent follows it; a version pins it. |
| `name` | no | A label, so two keyrings for two servers are two distinct ones. Default `default`. |
| `backend_type` | no | `auto` (default), `litellm`, `vllm`, `llama.cpp`, `ollama`, `lmstudio` or `openai-compatible`. Decides only which health endpoints are probed. |
| `default_model` | no | The model used when a caller names none. |
| `allow_private_urls` | no | Default `true`: loopback and private-network addresses are allowed (a local server is usually one). Link-local addresses, including the `169.254.169.254` cloud metadata address, are refused whatever this says. |
| `timeout_seconds` | no | 1 to 300, default 10. A `chat_completion` waits up to six times as long. |
| `wards` | no | The initial ward registry, read **once**, while the tool's database holds no wards: `{name: {profile, local, contract, …}}`, each `contract` a `hospital.profile/v1` contract. After that the database is the registry. |
| `profiles` | no | The capacities to seed, read **once** while the database holds no profiles: `{name: {capacity, draining}}`. After that the database is the authority. |
| `gateway` | no | A gateway whose `/routes` decides whether an external pool is actually served. Absent, routes are not checked and a reachable socket reads as ready — which is not the same thing. |

**The API key is not an argument.** Arguments are part of the tool's identity and are readable by whoever may
read the template. Set the key with the `set_api_key` tool; it is kept in the tool's database. A server that
needs none (vLLM, llama.cpp, Ollama and LM Studio by default) needs none set. For a LiteLLM proxy, set a
virtual key (`sk-...`).

**`localhost` is the container.** Inside a tool's container, `localhost` and `127.0.0.1` are the container
itself. To reach a server on the machine the provider runs on, give that machine's address (with podman,
`host.containers.internal`), and make the server listen on that interface rather than only on `127.0.0.1`.
`health_check` says so when it cannot connect to a loopback address.

## Its tools

| tool | what it does |
|---|---|
| `get_connection` | The base URL, backend type, default model, timeout, and whether a key is set (and, for a long key, its last four characters). |
| `health_check` | Probes the server. LiteLLM: `/health/liveliness` and `/health/readiness` (never the deep `/health`, which calls every model). vLLM and llama.cpp: `/health`. Ollama: `/` and `/api/version`. Every kind: `GET {base_url}/models`. With `auto` it works out which kind the server is. Reports `reachable`, `ready`, the detected backend, whether the key is accepted, the model count, each check, and hints. |
| `list_models` | `GET {base_url}/models`: the model ids, sorted. |
| `chat_completion` | One short, non-streamed completion (`messages`, optional `model`, `max_tokens` up to 4096, `temperature`): a smoke test of the whole path, or a way to use the local model as a sub-model. |
| `set_api_key` | Sets the API key, in place of any set before. |
| `clear_api_key` | Forgets it. |
| `list_runs` | The runs agents have reported on the connection, newest first. |

**No tool returns the API key.** Text a server sends back is shown with the key taken out of it.

## The estate's tools

| tool | what it does |
|---|---|
| `list_wards` | The board: every ward with its `hospital.profile/v1` contract, whether it is really answering (`active`, and `reason` when it is not), drain, capacity and the leases out on it. `local` is our metal; the board's own `active` says whether anything is serving. Each read probes every ward, all at once. |
| `get_ward` | One ward **as registered**: its profile and its contract. The record, not the board. |
| `refresh` | Probe now and answer the board — what `list_wards` does. A board is read, not kept, so this exists for a caller that means to say so. |
| `set_contract` | Replace the contract of a ward that is there, refused unless it passes `hospital.profile/v1`. A name that is no ward is refused rather than made. |
| `profiles` | Every profile: capacity, live leases and draining. Expired leases are swept before the count. |
| `lease` | One slot on a profile until T (`profile`, optional `run_id`, `agent`, `ttl` 1–86400, default 300). Refused `at_capacity`, `draining`, `unknown_profile`, `ttl_out_of_range`. |
| `lease_get` | One lease, and whether it is still live. |
| `renew` | Push a live lease's expiry out, as the agent that took it. |
| `release` | Give a slot back early, as the agent that took it. |
| `set_capacity` | Change a profile's capacity, drain it, or both. |

**A lease is a slot, not a permission.** Capacity is counted from *live* leases inside one transaction
holding `pg_advisory_xact_lock(hashtext(profile))`, so two callers cannot both take the last slot, and
expired leases are swept before every count.

**A lease records its agent.** Name the `agent` when taking one: only that agent may renew or release it. A
lease id alone is not an identity in a container that every agent holding the tool shares. A lease taken
with no agent is open to whoever holds its id.

**A ward's endpoint is judged like `base_url`.** Private networks are allowed — the estate's lanes are on the
LAN — and link-local, unspecified, multicast and the `169.254.169.254` metadata address are refused. That
matters because a ward's document arrives from the database, not from an argument, so whoever can write it
could otherwise aim a probe at the metadata service.

## The API, for an agent's program

An agent whose program declares this tool as a dependency can ask it, through the daemon's `dependency-tools
api` path, for the connection. The daemon stamps each request with who is asking, and the tool reads that and
nothing else.

| request | who | answer |
|---|---|---|
| `POST /api/connection` `{}` | an agent | `{"connection":{"name","base_url","backend_type","default_model","allow_private_urls","timeout_seconds","api_key"?,"api_key_id"?}}`. The only place the key leaves the tool. |
| `POST /api/status` `{}` | an agent or a client | The same with no key: `api_key_set`, `api_key_ending`. |
| `POST /api/reports` `{"status","model"?}` | an agent | `204`. `status` is `success`, `authorization_failure`, `unreachable`, `model_not_found`, `usage_limited` or `error`. Shown by `list_runs`. |
| `GET /api/wards` | an agent or a client | The board: the same answer as `list_wards`. |
| `GET /api/wards/{name}` | an agent or a client | One ward as registered, the same as `get_ward`. |
| `GET /api/profiles` | an agent or a client | The leases: the same answer as `profiles`. |

The three reads are for a board or a console that knows the protocol and would rather not speak MCP: the
shapes the estate's Watchtower board already reads. They are gated like `/api/status` — an agent or a client,
never anyone else.

## Who gets the tools

Anything that declares the keyring is served every tool, the key-setting ones included: declare it only on
agents you trust with it.

`set_contract` and `set_capacity` are **estate-wide controls**: whoever may use the tool may change what a
ward admits, or drain a profile. The gate on them is who is given the tool, not the tool's own authority, so
a keyring for one agent and a keyring that is the estate's board should not be the same declaration.

## Declaring it

In an agent template's `dependencies` (any agent-loop image takes them):

```json
{
  "image": {
    "digest": "the digest of this image",
    "references": [{ "registry": "registry.diverge.network", "name": "NAMESPACE/local-llm-keyring" }]
  },
  "extra_memory": 0,
  "extra_disk": 0,
  "arguments": { "base_url": "http://host.containers.internal:4000/v1", "backend_type": "litellm", "default_model": "my-model" }
}
```

The keyring is one for everything that declares it with the same arguments. Different arguments (or a
different `name`) are a different keyring with a key of its own.

### Declared by reference, so its identity does not move

Arguments are hashed into the template's id, so changing one is changing the tool: every agent holding it
holds a different template and has to be attached again. A declaration may name where its settings are
instead, and keep its identity while what it points at changes:

```json
{
  "arguments": { "config": "db:keyring/default", "version": 3 }
}
```

`db:keyring/default` is a row of this tool's own template database; `file:/config/keyring.json` is a document
mounted read-only. Without `version` the newest is read at every start; with it, the read is pinned, so a
tool's identity is reproducible while the slot moves on. A `bao:` reference is refused by name until a vault
backs it — the interface is there, the resolver is not.
