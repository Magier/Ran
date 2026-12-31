# Reading the Campaign Trail

Every execution contributes a step to the campaign flow. A step records the TTP summary, target, grounded command, status, success result, and output. The native view connects steps to the last successful or partially successful step.

The browser flow view presents the current trail. **Ran → Save → Execution history (JSON)** downloads the native timeline, including ongoing actions, raw commands and output. It may contain secrets. It cannot restore a session. The endpoint is

```http
GET /api/flow
```

The current payload has `steps` and `edges` arrays. It is Ran's native JSON contract, not a STIX bundle.

Use the trail to compare each action with telemetry in your logging or SIEM platform.

## Export a MITRE Attack Flow report

Choose **Ran → Save → MITRE Attack Flow** to download an Attack Flow 2.0 report in a STIX 2.1 JSON bundle. The filename uses the campaign name and UTC export time, for example `campaign_2026-08-15T09-10-11-123Z.af.json`. Both options retain real asset names and known namespaces.

| Save option | API profile | Details |
| --- | --- | --- |
| Default | `detection` | Execution IDs, sanitized command details and recorded dispatch routes |
| Omit commands, arguments and routes | `redacted-commands` | Per-report execution aliases and no command, argument or route details |

```http
GET /api/attack-flow?profile=detection
GET /api/attack-flow?profile=redacted-commands
```

Both profiles keep timestamps, TTP IDs and names, tactics and recorded procedure IDs. Review these fields before sharing, especially for custom Armories. Neither profile includes stdout, stderr, raw failure messages, reasoning or cleanup tasks. An empty result returns HTTP 204 with no file. An invalid profile or unknown parameter returns HTTP 400.

### Comparing exports

Ran derives UUIDs from the profile, the first eligible execution’s recorded ID and its start time. Even when the report shows aliases, Ran uses the original execution IDs internally. Inserting a record after the first can renumber aliases while preserving the existing action IDs. Changing the first execution can change all IDs. Campaigns with identical first execution IDs and start times share a namespace.

For STIX objects with version timestamps, `created` comes from the first record that introduced the object in campaign history. Ran uses the start time, falling back to completion time. The latest valid timestamp in the snapshot supplies `modified`. If no time is available, Ran uses the Unix epoch as a placeholder for required STIX timestamps and omits unknown execution times.

### Command details

An action's `command_ref` points to a STIX process with a sanitized `command_line`. Ran retains a limited vocabulary of common command words and flags, stops at the first unrecognized token or sensitive operand and masks the remainder with `[redacted]`, normalizes whitespace and considers at most 256 tokens. An unfamiliar command may be entirely redacted. The description includes selected argument values such as output format and boolean options. Compare the dispatch time with independent host telemetry to confirm what ran.

The first backend is represented as STIX infrastructure unless it also appears as an action target. In that case the same Attack Flow asset is reused throughout. Failed attempts may never have reached the destination. The default report includes internal identifiers and channel names.

### Interpreting the graph

- Follow the outgoing asset arrow to the target. For a service account permission check, the service account is the target. A distinct execution system points into the action with `execution-context-for`. A separate authentication identity appears in the description.
- In the detailed report, `dispatches-to` links show the recorded route into the execution system. Repeated hops on the same channel share a link. These links summarize channels across attempts.
- Historical IDs that Ran has merged resolve to one asset. Two pods with the same name in different namespaces remain separate. Both profiles show the short asset name and include the namespace alongside the kind in the description when known.
- Each completed dispatch has its own `attack-action`. Labels are `ran-success`, `ran-partial` and `ran-failed`. Preparation errors and queued cancellations are excluded. **Historical limitation.** Older failed runs without a dispatch flag are excluded because they cannot be distinguished from preparation errors. Older successes remain eligible.
- Read `ran-ttp` and `ran-procedure` together in `external_references`. The latter is omitted when unknown. `ran-execution` identifies the individual event. Ran uses a single Armory technique ID directly. For a parent and one matching sub-technique, Builder shows the more specific sub-technique. When multiple IDs are unrelated or siblings, Ran leaves the primary technique unset. Multiple IDs are preserved as `mitre-attack` external references.
- Ran links an earlier successful creation to a later action targeting the created asset when the recorded creator is unambiguous and finished before the later action started. This relies on stable asset IDs. Discovery, shared targets and chronological adjacency alone leave independent starts. Builder draws explicit STIX `next-in-timeline` relationships to connect these starts to the previous action in dispatch order. Equal start times retain record order. These links can include failed attempts or overlapping actions. Only `effect_refs` indicate dependencies.
- Use **Ran → Save → Plan** for reusable plans. Builder can import the report. Ran cannot replay it.
