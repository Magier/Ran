# Attack Flow interoperability

Run `bash scripts/attack-flow/check.sh` from the repository root with Rust, Python 3.9+, Node 24, npm, curl and shasum. The path-filtered Attack Flow workflow runs the same command.

The script generates synthetic HTTP responses in a temporary directory, verifies upstream archives, checks each bundle against the MITRE and OASIS schemas and parses it with python-stix2. It installs the locked dependencies of MITRE Builder 4.0.1 in a temporary checkout and runs the import regression there. Normal integration tests write no files.

The generic OASIS bundle schema requires a custom object to match exactly one of its domain and observable cores. Attack Flow objects match both. The validator registers MITRE's schema as a separate bundle item alternative, validates every object individually and enables custom objects in python-stix2. Generic-only consumers may reject the extension.
