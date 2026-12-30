<p align="center">
  <img src="./docs/Ran.svg" width="110" alt="Ran"/>
</p>

<h1 align="center">Ran</h1>

<p align="center">
  <strong>Adversary emulation for Kubernetes clusters</strong><br/>
  <sub>Named after Rán - Norse goddess of the sea, whose net ensnares the unwary into the depths</sub>
</p>

<p align="center">
  <a href="https://github.com/magier/ran/actions/workflows/build-rust.yaml"><img src="https://img.shields.io/github/actions/workflow/status/magier/ran/build-rust.yaml?label=build&logo=github" alt="Build Status"/></a>
  <a href="https://github.com/magier/ran/releases/latest"><img src="https://img.shields.io/github/v/release/magier/ran?logo=github" alt="Latest Release"/></a>
  <a href="https://github.com/magier/ran/pkgs/container/ran"><img src="https://img.shields.io/badge/container-ghcr.io-blue?logo=github" alt="Container Registry"/></a>
  <img src="https://img.shields.io/badge/rust-1.93-CE422B?logo=rust" alt="Rust 1.93"/>
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-Apache%202.0-green" alt="Apache 2.0 License"/></a>
</p>

<p align="center">
  <img src="./docs/ran-campaign.gif" alt="Ran’s campaign graph grows from one machine to a Kubernetes pod, its service account and two more pods in the same namespace." width="800"/><br/>
  <sub><a href="./docs/ui_example.png">View a static screenshot of a larger campaign</a></sub>
</p>

---

## What is Ran?

Ran is an **adversary emulation platform for Kubernetes clusters**. It helps operators explore an environment from an adversary's perspective and execute controlled, multi-step campaigns using MITRE ATT&CK-mapped techniques.

- **Controlled action space** - actions are defined in an explicit armory of TTPs, with execution procedures, parameters, and preconditions. Operators choose which techniques to run against which targets.
- **Campaign knowledge graph** - discovered entities, relationships, access, and permissions form a structured model of what is known during a campaign. Action results update that model and inform subsequent choices.
- **Traceable execution** - a campaign trail records executed actions and their results for review, reporting, and replay.

Ran separates action selection from execution. This also makes it a natural foundation for an **Autonomous Offensive Framework (AOF)**: an external harness can drive it through MCP, or a planner could be added within Ran. Autonomous decision-making is an extension, not a requirement for using the platform.

Ran covers the full MITRE ATT&CK tactic spectrum for Kubernetes: from *Initial Access* and *Discovery* through *Privilege Escalation*, *Lateral Movement*, and *Impact*.

### Why Ran?

A common security cliché:
> *an attacker only has to be right once, but a defender has to be right every time*

This holds for Initial Access - but the dynamic flips afterwards. Post-IA, defenders have full environmental visibility while the attacker must explore. This is a major defensive advantage that purely atomic, single-event detections fail to leverage.

Ran encourages **micro-emulation**: multi-step sequences where a simulated adversary discovers and adapts to your environment, surfacing detection gaps that atomic tests miss entirely.

### For defenders

- View your cluster through an adversary's lens to find gaps in visibility and detection coverage
- Record and replay attacker step sequences to validate detection logic
- Export campaign trails as Ran JSON for reporting, analysis, and replay

---

## Installation

### Download a release binary (recommended)

Pre-built binaries for Linux, macOS (Intel & Apple Silicon), and Windows are available on the [Releases page](https://github.com/magier/ran/releases/latest).

```sh
# macOS (Apple Silicon)
curl -sL https://github.com/magier/ran/releases/latest/download/ran-darwin-arm64.tar.gz | tar xz
chmod +x ran && sudo mv ran /usr/local/bin/

# macOS (Intel)
curl -sL https://github.com/magier/ran/releases/latest/download/ran-darwin-amd64.tar.gz | tar xz
chmod +x ran && sudo mv ran /usr/local/bin/

# Linux (amd64)
curl -sL https://github.com/magier/ran/releases/latest/download/ran-linux-amd64.tar.gz | tar xz
chmod +x ran && sudo mv ran /usr/local/bin/
```

Verify:
```sh
ran --help
```

### Docker

```sh
docker pull ghcr.io/magier/ran:latest
```

Run against your local kubeconfig:
```sh
docker run --rm -it \
  -v ~/.kube:/root/.kube:ro \
  -p 8080:8080 \
  ghcr.io/magier/ran:latest emulate --host 0.0.0.0 --port 8080
```

Then open `http://localhost:8080` in your browser.

### Build from source

**Prerequisites:** Rust 1.93+, Node.js 24+, pnpm

```sh
git clone https://github.com/magier/ran.git
cd ran
make build
./target/release/ran --help
```

Developers building the target-side Ranplant binary can follow the
[local Ranplant build instructions](./crates/ranplant/README.md#local-development-and-linux-builds),
including static Linux cross-compilation from macOS.

---

## Quick Start

Ran reads your local `~/.kube/config` to discover and target cluster resources. Ensure your kubeconfig is configured and points at the cluster you want to emulate against.

> [!IMPORTANT]
> Only run Ran against clusters you own or have explicit written permission to test.

### Interactive emulation mode

Start the Ran server and open the web UI to run TTPs interactively:

```sh
ran emulate
# 🚀 Server started on :8080
```

Open `http://localhost:8080` to explore and execute techniques from the armory.

**Key flags:**

| Flag | Default | Description |
|---|---|---|
| `--host` | `127.0.0.1` | IP address to listen on (`0.0.0.0` for all IPv4 interfaces) |
| `--port, -p` | `8080` | Port to listen on |
| `--kubeconfig` | active context | Path to a kubeconfig |
| `--armory` | built-in | Path to a custom armory directory |
| `--config` | `ran.yaml` | Path to a custom config file |
| `--plan` | - | Execute a YAML campaign plan on startup |
| `--cleanup` | `false` | Automatically clean up after a launch-time plan |

### Connect an external agent through MCP

With `ran emulate` running, point a Streamable HTTP MCP client at:

```text
http://127.0.0.1:8080/mcp
```

The MCP tools let an agent inspect the knowledge graph and campaign state, find applicable TTPs, execute actions, wait for results, and check access or RBAC goals. See the [MCP tool inventory](./crates/api/src/mcp.rs) for the available tools.

The connected agent controls its own planning loop. MCP access includes real action execution against the configured targets, so only connect trusted clients and keep campaigns within your authorized scope.

For shared attribution, create a server-managed participant profile in the UI or REST API, then configure the MCP client with its profile ID. Profiles are not authentication. See [participant setup and limitations](./docs/book/src/agents/api-mcp.md#participant-profiles-and-attribution).

### Atomic testing (single TTP)

Run a single TTP directly from the command line without the UI:

```sh
# List all available TTPs in the armory
ran armory

# Execute a specific TTP by ID
ran trigger <ttp-id> --target ns/<namespace>/pod/<name>

# Example: list pods from within a compromised pod
ran trigger get-pods --target ns/default/pod/my-pod
```

### Configuration

Ran looks for `ran.yaml` in the current working directory. Copy the example to get started:

```sh
cp ran.yaml.example ran.yaml
```

```yaml
namespaces:
  # Blacklist mode: hide noisy system namespaces from the Pod picker and graph
  excluded:
    - kube-system
    - kube-public
    - kube-node-lease

  # Whitelist mode: show only specific namespaces (takes precedence over excluded)
  # included:
  #   - default
  #   - production
```

---

## Architecture

Ran is built around two major components:

| Component | Responsibility |
|---|---|
| **Actuator** | Executes TTPs against the cluster, tracks results, and builds the audit trail |
| **Planner / Reasoner** | Selects actions and their order, currently through a human operator or predefined plan; external agents can use MCP |

### Campaign knowledge graph

The knowledge graph represents the campaign's discovered environment, rather than assuming complete knowledge of the cluster. It connects entities and their relationships with known access and permissions. Ran uses this state to assess technique applicability and ground actions in concrete targets.

This is a symbolic representation that supports explicit reasoning about the campaign: what is known, which actions are applicable, and what changed after execution. It provides a basis for symbolic planning without requiring an autonomous reasoner or an LLM.

### Armory

The armory is Ran's library of executable TTPs. Each TTP is a YAML file describing the technique, its MITRE mapping, required preconditions (RBAC, access level), and one or more execution procedures.

### KubeTier RBAC assessments

Ran uses an offline metadata snapshot of [KubeTier](https://kubetier.com/) to
classify discovered Kubernetes permissions from T0 to T3. The UI links every
assessment back to KubeTier and to the relevant Kubernetes documentation. Ran
does not contact KubeTier at runtime.

To show descriptions and escalation paths inline without redistributing that
content, generate a private full catalog and reference it from `ran.yaml`:

```sh
cargo run -p kubetier --bin update_catalog -- --full --output kubetier.full.json
```

```yaml
kubetier:
  catalog: ./kubetier.full.json
```

Ran also maintains a small reviewed registry for product-specific permission
assessments, including custom resources. These local assessments take
precedence over KubeTier and are labelled as a Ran assessment in the UI.

The public snapshot can be refreshed without `--full` using
`crates/kubetier/data/catalog.json` as the output. See
[THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for attribution and content
boundaries, and [docs/kubetier_ref.md](docs/kubetier_ref.md) for the KubeTier
escalation paths already implemented by Ran.

```yaml
id: get-pods
name: Get Pods
tactic: Discovery
techniques: ["Container and Resource Discovery", T1613]
preconditions:
  rbac:
    - verb: list
      resource: pods
parameters:
  K8S_AUTH:
    type: K8sAuth
    description: the Kubernetes identity selected by Authenticate As
procedures:
  - key: kubectl
    command: kubectl ${K8S_AUTH} get pods -n=${NS}
  - key: k8s-request
    k8s_request:
      authentication: ${K8S_AUTH}
      api_server: ${API_SERVER}
      api: /api/v1
      resource: pods
      namespace: ${NS}
```

TTPs are organized by MITRE tactic:

```
armory/TTPs/
├── CommandAndControl/
├── CredentialAccess/
├── Defense Evasion/
├── Discovery/
├── Execution/
├── Impact/
├── InitialAccess/
├── Lateral Movement/
├── Persistence/
├── Privilege Escalation/
└── Resource Development/
```

### Rename an entity on the graph

Select an entity and press **F2** to edit its display name. The display name
belongs to the current campaign. The entity's resource name, ID, relations,
and action targets stay unchanged. Graph search accepts either name.

### Planner approaches

Action selection is separate from execution. Human operation and predefined plans are available today; autonomous planning can be supplied by an external harness or developed within Ran:

| Mode | Status | Description |
|---|---|---|
| **Human operator** | ✅ Available | Manually select and invoke individual TTPs |
| **Imperative plan** | ✅ Available | Follow a predefined YAML campaign runbook |
| **External agent via MCP** | ✅ Interface available | An external agent reads state, selects actions, and evaluates results through Ran's tools |
| **Utility-based ranking** | ✅ Available | Score applicable actions to support selection; ranking alone is not an autonomous planner |
| **Goal-driven planning** | 🗺️ Planned | Behavior Trees, HTN, GOAP |
| **Research directions** | 🔭 Future | Reinforcement learning, Active Inference |

*Planning approaches are inspired by [📖 Artificial Intelligence: A Modern Approach](https://aima.cs.berkeley.edu/) and motivated by MITRE's [📄 Automated Adversary Emulation: A Case for Planning and Acting with Unknowns](https://www.mitre.org/sites/default/files/2021-11/prs-18-0944-1-automated-adversary-emulation-planning-acting.pdf).*

---

## Roadmap

See [Milestones.md](./Milestones.md) for the full roadmap. Key upcoming work:

- [ ] Cleanup logic for every TTP
- [ ] MITRE Attack Flow/STIX import and export
- [ ] Sliver RPC integration
- [ ] WebSocket RPC with a purpose-built protocol
- [ ] Derive observables from TTP execution
- [ ] [D3FEND](https://d3fend.mitre.org/) mapping
- [ ] Autonomous emulation via Behavior Trees

---

## Similar Projects

| Tool | Focus |
|---|---|
| [Caldera](https://github.com/mitre/caldera) | General adversary emulation platform |
| [Peirates](https://github.com/inguardians/peirates) | Kubernetes penetration testing |
| [Kubesploit](https://github.com/cyberark/kubesploit) | Kubernetes post-exploitation |
| [kube-hunter](https://github.com/aquasecurity/kube-hunter) | Kubernetes weakness discovery |
| [Leonidas](https://github.com/WithSecureLabs/leonidas) | AWS/K8s attack simulation |
| [IceKube](https://github.com/WithSecureLabs/IceKube) | Kubernetes attack path analysis |
| [Stratus Red Team](https://stratus-red-team.cloud) | Cloud-native attack techniques |
| [CDK](https://github.com/cdk-team/CDK/) | Container/K8s penetration toolkit |
| [kdigger](https://github.com/quarkslab/kdigger) | In-cluster context discovery |
| [red-kube](https://github.com/lightspin-tech/red-kube) | Kubernetes red team scripts |
| [MKAT](https://github.com/DataDog/managed-kubernetes-auditing-toolkit/) | Managed Kubernetes auditing |

For a detailed feature comparison see [docs/tool_comparison.md](docs/tool_comparison.md).

---

## References

- [MITRE ATT&CK for Containers](https://attack.mitre.org/matrices/enterprise/containers/)
- [MITRE - Automated Adversary Emulation: A Case for Planning and Acting with Unknowns](https://www.mitre.org/sites/default/files/2021-11/prs-18-0944-1-automated-adversary-emulation-planning-acting.pdf)
- [Raesene's Kubernetes Security Lab](https://github.com/raesene/kube_security_lab)
- [BishopFox - BadPods: Kubernetes Pod Privilege Escalation](https://bishopfox.com/blog/kubernetes-pod-privilege-escalation)
- [D3FEND](https://d3fend.mitre.org)

---

## Contributing

Contributions are welcome - especially new TTPs in the armory, bug reports, and documentation improvements. Please open an issue or pull request on [GitHub](https://github.com/magier/ran).

## License

Ran is released under the [Apache 2.0 License](LICENSE).

> [!CAUTION]
> This tool is intended for **educational and authorized demonstration purposes only**. Any other usage is not endorsed by the authors.
