---
{
  "type": "tool",
  "name": "atrium",
  "description": "The estate's face: its wards and the leases out on them, as a page a person reads.",
  "schema": {
    "$schema": "https://json-schema.org/draft/2020-12/schema",
    "title": "Arguments",
    "description": "What this atrium was made with.",
    "type": "object",
    "properties": {
      "estate": {
        "description": "The tool template id of the keyring whose wards and leases this page shows: a `scope:\ntemplate` tool, named by its template alone. Absent, the page says it has no estate to read\nrather than showing an empty one.",
        "type": [
          "string",
          "null"
        ],
        "default": null
      },
      "refresh_seconds": {
        "description": "How often the page's feed re-reads the estate, in seconds: 2 to 300. Absent is 10.",
        "type": "integer",
        "format": "uint64",
        "minimum": 2,
        "maximum": 300,
        "default": 10
      }
    },
    "additionalProperties": false
  },
  "memory": 67108864,
  "disk": 33554432,
  "mode": "lazy",
  "scope": "template",
  "frontend": true,
  "api": true
}
---

# atrium

The estate, as a face. One page of every ward and the leases out on it, read from the keyring.

It holds **no data of its own**: each read asks the keyring's `api` doors — `/api/wards` and
`/api/profiles` — over the daemon the container is served by, under the `api` grant its program
declares at registration. There is one authority for the estate and this is the view of it, so the
page cannot disagree with the board an agent sees, and nothing here can change a ward or a lease.

## What it serves

| path | | who |
|---|---|---|
| `/frontend/` | the page: the board, on a timer | a person |
| `/frontend/snapshot` | the same floor as JSON | the page |
| `/frontend/events` | the floor again as server-sent events | the page |
| `/api/floor` | the floor as JSON, for a caller that knows the protocol | a reader |
| `/mcp` | `floor`, `refresh` | an agent |
| `/register` | the arguments, once | the proxy |

The page falls back to a 30-second poll when the feed is unreachable, so a broken stream is a slower
page and not a blank one.

## Arguments

`estate` is the tool template id of the keyring whose wards and leases this page shows. Absent, the
page says it has no estate to read rather than showing an empty one — an empty board and an
unreachable one must not look alike.

`refresh_seconds` is how often the feed re-reads, 2 to 300, default 10.

## The grant

`{"tools":{"actions":["api"],"within":"any"}}` — `api` over tools, because the estate's template id
is not known to the image until this tool registers, so the grant cannot name it. It is coarse in
the same way `set_contract` is: what bounds it is who is given this tool, not the grant itself.

## Why a separate tool and not a door on the keyring

Because the console can face more than one estate, and the keyring should stay a data authority
rather than grow a user interface. The keyring answers; atrium draws. When a second estate exists,
it is another `estate` argument and another atrium, with no change to either side's data.

## What is not here yet

- The event tape (`/tape?since=N` in the estate's page): there is no history table to replay, so the
  feed sends the floor as it is now.
- The CCTV floor view of the Watchtower page: this is the board, not the drawing.
- The daemon's agents: the floor is wards and leases, which the keyring already answers.
