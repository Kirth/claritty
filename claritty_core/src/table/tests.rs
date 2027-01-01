use super::*;

const PODS: &str = "\
NAME                     READY   STATUS             RESTARTS       AGE
web-7d9f8c6b5-abcde      1/1     Running            0              5d3h
web-7d9f8c6b5-fghij      0/1     CrashLoopBackOff   12 (3m ago)    45m
api-5f6d7c8b9-klmno      2/3     Running            1 (2d4h ago)   120d
db-0                     1/1     Running            0              45s
";

const PODS_ALL: &str = "\
NAMESPACE   NAME      READY   STATUS    RESTARTS   AGE     IP            NODE     NOMINATED NODE   READINESS GATES
demo        web-10    1/1     Running   0          5d3h    10.244.0.12   node-1   <none>           <none>
demo        web-2     1/1     Running   0          3h45m   10.244.0.9    node-2   <none>           <none>
shop        cart-0    0/1     Pending   0          12s     <none>        <none>   <none>           <none>
";

const GET_ALL: &str = "\
NAME                READY   STATUS    RESTARTS   AGE
pod/web-7d9f-abcde  1/1     Running   0          5d
pod/web-7d9f-fghij  1/1     Running   0          5d

NAME                 TYPE        CLUSTER-IP      EXTERNAL-IP   PORT(S)   AGE
service/kubernetes   ClusterIP   10.96.0.1       <none>        443/TCP   120d
service/web          ClusterIP   10.96.120.31    <none>        80/TCP    5d

NAME                  READY   UP-TO-DATE   AVAILABLE   AGE
deployment.apps/web   2/2     2            2           5d
";

const EVENTS: &str = "\
LAST SEEN   TYPE      REASON      OBJECT             MESSAGE
5m          Normal    Scheduled   pod/web-7d9f-abc   Successfully assigned demo/web-7d9f-abc to node-1
4m30s       Warning   BackOff     pod/web-7d9f-abc   Back-off restarting failed container  web in pod
12s         Normal    Pulled      pod/web-7d9f-abc   Container image already present
";

const DOCKER: &str = "\
CONTAINER ID   IMAGE          COMMAND                  CREATED             STATUS                       PORTS                                       NAMES
1a2b3c4d5e6f   nginx:1.27     \"/docker-entrypoint.…\"   2 days ago          Up 2 days                    0.0.0.0:8080->80/tcp, [::]:8080->80/tcp     prod-web-1
2b3c4d5e6f7a   redis:7        \"docker-entrypoint.s…\"   About an hour ago   Up About an hour (healthy)   6379/tcp                                    demo-cache
3c4d5e6f7a8b   demo:latest    \"sleep infinity\"         3 minutes ago       Up 3 minutes                                                             demo-sleep
";

const DF: &str = "\
Filesystem      Size  Used Avail Use% Mounted on
/dev/nvme0n1p2  468G  312G  133G  71% /
tmpfs            16G  2.1M   16G   1% /run
/dev/nvme0n1p1  511M   33M  479M   7% /boot
/dev/sda1       1.8T  1.1T  640G  64% /mnt/my  files
";

const PS: &str = "\
USER         PID %CPU %MEM    VSZ   RSS TTY      STAT START   TIME COMMAND
root           1  0.0  0.1 169404 13200 ?        Ss   Jan01   0:12 /sbin/init splash
demo        2211  0.3  1.2 412340 98304 ?        Sl   10:15   1:02 /usr/bin/demo --flag  two  blanks
demo       30122 12.5  0.0  12000  4300 pts/0    R+   10:16   0:00 ps aux
";

const FREE: &str =
    "               total        used        free      shared  buff/cache   available
Mem:            31Gi        12Gi       4.1Gi       1.2Gi        15Gi        18Gi
Swap:          8.0Gi       512Mi       7.5Gi
";

const LSBLK: &str = "\
NAME        MAJ:MIN RM   SIZE RO TYPE MOUNTPOINTS
sda           8:0    0   1.8T  0 disk 
└─sda1        8:1    0   1.8T  0 part /mnt/data
nvme0n1     259:0    0 476.9G  0 disk 
├─nvme0n1p1 259:1    0   512M  0 part /boot
└─nvme0n1p2 259:2    0 476.4G  0 part /
";

const SS: &str = "\
State    Recv-Q   Send-Q     Local Address:Port      Peer Address:Port  Process
LISTEN   0        128              0.0.0.0:22             0.0.0.0:*      users:((\"sshd\",pid=812,fd=3))
LISTEN   0        511            127.0.0.1:8080           0.0.0.0:*
LISTEN   0        128                 [::]:22                [::]:*      users:((\"sshd\",pid=812,fd=4))
";

const PSQL: &str = " id |  name  | size
----+--------+------
  1 | web-10 |  120
  2 | web-2  |    7
 30 |        |   15
(3 rows)
";

const MYSQL: &str = "\
+----+--------+
| id | name   |
+----+--------+
|  1 | web    |
|  2 | a | b  |
|  3 | db     |
+----+--------+
3 rows in set (0.00 sec)
";

const DRAWN: &str = "\
┌──────┬───────┐
│ Name │ Size  │
├──────┼───────┤
│ web  │ 1.2G  │
│ 日本 │ 12M   │
└──────┴───────┘
";

fn lines(text: &str) -> Vec<Line> {
    let wide = |c: char| matches!(c, '\u{3000}'..='\u{9fff}');
    text.lines()
        .map(|text| {
            let mut line = Line::default();
            for c in text.chars() {
                let cells = match c {
                    '\t' => 8 - line.width() % 8,
                    c if wide(c) => 2,
                    _ => 1,
                };
                line.push(c, cells);
            }
            line
        })
        .collect()
}

impl AsRef<Line> for Line {
    fn as_ref(&self) -> &Line {
        self
    }
}

/// The only table in a text.
fn table(text: &str) -> (Vec<Line>, Table) {
    let lines = lines(text);
    let mut tables = find(&lines);
    assert_eq!(tables.len(), 1, "{tables:#?}");
    (lines, tables.remove(0))
}

fn names(table: &Table) -> Vec<&str> {
    table.columns.iter().map(|column| column.name.as_str()).collect()
}

fn kinds(table: &Table) -> Vec<Kind> {
    table.columns.iter().map(|column| column.kind).collect()
}

/// Text of a column in the given order.
fn values(lines: &[Line], table: &Table, column: usize, order: &[u32]) -> Vec<String> {
    let value = |row: &u32| {
        let row = &table.rows[*row as usize];
        let line = &lines[row.line as usize];
        match row.is_stray() {
            true => format!("!{}", line.text()),
            false => row.cell(column).map_or("", |cell| line.slice(cell.range())).to_owned(),
        }
    };
    order.iter().map(value).collect()
}

fn cells(text: &str, row: usize) -> Vec<String> {
    let (lines, table) = table(text);
    (0..table.columns.len())
        .map(|column| values(&lines, &table, column, &[row as u32]).remove(0))
        .collect()
}

/// Values of a column sorted by it.
fn sorted(text: &str, column: &str, is_descending: bool) -> Vec<String> {
    let (lines, table) = table(text);
    let column = names(&table).iter().position(|name| *name == column).unwrap();
    let order =
        arrange(&lines, &table, &[SortKey { column, is_descending }], &Filter::default(), None);
    values(&lines, &table, column, &order)
}

fn filtered(text: &str, query: &str) -> Vec<String> {
    let (lines, table) = table(text);
    let filter = Filter::parse(query, &table.columns);
    values(&lines, &table, 0, &arrange(&lines, &table, &[], &filter, None))
}

#[test]
fn kubectl() {
    let (_, pods) = table(PODS);
    assert_eq!(names(&pods), ["NAME", "READY", "STATUS", "RESTARTS", "AGE"]);
    use Kind::*;
    assert_eq!(kinds(&pods), [Text, Ratio, Text, Number, Duration]);
    assert_eq!(pods.rows.len(), 4);
    assert_eq!(cells(PODS, 1)[3], "12 (3m ago)");

    let (_, all) = table(PODS_ALL);
    let end = ["AGE", "IP", "NODE", "NOMINATED NODE", "READINESS GATES"];
    assert_eq!(names(&all)[5..], end);
    assert_eq!(kinds(&all)[6], Address);

    let (_, events) = table(EVENTS);
    assert_eq!(names(&events), ["LAST SEEN", "TYPE", "REASON", "OBJECT", "MESSAGE"]);
    assert!(cells(EVENTS, 1)[4].ends_with("container  web in pod"));

    // No column has values with a meaning.
    let resources = "\
NAME          SHORTNAMES   APIVERSION   NAMESPACED   KIND
bindings                   v1           true         Binding
configmaps    cm           v1           true         ConfigMap
";
    assert_eq!(table(resources).1.columns.len(), 5);
}

#[test]
fn several_tables() {
    let found = lines(GET_ALL);
    let tables = find(&found);
    // One row is not enough.
    assert_eq!(tables.len(), 2);
    assert_eq!(tables[0].lines, 0..3);
    assert_eq!((tables[1].header, tables[1].lines.clone()), (4, 4..7));
    assert_eq!(names(&tables[1])[4], "PORT(S)");

    // Without a blank line in between.
    let twice = lines(&format!("{PODS}{PODS}"));
    let tables = find(&twice);
    assert_eq!(tables.iter().map(|table| table.lines.clone()).collect::<Vec<_>>(), [0..5, 5..10]);
}

#[test]
fn docker() {
    let (_, table) = table(DOCKER);
    let expected = ["CONTAINER ID", "IMAGE", "COMMAND", "CREATED", "STATUS", "PORTS", "NAMES"];
    assert_eq!(names(&table), expected);
    assert_eq!(kinds(&table)[3..5], [Kind::Duration; 2]);
    assert_eq!(cells(DOCKER, 2)[3..], ["3 minutes ago", "Up 3 minutes", "", "demo-sleep"]);
    assert_eq!(cells(DOCKER, 0)[5], "0.0.0.0:8080->80/tcp, [::]:8080->80/tcp");
}

#[test]
fn df() {
    let (_, df) = table(DF);
    assert_eq!(names(&df), ["Filesystem", "Size", "Used", "Avail", "Use%", "Mounted on"]);
    use Kind::*;
    assert_eq!(kinds(&df), [Text, Size, Size, Size, Percent, Text]);
    assert!(df.columns[1].is_right_aligned && !df.columns[0].is_right_aligned);
    assert_eq!(cells(DF, 3)[5], "/mnt/my  files");

    // Nothing is long enough to reach the second word of the last name.
    let short = "\
Filesystem     Size  Used Avail Use% Mounted on
/dev/sda2      468G  312G  133G  71% /
/dev/sda1      511M   33M  479M   7% /b
";
    assert_eq!(names(&table(short).1)[5], "Mounted on");
}

#[test]
fn ps() {
    let (_, ps) = table(PS);
    assert_eq!(ps.columns.len(), 11);
    assert_eq!(cells(PS, 1)[10], "/usr/bin/demo --flag  two  blanks");
    assert_eq!(kinds(&ps)[1..4], [Kind::Number; 3]);
    assert_eq!(kinds(&ps)[8], Kind::Time);

    // Numbers that are too long move the rest.
    let browser =
        "demo       40122 12.5  0.0 1184350984 4300 ?      Sl   10:16   0:00 browser --type=gpu\n";
    for (ordinary, moved) in [(12, 1), (3, 5)] {
        let row = PS.lines().nth(3).unwrap().to_owned() + "\n";
        let header = PS.lines().next().unwrap();
        let text = format!("{header}\n{}{}", row.repeat(ordinary), browser.repeat(moved));
        let (_, table) = table(&text);
        assert_eq!(table.columns.len(), 11, "{ordinary} {moved}");
        assert!(!table.rows.iter().any(Row::is_stray));
        let last = cells(&text, ordinary + moved - 1);
        assert_eq!((last[4].as_str(), last[10].as_str()), ("1184350984", "browser --type=gpu"));
    }

    let short = "    PID TTY          TIME CMD\n   2101 pts/0    00:00:01 bash\n  30122 pts/0    00:00:00 ps\n";
    assert_eq!(names(&table(short).1), ["PID", "TTY", "TIME", "CMD"]);
}

#[test]
fn free() {
    let (_, free) = table(FREE);
    assert_eq!(names(&free)[..3], ["", "total", "used"]);
    assert_eq!(cells(FREE, 1), ["Swap:", "8.0Gi", "512Mi", "7.5Gi", "", "", ""]);
}

#[test]
fn lsblk() {
    let (_, lsblk) = table(LSBLK);
    let expected = ["NAME", "MAJ:MIN", "RM", "SIZE", "RO", "TYPE", "MOUNTPOINTS"];
    assert_eq!(names(&lsblk), expected);
    assert_eq!(cells(LSBLK, 1)[0], "└─sda1");
    assert_eq!(cells(LSBLK, 3)[6], "/boot");
    assert_eq!(sorted(LSBLK, "SIZE", false)[..2], ["512M", "476.4G"]);
}

#[test]
fn indented_values() {
    let text = "  PID COMMAND
    1 init
  200  \\_ bash
  300      \\_ ps
";
    let (_, table) = table(text);
    let indent = |row: usize| table.indent(&table.rows[row], 1);
    assert_eq!([indent(0), indent(1), indent(2)], [0, 1, 5]);
    assert_eq!(table.columns[1].width, "     \\_ ps".len());
}

#[test]
fn sockets() {
    let (_, ss) = table(SS);
    let expected =
        ["State", "Recv-Q", "Send-Q", "Local Address:Port", "Peer Address:Port", "Process"];
    assert_eq!(names(&ss), expected);
    assert_eq!(kinds(&ss)[3], Kind::Address);

    // As it is printed by newer versions.
    let glued = SS.replace("Port  Process", "PortProcess");
    let (_, table) = table(&glued);
    assert_eq!(names(&table)[4], "Peer Address:PortProcess");
}

#[test]
fn tabs() {
    let helm = "\
NAME     \tNAMESPACE\tREVISION\tUPDATED                                \tSTATUS  \tCHART        \tAPP VERSION
web      \tdemo     \t12      \t2026-01-02 03:04:05.123456 +0100 CET   \tdeployed\tweb-1.2.3    \t1.27.0
cart     \tshop     \t3       \t2025-11-20 10:00:00.5 +0000 UTC        \tfailed  \tcart-0.9.0   \t
";
    let (_, table) = table(helm);
    assert_eq!(table.layout, Layout::Tabs);
    assert_eq!(names(&table)[5..], ["CHART", "APP VERSION"]);
    assert_eq!(kinds(&table)[3], Kind::Time);
    assert_eq!(cells(helm, 1)[4..], ["failed", "cart-0.9.0", ""]);
    assert!(sorted(helm, "UPDATED", false)[0].starts_with("2025"));

    // Not below each other.
    let raw = "name\tcount\nsomething quite long\t1\nx\t20\n";
    assert_eq!(sorted(raw, "count", true), ["20", "1"]);
}

#[test]
fn ruled() {
    let (_, psql) = table(PSQL);
    assert_eq!((psql.layout, names(&psql)), (Layout::Ruled, vec!["id", "name", "size"]));
    assert_eq!(psql.rows.len(), 3);
    assert_eq!(sorted(PSQL, "name", false), ["web-2", "web-10", ""]);

    let (_, mysql) = table(MYSQL);
    assert_eq!(names(&mysql), ["id", "name"]);
    assert_eq!(cells(MYSQL, 1), ["2", "a | b"]);

    assert_eq!(sorted(DRAWN, "Size", false), ["12M", "1.2G"]);
    assert_eq!(cells(DRAWN, 1)[0], "日本");

    let markdown = "| a | b |\n|---|---|\n| x | 1 |\n| y | 2 |\n";
    assert_eq!(names(&table(markdown).1), ["a", "b"]);

    let underlined = "\
Name    Location
------  ----------
web     westeurope
db      northeurope
";
    let (_, table) = table(underlined);
    assert_eq!(table.rows.len(), 2);
}

#[test]
fn strays() {
    // One in eleven lines is something else.
    let header = PODS.lines().next().unwrap();
    let row = PODS.lines().nth(1).unwrap();
    let rows = |count: usize| format!("{row}\n").repeat(count);
    let message =
        "E0102 03:04:05 memcache.go:265 couldn't get the list of resources from the server";
    let text = format!("{header}\n{}{message}\n{}", rows(5), rows(5));
    let (lines, table) = table(&text);
    assert_eq!(table.rows.iter().filter(|row| row.is_stray()).count(), 1);
    for is_descending in [false, true] {
        let sort = [SortKey { column: 4, is_descending }];
        let order = arrange(&lines, &table, &sort, &Filter::default(), None);
        assert_eq!(order[10], 5);
    }

    // Too many.
    assert!(find(&self::lines(&format!("{header}\n{}{message}\n{}", rows(3), rows(3)))).is_empty());
    // Around the table they do not matter.
    let text = format!("Warning: this is deprecated\n{header}\n{}{message}\n", rows(2));
    let (_, table) = self::table(&text);
    assert_eq!((table.header, table.rows.len()), (1, 2));
}

#[test]
fn no_tables() {
    for text in [
        "",
        "NAME   AGE\n",
        "NAME   AGE\nweb    5d\n",
        // Prose.
        "The quick brown fox jumps over the lazy dog and\nruns away from it as fast as it can. After\n\
         that it has a rest below a tree, where a bird\nsings about the 3 foxes it met last year.\n",
        // Code.
        "fn main() {\n    let x  = 1;\n    let yy = 2;\n    println!(\"{}\", x + yy);\n}\n",
        "#include <stdio.h>\nint    count;    // how many\nchar   *name;    // of what\nlong   size;     // in bytes\n",
        // Names in columns.
        "Cargo.lock  README.md  docs   src\nCargo.toml  alacritty  extra  target\nLICENSE     build.rs   rust   x\n",
        "assets  docs      scripts\nbenches examples  src\nbuild   lib       tests\n",
        // Progress.
        "Downloading  10%  [==        ]\nDownloading  50%  [=====     ]\nDownloading  99%  [========= ]\n",
        // YAML and descriptions.
        "apiVersion: v1\nkind: Pod\nmetadata:\n  name: web\n  labels:\n    app: demo\n",
        "Name:         web-7d9f\nNamespace:    demo\nPriority:     0\nNode:         node-1\n",
        // A log.
        "2026-01-02 03:04:05  INFO   started\n2026-01-02 03:04:06  WARN   slow\n2026-01-02 03:04:07  INFO   done\n",
        "INFO   server started on 80\nWARN   something is slow\nINFO   bye\n",
        // No header.
        "  12 a.txt\n 340 b.txt\n 352 total\n",
        "4.0K\t./src\n12K\t./docs\n16K\t.\n",
        "real    0m1.204s\nuser    0m0.800s\nsys     0m0.100s\n",
        "-rw-r--r-- 1 demo demo  120 Jan  2 03:04 a.txt\n-rw-r--r-- 1 demo demo 3400 Jan  2 03:04 b.txt\n\
         drwxr-xr-x 2 demo demo 4096 Jan  2 03:04 src\n",
        " src/search.rs | 2 +-\n src/theme.rs  | 14 ++++++\n 2 files changed\n",
        "running 2 tests\ntest a::b ... ok\ntest c::d ... ok\n\ntest result: ok. 2 passed; 0 failed\n",
    ] {
        let found = find(&lines(text));
        assert!(found.is_empty(), "{text}\n{found:#?}");
    }
}

#[test]
fn wide_characters() {
    let text = "NAME    SIZE   NOTE\n日本     1.2G   a\nweb     12M    é\u{301}x\n";
    // The first value is one cell too far to the left here, as wide characters take two.
    let text = text.replace("日本     ", "日本    ");
    assert_eq!(cells(&text, 0), ["日本", "1.2G", "a"]);
    assert_eq!(cells(&text, 1), ["web", "12M", "é\u{301}x"]);
}

#[test]
fn sizes() {
    let text = |values: &[&str]| {
        let rows: Vec<_> = values.iter().map(|value| format!("x   {value}\n")).collect();
        format!("N   V\n{}", rows.concat())
    };
    let check = |kind: Kind, ordered: &[&str]| {
        let mut shuffled = ordered.to_vec();
        shuffled.reverse();
        shuffled.rotate_left(ordered.len() / 2);
        let text = text(&shuffled);
        assert_eq!(table(&text).1.columns[1].kind, kind, "{ordered:?}");
        assert_eq!(sorted(&text, "V", false), ordered);
        // What has no value stays at the end.
        let empty = ordered.iter().rev().take_while(|value| ["-", "<none>"].contains(value));
        let typed = ordered.len() - empty.count();
        let mut descending = sorted(&text, "V", true);
        descending.truncate(typed);
        descending.reverse();
        assert_eq!(descending, ordered[..typed]);
    };
    use Kind::*;
    check(Number, &["-3", "0", "0.5", "7", "12", "1,234", "20000"]);
    check(Number, &["0", "1 (2d4h ago)", "12 (3m ago)"]);
    check(Percent, &["0%", "1.5%", "9%", "71%", "100%", "-"]);
    check(Size, &["0B", "512", "4K", "512Mi", "1.2G", "20GiB", "1.8T"]);
    check(Size, &["900B", "1.1kB (virtual 120MB)", "20kB", "3MB"]);
    check(Duration, &["250ms", "1.5s", "45s", "12m", "3h45m", "23h", "5d3h", "120d", "2y15d"]);
    check(Duration, &["0:00", "1:02", "12:45", "1:00:00", "2-03:04:05"]);
    check(
        Duration,
        &[
            "Less than a second ago",
            "40 seconds ago",
            "About a minute ago",
            "3 minutes ago",
            "About an hour ago",
            "2 days ago",
            "3 weeks ago",
            "4 months ago",
        ],
    );
    check(Duration, &["Up 2 minutes", "Up 3 hours (healthy)", "Up 2 days"]);
    check(Ratio, &["0/1", "0/3", "1/3", "2/3", "1/1", "3/3"]);
    check(Address, &["*:53", "10.0.0.2", "10.0.0.10", "192.168.1.1:80", "[::1]:22", "fe80::1"]);
    check(Version, &["v1.2.0-rc1", "v1.2.0", "v1.10.0", "v1.28.3+k3s1", "v2.0"]);
    check(Time, &["2025-12-31", "2026-01-02T03:04:05Z", "2026-01-02 03:05", "<none>"]);
    check(Text, &["alpha", "Beta", "web-2", "web-10", "x1y2", "x1y10"]);
}

#[test]
fn mixed_values_are_last() {
    let text = "N   V\na   12\nb   unknown\nc   3\nd   -\ne   7\nf   broken\n";
    assert_eq!(sorted(text, "V", false), ["3", "7", "12", "broken", "unknown", "-"]);
    assert_eq!(sorted(text, "V", true), ["12", "7", "3", "unknown", "broken", "-"]);
}

#[test]
fn dates_without_a_year() {
    let text = "N   START\na   Dec31\nb   10:15\nc   Jan01\nd   2025\n";
    let (lines, table) = table(text);
    let sort = [SortKey { column: 1, is_descending: false }];
    let today = Some(Date { year: 2027, month: 1, day: 2 });
    let order = arrange(&lines, &table, &sort, &Filter::default(), today);
    assert_eq!(values(&lines, &table, 1, &order), ["2025", "Dec31", "Jan01", "10:15"]);

    let text = "N   WHEN\na   Jan  2 03:04\nb   Jan  1 23:00\nc   Mar 12  2026\n";
    let (lines, table) = self::table(text);
    assert_eq!(table.columns[1].kind, Kind::Time);
    let order = arrange(&lines, &table, &sort, &Filter::default(), today);
    assert_eq!(order, [2, 1, 0]);
}

#[test]
fn days() {
    assert_eq!(Date::from_unix(0), Date { year: 1970, month: 1, day: 1 });
    assert_eq!(Date::from_unix(951_782_400), Date { year: 2000, month: 2, day: 29 });
    assert_eq!(Date::from_unix(1_767_225_599), Date { year: 2025, month: 12, day: 31 });
    assert_eq!(Date::from_unix(1_767_225_600), Date { year: 2026, month: 1, day: 1 });
}

#[test]
fn several_sort_keys() {
    let (lines, table) = table(PODS_ALL);
    let sort =
        [SortKey { column: 0, is_descending: true }, SortKey { column: 1, is_descending: false }];
    let order = arrange(&lines, &table, &sort, &Filter::default(), None);
    assert_eq!(values(&lines, &table, 1, &order), ["cart-0", "web-2", "web-10"]);
    // Equal values stay as they were.
    let sort = [SortKey { column: 3, is_descending: true }];
    let order = arrange(&lines, &table, &sort, &Filter::default(), None);
    assert_eq!(order, [0, 1, 2]);
}

#[test]
fn filters() {
    let web = ["web-7d9f8c6b5-abcde", "web-7d9f8c6b5-fghij"];
    assert_eq!(filtered(PODS, "web"), web);
    assert_eq!(filtered(PODS, "WEB"), [] as [&str; 0]);
    assert_eq!(filtered(PODS, "crash"), [web[1]]);
    assert_eq!(filtered(PODS, "Crash"), [web[1]]);
    assert_eq!(filtered(PODS, "web running"), [web[0]]);
    assert_eq!(filtered(PODS, "-web"), ["api-5f6d7c8b9-klmno", "db-0"]);
    assert_eq!(filtered(PODS, "status:crash"), [web[1]]);
    assert_eq!(filtered(PODS, "ST:run -age:d"), ["db-0"]);
    assert_eq!(filtered(PODS, "-status:run"), [web[1]]);
    // Only in that column.
    assert_eq!(filtered(PODS, "ready:web"), [] as [&str; 0]);
    // Still being typed.
    assert_eq!(filtered(PODS, "status: -").len(), 4);
    assert_eq!(filtered(PODS, "\"12 (3m\""), [web[1]]);
    assert_eq!(filtered(PODS, "12 (3m"), [web[1]]);
    // Not the name of a column.
    assert_eq!(filtered(SS, "1:8080"), ["LISTEN"]);
    assert_eq!(filtered(DOCKER, "containerid:1a"), ["1a2b3c4d5e6f"]);
    // An exact name wins over others that start like it.
    assert_eq!(filtered(PODS_ALL, "name:demo"), [] as [&str; 0]);
    assert_eq!(filtered(PODS_ALL, "names:demo"), ["demo", "demo"]);
}

#[test]
fn highlights() {
    let (lines, table) = table(PODS);
    let found = |query: &str, row: usize| -> Vec<&str> {
        let row = &table.rows[row];
        let line = &lines[row.line as usize];
        let ranges = Filter::parse(query, &table.columns).highlights(line, row);
        ranges.into_iter().map(|range| &line.text()[range]).collect()
    };
    assert_eq!(found("run web", 0), ["web", "Run"]);
    assert_eq!(found("status:n -x", 0), ["nn", "n"]);
    assert_eq!(found("web eb-", 0), ["web-"]);
    assert_eq!(found("", 0), [] as [&str; 0]);
}

#[test]
fn cells_of_lines() {
    let mut line = Line::default();
    for (c, cells) in [('a', 1), ('日', 2), ('e', 1), ('\u{301}', 0), ('\t', 3), ('z', 1)] {
        line.push(c, cells);
    }
    assert_eq!((line.width(), line.text()), (8, "a日e\u{301}\tz"));
    assert_eq!(line.slice(1..3), "日");
    assert_eq!(line.slice(3..4), "e\u{301}");
    assert_eq!(line.slice(4..99), "\tz");
    assert!(line.is_occupied(2) && !line.is_occupied(5) && !line.is_occupied(8));
    assert_eq!(line.trim(3..7), Some(3..4));
    assert_eq!(line.trim(0..8), Some(0..8));
    assert_eq!(line.trim(4..7), None);
    assert_eq!(Line::plain("ab  ").trim(0..usize::MAX), Some(0..2));
}

/// Prints how long a large table takes, for `cargo test --release -- --ignored --nocapture`.
#[test]
#[ignore = "measures"]
fn speed() {
    use std::time::Instant;
    let mut text = PS.lines().next().unwrap().to_owned() + "\n";
    for i in 0..20_000u32 {
        let n = i.wrapping_mul(2_654_435_761);
        text += &format!(
            "demo     {:>7} {:>4.1} {:>4.1} {:>6} {:>5} ?        Sl   10:{:02}   {}:{:02} /usr/bin/demo --worker {} --name web-{}\n",
            i,
            (n % 1000) as f32 / 10.,
            (n % 77) as f32 / 10.,
            n % 999_999,
            n % 99_999,
            n % 60,
            n % 100,
            n % 60,
            n,
            i % 500,
        );
    }
    let lines = lines(&text);
    let start = Instant::now();
    let tables = find(&lines);
    println!("find: {:?}", start.elapsed());
    let table = &tables[0];
    assert_eq!((table.rows.len(), table.columns.len()), (20_000, 11));
    for column in [5, 10] {
        let start = Instant::now();
        let sort = [SortKey { column, is_descending: true }];
        arrange(&lines, table, &sort, &Filter::default(), None);
        println!("sort by {}: {:?}", table.columns[column].name, start.elapsed());
    }
    for query in ["web-12", "command:web-12 -worker", "Nothing"] {
        let start = Instant::now();
        let filter = Filter::parse(query, &table.columns);
        let found = arrange(&lines, table, &[], &filter, None).len();
        println!("filter {query:?}: {found} rows, {:?}", start.elapsed());
    }
}
