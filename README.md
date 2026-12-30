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

Ran is an educational project for emulating multi-step attacks in Kubernetes. It maps what the adversary discovers and records each attempt so defenders can compare it with their logs and alerts.

<p align="center">
  <img src="./docs/ran-campaign.gif" alt="Ran's campaign graph and action timeline" width="100%"/>
</p>

## Why Ran?

I built Ran to explore how an adversary would discover an attack path without starting with a complete map of the cluster. Those discovery steps are opportunities for defenders to detect the attack.

Ran separates **choosing an action** from **executing it**. A human operator, a predefined plan or an external agent via MCP determines what happens next. Ran executes the action and updates the campaign graph. My longer-term goal is to explore how an automated planner could choose actions with incomplete knowledge of the cluster.

[Why I built Ran this way](https://magier.github.io/posts/why-i-built-ran-this-way/)

## Quick start

Download and extract the [latest release](https://github.com/magier/ran/releases/latest). Make sure your kubeconfig points to a cluster you have permission to test.

```sh
./ran emulate
```

Open [http://127.0.0.1:8080](http://127.0.0.1:8080).

[Documentation](./docs/book/src/SUMMARY.md) · [Docker](./docs/book/src/getting-started/installation.md#docker) · [Credits](./THIRD_PARTY_NOTICES.md)
