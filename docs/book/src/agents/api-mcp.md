# Using Ran via API and MCP

Ran exposes its campaign state and invocation surface via a REST API and a Model
Context Protocol (MCP) server. This lets agents drive emulation sessions
programmatically without the web UI.

## Participant attribution

Participant labels distinguish human operators from agents. They are **caller-supplied
attribution, not authentication**. Ran does not verify ownership of an ID. Anyone
who can reach the service can reuse another participant's label. Keep the service
inside a trusted local environment or behind your own access controls. Labels do
not grant or restrict permissions.

REST and MCP HTTP clients may send both headers on every request:

```sh
curl http://localhost:8080/api/campaign-state \
  -H 'X-Ran-Participant-Id: analyst-alice' \
  -H 'X-Ran-Participant-Kind: human'
```

Use `agent` for an agent. IDs are case-sensitive, 1 to 128 ASCII letters,
digits, or `._:@-`. Supply both headers or neither. Invalid, incomplete,
or repeated headers return HTTP 400 before dispatch. Without headers the
request is unidentified; legacy single-operator requests still work.
Choose a stable ID and reuse it across interfaces when representing the same
participant. This is a label, so do not put secrets in it.

Configure MCP transports to send these same HTTP headers to `/mcp` on **every
request**, including calls after initialization. MCP session IDs remain transport
identifiers, not participant IDs. Reconnecting with the same headers preserves
the label; omitting headers on an existing session is unidentified, not a remembered label.
No registration or session-wide identity mutation is required.

The web UI generates a `human-<UUID>` label, displays it in the Ran menu, and
sends it on REST requests. It stores the ID in browser local storage, shared by tabs on the same origin and
browser profile. Different profiles or origins get different IDs. Clearing
storage changes the ID on the next page load. When storage is blocked the label
lasts only for the page lifetime. This identifies a browser profile, not a
verified person. The browser's read-only EventSource connection does not send
participant headers; no presence or connected-participant roster is tracked.

Kubernetes `auth_identity_id` / `authIdentityId` still selects credentials used
by an action. It is independent of the participant label and is not inferred
from it. Authorization headers are not interpreted as participant identity.

Participant labels travel with dispatched actions and are retained in execution
records, including preparation failures. Actions started by a submitted or loaded
plan inherit the participant label from the request that started the plan;
startup plans and CLI actions without a participant remain unidentified. REST
execution records and attack flow, MCP action history and results, and existing action SSE events expose the optional
`participant` object (`id`, `kind`). Old records and requests without headers have
no participant label. There is no public identity-inspection endpoint or tool.

The operation timeline stays unchanged while only one identified participant has
acted. Once two distinct participant IDs have initiated actions, it shows a join
entry at each participant's first action and an "Initiated by" field in action
drawers, including earlier actions. Unidentified actions do not count as another
participant. In a multi-participant campaign their drawers show "Unknown
participant". Reusing the same ID does not create another participant, even if
the kind changes. Attribution stays visible for the rest of that campaign.

"Joined" means first action, not connection or presence. Read requests do not
count. Startup knowledge and cleanup do not create join entries. Join entries
are derived from action history, not a separate participant registry, and are
rebuilt on reload. Reset clears this history along with the campaign. There
are no leave events or online-status indicators.

MCP clients query campaign state and poll `wait_for_result`; there are no new
participant or campaign-change notifications. Existing action events carry
attribution for connected web clients. Independent-client attribution tests do
not establish correctness for every concurrent action or semantic conflict.
Task claims, conflict resolution, and duplicate suppression are not implemented.

### Try shared attribution locally

1. Open Ran's UI and execute one available benign action. The timeline should
   show no participant-join entries or participant fields in action drawers yet.
2. From an MCP client, configure a different ID with kind `agent`, or send a
   REST action request with both headers. Choose an action and target from the
   current campaign, not an arbitrary command:

   ```sh
   curl -X POST http://localhost:8080/api/action/execute \
     -H 'Content-Type: application/json' \
     -H 'X-Ran-Participant-Id: agent-test' \
     -H 'X-Ran-Participant-Kind: agent' \
     -d '{"actionId":"<available-ttp-id>","targetId":"<known-entity-id>"}'
   ```

3. The connected UI should now show join entries for both IDs. Open each action
   drawer to see its initiator. There should be no repeated participant badges
   on action rows. Reload and check that the join entries remain without
   duplication. A third action from the same ID should not add another join.
4. Inspect `/api/execution-records` to verify the stored `participant` values.
   From MCP, inspect `get_attack_flow` or `wait_for_result` for the action's
   command ID. A read request alone should never add a join entry.

All existing shared mutations remain accessible to callers who can reach Ran.
In particular, **campaign reset can interrupt other clients' work**. Participant
labels do not make reset safe or authorized. This is not a production
multi-user security boundary.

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
