//! What the card says about a resource, from what the output says and from what the cluster
//! answers.
//!
//! Only fields listed here are taken out of an answer. Values of environment variables and the
//! contents of config maps are in there as well, and are never shown. Secrets are not asked for at
//! all, see [`live`](super::live).

use serde_json::Value;

/// Most characters of a value.
const MAX_CHARS: usize = 160;

/// Most containers, conditions and the like.
const MAX_ROWS: usize = 6;

/// Most events.
const MAX_EVENTS: usize = 3;

pub type Rows = Vec<(&'static str, String)>;

/// What the cluster says about a resource.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Facts {
    /// Its kind as it is written in manifests.
    pub api_kind: Option<String>,
    /// What `kubectl get` would print in these columns.
    pub status: Option<String>,
    pub ready: Option<String>,
    pub rows: Rows,
}

fn text<'a>(value: &'a Value, path: &str) -> Option<&'a str> {
    value.pointer(path)?.as_str().filter(|text| !text.is_empty())
}

fn number(value: &Value, path: &str) -> u64 {
    value.pointer(path).and_then(Value::as_u64).unwrap_or_default()
}

fn list<'a>(value: &'a Value, path: &str) -> &'a [Value] {
    value.pointer(path).and_then(Value::as_array).map_or(&[], Vec::as_slice)
}

/// Text that shows as what it is, on one line.
fn printable(text: &str) -> String {
    let mut shown: String = text
        .chars()
        .take(MAX_CHARS)
        .map(|c| match c {
            '\n' | '\t' => ' ',
            c if super::super::is_deceptive(c) => '\u{fffd}',
            c => c,
        })
        .collect();
    if text.chars().nth(MAX_CHARS).is_some() {
        shown.push('…');
    }
    shown
}

/// Seconds since 1970 of a time like `2026-01-02T03:04:05Z`.
fn seconds(time: &str) -> Option<i64> {
    let part = |from: usize, to: usize| time.get(from..to)?.parse::<i64>().ok();
    let (year, month, day) = (part(0, 4)?, part(5, 7)?, part(8, 10)?);
    let (hour, minute, second) = (part(11, 13)?, part(14, 16)?, part(17, 19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    // Years that start in March end with the leap day.
    let (year, month) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = 365 * year + year.div_euclid(4) - year.div_euclid(100)
        + year.div_euclid(400)
        + (153 * month + 2) / 5
        + day
        - 1
        - 719_468;
    Some(days * 86400 + hour * 3600 + minute * 60 + second)
}

/// How long ago something was, in the largest unit like `kubectl` has it.
fn age(time: Option<&str>, now: i64) -> Option<String> {
    let seconds = (now - seconds(time?)?).max(0);
    Some(match seconds {
        0..120 => format!("{seconds}s"),
        120..7200 => format!("{}m", seconds / 60),
        7200..172_800 => format!("{}h", seconds / 3600),
        _ => format!("{}d", seconds / 86400),
    })
}

/// Read the answer to `get -o json` for one resource. `now` is in seconds since 1970.
pub fn read(kind: &str, json: &Value, now: i64) -> Facts {
    let mut facts = Facts { api_kind: text(json, "/kind").map(str::to_owned), ..Facts::default() };
    match kind {
        "pod" => pod(json, now, &mut facts),
        "deployment" | "statefulset" | "daemonset" | "replicaset" => workload(json, &mut facts),
        "node" => node(json, &mut facts),
        "service" => service(json, &mut facts),
        _ => {
            facts.status = text(json, "/status/phase").map(str::to_owned);
            push(&mut facts.rows, "status", facts.status.clone());
            conditions(json, |_, _| true, &mut facts.rows);
            push(&mut facts.rows, "labels", pairs(json, "/metadata/labels"));
        },
    }
    let owner = list(json, "/metadata/ownerReferences").first();
    let owner = owner.and_then(|owner| Some((text(owner, "/kind")?, text(owner, "/name")?)));
    push(&mut facts.rows, "owner", owner.map(|(kind, name)| format!("{kind}/{name}")));
    push(&mut facts.rows, "age", age(text(json, "/metadata/creationTimestamp"), now));
    facts
}

fn push(rows: &mut Rows, label: &'static str, value: Option<String>) {
    rows.extend(value.filter(|value| !value.is_empty()).map(|value| (label, printable(&value))));
}

/// A few pairs of an object, like labels.
fn pairs(json: &Value, path: &str) -> Option<String> {
    let pairs = json.pointer(path)?.as_object()?;
    let mut shown: Vec<_> = pairs
        .iter()
        .filter_map(|(key, value)| Some(format!("{key}={}", value.as_str()?)))
        .take(3)
        .collect();
    if pairs.len() > shown.len() {
        shown.push("…".into());
    }
    Some(shown.join(", "))
}

/// Conditions, those that are worth it.
fn conditions(json: &Value, is_wanted: impl Fn(&str, &str) -> bool, rows: &mut Rows) {
    let conditions = list(json, "/status/conditions").iter().filter_map(|condition| {
        let (kind, status) = (text(condition, "/type")?, text(condition, "/status")?);
        let reason = text(condition, "/reason").map(|reason| format!(" · {reason}"));
        is_wanted(kind, status).then(|| format!("{kind}: {status}{}", reason.unwrap_or_default()))
    });
    for condition in conditions.take(MAX_ROWS) {
        push(rows, "condition", Some(condition));
    }
}

fn images(json: &Value, path: &str, rows: &mut Rows) {
    for container in list(json, path).iter().take(MAX_ROWS) {
        push(rows, "image", text(container, "/image").map(Into::into));
    }
}

/// How a container ended, in the way `kubectl` puts it into the status.
fn ended(state: &Value) -> String {
    match (text(state, "/reason"), number(state, "/signal")) {
        (Some(reason), _) => reason.into(),
        (None, 0) => format!("ExitCode:{}", number(state, "/exitCode")),
        (None, signal) => format!("Signal:{signal}"),
    }
}

/// What `kubectl get pods` prints as the status.
fn pod_status(json: &Value) -> String {
    let phase = text(json, "/status/phase").unwrap_or("Unknown");
    let mut status = text(json, "/status/reason").unwrap_or(phase).to_owned();

    let init = list(json, "/status/initContainerStatuses");
    let count = list(json, "/spec/initContainers").len();
    let waiting = init.iter().enumerate().find_map(|(index, container)| {
        // These keep running beside the others.
        if container.pointer("/started").and_then(Value::as_bool) == Some(true) {
            return None;
        }
        if let Some(state) = container.pointer("/state/terminated") {
            return (number(state, "/exitCode") != 0).then(|| format!("Init:{}", ended(state)));
        }
        let reason = text(container, "/state/waiting/reason");
        let reason = reason.filter(|reason| *reason != "PodInitializing");
        Some(reason.map_or(format!("Init:{index}/{count}"), |reason| format!("Init:{reason}")))
    });
    if let Some(waiting) = waiting {
        status = waiting;
    } else {
        let mut is_running = false;
        for container in list(json, "/status/containerStatuses").iter().rev() {
            if let Some(reason) = text(container, "/state/waiting/reason") {
                status = reason.into();
            } else if let Some(state) = container.pointer("/state/terminated") {
                status = ended(state);
            } else if container.pointer("/state/running").is_some() && is_ready(container) {
                is_running = true;
            }
        }
        if status == "Completed" && is_running {
            let conditions = list(json, "/status/conditions").iter();
            let mut ready =
                conditions.filter(|condition| text(condition, "/type") == Some("Ready"));
            let is_ready = ready.any(|ready| text(ready, "/status") == Some("True"));
            status = if is_ready { "Running" } else { "NotReady" }.into();
        }
    }

    if text(json, "/metadata/deletionTimestamp").is_some() {
        let is_lost = text(json, "/status/reason") == Some("NodeLost");
        return if is_lost { "Unknown" } else { "Terminating" }.into();
    }
    status
}

fn is_ready(container: &Value) -> bool {
    container.pointer("/ready").and_then(Value::as_bool) == Some(true)
}

fn pod(json: &Value, now: i64, facts: &mut Facts) {
    let containers = list(json, "/status/containerStatuses");
    let ready = containers.iter().filter(|container| is_ready(container)).count();
    let status = pod_status(json);
    facts.ready = Some(format!("{ready}/{}", list(json, "/spec/containers").len()));
    facts.rows.push(("status", printable(&status)));
    facts.status = Some(status);
    push(&mut facts.rows, "message", text(json, "/status/message").map(Into::into));
    push(&mut facts.rows, "node", text(json, "/spec/nodeName").map(Into::into));
    push(&mut facts.rows, "ip", text(json, "/status/podIP").map(Into::into));

    for spec in list(json, "/spec/containers").iter().take(MAX_ROWS) {
        let name = text(spec, "/name").unwrap_or_default();
        let image = text(spec, "/image").unwrap_or_default();
        let container = containers.iter().find(|other| text(other, "/name") == Some(name));
        let mut shown = format!("{name} · {image}");
        if let Some(container) = container {
            shown += if is_ready(container) { " · ready" } else { " · not ready" };
            match number(container, "/restartCount") {
                0 => (),
                1 => shown += " · 1 restart",
                restarts => shown += &format!(" · {restarts} restarts"),
            }
        }
        push(&mut facts.rows, "container", Some(shown));
        let last = container.and_then(|container| container.pointer("/lastState/terminated"));
        push(
            &mut facts.rows,
            "last exit",
            last.map(|last| {
                let code = number(last, "/exitCode");
                let when = age(text(last, "/finishedAt"), now).map(|age| format!(" · {age} ago"));
                let reason = text(last, "/reason").unwrap_or("ended");
                format!("{reason} · code {code}{}", when.unwrap_or_default())
            }),
        );
    }
}

fn workload(json: &Value, facts: &mut Facts) {
    let is_daemon = json.pointer("/status/desiredNumberScheduled").is_some();
    let (desired, ready, updated) = if is_daemon {
        ("/status/desiredNumberScheduled", "/status/numberReady", "/status/updatedNumberScheduled")
    } else {
        ("/spec/replicas", "/status/readyReplicas", "/status/updatedReplicas")
    };
    let (desired, ready) = (number(json, desired), number(json, ready));
    let has_updates = text(json, "/kind") != Some("ReplicaSet");
    let updated = has_updates.then(|| format!(" · {} up to date", number(json, updated)));
    facts.ready = Some(format!("{ready}/{desired}"));
    let replicas = format!("{ready} of {desired} ready{}", updated.unwrap_or_default());
    push(&mut facts.rows, "replicas", Some(replicas));
    let strategy = text(json, "/spec/strategy/type").or(text(json, "/spec/updateStrategy/type"));
    push(&mut facts.rows, "strategy", strategy.map(Into::into));
    images(json, "/spec/template/spec/containers", &mut facts.rows);
    // This one is good if it is not there.
    conditions(
        json,
        |kind, status| (status != "True") != (kind == "ReplicaFailure"),
        &mut facts.rows,
    );
}

fn node(json: &Value, facts: &mut Facts) {
    let all = list(json, "/status/conditions");
    let ready = all.iter().find(|condition| text(condition, "/type") == Some("Ready"));
    let is_ready = ready.and_then(|ready| text(ready, "/status")) == Some("True");
    let is_cordoned = json.pointer("/spec/unschedulable").and_then(Value::as_bool) == Some(true);
    let mut status = if is_ready { "Ready" } else { "NotReady" }.to_owned();
    if is_cordoned {
        status += ",SchedulingDisabled";
    }
    push(&mut facts.rows, "status", Some(status.clone()));
    facts.status = Some(status);
    // All others are about something that is wrong.
    conditions(json, |kind, status| (status == "True") != (kind == "Ready"), &mut facts.rows);

    let labels = json.pointer("/metadata/labels").and_then(Value::as_object);
    let roles = labels.into_iter().flat_map(|labels| labels.keys());
    let roles: Vec<_> =
        roles.filter_map(|label| label.strip_prefix("node-role.kubernetes.io/")).collect();
    push(&mut facts.rows, "roles", Some(roles.join(", ")));
    push(&mut facts.rows, "version", text(json, "/status/nodeInfo/kubeletVersion").map(Into::into));
    let capacity: Vec<_> = [("cpu", "cpu"), ("memory", "memory"), ("pods", "pods")]
        .into_iter()
        .filter_map(|(key, name)| {
            Some(format!("{} {name}", text(json, &format!("/status/capacity/{key}"))?))
        })
        .collect();
    push(&mut facts.rows, "capacity", Some(capacity.join(" · ")));
    for taint in list(json, "/spec/taints").iter().take(MAX_ROWS) {
        let (key, effect) = (text(taint, "/key"), text(taint, "/effect"));
        let taint = key.map(|key| format!("{key}:{}", effect.unwrap_or_default()));
        push(&mut facts.rows, "taint", taint);
    }
}

fn service(json: &Value, facts: &mut Facts) {
    push(&mut facts.rows, "type", text(json, "/spec/type").map(Into::into));
    push(&mut facts.rows, "cluster ip", text(json, "/spec/clusterIP").map(Into::into));
    let ports = list(json, "/spec/ports").iter().take(MAX_ROWS).map(|port| {
        let target = port.pointer("/targetPort").map(|target| match target.as_str() {
            Some(name) => format!(" → {name}"),
            None => format!(" → {target}"),
        });
        let protocol = text(port, "/protocol").unwrap_or("TCP");
        format!("{}/{protocol}{}", number(port, "/port"), target.unwrap_or_default())
    });
    push(&mut facts.rows, "ports", Some(ports.collect::<Vec<_>>().join(", ")));
    push(&mut facts.rows, "selector", pairs(json, "/spec/selector"));
}

/// Read the answer to `get events -o json`: the last few ones, the latest first.
pub fn read_events(json: &Value, now: i64) -> Rows {
    let time = |event: &Value| {
        let paths = ["/series/lastObservedTime", "/lastTimestamp", "/eventTime", "/firstTimestamp"];
        paths.iter().find_map(|path| text(event, path)).map(str::to_owned)
    };
    let mut events: Vec<_> = list(json, "/items")
        .iter()
        .map(|event| (time(event).as_deref().and_then(seconds), event))
        .collect();
    events.sort_by_key(|(seconds, _)| std::cmp::Reverse(*seconds));
    let mut rows = Rows::new();
    for (_, event) in events.into_iter().take(MAX_EVENTS) {
        let when = age(time(event).as_deref(), now).map(|age| format!("{age} ago · "));
        let warning = if text(event, "/type") == Some("Warning") { "Warning " } else { "" };
        let reason = text(event, "/reason").unwrap_or_default();
        let message = text(event, "/message").unwrap_or_default();
        let event = format!("{}{warning}{reason}: {message}", when.unwrap_or_default());
        push(&mut rows, "event", Some(event));
    }
    rows
}

/// What the output says, for as long as nothing else is known.
pub fn printed(row: &[(String, String)]) -> Rows {
    const LABELS: &[(&str, &str)] = &[
        ("STATUS", "status"),
        ("TYPE", "type"),
        ("READY", "ready"),
        ("RESTARTS", "restarts"),
        ("NODE", "node"),
        ("IP", "ip"),
        ("CLUSTER-IP", "cluster ip"),
        ("PORT(S)", "ports"),
        ("ROLES", "roles"),
        ("VERSION", "version"),
        ("AGE", "age"),
    ];
    let labels = LABELS.iter().filter_map(|(column, label)| {
        let (_, value) = row.iter().find(|(name, _)| name == column)?;
        (value != "<none>").then(|| (*label, printable(value)))
    });
    labels.collect()
}

/// How the cluster disagrees with what was printed.
pub fn difference(row: &[(String, String)], facts: &Facts) -> Option<String> {
    let differs = |column: &str, now: &Option<String>| {
        let (_, printed) = row.iter().find(|(name, _)| name == column)?;
        let now = now.as_ref().filter(|now| *now != printed)?;
        // Ready ones of other kinds are counted in several columns.
        let is_comparable = column != "READY" || printed.contains('/');
        is_comparable.then(|| (printable(now), printable(printed)))
    };
    if let Some((now, printed)) = differs("STATUS", &facts.status) {
        return Some(format!("now: {now} — the row says {printed}"));
    }
    let (now, printed) = differs("READY", &facts.ready)?;
    Some(format!("now: {now} ready — the row says {printed}"))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    const NOW: i64 = 1_767_323_045;

    fn row(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(a, b)| (a.to_string(), b.to_string())).collect()
    }

    fn value<'a>(facts: &'a Facts, label: &str) -> Vec<&'a str> {
        facts.rows.iter().filter(|(l, _)| *l == label).map(|(_, value)| value.as_str()).collect()
    }

    #[test]
    fn times() {
        assert_eq!(seconds("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(seconds("2026-01-02T03:04:05Z"), Some(NOW));
        assert_eq!(seconds("2024-02-29T00:00:00.123456Z"), Some(1_709_164_800));
        assert_eq!([seconds(""), seconds("soon"), seconds("2024-13-01T00:00:00Z")], [None; 3]);
        assert_eq!(age(Some("2026-01-02T03:03:05Z"), NOW).as_deref(), Some("60s"));
        assert_eq!(age(Some("2025-12-30T03:04:05Z"), NOW).as_deref(), Some("3d"));
    }

    fn crashing() -> Value {
        json!({
            "kind": "Pod",
            "metadata": {
                "name": "web-8c2a",
                "creationTimestamp": "2025-12-30T03:04:05Z",
                "ownerReferences": [{"kind": "ReplicaSet", "name": "web-8c"}],
            },
            "spec": {
                "nodeName": "node-a",
                "containers": [{
                    "name": "web",
                    "image": "web:1",
                    "env": [{"name": "PASSWORD", "value": "hunter2"}],
                }],
            },
            "status": {
                "phase": "Running",
                "podIP": "10.1.0.8",
                "containerStatuses": [{
                    "name": "web",
                    "ready": false,
                    "restartCount": 12,
                    "state": {"waiting": {"reason": "CrashLoopBackOff"}},
                    "lastState": {"terminated": {
                        "reason": "Error",
                        "exitCode": 1,
                        "finishedAt": "2026-01-02T03:01:05Z",
                    }},
                }],
            },
        })
    }

    #[test]
    fn pods() {
        let facts = read("pod", &crashing(), NOW);
        let expected = [
            ("status", "CrashLoopBackOff"),
            ("node", "node-a"),
            ("ip", "10.1.0.8"),
            ("container", "web · web:1 · not ready · 12 restarts"),
            ("last exit", "Error · code 1 · 3m ago"),
            ("owner", "ReplicaSet/web-8c"),
            ("age", "3d"),
        ];
        assert_eq!(facts.rows, expected.map(|(label, value)| (label, value.to_owned())));
        assert!(!format!("{facts:?}").contains("hunter2"));
        assert_eq!(facts.api_kind.as_deref(), Some("Pod"));

        let printed = row(&[("READY", "1/1"), ("STATUS", "Running")]);
        let difference = |row: &[(String, String)]| difference(row, &facts);
        assert_eq!(difference(&printed).unwrap(), "now: CrashLoopBackOff — the row says Running");
        let printed = row(&[("READY", "1/1"), ("STATUS", "CrashLoopBackOff")]);
        assert_eq!(difference(&printed).unwrap(), "now: 0/1 ready — the row says 1/1");
        assert_eq!(difference(&row(&[("STATUS", "CrashLoopBackOff"), ("READY", "0/1")])), None);
        assert_eq!(difference(&[]), None);
    }

    #[test]
    fn pod_states() {
        let status = |change: &dyn Fn(&mut Value)| {
            let mut pod = crashing();
            change(&mut pod);
            pod_status(&pod)
        };
        let set = |path: &'static str, value: Value| {
            move |pod: &mut Value| {
                let (parent, key) = path.rsplit_once('/').unwrap();
                pod.pointer_mut(parent).unwrap()[key] = value.clone();
            }
        };
        assert_eq!(status(&set("/metadata/deletionTimestamp", "x".into())), "Terminating");
        let state = "/status/containerStatuses/0/state";
        assert_eq!(status(&set(state, json!({"terminated": {"exitCode": 3}}))), "ExitCode:3");
        assert_eq!(
            status(&set(state, json!({"terminated": {"reason": "OOMKilled"}}))),
            "OOMKilled"
        );
        assert_eq!(status(&set(state, json!({"running": {}}))), "Running");
        let init = "/status/initContainerStatuses";
        let waiting =
            json!([{"state": {"terminated": {"exitCode": 0}}}, {"state": {"running": {}}}]);
        let count = |pod: &mut Value| {
            pod["spec"]["initContainers"] = json!([{}, {}]);
            set(init, waiting.clone())(pod);
        };
        assert_eq!(status(&count), "Init:1/2");
        let failed = json!([{"state": {"terminated": {"exitCode": 1, "reason": "Error"}}}]);
        assert_eq!(status(&set(init, failed)), "Init:Error");
        let evicted = set("/status/reason", "Evicted".into());
        assert_eq!(
            status(&|pod| {
                evicted(pod);
                pod["status"]["containerStatuses"] = json!([]);
            }),
            "Evicted"
        );
    }

    #[test]
    fn other_kinds() {
        let deployment = json!({
            "kind": "Deployment",
            "spec": {
                "replicas": 3,
                "strategy": {"type": "RollingUpdate"},
                "template": {"spec": {"containers": [{"image": "web:2"}]}},
            },
            "status": {
                "readyReplicas": 2,
                "updatedReplicas": 3,
                "conditions": [
                    {"type": "Available", "status": "False", "reason": "MinimumReplicasUnavailable"},
                    {"type": "Progressing", "status": "True"},
                ],
            },
        });
        let facts = read("deployment", &deployment, NOW);
        assert_eq!(value(&facts, "replicas"), ["2 of 3 ready · 3 up to date"]);
        assert_eq!(value(&facts, "strategy"), ["RollingUpdate"]);
        assert_eq!(value(&facts, "image"), ["web:2"]);
        assert_eq!(value(&facts, "condition"), ["Available: False · MinimumReplicasUnavailable"]);
        assert_eq!(facts.ready.as_deref(), Some("2/3"));

        let daemons = json!({"status": {"desiredNumberScheduled": 4, "numberReady": 4}});
        assert_eq!(read("daemonset", &daemons, NOW).ready.as_deref(), Some("4/4"));

        let node = json!({
            "metadata": {"labels": {"node-role.kubernetes.io/control-plane": ""}},
            "spec": {
                "unschedulable": true,
                "taints": [{"key": "dedicated", "effect": "NoSchedule"}],
            },
            "status": {
                "capacity": {"cpu": "8", "memory": "32Gi", "pods": "110"},
                "nodeInfo": {"kubeletVersion": "v1.31.0"},
                "conditions": [
                    {"type": "DiskPressure", "status": "True", "reason": "KubeletHasDiskPressure"},
                    {"type": "PIDPressure", "status": "False"},
                    {"type": "Ready", "status": "True"},
                ],
            },
        });
        let facts = read("node", &node, NOW);
        assert_eq!(facts.status.as_deref(), Some("Ready,SchedulingDisabled"));
        assert_eq!(value(&facts, "condition"), ["DiskPressure: True · KubeletHasDiskPressure"]);
        assert_eq!(value(&facts, "roles"), ["control-plane"]);
        assert_eq!(value(&facts, "capacity"), ["8 cpu · 32Gi memory · 110 pods"]);
        assert_eq!(value(&facts, "taint"), ["dedicated:NoSchedule"]);

        let service = json!({"spec": {
            "type": "ClusterIP",
            "clusterIP": "10.0.0.9",
            "ports": [{"port": 80, "targetPort": "http"}, {"port": 53, "protocol": "UDP", "targetPort": 5353}],
            "selector": {"app": "web"},
        }});
        let facts = read("service", &service, NOW);
        assert_eq!(value(&facts, "ports"), ["80/TCP → http, 53/UDP → 5353"]);
        assert_eq!(value(&facts, "selector"), ["app=web"]);

        let config = json!({"kind": "ConfigMap", "data": {"key": "private"}, "metadata": {"labels": {"a": "b"}}});
        let facts = read("configmap", &config, NOW);
        assert_eq!(facts.rows, [("labels", "a=b".to_owned())]);
    }

    #[test]
    fn events_and_text() {
        let event = |time: &str, reason: &str| json!({"type": "Warning", "reason": reason, "message": "a\nb\u{1b}[31m", "lastTimestamp": time});
        let json = json!({"items": [
            event("2026-01-02T03:00:05Z", "old"),
            event("2026-01-02T03:01:05Z", "new"),
            event("2026-01-02T02:00:05Z", "older"),
            event("2026-01-01T02:00:05Z", "oldest"),
        ]});
        let rows = read_events(&json, NOW);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0], ("event", "3m ago · Warning new: a b\u{fffd}[31m".to_owned()));
        // Nonsense is no reason to fail.
        for json in [json!(null), json!([1]), json!({"items": 3, "status": []})] {
            read("pod", &json, NOW);
            read("node", &json, NOW);
            assert!(read_events(&json, NOW).is_empty());
        }
        let printed = printed(&row(&[
            ("NAME", "web"),
            ("AGE", "3d"),
            ("STATUS", "Running"),
            ("NODE", "<none>"),
        ]));
        assert_eq!(printed, [("status", "Running".to_owned()), ("age", "3d".to_owned())]);
    }
}
