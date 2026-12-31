<p align="center">
  <img src="./docs/Ran.svg" width="110" alt="Ran"/>
</p>

<h1 align="center">Ran</h1>

<p align="center">
  <strong>Adversary emulation for Kubernetes clusters</strong>
</p>

<p align="center">
  <a href="https://github.com/magier/ran/actions/workflows/build-rust.yaml"><img src="https://img.shields.io/github/actions/workflow/status/magier/ran/build-rust.yaml?label=build&logo=github" alt="Build Status"/></a>
  <a href="https://github.com/magier/ran/releases/latest"><img src="https://img.shields.io/github/v/release/magier/ran?logo=github" alt="Latest Release"/></a>
  <a href="https://github.com/magier/ran/pkgs/container/ran"><img src="https://img.shields.io/badge/container-ghcr.io-blue?logo=github" alt="Container Registry"/></a>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache%202.0-green" alt="Apache 2.0 License"/></a>
</p>

## What is Ran?

Ran is an educational **adversary emulation platform for Kubernetes**. It lets you
run individual techniques or combine them into multi-step campaigns to test
what your defenses can detect.

Ran builds a graph of the environment from the adversary’s perspective.
It records each action and its outcome so red and blue teams can compare
what happened in the cluster with what showed up in their logs and alerts.

<p align="center">
  <img src="./docs/ran-campaign.gif" alt="Ran's campaign graph and action timeline" width="100%"/>
</p>

## Why Ran?

I used to build attack graphs from a defender’s perspective. With a complete
view of the cluster, I could work out which paths were possible. What I
couldn’t tell was how an attacker would find one in the first place.

After initial access, defenders have an advantage: they know the environment
an attacker still has to explore. Every discovery step is a chance to spot
them, including the attempts that lead nowhere.

I built Ran for **micro-emulations**: short, repeatable sequences of actions
that adapt to what the adversary discovers. They let you test detection
across several related events without setting up a full red team engagement.

[Why I built Ran this way](https://magier.github.io/posts/why-i-built-ran-this-way/)

## Quick start

Only use Ran on clusters you own or have explicit permission to test.
Check that your active kubeconfig context points to the intended cluster.

Start Ran with the release binary or Docker, then open
**[http://127.0.0.1:8080](http://127.0.0.1:8080)**.

### Release binary

Download and extract the [latest release](https://github.com/magier/ran/releases/latest)
for Linux, macOS or Windows. The binary includes the web UI and the armory.
From the extracted directory, run:

```sh
./ran emulate
```

On Windows, use `.\ran.exe emulate` instead.

### Docker

To use your local kubeconfig from a container:

```sh
docker run --rm -it \
  -v "$HOME/.kube:/root/.kube:ro" \
  -p 127.0.0.1:8080:8080 \
  ghcr.io/magier/ran:latest emulate --host 0.0.0.0
```

## Key concepts

- **Campaign knowledge graph.** Ran tracks discovered entities, their
  relationships and known permissions. As results come in, Ran updates the
  graph and uses it to determine which actions apply to each target.
- **[Armory](./docs/book/src/armory/overview.md).** Ran’s library of reusable
  techniques. Each YAML definition describes when an action applies, how to
  execute it, its expected effects and its MITRE ATT&CK mapping.
- **[Campaign trail](./docs/book/src/campaign/trail.md).** A record of each
  attempt, including its target, output and status. Export the trail as JSON or
  MITRE Attack Flow to review a campaign alongside your security telemetry.

## Architecture

Ran separates **action selection** from **execution**. The operator decides
what to do next. Ran handles execution, interprets the results and maintains
the campaign state.

| Mode | How it works |
|---|---|
| Human operator | Select actions and targets interactively in the web UI. |
| [Predefined plan](./docs/book/src/campaign/running.md) | Repeat a campaign using a YAML runbook. |
| [External agent](./docs/book/src/agents/api-mcp.md) | Inspect campaign state and select actions through MCP. |

**Agentic offensive frameworks (AOFs)** can use Ran as their Kubernetes
execution layer. The AOF keeps its own planning loop and uses Ran’s MCP
interface to inspect the graph, select actions and review results.

I’m interested in how an automated planner could reason about an unfamiliar
cluster. The graph describes what’s known so far, and the armory describes
what each action requires and what it might change. My goal is to experiment
with different planning approaches on top of the same execution framework.
Ran works without an AI model.

## Contributing

New techniques, bug reports and documentation improvements are welcome.
See the [documentation](./docs/book/src/SUMMARY.md) and
[developer notes](./docs/book/src/development/build.md), or
[open an issue](https://github.com/magier/ran/issues).

## License

[Apache 2.0](./LICENSE) · [Third-party credits](./THIRD_PARTY_NOTICES.md)
