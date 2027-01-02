//! The same over real ssh. `scripts/test-remote-files.sh` starts servers for it.

use std::process::Command;
use std::time::{Duration, Instant};

use tempfile::TempDir;

use super::super::agent::Agent;
use super::super::channel::is_final;
use super::super::route::{Route, Running};
use super::super::session::{News, Phase, Session};

pub struct There {
    pub route: Route,
    pub running: Running,
    /// What runs a program in a container from here, instead of ssh.
    pub outside: Option<Vec<String>>,
}

impl There {
    /// Run a command, as somebody else over there.
    fn run(&self, command: &str) -> String {
        let words = match &self.outside {
            Some(outside) => {
                let mut words = outside.clone();
                words.extend(["sh", "-c", command].map(Into::into));
                words
            },
            // The login shell can be any.
            None => {
                let command = format!("exec sh -c '{command}'");
                self.route.command(&self.running.words, &command).command
            },
        };
        let output = Command::new(&words[0]).args(&words[1..]).output().unwrap();
        assert!(output.status.success(), "{command}: {output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn connect(&self) -> Result<Agent, String> {
        Agent::connect(&self.route.program(&self.running)?, &mut |_| ()).map_err(|err| err.to_string())
    }
}

fn over_ssh(hops: &[&str], ssh: Vec<String>) -> There {
    let running = Running { words: ssh, ..Default::default() };
    There { route: Route::through(hops), running, outside: None }
}

/// Save something and do what follows from it.
fn upload(agent: &mut Agent, session: &mut Session, contents: &[u8]) -> Vec<News> {
    session.saved(std::sync::Arc::new(contents.to_vec()));
    go_on(agent, session)
}

fn go_on(agent: &mut Agent, session: &mut Session) -> Vec<News> {
    let mut news = Vec::new();
    while let Some(work) = session.work() {
        let (outcome, is_good) = work.run(Ok(agent));
        assert!(is_good);
        news.extend(session.finish(work, outcome, false));
    }
    news
}

pub fn edit(there: &There) {
    let mut agent = there.connect().unwrap();
    println!("      {:?}", agent.hello);
    assert_eq!(agent.hello.host.split('.').next(), Some(there.route.host.as_str()));

    let base = there.run("mktemp -d /tmp/files.XXXXXX").trim().to_owned();
    there.run(&format!(
        "cd {base} && printf old > a.txt && chmod 640 a.txt && mkdir -p sub/x sub/y"
    ));
    let path = format!("{base}/a.txt");
    let sub = format!("{base}/sub");
    let gone = format!("{base}/$(touch gone) '\n");
    let found = agent.stat(&[path.as_bytes(), sub.as_bytes(), gone.as_bytes()]).unwrap();
    assert_eq!(found[0].as_ref().unwrap().own.size, 3);
    assert!(found[1].is_some() && found[2].is_none());
    assert_eq!(agent.count(sub.as_bytes()).unwrap(), 2);
    let (mut entries, is_more) = agent.entries(base.as_bytes()).unwrap();
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let names: Vec<_> = entries.iter().map(|entry| (&*entry.name, entry.is_directory)).collect();
    assert_eq!((&names[..], is_more), (&[("a.txt", false), ("sub", true)][..], false));

    let local = TempDir::new().unwrap();
    let directory = local.path().join("a");
    let mut session =
        Session::open(&mut agent, path.as_bytes(), "x", directory, 50_000_000, &mut |_, _| ())
            .unwrap();
    assert_eq!(std::fs::read(&session.file).unwrap(), b"old");
    let news = upload(&mut agent, &mut session, b"mine");
    assert!(matches!(news[..], [News::Uploaded(_)]), "{:?}", session.phase);
    assert_eq!(
        there.run(&format!("cat {path}; ls -l {path}")).split(' ').next(),
        Some("mine-rw-r-----")
    );

    // Somebody else writes it, replaces it, and deletes it.
    for (other, contents) in [
        (format!("printf THEY > {path}"), "THEY"),
        (format!("printf THEM > {base}/b && mv {base}/b {path}"), "THEM"),
    ] {
        there.run(&other);
        upload(&mut agent, &mut session, format!("not over {contents}").as_bytes());
        assert!(matches!(session.phase, Phase::Conflict(_)), "{:?}", session.phase);
        assert_eq!(there.run(&format!("cat {path}")), contents);
        // The user agrees to replace what it is now.
        assert!(session.overwrite());
        go_on(&mut agent, &mut session);
        assert_eq!(session.phase, Phase::Clean);
        assert_eq!(there.run(&format!("cat {path}")), format!("not over {contents}"));
    }
    there.run(&format!("rm {path}"));
    upload(&mut agent, &mut session, b"after it was deleted");
    assert!(matches!(session.phase, Phase::Conflict(_)), "{:?}", session.phase);
    assert!(session.save_beside("x"));
    go_on(&mut agent, &mut session);
    assert_eq!(
        there.run(&format!("cd {base} && cat a.txt.claritty-x && ls -A")),
        "after it was deleteda.txt.claritty-x\nsub\n"
    );

    // Every byte, and more than fits into any buffer on the way.
    let large: Vec<u8> =
        (0..3_000_000_u32).map(|n| (n.wrapping_mul(2_654_435_761) >> 13) as u8).collect();
    there.run(&format!("printf small > {base}/large"));
    let mut session = Session::open(
        &mut agent,
        format!("{base}/large").as_bytes(),
        "x",
        local.path().join("b"),
        50_000_000,
        &mut |_, _| (),
    )
    .unwrap();
    let start = Instant::now();
    upload(&mut agent, &mut session, &large);
    assert_eq!(session.phase, Phase::Clean);
    let session = Session::open(
        &mut agent,
        format!("{base}/large").as_bytes(),
        "x",
        local.path().join("c"),
        50_000_000,
        &mut |_, _| (),
    )
    .unwrap();
    assert!(std::fs::read(&session.file).unwrap() == large);
    println!("      3 MB there and back in {:?}", start.elapsed());
    there.run(&format!("rm -r {base}"));
}

#[test]
#[ignore = "needs servers, see scripts/test-remote-files.sh"]
fn real_ssh() {
    let routes = std::env::var("CLARITTY_TEST_ROUTES").unwrap();
    let mut failed = Vec::new();
    for line in routes.lines() {
        let words: Vec<_> = line.split(' ').collect();
        let (kind, hops) = (words[0], &words[1..]);
        let mut ssh = vec!["ssh".to_owned()];
        if kind == "router" {
            ssh.extend(["-p".into(), "2222".into()]);
        }
        ssh.push(hops[0].into());
        let there = over_ssh(hops, ssh);
        let start = Instant::now();
        let result = std::panic::catch_unwind(|| match kind {
            "ok" => edit(&there),
            _ => {
                let reason = there.connect().unwrap_err();
                println!("      {reason}");
                // Nothing waits for an answer to a question.
                assert!(start.elapsed() < Duration::from_secs(12));
                assert_eq!(is_final(&reason), kind == "denied");
            },
        });
        println!(
            "{} {line} ({:?})",
            if result.is_ok() { "ok   " } else { "FAILED" },
            start.elapsed()
        );
        failed.extend(result.is_err().then_some(line));
    }
    assert!(failed.is_empty(), "{failed:?}");

    // The key of a host nobody has seen.
    let hop = routes.lines().find_map(|line| line.strip_prefix("ok ")).unwrap();
    let hop = hop.split(' ').next().unwrap();
    let ssh = ["ssh", "-o", "StrictHostKeyChecking=yes", hop].map(Into::into).to_vec();
    let reason = over_ssh(&[hop], ssh).connect().unwrap_err();
    assert!(is_final(&reason), "{reason}");
    println!("ok    unknown key: {reason}");
}
