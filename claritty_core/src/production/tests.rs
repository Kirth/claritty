use super::*;

fn strings(patterns: &[&str]) -> Vec<String> {
    patterns.iter().map(|pattern| pattern.to_string()).collect()
}

fn rules() -> Rules {
    Rules {
        hosts: strings(&["prod-*", "db-prod-*"]),
        kube_contexts: strings(&["live-*"]),
        ..Default::default()
    }
}

fn host(name: &str) -> Place {
    Place { hosts: strings(&[name]), ..Default::default() }
}

fn context(name: &str) -> Place {
    Place { active_context: Some(name.into()), ..Default::default() }
}

fn rule(rules: &Rules, line: &str, place: &Place) -> &'static str {
    rules.check(line, None, place).map_or("", |finding| finding.rule.name())
}

/// Lines and the rule they are caught by on a production host.
const RISKY: &[(&str, &str)] = &[
    ("rm -rf build", "rm"),
    ("rm -r build", "rm"),
    ("rm -R build", "rm"),
    ("rm -f file", "rm"),
    ("rm -vfr a b", "rm"),
    ("rm --recursive a", "rm"),
    ("rm --force a", "rm"),
    ("rm a -rf", "rm"),
    ("rm /*", "rm"),
    ("rm /*.old", "rm"),
    ("/bin/rm -rf x", "rm"),
    ("\\rm -rf x", "rm"),
    ("'rm' -rf x", "rm"),
    ("r\"m\" -rf x", "rm"),
    ("rm -r\"f\" x", "rm"),
    ("rm -rf \"$HOME/a b\"", "rm"),
    ("  rm -rf x  ", "rm"),
    ("dd if=/dev/zero of=/dev/sda bs=1M", "dd"),
    ("mkfs.ext4 /dev/sdb1", "mkfs"),
    ("mkfs -t xfs /dev/sdb1", "mkfs"),
    ("wipefs -a /dev/sdb", "mkfs"),
    ("fdisk /dev/sda", "partition"),
    ("parted /dev/sda mklabel gpt", "partition"),
    ("parted -s /dev/sda rm 1", "partition"),
    ("shutdown -h now", "shutdown"),
    ("reboot", "shutdown"),
    ("poweroff", "shutdown"),
    ("halt", "shutdown"),
    ("init 0", "shutdown"),
    ("init 6", "shutdown"),
    ("systemctl stop nginx", "systemctl"),
    ("systemctl --no-block restart nginx", "systemctl"),
    ("systemctl disable --now nginx", "systemctl"),
    ("systemctl mask nginx", "systemctl"),
    ("systemctl kill nginx", "systemctl"),
    ("systemctl isolate rescue.target", "systemctl"),
    ("systemctl reboot", "systemctl"),
    ("systemctl poweroff", "systemctl"),
    ("service nginx stop", "service"),
    ("service nginx restart", "service"),
    ("/etc/init.d/nginx restart", "service"),
    ("kill -9 123", "kill"),
    ("kill -KILL 123", "kill"),
    ("kill -SIGKILL 123", "kill"),
    ("kill -s KILL 123", "kill"),
    ("pkill nginx", "kill"),
    ("killall nginx", "kill"),
    ("kubectl delete pod web-1", "kubectl"),
    ("kubectl -n web delete pod web-1", "kubectl"),
    ("kubectl --namespace=web delete pod web-1", "kubectl"),
    ("kubectl --context dev delete pod web-1", "kubectl"),
    ("kubectl drain node-1", "kubectl"),
    ("kubectl cordon node-1", "kubectl"),
    ("kubectl scale deploy/web --replicas=0", "kubectl"),
    ("kubectl apply -f web.yaml", "kubectl"),
    ("kubectl replace -f web.yaml", "kubectl"),
    ("kubectl patch deploy web -p '{}'", "kubectl"),
    ("kubectl edit deploy web", "kubectl"),
    ("kubectl rollout restart deploy/web", "kubectl"),
    ("kubectl rollout undo deploy/web", "kubectl"),
    ("kubectl exec -it web-1 -- rm -rf /data", "rm"),
    ("kubectl exec web-1 -c app -- sh -c 'cd /data && rm -rf x'", "rm"),
    ("helm uninstall web", "helm"),
    ("helm -n web delete web", "helm"),
    ("helm upgrade web ./chart", "helm"),
    ("helm rollback web 1", "helm"),
    ("terraform apply", "terraform"),
    ("terraform -chdir=infra destroy", "terraform"),
    ("terraform import a.b c", "terraform"),
    ("terraform state rm a.b", "terraform"),
    ("terraform taint a.b", "terraform"),
    ("tofu apply -auto-approve", "terraform"),
    ("docker rm -f web", "docker"),
    ("docker rmi web", "docker"),
    ("docker container rm web", "docker"),
    ("docker stop web", "docker"),
    ("podman kill web", "docker"),
    ("docker system prune -a", "docker"),
    ("docker volume rm data", "docker"),
    ("crictl rm abc", "docker"),
    ("ctr -n k8s.io containers rm abc", "docker"),
    ("docker exec -it web rm -rf /data", "rm"),
    ("git push --force", "git"),
    ("git push -f origin main", "git"),
    ("git push --force-with-lease", "git"),
    ("git -C repo reset --hard HEAD~1", "git"),
    ("git clean -fdx", "git"),
    ("chmod -R 777 /srv", "chmod"),
    ("chown -R www: /srv", "chmod"),
    ("echo x > /etc/hosts", "redirect"),
    ("echo x >/etc/hosts", "redirect"),
    ("> /var/lib/x/state", "redirect"),
    ("cat a 1> /boot/x", "redirect"),
    ("echo x >| '/usr/lib/x'", "redirect"),
    ("echo x &> /etc/x", "redirect"),
    ("echo x | sudo tee /etc/hosts", "redirect"),
    ("psql -c 'DROP TABLE users'", "sql"),
    ("psql -c \"drop table users\"", "sql"),
    ("psql -c 'SELECT 1; TRUNCATE users'", "sql"),
    ("mysql -e 'DELETE FROM users'", "sql"),
    ("mysql -e'DROP DATABASE x'", "sql"),
    ("mariadb --execute='ALTER TABLE a ADD b INT'", "sql"),
    ("sqlite3 a.db 'delete from users;'", "sql"),
    ("clickhouse-client -q 'DROP TABLE a'", "sql"),
    ("echo 'DROP TABLE users' | psql", "sql"),
    ("psql <<< 'DROP TABLE users'", "sql"),
    ("psql <<EOF\nDROP TABLE users;\nEOF", "sql"),
    ("iptables -F", "firewall"),
    ("iptables -t nat -D POSTROUTING 1", "firewall"),
    ("nft flush ruleset", "firewall"),
    ("nft delete table inet x", "firewall"),
    ("ip link set eth0 down", "network"),
    ("ip l set dev eth0 down", "network"),
    ("ifdown eth0", "network"),
    ("crontab -r", "crontab"),
    ("userdel demo", "user"),
    ("passwd root", "user"),
    ("apt remove nginx", "packages"),
    ("apt-get -y purge nginx", "packages"),
    ("apt autoremove", "packages"),
    ("apt upgrade", "packages"),
    ("apt-get dist-upgrade", "packages"),
    ("dnf upgrade", "packages"),
    ("yum remove nginx", "packages"),
    ("zypper remove nginx", "packages"),
    ("apk upgrade", "packages"),
    ("nixos-rebuild switch --flake .", "nixos-rebuild"),
    ("nixos-rebuild boot", "nixos-rebuild"),
    ("find . -name '*.log' -delete", "find"),
    ("find . -exec rm {} \\;", "find"),
    ("find . -exec chmod -R 777 {} +", "chmod"),
    ("truncate -s 0 log", "truncate"),
    ("shred key", "truncate"),
    ("cp a /etc/hosts", "overwrite"),
    ("mv a b /boot/", "overwrite"),
    ("cp -t /etc a b", "overwrite"),
    // What is in front of a command.
    ("sudo rm -rf x", "rm"),
    ("sudo -u demo rm -rf x", "rm"),
    ("sudo -n -- rm -rf x", "rm"),
    ("doas rm -rf x", "rm"),
    ("env A=1 B=2 rm -rf x", "rm"),
    ("A=1 rm -rf x", "rm"),
    ("A='b c' sudo env C=1 nohup rm -rf x", "rm"),
    ("nohup rm -rf x &", "rm"),
    ("time rm -rf x", "rm"),
    ("nice -n 19 rm -rf x", "rm"),
    ("command rm -rf x", "rm"),
    ("exec rm -rf x", "rm"),
    ("watch -n 5 'rm -rf x'", "rm"),
    ("watch rm -rf x", "rm"),
    ("ls | xargs rm -rf", "rm"),
    ("ls | xargs -n 1 -I {} sh -c 'rm -rf {}'", "rm"),
    ("timeout -k 1 10 rm -rf x", "rm"),
    ("eval 'rm -rf x'", "rm"),
    // Lists, pipelines and what is nested.
    ("cd x && rm -rf y", "rm"),
    ("cd x&&rm -rf y", "rm"),
    ("ls; rm -rf y", "rm"),
    ("ls\nrm -rf y", "rm"),
    ("ls | rm -rf y", "rm"),
    ("ls || rm -rf y", "rm"),
    ("sleep 1 & rm -rf y", "rm"),
    ("(rm -rf y)", "rm"),
    ("{ rm -rf y; }", "rm"),
    ("! rm -rf y", "rm"),
    ("if true; then rm -rf y; fi", "rm"),
    ("for x in a b; do rm -rf $x; done", "rm"),
    ("f() { rm -rf y; }", "rm"),
    ("echo $(rm -rf y)", "rm"),
    ("echo \"a $(rm -rf y) b\"", "rm"),
    ("echo `rm -rf y`", "rm"),
    ("echo \"`rm -rf y`\"", "rm"),
    ("echo $(echo $(rm -rf y))", "rm"),
    ("cat <(rm -rf y)", "rm"),
    ("bash -c 'rm -rf y'", "rm"),
    ("bash -lc \"cd /x; rm -rf y\"", "rm"),
    ("sudo sh -c 'echo x > /etc/hosts'", "redirect"),
    ("su -c 'rm -rf y'", "rm"),
    ("echo 'rm -rf y' | sh", "rm"),
    ("bash <<EOF\nrm -rf y\nEOF", "rm"),
    ("bash <<< 'rm -rf y'", "rm"),
    ("nix-shell --run 'rm -rf y'", "rm"),
    ("rm -rf y # comment", "rm"),
    ("ls # don't\nrm -rf y", "rm"),
    ("ls # x; rm -rf y", "rm"),
    ("rm \\\n -rf y", "rm"),
    ("echo $((1 << 2))\nrm -rf y", "rm"),
    // Only the shell knows.
    ("!!", "unknown"),
    ("sudo !!", "unknown"),
    ("!rm", "unknown"),
    ("^ls^rm", "unknown"),
];

/// Lines that run at once on a production host.
const SAFE: &[&str] = &[
    "",
    "   ",
    "ls",
    "ls -la /etc",
    "rm file",
    "rm -i file",
    "rm -- -rf",
    "rm *.log",
    "rmdir x",
    "echo rm -rf /",
    "echo 'rm -rf /'",
    "echo \"rm -rf /\"",
    "echo 'a; rm -rf /'",
    "echo 'it'\\''s; rm -rf /'",
    "echo a\\;rm -rf",
    "grep -rf patterns .",
    "man rm",
    "command -v rm",
    "dd if=/dev/sda bs=1M count=1",
    "dd if=/dev/sda of=/dev/null",
    "wipefs /dev/sdb",
    "fdisk -l",
    "parted -l",
    "shutdown -c",
    "init 3",
    "systemctl status nginx",
    "systemctl list-units",
    "systemctl start nginx",
    "service nginx status",
    "kill 123",
    "kill -TERM 9",
    "kill -15 123",
    "killall -l",
    "kubectl get pods",
    "kubectl get pods delete",
    "kubectl -n delete get pods",
    "kubectl logs -f web-1",
    "kubectl rollout status deploy/web",
    "kubectl delete pod web-1 --dry-run=client",
    "kubectl exec -it web-1 -- bash",
    "kubectl exec web-1 -- ls",
    "helm list",
    "helm upgrade web . --dry-run",
    "terraform plan -destroy",
    "terraform state list",
    "docker ps",
    "docker run --rm web",
    "docker logs web",
    "git push",
    "git push origin main",
    "git reset HEAD~1",
    "git clean -n",
    "git clean -nfd",
    "git commit -m 'rm -rf; git push --force'",
    "chmod 644 file",
    "echo x >> /etc/hosts",
    "echo x > /tmp/x",
    "echo x > /etcetera",
    "ls 2>/dev/null",
    "ls > /dev/null 2>&1",
    "tee -a /etc/hosts",
    "psql -c 'SELECT 1'",
    "psql -c 'DELETE FROM users WHERE id = 1'",
    "psql -c \"SELECT 'drop table x'\"",
    "psql drop",
    "mysql -h db -u root -p",
    "iptables -L",
    "nft list ruleset",
    "ip link set eth0 up",
    "ip addr show",
    "crontab -l",
    "passwd -S demo",
    "apt update",
    "apt install nginx",
    "apt-get -s upgrade",
    "dnf search remove",
    "nixos-rebuild build",
    "find . -name x",
    "find . -exec ls {} \\;",
    "cp /etc/hosts /tmp",
    "mv a b",
    "sudo -i",
    "sudo ls",
    "bash",
    "bash script.sh",
    "bash -c 'echo hi'",
    "ssh prod-2",
    "ssh staging-1 'rm -rf x'",
    "cat <<EOF\nrm -rf x\nEOF",
    "rm --help",
    "[ ! -f x ]",
    "[ a != b ]",
    "echo 'wow!x'",
    "echo \"wow!\"",
    "echo $!",
    "ls [!a]*",
];

#[test]
fn risky_and_safe_commands() {
    let (rules, place) = (rules(), host("prod-1"));
    for (line, expected) in RISKY {
        assert_eq!(rule(&rules, line, &place), *expected, "{line}");
        // Nothing is risky elsewhere.
        assert_eq!(rule(&rules, line, &host("staging-1")), "", "{line}");
        assert_eq!(rule(&Rules::default(), line, &place), "", "{line}");
    }
    for line in SAFE {
        assert_eq!(rule(&rules, line, &place), "", "{line}");
    }
}

#[test]
fn numbers_are_stable() {
    for (index, (name, description)) in RULES.iter().enumerate() {
        let id = RuleId::from_name(name).unwrap();
        assert_eq!((usize::from(id.number()), id.name()), (index + 1, *name));
        assert!(!description.is_empty());
    }
    assert_eq!(RuleId::from_name("rm").unwrap().number(), 1);
    assert_eq!(RuleId::from_name("untracked").unwrap().number(), 30);
}

#[test]
fn the_place_of_the_command_counts() {
    let rules = rules();
    let local = Place::default();
    for (line, expected) in [
        ("ssh prod-1 'rm -rf x'", "rm"),
        ("ssh prod-1 rm -rf x", "rm"),
        ("ssh demo@prod-1 'cd a && sudo rm -rf x'", "rm"),
        ("ssh -p 22 -J jump PROD-1 reboot", "shutdown"),
        ("ssh ssh://demo@prod-1:22 reboot", "shutdown"),
        ("sudo ssh prod-1 reboot", "shutdown"),
        ("ssh staging-1 ssh prod-1 reboot", "shutdown"),
        ("echo reboot | ssh prod-1", "shutdown"),
        ("ssh prod-1 <<EOF\nrm -rf x\nEOF", "rm"),
        ("ssh prod-1 bash -s <<EOF\nrm -rf x\nEOF", "rm"),
        ("kubectl --context live-eu delete pod x", "kubectl"),
        ("kubectl delete pod x --context=live-eu", "kubectl"),
        ("helm --kube-context live-eu uninstall x", "helm"),
        ("kubectl --context live-eu exec x -- rm -rf y", "rm"),
        ("ssh prod-1 uptime", ""),
        ("ssh -J prod-1 staging-1 reboot", ""),
        ("ssh prod-1 && reboot", ""),
        ("ssh staging-1 'reboot' prod-1", ""),
        ("kubectl delete pod x", ""),
        ("kubectl --context dev delete pod live-eu", ""),
        ("rm -rf x", ""),
    ] {
        assert_eq!(rule(&rules, line, &local), expected, "{line}");
    }

    // Behind a production host is another one.
    assert_eq!(rule(&rules, "ssh staging-1 reboot", &host("prod-1")), "");

    // A production context that is active is about the cluster, not about files here.
    let live = context("LIVE-eu");
    for (line, expected) in [
        ("kubectl delete pod x", "kubectl"),
        ("sudo kubectl delete pod x", "kubectl"),
        ("helm uninstall x", "helm"),
        ("kubectl exec x -- rm -rf y", "rm"),
        ("kubectl exec x rm -- -rf", ""),
        ("kubectl --context dev delete pod x", ""),
        ("kubectl get pods", ""),
        ("rm -rf x", ""),
        ("ssh staging-1 kubectl delete pod x", ""),
        ("!!", "unknown"),
    ] {
        assert_eq!(rule(&rules, line, &live), expected, "{line}");
    }

    let inside = Place { contexts: strings(&["live-eu"]), ..Default::default() };
    assert_eq!(rule(&rules, "rm -rf x", &inside), "rm");
}

#[test]
fn production_names() {
    let rules = rules();
    let name = |place: &Place| rules.production(place).map(str::to_owned);
    assert_eq!(name(&host("Prod-1")).as_deref(), Some("Prod-1"));
    assert_eq!(name(&host("prod")), None);
    assert_eq!(name(&context("live-eu")).as_deref(), Some("live-eu"));
    assert_eq!(rules.production_inside(&context("live-eu")), None);
    let several = Place { hosts: strings(&["10.0.0.1", "db-prod-1"]), ..Default::default() };
    assert_eq!(name(&several).as_deref(), Some("db-prod-1"));
    let off = Rules { enabled: false, ..rules.clone() };
    assert_eq!(off.production(&host("prod-1")), None);
    assert!(rules.is_active() && !off.is_active() && !Rules::default().is_active());

    let finding = rules.check("rm -rf x", None, &several).unwrap();
    assert_eq!(finding.name, "db-prod-1");
    assert_eq!(finding.reason, "deletes files recursively");
}

#[test]
fn configured_exceptions() {
    let place = host("prod-1");
    let with = |change: fn(&mut Rules)| {
        let mut rules = rules();
        change(&mut rules);
        rules
    };

    let disabled = with(|rules| rules.disable = strings(&["rm"]));
    assert_eq!(rule(&disabled, "rm -rf x", &place), "");
    assert_eq!(rule(&disabled, "rm -rf x; reboot", &place), "shutdown");

    let allowed = with(|rules| rules.allow = strings(&["rm -rf /tmp/*", "ssh * reboot"]));
    assert_eq!(rule(&allowed, "rm -rf /tmp/x", &place), "");
    assert_eq!(rule(&allowed, "cd /; rm -rf /tmp/x", &place), "");
    assert_eq!(rule(&allowed, "ssh prod-2 reboot", &place), "");
    // An exception is for one command, not for the whole line.
    assert_eq!(rule(&allowed, "rm -rf /tmp/x; rm -rf /srv", &place), "rm");
    assert_eq!(rule(&allowed, "rm -rf /tmp/$(rm -rf /srv)", &place), "rm");

    let confirm = with(|rules| rules.confirm = strings(&["deploy*", "*--yes*"]));
    assert_eq!(rule(&confirm, "deploy web", &place), "confirm");
    assert_eq!(rule(&confirm, "cd x; deploy web", &place), "confirm");
    assert_eq!(rule(&confirm, "tool --yes", &place), "confirm");
    assert_eq!(rule(&confirm, "ls", &place), "");
    assert_eq!(rule(&confirm, "deploy web", &host("dev")), "");
    assert_eq!(rule(&confirm, "deploy web", &context("live-eu")), "confirm");

    let all = with(|rules| rules.confirm_all = true);
    for line in ["ls | grep x", "kubectl get pods", "cd /etc && cat hosts", "", "git log"] {
        assert_eq!(rule(&all, line, &place), "", "{line}");
    }
    for line in ["./deploy", "echo x > y", "vim x", "kubectl run x", "sudo touch x"] {
        assert_eq!(rule(&all, line, &place), "confirm-all", "{line}");
    }
    assert_eq!(rule(&all, "rm -rf x", &place), "rm");
}

#[test]
fn aliases() {
    let (rules, place) = (rules(), host("prod-1"));
    let check = |line, alias, place: &Place| {
        rules.check(line, Some(alias), place).map_or("", |finding| finding.rule.name())
    };
    assert_eq!(check("k delete pod x", "kubectl", &place), "kubectl");
    assert_eq!(check("wipe x", "rm -rf", &place), "rm");
    let local = Place::default();
    assert_eq!(check("p1 reboot", "ssh prod-1", &local), "shutdown");
    assert_eq!(check("ll", "ls -l", &place), "");
}

#[test]
fn places() {
    let place = places_of("ssh -J a demo@prod-1", None, None, false);
    assert_eq!(place.hosts, ["prod-1", "demo@prod-1"]);
    let place = places_of("cd x && sudo ssh one; ssh two uptime", None, None, false);
    assert_eq!(place.hosts, ["one", "two"]);
    assert_eq!(places_of("p", Some("ssh prod-1"), None, false).hosts, ["prod-1"]);
    let place = places_of("kubectl --context live-eu exec -it x -- sh", None, Some("dev"), false);
    assert_eq!(place.contexts, ["live-eu"]);
    let place = places_of("kubectl exec -it x -- sh", None, Some("dev"), false);
    assert_eq!(place.contexts, ["dev"]);
    assert_eq!(places_of("ls", None, Some("dev"), false), Place::default());

    // Only where a shell is started.
    let place = places_of("ssh one uptime; ssh two; kubectl exec x -- ls", None, Some("dev"), true);
    assert_eq!((place.hosts, place.contexts), (strings(&["two"]), vec![]));
    let place = places_of("kubectl exec x -- /bin/sh", None, Some("dev"), true);
    assert_eq!(place.contexts, ["dev"]);
}

#[test]
fn long_and_deep_lines() {
    let (rules, place) = (rules(), host("prod-1"));
    let long = format!("echo {}", "x".repeat(MAX_CHECKED_BYTES));
    assert_eq!(rule(&rules, &long, &place), "unknown");
    assert_eq!(rule(&rules, &long, &host("dev")), "");
    let deep = format!("echo {}x{}", "$(".repeat(1000), ")".repeat(1000));
    assert_eq!(rule(&rules, &deep, &place), "unknown");
    assert_eq!(rule(&rules, &"eval ".repeat(700), &place), "unknown");
}

/// Whatever is typed, reading it ends.
#[test]
fn random_lines() {
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut random = move |limit: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % limit as u64) as usize
    };
    let parts = [
        "rm",
        "-rf",
        " ",
        " ",
        " ",
        "$(",
        ")",
        "`",
        "'",
        "\"",
        "\\",
        "\n",
        ";",
        "&",
        "|",
        "<<",
        "<<<",
        "EOF",
        ">",
        ">>",
        "&>",
        "ssh",
        "prod-1",
        "kubectl",
        "exec",
        "--",
        "sudo",
        "-u",
        "env",
        "A=1",
        "bash",
        "-c",
        "find",
        "-exec",
        "{}",
        "watch",
        "eval",
        "xargs",
        "(",
        "{",
        "}",
        "#",
        "!",
        "^",
        "$",
        "日本",
        "\u{0}",
        "\u{fffd}",
        "timeout",
        "function",
        "docker",
        "psql",
        "DROP",
        "--context",
    ];
    let rules = Rules { confirm_all: true, confirm: strings(&["*x*y*"]), ..rules() };
    for _ in 0..20_000 {
        let line: String = (0..random(24)).map(|_| parts[random(parts.len())]).collect();
        let _ = rules.check(&line, None, &host("prod-1"));
        let _ = rules.check(&line, Some("ssh prod-1"), &context("live-eu"));
        let _ = places_of(&line, None, None, true);
    }
    for _ in 0..5_000 {
        let bytes: Vec<u8> = (0..random(64)).map(|_| random(256) as u8).collect();
        let _ = rules.check(&String::from_utf8_lossy(&bytes), None, &host("prod-1"));
    }
}
