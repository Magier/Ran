//! Only emit known literals. Treat opaque shell syntax, input operands and
//! values following sensitive switches as data even if they look like verbs.
use std::collections::HashMap;

const MASK: &str = "[redacted]";

pub(super) fn command(line: &str) -> Option<String> {
    let mut words = Vec::new();
    for token in line.split_whitespace().take(256) {
        match token {
            // A secret may span whitespace, quotes or a header and its value.
            // Suppress the remaining input instead of trying to parse shell syntax.
            "--password" | "--token" | "-H" | "--header" | "-p" | "--secret" | "--key" | "cat"
            | "env" => {
                words.push(token);
                words.push(MASK);
                break;
            }
            "echo" | "printf" | "whoami" | "id" | "hostname" | "uname" | "date" | "pwd" | "ls"
            | "sh" | "bash" | "/bin/sh" | "/bin/bash" | "kubectl" | "get" | "list" | "describe"
            | "version" | "pods" | "services" | "namespaces" | "nodes" | "deployments" | "curl"
            | "wget" | "true" | "false" | "-a" | "-l" | "-c" | "-n" | "-o" | "-A"
            | "--namespace" | "--all-namespaces" | "--output" | "json" | "yaml" | "wide" | "--"
            | "|" | "&&" => words.push(token),
            _ => {
                words.push(MASK);
                break;
            }
        }
    }
    (!words.is_empty()).then(|| words.join(" "))
}

pub(super) fn arguments(args: &HashMap<String, String>) -> Vec<String> {
    let mut values: Vec<_> = args
        .iter()
        .filter_map(|(name, value)| match (name.as_str(), value.as_str()) {
            ("OUTPUT" | "FORMAT", "json" | "yaml" | "wide")
            | ("BACKGROUND" | "ALL_NAMESPACES", "true" | "false") => {
                Some(format!("{name}={value}"))
            }
            _ => None,
        })
        .collect();
    values.sort();
    values
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn restricts_commands_and_operands() {
        assert_eq!(command("   "), None);
        for (input, expected) in [
            ("kubectl get pods -o json", "kubectl get pods -o json"),
            ("echo --token=secret", "echo [redacted]"),
            ("curl -HAuthorization: secret", "curl [redacted]"),
            ("echo 'secret get'", "echo [redacted]"),
            (
                "echo https://user:secret@example.invalid",
                "echo [redacted]",
            ),
            (
                "echo -----BEGIN PRIVATE KEY-----\nsecret",
                "echo [redacted]",
            ),
            ("cat get yaml", "cat [redacted]"),
            ("env true", "env [redacted]"),
            ("unknown get", "[redacted]"),
            ("echo $SECRET", "echo [redacted]"),
        ] {
            assert_eq!(command(input).as_deref(), Some(expected), "{input}");
        }
        for option in [
            "--password",
            "--token",
            "-H",
            "--header",
            "-p",
            "--secret",
            "--key",
        ] {
            let line = format!("curl {option} get json");
            assert_eq!(command(&line).unwrap(), format!("curl {option} [redacted]"));
        }
    }

    #[test]
    fn emits_only_reviewed_argument_pairs() {
        let args = HashMap::from([
            ("NAMESPACE".into(), "hidden".into()),
            ("FORMAT".into(), "secret".into()),
            ("TOKEN".into(), "json".into()),
            ("OUTPUT".into(), "json".into()),
            ("BACKGROUND".into(), "false".into()),
        ]);
        assert_eq!(arguments(&args), ["BACKGROUND=false", "OUTPUT=json"]);
    }
}
