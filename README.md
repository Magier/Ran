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

If an attacker got into one pod, what could they learn about your cluster? Which of their actions would you see in your logs?

Ran helps red and blue teams answer those questions together. You run a short sequence of actions against a Kubernetes cluster. Ran builds a graph from the results and records each attempt so you can compare it with your alerts.

<p align="center">
  <img src="./docs/ran-campaign.gif" alt="Ran’s campaign graph grows from one machine to a Kubernetes pod, its service account and two more pods in the same namespace." width="800"/><br/>
  <sub><a href="./docs/ui_example.png">View a static screenshot of a larger campaign</a></sub>
</p>

In the recording, the graph starts with a single machine. The pod, its service account and two other pods appear as Ran learns about them. Starting with a complete map of the cluster would skip the very steps you might want to detect.

## Quick start

Only use Ran on a cluster you own or have explicit permission to test. For a first run, use a disposable lab cluster.

1. Download the [latest release](https://github.com/magier/ran/releases/latest) for Linux, macOS or Windows and extract it. The binary includes the web UI and the built-in library of actions. [Installation options, including Docker](./docs/book/src/getting-started/installation.md).
2. Check that your active kubeconfig context points to the lab, then start Ran from the extracted directory:

   ```sh
   kubectl config current-context
   ./ran emulate
   ```

   On Windows, use `.\ran.exe emulate` instead. To use a different kubeconfig, pass `--kubeconfig /path/to/config` to `emulate`.
3. Open [http://127.0.0.1:8080](http://127.0.0.1:8080). A new campaign starts with Ran and the machine running it. Follow the [interactive campaign guide](./docs/book/src/campaign/running.md) to start exploring your lab.

## What to look for in your first campaign

The **graph** shows what you've learned so far. Select an entity to see which actions apply based on what Ran knows about it. The [armory](./docs/book/src/armory/overview.md) defines each action in YAML, including what it requires and how its results update the graph. You can also browse the library with `./ran armory`.

The **trail** shows how you got there, including failed attempts. In [Why I built Ran this way](https://magier.github.io/posts/why-i-built-ran-this-way/), a permissions check failed because `kubectl` was missing. The final graph shows the permissions. The trail also shows a failed check and a download before the successful one.

Use **Save Ran JSON** to export the trail and compare it with your cluster's audit logs and alerts. Did you see the failed attempt, the successful one, or both?

## Other ways to use Ran

- [Run a single technique](./docs/book/src/atomic/running.md) to test a specific detection.
- [Repeat a campaign with a YAML plan](./docs/book/src/campaign/running.md) to check whether a detection change worked.
- [Connect a trusted client via MCP](./docs/book/src/agents/api-mcp.md) to let an external agent choose actions. MCP clients can execute real actions. Keep the server private.

## Contributing

See the [developer notes](./docs/book/src/development/build.md) to build Ran locally, or browse the [documentation](./docs/book/src/SUMMARY.md). Bug reports and pull requests are welcome on [GitHub](https://github.com/magier/ran/issues).

[Apache 2.0 license](./LICENSE) · [Third-party credits](./THIRD_PARTY_NOTICES.md)
