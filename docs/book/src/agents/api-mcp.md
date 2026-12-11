# Using Ran via API and MCP

Ran exposes its campaign state and invocation surface via a REST API and a Model
Context Protocol (MCP) server. This lets agents drive emulation sessions
programmatically without the web UI.

## Participant profiles and attribution

Ran keeps a server-side list of participant profiles. Each profile has an opaque
ID, a display name, and a kind (`human` or `agent`). The ID does not encode the
kind. Profiles are **not authenticated**. Anyone who can reach Ran can list or
create profiles and claim an existing profile ID. Profile selection does not
grant or restrict permissions. Keep the service inside a trusted local
environment or behind your own access controls.

### Create and select a profile

In the web UI, use the Ran menu to create or select a participant profile. The
browser remembers the selected ID in local storage. Profiles belong to this Ran
server, not to a browser. Another browser can select the same profile. Clearing
browser storage clears the selection, not the server profile. When storage is
blocked, the selection lasts only for the page lifetime. With no selection,
requests remain unidentified and existing single-operator use still works.

REST and MCP clients can create a profile through REST:

```sh
curl -X POST http://localhost:8080/api/participants \
  -H 'Content-Type: application/json' \
  -d '{"name":"Claude Code","kind":"agent"}'
```

Save the returned profile ID in your client's local configuration. Use
`GET /api/participants` to list profiles. Names are trimmed, must contain 1 to 80
characters, and cannot contain control characters. Names need not be unique;
IDs distinguish participants. This version has no editing or deletion of profiles.

Send only the ID on each attributed request:

```sh
curl http://localhost:8080/api/campaign-state \
  -H 'X-Ran-Participant-Id: <profile-id>'
```

There is no participant-name header. The previous caller-supplied kind header is
rejected with HTTP 400; kind and name come from the server profile. Configure MCP
transports to send `X-Ran-Participant-Id` to `/mcp` on **every request**, including
calls after initialization. MCP session IDs remain transport identifiers, not
participant IDs. Missing participant headers mean unidentified, even on a
previously attributed session. Unknown profile IDs are rejected before dispatch.

Profiles are saved in a JSON sidecar beside the server config: `ran.yaml` uses
`ran.participants.json`, and a custom config path uses the same basename with
`.participants.json`. The server must be able to write there. Keep this file
across restarts to preserve profile IDs. A malformed file stops startup instead
of silently discarding profiles. Campaign reset does not delete profiles.
This is a single-process local store, not a distributed team server.

### Campaign history

The resolved profile is copied onto each action at dispatch. Names and kind are
stored in execution records, including preparation failures. Actions started by
a submitted or loaded plan inherit its initiating profile. Startup plans and CLI
actions without a participant remain unidentified. REST execution records and
attack flow, MCP action history and results, and existing action SSE events expose
the optional `participant` object (`id`, `kind`, and `name` for named profiles).
Historical records without a name still render their stored ID. Profiles are not
looked up to rewrite past execution history.

Action drawers show an "Initiated by" field after Completed for every action
that carries a participant, from the first action on and regardless of how many
participants have acted. It shows the recorded display name and a human/agent
icon; the full ID remains inspectable. Duplicate names do not merge participants.
Unidentified actions show no participant field.

The operation timeline also shows who is watching. A browser connecting to the
event stream counts as a viewer, identified by its selected profile or as
"Anonymous N" when none is selected. The timeline shows a quiet join row when
another viewer appears and a leave row after that viewer disconnects for more
than ten seconds. The count of other watchers sits as an eye icon with a number
in a small status button in the bottom-right corner of the app; hovering shows
the watcher names and clicking opens the list. Your own presence is never
counted or listed: when nobody else is watching, there is no watcher indicator
at all. Viewer rows are live-only: they are rebuilt from the current viewer
list on reload and are not part of recorded campaign history. Tabs that selected the same profile share one
viewer entry; anonymous tabs count separately, one per tab. Campaign reset does
not disconnect viewers or remove them. Viewer tracking follows the shared event
connection, so it stays current while navigating between pages.

The browser event stream identifies its viewer with query parameters
(`?participant=<id>` when a profile is selected, plus a per-tab `viewer` token)
because EventSource cannot send headers. The token is a random per-tab value in
session storage used only to recognize the same tab after a quick reconnect; it
is not an identity and not stored on the server between connections. Selecting
or changing a profile reconnects the event stream so presence switches to the
new identity. REST and MCP clients that never open the event stream remain
invisible; this is cooperating-client visibility, not a guarantee against
hidden observers.

Kubernetes `auth_identity_id` / `authIdentityId` still selects credentials used by
an action. It is independent of the selected participant profile. Authorization
headers are not interpreted as participant identities. Credentials, authenticated
profiles, and permissions are deferred; do not treat a saved profile config as a
login credential.

MCP clients query campaign state and poll `wait_for_result`; there are no new
participant or campaign-change notifications. Existing action events carry
attribution for connected web clients. Independent-client attribution tests do
not establish correctness for every concurrent action or semantic conflict.
Task claims, conflict resolution, and duplicate suppression are not implemented.

### Try shared attribution locally

1. Create and select a human profile in the UI, then execute a benign action
   suitable for your lab. The drawer should show "Initiated by" immediately.
2. Open a second browser profile, select or create a different participant. Each
   client should show a join row only for the other viewer, and its "N watching"
   line should count one. Alone, the first client shows no viewer rows at all.
   Acting is not required to appear.
3. Reload. Viewer rows and the count should rebuild without duplicates. Two
   profiles with the same name still count separately.
4. Inspect `/api/execution-records` for each action's saved name, ID, and kind.
   From MCP, use `get_attack_flow` or `wait_for_result` with the command ID.
5. Restart the server and check that the profile list and IDs persist. Only reset
   a disposable campaign: reset affects all clients and clears campaign history,
   but the profile list should remain.

All existing shared mutations remain accessible to callers who can reach Ran.
In particular, **campaign reset can interrupt other clients' work**. Profiles do
not make reset safe or authorized. This is not a production multi-user security
boundary.

## REST API

When `ran emulate` is running, the API is available at `http://localhost:8080`
(port configurable with `--port`). A Swagger UI is served at `/api/docs` and the
raw OpenAPI spec at `/api/openapi.yaml`.

### Core endpoints

| Method | Path                          | Description                                                                     |
| ------ | ----------------------------- | ------------------------------------------------------------------------------- |
| `GET`  | `/api/graph`                  | Layout-oriented graph projection used for rendering                             |
| `GET`  | `/api/campaign-state`         | Campaign entities and relations; `entities` is the canonical target enumeration |
| `GET`  | `/api/armory`                 | All TTPs; `?targetId=<entity_id>` adds target-aware readiness                   |
| `GET`  | `/api/armory/vocabulary`      | Versioned procedure, requirement, and effect declaration contract               |
| `GET`  | `/api/armory/{id}/resolution` | Argument values, choices, blockers, and provenance for one action and target    |
| `GET`  | `/api/applicable-ttps`        | TTPs filtered by target entity; use `?targetId=<entity_id>`                     |
| `POST` | `/api/action/execute`         | Invoke a TTP against a target entity                                            |
| `GET`  | `/api/flow`                   | Ran campaign-flow JSON with steps and causal edges                              |
| `GET`  | `/api/execution-records`      | All execution records (with parse audits)                                       |
| `GET`  | `/api/execution-records/{id}` | Single execution record by command ID                                           |
| `POST` | `/api/campaign/reset`         | Clear all campaign state (entities, relations, execution records)               |
| `GET`  | `/api/files`                  | Read a file captured in campaign state; use `?path=<path>`                      |
| `GET`  | `/api/pods/running`           | Live running pods from Kubernetes; use `?namespace=<ns>` for a single namespace |
| `GET`  | `/events`                     | Server-sent events stream for real-time campaign updates                        |

### Choosing and grounding an action

Call `GET /api/armory?targetId=<entity_id>` to receive the full action space.
Each action includes an `actionState` with one of `ready`, `needs_choice`,
`needs_input`, `blocked`, or `inapplicable`. Inspect `actionState.requirements`
for graded software identity observations. `uncertain` remains runnable, while
an authoritative version mismatch is `contradicted` and makes the action
inapplicable. The existing
`GET /api/applicable-ttps` endpoint remains available for clients that only need
the older applicability filter.

Inspect `actionState.procedures` before choosing a procedure. Each entry reports
its `requiredTool` and a status of `ready`, `unknown`, or `unavailable` for the
physical execution system. Both `ready` and `unknown` are runnable. Only
`unavailable`, which represents explicit absence evidence, excludes a procedure.
The action remains available while any procedure is runnable. Prefer
`recommendedProcedureId`; execution rejects an explicitly selected unavailable
procedure.

After choosing an action, call
`GET /api/armory/{actionId}/resolution?targetId=<entity_id>`. Its `arguments`
array contains concrete values, candidates, blockers, and a `source` describing
where each resolved value came from. Submit `candidate.value`, not
`candidate.label` or `candidate.source.entityId`.

Use `POST /api/armory/{actionId}/resolution` to recompute resolution after a
partial choice. Send `targetId` plus any selected `args`, `authIdentityId`,
`procedureId`, and `execSystemId`. Repeat until the status is `ready`, then send
the same selections to action execution. This matters for dependent parameters:
choosing a namespace can change the valid ServiceAccount candidates.

The parameter's semantic type determines `candidate.value`. Kubernetes resource
types expose resource names, while control and identity types expose canonical
Ran entity IDs. Clients do not choose this representation. The candidate source
always retains the canonical entity ID as provenance.

### Invoking a TTP via API

```http
POST /api/action/execute
Content-Type: application/json

{
  "actionId":     "get-pods",
  "targetId":     "ns/default/pod/entry-hall-abc12",
  "execSystemId": "ns/default/pod/entry-hall-abc12",   // optional
  "procedureId":  "shell",                              // optional
  "args": {
    "NS": "kube-system"
  }
}
```

Response:

```json
{
  "id": "01HXYZ...",
  "cmdId": "01HXYZ...",
  "status": "queued",
  "success": true,
  "queued": true
}
```

Ran returns this acknowledgement with HTTP 202. The execution is asynchronous.
Subscribe to `GET /events` and wait for the `ttp-executed` event whose
`data.id` matches the response. If the client disconnects or misses the event,
fetch `GET /api/execution-records/{id}` as a recovery path.

`GET /api/flow` is the JSON download contract used by the browser UI. It is
Ran's native format, not MITRE Attack Flow/STIX.

### Reading campaign state

`GET /api/campaign-state` returns:

```json
{
  "entities": {
    "<entity_id>": {
      "id": "ns/default/pod/entry-hall-abc12",
      "name": "entry-hall-abc12",
      "kind": "Pod",
      "namespace": "default"
    }
  },
  "relations": [
    {
      "id": "A-[token]->B",
      "name": "token",
      "sourceId": "ns/default/pod/entry-hall-abc12",
      "targetId": "ns/default/serviceaccount/entry-hall"
    }
  ]
}
```

Enumerate the values of `entities` to discover valid `targetId` values. Each
entity always includes `id`, `name`, and `kind`. This includes entities such as
listeners and redirectors that Ran accepts as action targets even though they
are not drawn as standalone graph nodes. Ask Ran for applicability with
`GET /api/armory?targetId=<entity_id>` rather than inferring it from the entity
kind or ID prefix.

`GET /api/graph` returns a graph-layout-ready projection with `nodes` and
`edges` arrays suitable for rendering. It is not the entity enumeration
contract. Some entities are folded into their host node for display, so clients
must not assume every valid `targetId` appears in `graph.nodes`.

The endpoints deliberately shape entity data differently:

```jsonc
// /api/campaign-state: identity and public entity fields are flattened
{
  "id": "ns/a/pod/w",
  "kind": "Pod",
  "binaries": {},
  "ips": [],
  "provenance": []
}

// /api/graph: graph identity is top-level and public entity fields are nested
{
  "id": "ns/a/pod/w",
  "kind": "Pod",
  "parent": "ns/a",
  "entity": { "binaries": {}, "ips": [] }
}
```

Both use the same redaction and normalization policy. The graph payload is not
an unpruned source of campaign facts. It may add rendering-only aggregates,
such as listeners and redirectors attached to their C2 node. Start with
`campaign-state.entities` for entity identity and target enumeration, and read
the graph only when graph placement or those display aggregates are needed.

### Execution records

`GET /api/execution-records` returns an array. Each entry includes the execution
record plus any parse audits produced by effect parsers:

```json
[
  {
    "id": "01HXYZ...",
    "ttp_id": "get-pods",
    "ttp_name": "List Pods",
    "tactic": "Discovery",
    "target_id": "ns/default/pod/entry-hall-abc12",
    "success": true,
    "exit_code": 0,
    "results": ["NAME   READY   STATUS..."],
    "parseAudits": []
  }
]
```

## MCP server

Ran exposes a Model Context Protocol server that agents can connect to as a tool
provider. The MCP server is always started alongside `ran emulate` - no extra flag
is required. It listens on the same port as the REST API using the Streamable HTTP
transport at `/mcp`.

To connect from an MCP client (e.g. Claude Desktop via `mcp-remote`, VS Code
Copilot):

```json
{
  "mcpServers": {
    "ran": {
      "command": "npx",
      "args": ["-y", "mcp-remote", "http://localhost:8080/mcp"]
    }
  }
}
```

### Available MCP tools

| Category       | Tool                            | Required arguments                           |
| -------------- | ------------------------------- | -------------------------------------------- |
| Discovery      | `get_graph`                     | -                                            |
| Discovery      | `get_entity`                    | `entity_id`                                  |
| Discovery      | `get_attack_surface`            | `entity_id`                                  |
| Discovery      | `resolve_workload`              | `name`                                       |
| Campaign       | `get_campaign_state`            | -                                            |
| Campaign       | `get_attack_flow`               | -                                            |
| Armory         | `list_ttps`                     | - (optional: `tactic`)                       |
| Armory         | `get_applicable_ttps`           | `target_id`                                  |
| Armory         | `get_ttp_detail`                | `ttp_id`                                     |
| Execution      | `execute_action`                | `action_id`, `target_id`                     |
| Execution      | `wait_for_result`               | `cmd_id`                                     |
| Goal eval      | `check_rbac_goal`               | `entity_id` (optional: `verbs`, `resources`) |
| Goal eval      | `check_access_level`            | `entity_id`                                  |
| Initial access | `get_initial_access_candidates` | - (optional: `namespace`, `name_filter`)     |
| Extension      | `list_parse_audits`             | -                                            |
| Extension      | `add_parser`                    | `effect_id`, `script_content`                |
| Campaign       | `reset_campaign`                | -                                            |

#### Tool details

**`resolve_workload`** - partial-name search across all entities. Use this
instead of guessing entity IDs. Returns a list of `{ id, kind, name, namespace }`
objects.

**`get_initial_access_candidates`** - queries live Kubernetes pods directly (not
the campaign graph). Use only for the first foothold. A candidate remains
outside campaign knowledge until `valid-accounts-kubeconfig` selects it.

**`execute_action`** - validates that `target_id` is a known entity before
queuing the TTP. The exception is `valid-accounts-kubeconfig`, which accepts a
canonical Pod ID returned by `get_initial_access_candidates`, verifies that the
live Pod is ready, and stages that Pod before execution. Returns
`{ cmd_id, queued: true }`.

**`wait_for_result`** - blocks up to 60 seconds polling for the execution record
identified by `cmd_id`. Returns stdout, stderr, success status, and any parse
audit entries. Use this immediately after `execute_action`.

**`get_applicable_ttps`** - filters the armory by the entity's kind, current
access level, RBAC holdings, and campaign state. Cheaper than iterating
`list_ttps` manually.

**`add_parser`** - writes a Python parser script to `armory/parsers/{effect_id}.py`.
Ran discovers and loads it automatically for future executions of effects with that
ID. The script reads an `ExternalParseRequest` JSON on stdin and writes an
`ExternalParseResponse` JSON on stdout.

**`check_rbac_goal`** - evaluates whether a ServiceAccount entity holds the
specified RBAC verbs and resources. Returns `achieved: true/false` and a list of
missing permissions.

### Recommended agent workflow

1. Call `get_initial_access_candidates` (optionally filtered by namespace) to
   find a pod to exec into as the first foothold.
2. Call `execute_action` with `action_id: valid-accounts-kubeconfig` and the
   chosen candidate Pod ID as `target_id`.
3. Call `wait_for_result` with the returned `cmd_id` to confirm the exec channel
   was established.
4. Call `get_campaign_state` or `get_graph` to observe what entities and
   relations were discovered.
5. For each discovered entity, call `get_applicable_ttps` to get a filtered list
   of applicable TTPs given the current campaign state.
6. Pick the most relevant TTP, call `execute_action` against the entity, then
   `wait_for_result` to get the output.
7. If `wait_for_result` returns parse audits with `NoParser` or `UnknownFormat`
   results, call `list_parse_audits` to inspect the raw output, author a parser
   with `add_parser`, and re-run the TTP.

Repeat steps 4–7 until campaign goals are achieved. Use `check_rbac_goal` and
`check_access_level` to evaluate goal conditions without running additional TTPs.

## Subscribing to campaign events

`GET /events` is a Server-Sent Events (SSE) stream that delivers real-time
campaign updates. Connect once and receive events for every TTP execution
completion, entity discovery, and relation update. This is the preferred
alternative to polling `GET /api/execution-records` in a loop.

Each event is a JSON-encoded payload. The stream stays open until the client
disconnects or `ran emulate` exits.

An action completion uses the same command ID returned by
`POST /api/action/execute`:

```json
{
  "type": "ttp-executed",
  "data": {
    "id": "cmd-...",
    "cmdId": "cmd-...",
    "actionId": "get-pods",
    "targetId": "ns/default",
    "execSystemId": "ns/default/pod/entry-hall-abc12",
    "success": true,
    "partial": false,
    "failReason": "",
    "results": ["...", ""],
    "exitCode": 0
  }
}
```

The event also includes the grounded `ttp` and `args` objects. Use `success`,
`exitCode`, and `failReason` as the execution outcome. Fetching the execution
record remains useful for durable replay and joined parse-audit evidence.

WebSocket RPC is not currently implemented. A future WebSocket transport will
use a newly designed protocol rather than a compatibility wire format.
