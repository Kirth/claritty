//! Tests for what the scripts report about the environment, context rows and the managed prompt.

use alacritty_terminal::term::blocks::ContextChange;
use claritty_core::{EnvironmentKey, RowKind};

use super::*;

/// Shells with their startup file.
const SHELLS: [(&str, &str); 3] =
    [("zsh", ".zshrc"), ("bash", ".bashrc"), ("fish", ".config/fish/config.fish")];

/// The prompt in these tests, which nothing else prints.
const SYMBOL: &str = "M>";

/// What Claritty sets, with the prompt and context rows turned on.
const MANAGED: [(&str, &str); 3] =
    [(ENV_PROMPT, "managed"), (ENV_PROMPT_SYMBOL, SYMBOL), (ENV_CONTEXT_ROWS, "1")];

/// The same with the user's prompt.
const ROWS_ONLY: [(&str, &str); 2] = [(ENV_PROMPT, "user"), (ENV_CONTEXT_ROWS, "1")];

/// Written by hand, in the ways kubectl and others do it.
const KUBECONFIG: &str = r#"apiVersion: v1
clusters:
- cluster:
    server: https://example.org
  name: prod
contexts:
- context:
    cluster: staging
    namespace: wrong
    user: admin
  name: staging
- context:
    cluster: prod
    extensions:
    - extension:
        name: also-wrong
      name: more
    namespace: "web shop"
    user: admin
  name: admin@prod
current-context: admin@prod
kind: Config
users:
- name: admin
"#;

const KUBECONFIG_INDENTED: &str = "current-context: 'b'\ncontexts:\n  - name: a\n    context:\n      \
                                   namespace: one\n  - name: b\n    context:\n      cluster: x\n";

/// Start a shell and wait for its first prompt.
fn start(name: &str, home: &Home, env: &[(&str, &str)], size: (u16, u16)) -> Option<Session> {
    let shell = find_shell(name)?;
    let mut session = Session::start_sized(&shell, &[], home, home.env(env), true, size);
    settle_prompt(&mut session, 1, name);
    Some(session)
}

fn settle_prompt(session: &mut Session, blocks: usize, what: &str) {
    session.settle(what, |session| {
        session.term.blocks().len() == blocks && session.term.prompt_input_is_empty() == Some(true)
    });
}

/// Run a command and wait for the next prompt.
fn enter(session: &mut Session, command: &str) {
    // Clearing the screen forgets blocks, so do not count them.
    let last = |session: &Session| session.term.blocks().last_finished().map(|block| block.id);
    let before = last(session);
    session.send(&format!("{command}\r"));
    session.settle(command, |session| {
        last(session) != before && session.term.prompt_input_is_empty() == Some(true)
    });
}

/// The context rows with the command they belong to and why they are there. Checks that they are
/// empty, and right above a prompt.
fn context_rows(session: &Session) -> Vec<(Option<String>, Option<ContextChange>)> {
    let term = &session.term;
    let marks: Vec<_> = term.row_marks(term.topmost_line(), term.bottommost_line()).collect();
    let rows = marks.iter().filter(|(_, mark)| mark.kind == RowKind::Context);
    rows.map(|(line, mark)| {
        let state = || format!("{line:?}\n{}\n{}", session.screen().join("\n"), session.dump());
        assert!(term.grid()[*line].into_iter().all(|cell| cell.c == ' '), "{}", state());
        assert!(
            marks.iter().any(|(other, prompt)| *other == *line + 1
                && prompt.block == mark.block
                && prompt.kind == RowKind::Prompt),
            "{}",
            state()
        );
        let block = term.block(mark.block).unwrap();
        (block.command.clone(), block.context_change)
    })
    .collect()
}

/// The row the cursor is on.
fn cursor_row(session: &Session) -> String {
    session.screen()[session.term.grid().cursor.point.line.0 as usize].clone()
}

fn git(directory: &Path, args: &[&str]) {
    let status = std::process::Command::new("git")
        .current_dir(directory)
        .args(["-c", "user.name=test", "-c", "user.email=test@example.org"])
        .args(["-c", "init.defaultBranch=main", "-c", "commit.gpgsign=false"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "git {args:?}");
}

/// Export a variable in the syntax of a shell.
fn export(shell: &str, key: &str, value: &str) -> String {
    match shell {
        "fish" => format!("set -gx {key} '{value}'"),
        _ => format!("export {key}='{value}'"),
    }
}

fn unset(shell: &str, key: &str) -> String {
    if shell == "fish" { format!("set -e {key}") } else { format!("unset {key}") }
}

/// Run a test for all shells at once.
fn for_all_shells(test: impl Fn(&str, &str) + Sync) {
    std::thread::scope(|scope| {
        for (shell, rc) in SHELLS {
            let test = &test;
            scope.spawn(move || test(shell, rc));
        }
    });
}

#[test]
fn environment_is_reported() {
    use EnvironmentKey as Key;

    for_all_shells(|shell, _| {
        let home = Home::new(&[
            ("kube/one", KUBECONFIG),
            ("kube/two", KUBECONFIG_INDENTED),
            (".kube/config", "current-context: \"\"\n"),
        ]);
        let kube = |name: &str| format!("{}/kube/{name}", home.path().display());
        let env = [
            ("IN_NIX_SHELL", "impure"),
            ("name", "dev shell&x=y"),
            ("DIRENV_DIR", "-/tmp/ä"),
            ("AWS_PROFILE", "prod"),
            ("AWS_VAULT", "vault"),
            ("CLOUDSDK_ACTIVE_CONFIG_NAME", "gcloud"),
            ("AZURE_SUBSCRIPTION_NAME", "azure"),
            ("VIRTUAL_ENV", "/some/where/venv"),
            ("CONDA_DEFAULT_ENV", "base"),
            ("UNRELATED_SECRET", "hunter2"),
        ];
        let Some(mut session) = start(shell, &home, &env, (250, 50)) else { return };
        let facts = |session: &Session| -> Vec<_> {
            let environment = session.term.shell_environment();
            environment.iter().map(|(key, value)| (key, value.to_owned())).collect()
        };
        let expected = [
            (Key::NixShell, "impure"),
            (Key::NixName, "dev shell&x=y"),
            (Key::Direnv, "/tmp/ä"),
            (Key::AwsProfile, "prod"),
            (Key::AwsVault, "vault"),
            (Key::GoogleCloud, "gcloud"),
            (Key::AzureSubscription, "azure"),
            (Key::VirtualEnv, "venv"),
        ]
        .map(|(key, value)| (key, value.to_owned()));
        assert_eq!(facts(&session), expected, "{shell}\n{}", session.dump());
        assert_eq!(session.term.shell_home(), home.path().to_str(), "{shell}");
        assert!(!session.dump().contains("hunter2"));

        let get =
            |session: &Session, key| session.term.shell_environment().get(key).map(String::from);
        enter(&mut session, &export(shell, "KUBECONFIG", &format!("{}:/missing", kube("one"))));
        assert_eq!(get(&session, Key::KubeContext).as_deref(), Some("admin@prod"), "{shell}");
        assert_eq!(get(&session, Key::KubeNamespace).as_deref(), Some("web shop"), "{shell}");
        let files = format!("{}:/missing", kube("one"));
        assert_eq!(get(&session, Key::Kubeconfig), Some(files), "{shell}");

        enter(&mut session, &export(shell, "KUBECONFIG", &kube("two")));
        assert_eq!(get(&session, Key::KubeContext).as_deref(), Some("b"), "{shell}");
        assert_eq!(get(&session, Key::KubeNamespace), None, "{shell}");

        // The file changes.
        enter(&mut session, "sed -i \"s/'b'/a/\" \"$KUBECONFIG\"");
        assert_eq!(get(&session, Key::KubeContext).as_deref(), Some("a"), "{shell}");
        assert_eq!(get(&session, Key::KubeNamespace).as_deref(), Some("one"), "{shell}");

        enter(&mut session, &unset(shell, "KUBECONFIG"));
        assert_eq!(get(&session, Key::KubeContext), None, "{shell}");
        assert_eq!(get(&session, Key::Kubeconfig), None, "{shell}");

        enter(&mut session, &export(shell, "OS_CLOUD", "cloud"));
        assert_eq!(get(&session, Key::OpenStackCloud).as_deref(), Some("cloud"), "{shell}");

        // Values that are too long are left out, the others stay.
        enter(&mut session, &export(shell, "AWS_PROFILE", &"x".repeat(300)));
        assert_eq!(get(&session, Key::AwsProfile), None, "{shell}");
        assert_eq!(get(&session, Key::AwsVault).as_deref(), Some("vault"), "{shell}");
        session.finish();
    });
}

#[test]
fn branch_is_reported() {
    for_all_shells(|shell, _| {
        let home = Home::new(&[("repo/a/b/file", ""), ("bare/.git", "gitdir: /missing\n")]);
        let repo = home.path().join("repo");
        git(&repo, &["init"]);
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-m", "one"]);
        git(&repo, &["worktree", "add", "-b", "feat/ä", "../tree"]);
        git(&repo, &["branch", "other"]);
        let hash = std::process::Command::new("git")
            .current_dir(&repo)
            .args(["rev-parse", "HEAD"])
            .output()
            .unwrap();
        let hash = String::from_utf8(hash.stdout).unwrap()[..7].to_owned();

        let Some(mut session) = start(shell, &home, &[], (250, 50)) else { return };
        let branch = |session: &Session| session.term.shell_environment().branch.clone();
        assert_eq!(branch(&session), None);
        for (command, expected) in [
            ("cd repo", Some("main")),
            ("cd a/b", Some("main")),
            ("git switch -q other", Some("other")),
            ("git checkout -q --detach", Some(hash.as_str())),
            ("cd ../../../tree", Some("feat/ä")),
            ("cd ../bare", None),
            ("cd /", None),
        ] {
            enter(&mut session, command);
            assert_eq!(branch(&session).as_deref(), expected, "{shell}: {command}");
        }
        session.finish();
    });
}

#[test]
fn context_rows_show_changes() {
    for_all_shells(|shell, rc| {
        let fish = "set -g fish_greeting\nfunction fish_prompt; printf '> '; end\n";
        let startup = if shell == "fish" { fish } else { "PS1='> '\n" };
        for env in [&MANAGED[..], &ROWS_ONLY[..]] {
            let home = Home::new(&[(rc, startup), ("repo/file", "")]);
            let repo = home.path().join("repo");
            git(&repo, &["init"]);
            git(&repo, &["add", "."]);
            git(&repo, &["commit", "-m", "one"]);
            git(&repo, &["branch", "other"]);

            let Some(mut session) = start(shell, &home, env, (100, 60)) else { return };
            assert_eq!(context_rows(&session).len(), 1, "{shell}\n{}", session.dump());
            enter(&mut session, "true");
            enter(&mut session, "false");
            assert_eq!(context_rows(&session).len(), 1, "{shell}");
            // Neither an empty line nor Ctrl+C are a reason for another row.
            let blocks = session.term.blocks().len();
            session.send("\r");
            session
                .settle("empty line", |session| session.term.prompt_input_is_empty() == Some(true));
            session.send("ab\x03");
            session.settle("cancelled line", |session| {
                session.term.prompt_input_is_empty() == Some(true)
            });
            assert!(session.term.blocks().len() >= blocks);
            assert_eq!(context_rows(&session).len(), 1, "{shell}");

            enter(&mut session, "cd repo");
            enter(&mut session, "git switch -q other");
            enter(&mut session, &export(shell, "AWS_PROFILE", "prod"));
            enter(&mut session, "true");
            let reasons: Vec<_> =
                context_rows(&session).into_iter().skip(1).map(|(_, change)| change).collect();
            let expected = [
                ContextChange::Directory,
                ContextChange::Branch,
                ContextChange::Environment(EnvironmentKey::AwsProfile),
            ]
            .map(Some);
            assert_eq!(reasons, expected, "{shell}\n{}", session.dump());

            // The row comes back when the screen was cleared, and only then.
            for clear in ["clear", "true; clear"] {
                enter(&mut session, clear);
                assert_eq!(context_rows(&session).len(), 1, "{shell}: {clear}\n{}", session.dump());
                enter(&mut session, "true");
                assert_eq!(context_rows(&session).len(), 1, "{shell}: {clear}");
            }
            for _ in 0..2 {
                session.send("\x0c");
                let what = format!("{shell} {env:?}: Ctrl+L");
                session.settle(&what, |session| {
                    let visible = session.term.row_marks(Line(0), session.term.bottommost_line());
                    visible.filter(|(_, mark)| mark.kind == RowKind::Context).count() == 1
                        && session.term.prompt_input_is_empty() == Some(true)
                        && session.term.grid().cursor.point.line == Line(1)
                });
            }
            context_rows(&session);
            session.finish();
        }

        // Turned off.
        let home = Home::new(&[(rc, startup)]);
        let env = [(ENV_PROMPT, "managed"), (ENV_CONTEXT_ROWS, "0")];
        let Some(mut session) = start(shell, &home, &env, (100, 30)) else { return };
        enter(&mut session, "cd /");
        assert_eq!(context_rows(&session), [], "{shell}");
        session.finish();
    });
}

/// Go through what users do at a managed prompt, with something else wanting to set the prompt.
/// Returns what is wrong.
fn check_managed(shell: &str, home: &Home, env: &[(&str, &str)]) {
    let mut all = MANAGED.to_vec();
    all.extend_from_slice(env);
    let Some(mut session) = start(shell, home, &all, (100, 40)) else { return };

    // The symbol and nothing else, with a color for the status.
    let check = |session: &Session, color: &str, what: &str| {
        let state =
            || format!("{shell}: {what}\n{}\n{}", session.screen().join("\n"), session.dump());
        assert_eq!(cursor_row(session), SYMBOL, "{}", state());
        let dump = session.dump();
        let prompt = format!("\\e[1;{color}m{SYMBOL}");
        assert!(dump.rfind(&prompt) > dump.rfind("133;D"), "{prompt}\n{}", state());
        context_rows(session);
    };
    check(&session, "36", "first prompt");

    enter(&mut session, "false");
    check(&session, "31", "after a failure");
    enter(&mut session, "true");
    check(&session, "36", "after success");

    session.send("ls /nothing");
    session.settle("typing", |session| {
        cursor_row(session) == format!("{SYMBOL} ls /nothing")
            && session.term.prompt_input_is_empty() == Some(false)
    });
    session.send("\x15");
    session.settle("erasing", |session| session.term.prompt_input_is_empty() == Some(true));
    check(&session, "36", "after erasing");

    enter(&mut session, "cd /");
    check(&session, "36", "after a change of the directory");
    assert_eq!(context_rows(&session).len(), 2, "{shell}\n{}", session.dump());

    // The rows of finished commands show the same prompt.
    let commands = ["false", "true", "cd /"].map(|command| format!("{SYMBOL} {command}"));
    let screen = session.screen();
    let shown: Vec<_> = screen.iter().filter(|row| row.contains(SYMBOL)).take(3).collect();
    assert_eq!(shown, commands.iter().collect::<Vec<_>>(), "{shell}\n{}", screen.join("\n"));

    session.resize(60, 30);
    session.settle("resize", |session| session.term.prompt_input_is_empty() == Some(true));
    check(&session, "36", "after a resize");
    session.finish();
}

#[test]
fn managed_prompt_replaces_others() {
    let zsh = [
        ("plain", "PS1='user> '"),
        ("lines", "PS1=$'one\\ntwo\\n> '"),
        ("right", "PS1='> ' RPROMPT=right"),
        (
            "vi",
            "bindkey -v; PS1='> ' RPS1='${KEYMAP}'; setopt prompt_subst
            zle-keymap-select() { zle reset-prompt }; zle -N zle-keymap-select",
        ),
        ("theme", "theme() { PS1='> '; RPS1=right }; precmd_functions+=(theme)"),
        (
            "last theme",
            "theme() {
                PS1='> '; RPS1=right
                precmd_functions=(${precmd_functions:#theme} theme)
            }
            precmd_functions+=(theme)",
        ),
        // The way oh-my-posh does its transient prompt.
        (
            "own line editor hook",
            "precmd() { PS1='> '; RPS1=right }
            zle-line-init() {
                [[ $CONTEXT == start ]] || return 0
                zle .recursive-edit; local ret=$?
                PS1='transient> '; RPS1=; zle .reset-prompt
                (( ret )) && zle .send-break || zle .accept-line
            }
            zle -N zle-line-init",
        ),
        (
            "transient",
            "precmd() { PS1='> '; RPS1=right }
            zle-line-finish() { PS1='$ '; RPS1=; zle reset-prompt }; zle -N zle-line-finish",
        ),
        // Like others with something slow to find out.
        (
            "later",
            "later() { zle -F $1; exec {fd}<&-; PS1='later> '; RPS1=right; zle reset-prompt }
            precmd() { PS1='> '; exec {fd}< <(print); zle -F $fd later }",
        ),
        ("virtualenv", "precmd() { [[ $PS1 == '(venv)'* ]] || PS1=\"(venv) $PS1\" }"),
    ];
    let bash = [
        ("plain", "PS1='user> '"),
        ("lines", "PS1='one\\ntwo\\n> '"),
        ("string", "p() { PS1=\"one\\n$? > \"; }; PROMPT_COMMAND=p"),
        ("array", "PROMPT_COMMAND=('PS1=\"top\\n> \"' true)"),
        // The way starship does it.
        (
            "starship",
            "precmd() { STATUS=$?; PS1=\"$(printf 'status %s\\n> ' $STATUS)\"; return $STATUS; }
            PROMPT_COMMAND=precmd; PS2='continue '",
        ),
        ("vi", "set -o vi; bind 'set show-mode-in-prompt off'; PS1='> '"),
        ("virtualenv", "PROMPT_COMMAND='[[ $PS1 == \"(venv)\"* ]] || PS1=\"(venv) $PS1\"'"),
    ];
    let fish_prompt = "set -g fish_greeting\nfunction fish_prompt; echo top; printf '> '; end\n";
    let fish_right = format!("{fish_prompt}function fish_right_prompt; printf right; end\n");
    let fish_vi = format!("{fish_right}fish_vi_key_bindings\n");
    let fish = [
        ("default", "set -g fish_greeting\n"),
        ("plain", fish_prompt),
        ("right", fish_right.as_str()),
        ("vi", fish_vi.as_str()),
    ];

    std::thread::scope(|scope| {
        for (shell, variants) in [("zsh", &zsh[..]), ("bash", &bash), ("fish", &fish)] {
            let (_, rc) = SHELLS.into_iter().find(|(name, _)| *name == shell).unwrap();
            for (variant, startup) in variants {
                scope.spawn(move || {
                    println!("{shell}: {variant}");
                    let home = Home::new(&[(rc, &format!("{startup}\n"))]);
                    check_managed(shell, &home, &[]);
                });
            }
        }
    });
}

/// Real prompts, found in directories given by `CLARITTY_TEST_PROMPTS`, `name=path` separated by
/// colons.
#[test]
#[ignore = "needs starship, oh-my-posh, powerlevel10k and pure"]
fn managed_prompt_replaces_frameworks() {
    let paths = std::env::var("CLARITTY_TEST_PROMPTS").expect("CLARITTY_TEST_PROMPTS is not set");
    let mut failed = Vec::new();
    for (name, path) in paths.split(':').filter_map(|entry| entry.split_once('=')) {
        let variants: Vec<(&str, &str, String)> = match name {
            "starship" => vec![
                ("bash", "plain", format!("eval \"$({path}/bin/starship init bash)\"")),
                ("zsh", "plain", format!("eval \"$({path}/bin/starship init zsh)\"")),
                ("fish", "plain", format!("{path}/bin/starship init fish | source")),
                (
                    "fish",
                    "transient",
                    format!("{path}/bin/starship init fish | source\nenable_transience"),
                ),
            ],
            "oh-my-posh" => vec![
                ("bash", "plain", format!("eval \"$({path}/bin/oh-my-posh init bash)\"")),
                ("zsh", "plain", format!("eval \"$({path}/bin/oh-my-posh init zsh)\"")),
                ("fish", "plain", format!("{path}/bin/oh-my-posh init fish | source")),
            ],
            "p10k" => {
                let theme = format!("{path}/share/zsh-powerlevel10k");
                let load = format!(
                    "source {theme}/powerlevel10k.zsh-theme; source {theme}/config/p10k-lean.zsh"
                );
                let instant = "POWERLEVEL9K_INSTANT_PROMPT=quiet
                    [[ ! -r ~/.cache/p10k-instant-prompt-$USER.zsh ]] ||
                    source ~/.cache/p10k-instant-prompt-$USER.zsh";
                vec![
                    ("zsh", "plain", load.clone()),
                    (
                        "zsh",
                        "transient",
                        format!("{load}\nPOWERLEVEL9K_TRANSIENT_PROMPT=always; p10k reload"),
                    ),
                    ("zsh", "instant", format!("{instant}\n{load}")),
                ]
            },
            "pure" => vec![(
                "zsh",
                "plain",
                format!(
                    "fpath+=({path}/share/zsh/site-functions)
                    autoload -U promptinit; promptinit; prompt pure"
                ),
            )],
            _ => panic!("unknown prompt {name}"),
        };
        for (shell, variant, startup) in variants {
            let (_, rc) = SHELLS.into_iter().find(|(name, _)| *name == shell).unwrap();
            let start = if shell == "fish" { "set -g fish_greeting\n" } else { "" };
            let home = Home::new(&[(rc, &format!("{start}{startup}\n")), ("repo/file", "")]);
            let env = [("USER", "test"), ("POWERLEVEL9K_DISABLE_GITSTATUS", "true")];
            // The second start is the one with an instant prompt.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                check_managed(shell, &home, &env);
                check_managed(shell, &home, &env);
            }));
            let outcome = if result.is_ok() { "ok" } else { "FAILED" };
            println!("RESULT {shell} {name} {variant}: {outcome}");
            if result.is_err() {
                failed.push(format!("{shell} {name} {variant}"));
            }
        }
    }
    assert!(failed.is_empty(), "{failed:?}");
}

/// `CLARITTY_PROMPT=0` leaves the prompt alone, and gives it back when set later.
#[test]
fn managed_prompt_opt_out() {
    for_all_shells(|shell, rc| {
        let startup = match shell {
            "zsh" => "PS1='mine> ' RPS1=right\n",
            "bash" => "PS1='mine> '\n",
            _ => {
                "set -g fish_greeting\nfunction fish_prompt; printf 'mine> '; end\n\
                 function fish_right_prompt; printf right; end\n"
            },
        };
        let right = if shell == "bash" { "" } else { "right" };
        let is_mine = |session: &Session| {
            let row = cursor_row(session);
            assert!(row.starts_with("mine>") && row.ends_with(right), "{shell}: {row:?}");
        };

        let home = Home::new(&[(rc, startup)]);
        let off = [(ENV_PROMPT, "0"), (ENV_PROMPT_SYMBOL, SYMBOL), (ENV_CONTEXT_ROWS, "0")];
        let Some(mut session) = start(shell, &home, &off, (60, 20)) else { return };
        is_mine(&session);
        enter(&mut session, "false");
        is_mine(&session);
        assert!(!session.dump().contains(SYMBOL));
        session.finish();

        let Some(mut session) = start(shell, &home, &MANAGED, (60, 20)) else { return };
        assert_eq!(cursor_row(&session), SYMBOL);
        enter(&mut session, &export(shell, ENV_PROMPT, "0"));
        is_mine(&session);
        enter(&mut session, "true");
        is_mine(&session);
        enter(&mut session, &export(shell, ENV_PROMPT, "managed"));
        assert_eq!(cursor_row(&session), SYMBOL);
        session.finish();

        // In the startup files, which is the documented place.
        let home = Home::new(&[(rc, &format!("{}\n{startup}", export(shell, ENV_PROMPT, "0")))]);
        let Some(session) = start(shell, &home, &MANAGED, (60, 20)) else { return };
        is_mine(&session);
        session.finish();
    });
}

/// The symbols cannot make a shell run something, or break its prompt.
#[test]
fn prompt_symbol_is_literal() {
    for symbol in ["%F$(x)", "\\u`x`", "${x}!%", "ä»"] {
        for_all_shells(|shell, rc| {
            let startup = if shell == "zsh" { "setopt prompt_subst prompt_bang\n" } else { "" };
            let home = Home::new(&[(rc, startup)]);
            let env = [(ENV_PROMPT, "managed"), (ENV_PROMPT_SYMBOL, symbol)];
            let Some(session) = start(shell, &home, &env, (60, 20)) else { return };
            assert_eq!(cursor_row(&session), symbol, "{shell}\n{}", session.dump());
            session.finish();
        });
    }
}

#[test]
fn prompt_environment() {
    let parse = |config: &str| toml::from_str::<UiConfig>(config).unwrap();
    let env = |config: &UiConfig, inherited: Option<&str>| {
        prompt_env(config, &|key| inherited.filter(|_| key == ENV_PROMPT).map(Into::into))
    };

    let defaults = env(&parse(""), None);
    assert_eq!(defaults[ENV_PROMPT], "managed");
    assert_eq!(defaults[ENV_PROMPT_SYMBOL], "❯");
    assert_eq!(defaults[ENV_PROMPT_SYMBOL_ROOT], "#");
    assert_eq!(defaults[ENV_CONTEXT_ROWS], "1");

    let config = parse(
        "[prompt]\nmanaged = false\nsymbol = \"\\u001b[$\"\nsymbol_root = \" \"\n\
         [blocks]\ncontext_rows = false\n[overlay]\naccent = \"#010203\"",
    );
    let changed = env(&config, Some("managed"));
    assert_eq!(changed[ENV_PROMPT], "user");
    assert_eq!(changed[ENV_PROMPT_SYMBOL], "[$");
    assert_eq!(changed[ENV_PROMPT_SYMBOL_ROOT], "#");
    assert_eq!(changed[ENV_PROMPT_ACCENT], "38;2;1;2;3");
    assert_eq!(changed[ENV_CONTEXT_ROWS], "0");

    // Decorations are off, so nothing would draw the context.
    assert_eq!(env(&parse("[blocks]\nenabled = false"), None)[ENV_CONTEXT_ROWS], "0");

    // Turned off for everything below this process.
    assert_eq!(env(&parse(""), Some("0"))[ENV_PROMPT], "0");
}
