use std::collections::HashMap;

use super::describe::{Line, Reference, references};
use super::*;

/// Split at blanks. Words with a `$` are only known to the shell.
fn parse(line: &str) -> Option<Command> {
    let arguments = line.split_whitespace();
    Command::parse(arguments.map(|text| Argument { text, opaque: text.contains('$') }))
}

fn chars(line: &str) -> Vec<char> {
    line.chars().collect()
}

/// Rows of some output, with the closest header above each.
fn rows(command: &str, output: &str) -> Vec<Row> {
    let command = parse(command).unwrap();
    let mut header = None;
    let mut rows = Vec::new();
    for line in output.lines().map(chars) {
        match Header::parse(&line) {
            Some(found) => header = Some(found),
            None => rows.extend(Row::read(&command, header.as_ref(), &line)),
        }
    }
    rows
}

/// Resources as `namespace:kind/name`, with the marks behind.
fn show(command: &str, output: &str) -> Vec<String> {
    let show = |row: Row| {
        let namespace = match &row.resource.namespace {
            Namespace::Cluster => "*",
            Namespace::Named(name) => name,
            Namespace::Context => "",
        };
        let mut shown = format!("{namespace}:{}", row.resource.reference());
        for (range, level) in row.marks(5) {
            let cell = row.cells.iter().find(|cell| cell.range == range).unwrap();
            shown += &format!(" {}{}", if level == Level::Bad { "!" } else { "~" }, cell.text);
        }
        shown
    };
    rows(command, output).into_iter().map(show).collect()
}

fn summary(command: &str, output: &str) -> String {
    let (mut summary, mut seen) = (Summary::default(), HashMap::new());
    for row in rows(command, output) {
        summary.add(&row, &mut seen);
    }
    let concerns = summary.concerns().into_iter().map(|(c, n)| format!(" · {}", c.text(n)));
    summary.total() + &concerns.collect::<String>()
}

const PODS: &str = "\
NAME          READY   STATUS             RESTARTS        AGE
web-7d9f      1/1     Running            0               3d
web-8c2a      0/1     CrashLoopBackOff   12 (3m ago)     3d
api-0         1/2     Running            6 (2d ago)      9d
load-x        0/1     Init:0/2           0               5s
load-y        0/1     Init:Error         1 (4s ago)      9s
done-1        0/1     Completed          0               1h
";

#[test]
fn arguments() {
    let command = parse("-n shop get po -o wide").unwrap();
    assert_eq!((command.verb, command.output), (Verb::Get, Output::Wide));
    assert_eq!((command.only_kind(), command.namespace.as_deref()), (Some("pod"), Some("shop")));

    for line in ["get pods -Aw", "get -A pod", "get pod --all-namespaces=true --watch"] {
        let command = parse(line).unwrap();
        assert!(command.all_namespaces && command.only_kind() == Some("pod"), "{line}");
    }
    let command = parse("--context=prod --kubeconfig /k get deploy.apps web -nshop -oname").unwrap();
    assert_eq!((command.context.as_deref(), command.kubeconfig.as_deref()), (Some("prod"), Some("/k")));
    assert_eq!((&command.kinds[..], &command.names[..]), (&["deployment".into()][..], &["web".into()][..]));
    assert_eq!((command.namespace.as_deref(), command.output), (Some("shop"), Output::Name));

    assert_eq!(parse("get pods,svc").unwrap().kinds, ["pod", "service"]);
    assert_eq!(parse("get pods,svc").unwrap().only_kind(), None);
    assert_eq!(parse("get all").unwrap().only_kind(), None);
    let command = parse("get pod/web svc/api").unwrap();
    assert_eq!((command.kinds.len(), command.names.len()), (2, 2));
    assert_eq!(parse("get certificates.cert-manager.io").unwrap().kinds, ["certificates.cert-manager.io"]);
    // The name of another group is not that of the known one.
    assert_eq!(parse("get service.serving.knative.dev").unwrap().kinds, ["service.serving.knative.dev"]);
    assert_eq!(parse("events -A").unwrap().only_kind(), Some("event"));
    assert!(parse("get pods -l app=$APP").unwrap().has_selector);
    assert!(!parse("get pods -ojson").unwrap().prints_rows());

    let refused = [
        "",
        "logs web",
        "delete pod web",
        "get $KIND",
        "get pods -n $NS",
        "get pods --context -x",
        "get pods -n -x",
        "get pods --token abc",
        "get pods --as admin",
        "--server https://x get pods",
        "get pods -n",
        "get po;d",
    ];
    for line in refused {
        assert_eq!(parse(line), None, "{line}");
    }
}

#[test]
fn kinds() {
    let names = ["po", "no", "ns", "cm", "ing", "sts", "ds", "rs", "pvc", "pv", "ev", "sa", "cj"];
    assert!(names.iter().all(|name| known(name).is_some()));
    for name in ["jobs", "hpa", "crd", "ingress.networking.k8s.io", "deployments.apps"] {
        assert!(known(name).is_some(), "{name}");
    }
    assert!(known("pod.example.com").is_none());
}

#[test]
fn names() {
    for name in ["web-7d9f", "a", "kube-root-ca.crt", "10.0.0.1"] {
        assert!(names::is_name("pod", name), "{name}");
    }
    let long = "a".repeat(254);
    for name in
        ["", "-rf", "--all", "a b", "a;b", "$(x)", "a\n", "\x1b[m", "a/b", "..", "Web", "a_b", "ä", &long]
    {
        assert!(!names::is_name("pod", name), "{name:?}");
        assert!(!names::is_namespace(name), "{name:?}");
    }
    assert!(names::is_name("clusterrole", "system:Node-reader"));
    assert!(!names::is_name("clusterrole", ":x"));
    assert!(names::is_context("arn:aws:eks:eu-west-1:123:cluster/shop"));
    for context in ["-x", "a b", "a'b", "a\x07", "$x", ""] {
        assert!(!names::is_context(context), "{context:?}");
    }
    assert!(names::is_kubeconfig("/home/me/.kube/my config"));
    assert!(!names::is_kubeconfig("config") && !names::is_kubeconfig("/a:/b"));
}

#[test]
fn pods() {
    let expected = [
        ":pod/web-7d9f",
        ":pod/web-8c2a !CrashLoopBackOff ~12 (3m ago)",
        ":pod/api-0 ~1/2 ~6 (2d ago)",
        ":pod/load-x ~Init:0/2",
        ":pod/load-y !Init:Error",
        ":pod/done-1",
    ];
    assert_eq!(show("get pods", PODS), expected);
    assert_eq!(summary("get pods", PODS), "6 pods · 2 failing · 1 not ready · 1 pending");
    assert_eq!(show("get po -n shop", PODS)[0], "shop:pod/web-7d9f");
    let without = PODS.split_once('\n').unwrap().1;
    assert_eq!(show("get pods --no-headers", without), expected);
    // Nothing says where they are.
    assert!(show("get pods --no-headers -A", without).is_empty());
    assert!(show("get pods", without).is_empty());
}

#[test]
fn all_namespaces_and_wide() {
    let output = "\
NAMESPACE     NAME       READY   STATUS    RESTARTS   AGE   IP           NODE     NOMINATED NODE   READINESS GATES   LABELS
shop          web-7d9f   1/1     Running   0          3d    10.1.0.7     node-a   <none>           <none>            app=web
kube-system   dns-x      0/1     Pending   0          3d    <none>       <none>   <none>           <none>            app=dns,x=y
";
    let command = "get pods -A -o wide --show-labels";
    assert_eq!(show(command, output), ["shop:pod/web-7d9f", "kube-system:pod/dns-x ~Pending"]);
    let row = &rows(command, output)[0];
    assert_eq!(row.cell("NODE").unwrap().text, "node-a");
    assert_eq!(row.cell("LABELS").unwrap().text, "app=web");
    let without = output.split_once('\n').unwrap().1;
    let command = "get pods -A -o wide --show-labels --no-headers";
    assert_eq!(show(command, without)[1], "kube-system:pod/dns-x ~Pending");
}

#[test]
fn several_kinds() {
    let output = "\
NAME               READY   STATUS    RESTARTS   AGE
pod/web-7d9f       1/1     Running   0          3d

NAME          TYPE        CLUSTER-IP   EXTERNAL-IP   PORT(S)   AGE
service/web   ClusterIP   10.0.0.9     <none>        80/TCP    3d

NAME                  READY   UP-TO-DATE   AVAILABLE   AGE
deployment.apps/web   1/2     2            1           3d

NAME                             DESIRED   CURRENT   READY   AGE
replicaset.apps/web-7d9f         2         2         1       3d
";
    let expected =
        [":pod/web-7d9f", ":service/web", ":deployment/web ~1/2", ":replicaset/web-7d9f ~1"];
    assert_eq!(show("get all", output), expected);
    assert_eq!(show("get pods,svc", output).len(), 4);
    assert_eq!(summary("get all", output), "4 resources · 2 not ready");
    // Without the kind in front it could be any of them.
    assert!(show("get pods,svc", PODS).is_empty());
}

#[test]
fn watching() {
    // The second line no longer fits below the header.
    let output = "\
NAME       READY   STATUS    RESTARTS   AGE
web-7d9f   0/1     Pending   0          1s
web-7d9f   0/1     ContainerCreating   0          1s
web-7d9f   1/1     Running             0          3s
";
    let expected = [
        ":pod/web-7d9f ~Pending",
        ":pod/web-7d9f ~ContainerCreating",
        ":pod/web-7d9f",
    ];
    assert_eq!(show("get pods -w", output), expected);
    assert_eq!(summary("get pods -w", output), "1 pod");
}

#[test]
fn other_kinds() {
    let nodes = "\
NAME     STATUS                     ROLES           AGE   VERSION
node-a   Ready                      control-plane   90d   v1.31.0
node-b   NotReady                   <none>          90d   v1.31.0
node-c   Ready,SchedulingDisabled   <none>          90d   v1.31.0
";
    let expected =
        ["*:node/node-a", "*:node/node-b !NotReady", "*:node/node-c ~Ready,SchedulingDisabled"];
    assert_eq!(show("get no -n shop", nodes), expected);
    assert_eq!(summary("get no", nodes), "3 nodes · 1 not ready · 1 cordoned");

    // With cells that have nothing in them.
    let claims = "\
NAME   STATUS    VOLUME    CAPACITY   ACCESS MODES   STORAGECLASS   AGE
data   Bound     pvc-1     1Gi        RWO            fast           3d
more   Pending                                       fast           3d
gone   Lost      pvc-2     0                         fast           3d
";
    let expected = [
        ":persistentvolumeclaim/data",
        ":persistentvolumeclaim/more ~Pending",
        ":persistentvolumeclaim/gone !Lost",
    ];
    assert_eq!(show("get pvc", claims), expected);
    let output = "NAME   READY   SECRET   AGE\nweb    True    web-tls   3d\n";
    assert_eq!(show("get certificates.cert-manager.io", output), [":certificates.cert-manager.io/web"]);
}

#[test]
fn other_formats() {
    let output = "pod/web-7d9f\ndeployment.apps/web\n";
    assert_eq!(show("get all -o name", output), [":pod/web-7d9f", ":deployment/web"]);
    // It could be in any namespace.
    assert!(show("get all -o name -A", output).is_empty());
    assert_eq!(show("get no -o name -A", "node/node-a\n"), ["*:node/node-a"]);

    let output = "NAME       IMAGE\nweb-7d9f   web:1\n";
    assert_eq!(show("get pod -o custom-columns=NAME:.x,IMAGE:.y", output), [":pod/web-7d9f"]);
    let output = "IMAGE   NAME\nweb     web-7d9f\n";
    assert!(show("get pod -o custom-columns=IMAGE:.y,NAME:.x", output).is_empty());
    assert!(show("get pod -o yaml", PODS).is_empty());
}

#[test]
fn messages() {
    let messages = "\
No resources found in shop namespace.
Error from server (NotFound): pods \"web\" not found
Warning: v1 ComponentStatus is deprecated in v1.19+
error: the server doesn't have a resource type \"x\"
-rf          1/1     Running            0               3d
web;reboot   1/1     Running            0               3d
";
    assert!(show("get pods", messages).is_empty());
    assert!(show("get pods", &format!("{}{messages}", &PODS[..62])).is_empty());
}

#[test]
fn events() {
    let output = "\
NAMESPACE   LAST SEEN   TYPE      REASON      OBJECT         MESSAGE
shop        3m          Warning   BackOff     pod/web-8c2a   Back-off restarting  failed container
shop        5m          Normal    Scheduled   pod/web-7d9f   Assigned shop/web-7d9f to node-a
shop        5m          Normal    Ready       node/node-a    Node is ready
";
    let expected = ["shop:pod/web-8c2a ~Warning", "shop:pod/web-7d9f", "*:node/node-a"];
    assert_eq!(show("get events -A", output), expected);
    assert_eq!(summary("get events -A", output), "3 events · 1 warning");
    let without = "3m   Warning   BackOff   pod/web-8c2a   Back-off restarting  failed\n";
    assert_eq!(show("get ev --no-headers", without), [":pod/web-8c2a ~Warning"]);
}

#[test]
fn statuses() {
    use status::of_status;
    let bad = [
        "CrashLoopBackOff",
        "Error",
        "ImagePullBackOff",
        "ErrImagePull",
        "OOMKilled",
        "Failed",
        "Evicted",
        "Init:Error",
        "Init:CrashLoopBackOff",
        "CreateContainerConfigError",
        "ExitCode:3",
        "Init:ExitCode:1",
    ];
    assert!(bad.iter().all(|status| of_status("pod", status) == Some(Level::Bad)));
    let waiting = ["Pending", "ContainerCreating", "Terminating", "Init:0/3", "Unknown"];
    assert!(waiting.iter().all(|status| of_status("pod", status) == Some(Level::Warning)));
    for status in ["Running", "Completed", "Active", "Bound", "", "Errors"] {
        assert_eq!(of_status("pod", status), None, "{status}");
    }
    assert_eq!(of_status("node", "NotReady,SchedulingDisabled"), Some(Level::Bad));
}

const DESCRIBED: &str = "\
Name:             web-7d9f
Namespace:        shop
Service Account:  web
Node:             node-a/10.0.0.5
IP:               10.1.0.7
Controlled By:    ReplicaSet/web-7d9
Containers:
  web:
    Image:          registry.example/web:1
    Environment:
      Node:  other
Volumes:
  config:
    Type:      ConfigMap (a volume populated by a ConfigMap)
    Name:      web-config
  data:
    Type:       PersistentVolumeClaim (a reference)
    ClaimName:  web-data
  tls:
    Type:        Secret (a volume populated by a Secret)
    SecretName:  web-tls
Events:
  Type     Reason   Age   From     Message
  ----     ------   ----  ----     -------
  Warning  BackOff  3m    kubelet  Node: node-b
";

/// What the lines of a description refer to, as `text=resource`.
fn described(kind: &str, output: &str) -> Vec<String> {
    let lines: Vec<_> = output.lines().map(chars).collect();
    let (mut section, mut found) = (String::new(), Vec::new());
    for (index, text) in lines.iter().enumerate() {
        if let Some((0, name, _)) = describe::field(text) {
            section = name;
        }
        let line = Line {
            text,
            kind,
            namespace: Namespace::Named("shop".into()),
            section: &section,
            previous: index.checked_sub(1).map_or(&[], |index| &lines[index]),
            index,
        };
        for (range, reference) in references(&line) {
            let text: String = text[range].iter().collect();
            found.push(match reference {
                Reference::Resource(resource) => format!("{text}={}", resource.reference()),
                Reference::Text(_) => text,
            });
        }
    }
    found
}

#[test]
fn descriptions() {
    let expected = [
        "web-7d9f=pod/web-7d9f",
        "shop=namespace/shop",
        "web=serviceaccount/web",
        "node-a=node/node-a",
        "10.0.0.5",
        "10.1.0.7",
        "ReplicaSet/web-7d9=replicaset/web-7d9",
        "registry.example/web:1",
        "web-config=configmap/web-config",
        "web-data=persistentvolumeclaim/web-data",
        "web-tls=secret/web-tls",
    ];
    assert_eq!(described("pod", DESCRIBED), expected);
    // What is in one of these can look like anything.
    let output = "Name:         web\nNamespace:    shop\n\nData\n====\nName: evil\nNode: evil/1.1.1.1\n";
    assert_eq!(described("configmap", output), ["web=configmap/web", "shop=namespace/shop"]);
    let output = "\
Name:               node-a
Non-terminated Pods:          (1 in total)
  Namespace                   Name            CPU Requests  CPU Limits
  ---------                   ----            ------------  ----------
  shop                        web-7d9f        100m (5%)     0 (0%)
";
    assert_eq!(described("node", output), ["node-a=node/node-a", "web-7d9f=pod/web-7d9f"]);
    assert!(describe::mark("Events", &chars("  Warning  BackOff  3m")).is_some());
    assert!(describe::mark("Events", &chars("  Normal   Pulled   3m")).is_none());
    assert!(described("pod", "Node:  <none>\nIP:\nControlled By:  a b/c\n").is_empty());
}
