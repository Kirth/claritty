//! Types of resources that come with Kubernetes.

use super::names;

/// A type of resources.
#[derive(Debug, PartialEq, Eq)]
pub struct Kind {
    /// Singular.
    pub name: &'static str,
    pub plural: &'static str,
    pub short: &'static [&'static str],
    /// As it is written in manifests.
    pub api: &'static str,
    /// API group, empty for the oldest ones.
    pub group: &'static str,
    pub namespaced: bool,
    /// What `get` prints, and what `-o wide` adds to it. Empty if that depends on the version.
    pub columns: Columns,
}

type Columns = (&'static [&'static str], &'static [&'static str]);

const UNKNOWN: Columns = (&[], &[]);
const APPS: &str = "apps";
const RBAC: &str = "rbac.authorization.k8s.io";
const NETWORKING: &str = "networking.k8s.io";

const fn kind(
    (name, plural): (&'static str, &'static str),
    short: &'static [&'static str],
    api: &'static str,
    group: &'static str,
    namespaced: bool,
    columns: Columns,
) -> Kind {
    Kind { name, plural, short, api, group, namespaced, columns }
}

const POD: Columns = (
    &["NAME", "READY", "STATUS", "RESTARTS", "AGE"],
    &["IP", "NODE", "NOMINATED NODE", "READINESS GATES"],
);
const DEPLOYMENT: Columns = (
    &["NAME", "READY", "UP-TO-DATE", "AVAILABLE", "AGE"],
    &["CONTAINERS", "IMAGES", "SELECTOR"],
);
const REPLICA_SET: Columns =
    (&["NAME", "DESIRED", "CURRENT", "READY", "AGE"], &["CONTAINERS", "IMAGES", "SELECTOR"]);
const STATEFUL_SET: Columns = (&["NAME", "READY", "AGE"], &["CONTAINERS", "IMAGES"]);
const DAEMON_SET: Columns = (
    &["NAME", "DESIRED", "CURRENT", "READY", "UP-TO-DATE", "AVAILABLE", "NODE SELECTOR", "AGE"],
    &["CONTAINERS", "IMAGES", "SELECTOR"],
);
const SERVICE: Columns =
    (&["NAME", "TYPE", "CLUSTER-IP", "EXTERNAL-IP", "PORT(S)", "AGE"], &["SELECTOR"]);
const INGRESS: Columns = (&["NAME", "CLASS", "HOSTS", "ADDRESS", "PORTS", "AGE"], &[]);
const NODE: Columns = (
    &["NAME", "STATUS", "ROLES", "AGE", "VERSION"],
    &["INTERNAL-IP", "EXTERNAL-IP", "OS-IMAGE", "KERNEL-VERSION", "CONTAINER-RUNTIME"],
);
const EVENT: Columns = (&["LAST SEEN", "TYPE", "REASON", "OBJECT", "MESSAGE"], &[]);

#[rustfmt::skip]
const KINDS: &[Kind] = &[
    kind(("pod", "pods"), &["po"], "Pod", "", true, POD),
    kind(("deployment", "deployments"), &["deploy"], "Deployment", APPS, true, DEPLOYMENT),
    kind(("replicaset", "replicasets"), &["rs"], "ReplicaSet", APPS, true, REPLICA_SET),
    kind(("statefulset", "statefulsets"), &["sts"], "StatefulSet", APPS, true, STATEFUL_SET),
    kind(("daemonset", "daemonsets"), &["ds"], "DaemonSet", APPS, true, DAEMON_SET),
    kind(("replicationcontroller", "replicationcontrollers"), &["rc"], "ReplicationController", "", true, UNKNOWN),
    kind(("job", "jobs"), &[], "Job", "batch", true, UNKNOWN),
    kind(("cronjob", "cronjobs"), &["cj"], "CronJob", "batch", true, UNKNOWN),
    kind(("service", "services"), &["svc"], "Service", "", true, SERVICE),
    kind(("ingress", "ingresses"), &["ing"], "Ingress", NETWORKING, true, INGRESS),
    kind(("ingressclass", "ingressclasses"), &[], "IngressClass", NETWORKING, false, UNKNOWN),
    kind(("networkpolicy", "networkpolicies"), &["netpol"], "NetworkPolicy", NETWORKING, true, UNKNOWN),
    kind(("endpoints", "endpoints"), &["ep"], "Endpoints", "", true, (&["NAME", "ENDPOINTS", "AGE"], &[])),
    kind(("node", "nodes"), &["no"], "Node", "", false, NODE),
    kind(("namespace", "namespaces"), &["ns"], "Namespace", "", false, (&["NAME", "STATUS", "AGE"], &[])),
    kind(("event", "events"), &["ev"], "Event", "", true, EVENT),
    kind(("configmap", "configmaps"), &["cm"], "ConfigMap", "", true, (&["NAME", "DATA", "AGE"], &[])),
    kind(("secret", "secrets"), &[], "Secret", "", true, (&["NAME", "TYPE", "DATA", "AGE"], &[])),
    kind(("serviceaccount", "serviceaccounts"), &["sa"], "ServiceAccount", "", true, UNKNOWN),
    kind(("persistentvolumeclaim", "persistentvolumeclaims"), &["pvc"], "PersistentVolumeClaim", "", true, UNKNOWN),
    kind(("persistentvolume", "persistentvolumes"), &["pv"], "PersistentVolume", "", false, UNKNOWN),
    kind(("storageclass", "storageclasses"), &["sc"], "StorageClass", "storage.k8s.io", false, UNKNOWN),
    kind(("priorityclass", "priorityclasses"), &["pc"], "PriorityClass", "scheduling.k8s.io", false, UNKNOWN),
    kind(("horizontalpodautoscaler", "horizontalpodautoscalers"), &["hpa"], "HorizontalPodAutoscaler", "autoscaling", true, UNKNOWN),
    kind(("poddisruptionbudget", "poddisruptionbudgets"), &["pdb"], "PodDisruptionBudget", "policy", true, UNKNOWN),
    kind(("resourcequota", "resourcequotas"), &["quota"], "ResourceQuota", "", true, UNKNOWN),
    kind(("limitrange", "limitranges"), &["limits"], "LimitRange", "", true, UNKNOWN),
    kind(("customresourcedefinition", "customresourcedefinitions"), &["crd", "crds"], "CustomResourceDefinition", "apiextensions.k8s.io", false, UNKNOWN),
    kind(("role", "roles"), &[], "Role", RBAC, true, UNKNOWN),
    kind(("rolebinding", "rolebindings"), &[], "RoleBinding", RBAC, true, UNKNOWN),
    kind(("clusterrole", "clusterroles"), &[], "ClusterRole", RBAC, false, UNKNOWN),
    kind(("clusterrolebinding", "clusterrolebindings"), &[], "ClusterRoleBinding", RBAC, false, UNKNOWN),
    kind(("lease", "leases"), &[], "Lease", "coordination.k8s.io", true, UNKNOWN),
    kind(("certificatesigningrequest", "certificatesigningrequests"), &["csr"], "CertificateSigningRequest", "certificates.k8s.io", false, UNKNOWN),
];

/// A kind by any of its names, in lowercase. With a group it has to be the right one.
pub fn known(name: &str) -> Option<&'static Kind> {
    let (name, group) = match name.split_once('.') {
        Some((name, group)) => (name, Some(group)),
        None => (name, None),
    };
    KINDS.iter().find(|kind| {
        (kind.name == name || kind.plural == name || kind.short.contains(&name))
            && group.is_none_or(|group| group == kind.group)
    })
}

/// How a kind is written in commands, `None` if it cannot be one.
pub fn canonical(kind: &str) -> Option<String> {
    let kind = kind.to_ascii_lowercase();
    names::is_kind(&kind).then(|| known(&kind).map_or(kind, |known| known.name.into()))
}

impl Kind {
    /// Whether it keeps pods running, so that `logs` and `exec` find one for it.
    pub fn is_workload(&self) -> bool {
        matches!(self.name, "deployment" | "statefulset" | "daemonset" | "replicaset" | "job")
    }

    pub fn can_restart(&self) -> bool {
        matches!(self.name, "deployment" | "statefulset" | "daemonset")
    }

    pub fn can_scale(&self) -> bool {
        matches!(self.name, "deployment" | "statefulset" | "replicaset" | "replicationcontroller")
    }
}
