use super::*;
use crate::claritty::overlay::links::helpers::testing::{self, Nothing, cells, flat};

/// Output of `git` in a repository with files whose names need quotes, one of them renamed to
/// another directory and one that was deleted.
const FIXTURES: &str = include_str!("fixtures.txt");

fn read(command: &str) -> Vec<String> {
    flat(&Git, command, testing::fixture(FIXTURES, command))
}

/// Whether the output is left to the default helper.
fn is_unknown(command: &str) -> bool {
    !ParsedCommand::new(command, None).is_some_and(|command| Git.matches(&command))
}

const LONG_PATH: &str =
    "src/a/rather/deeply/nested/directory/with/long/names/for/everything/file.rs";

#[test]
fn long_status() {
    let expected = [
        "docs/guide.md=./docs/guide.md".into(),
        "docs/manual.md=./docs/manual.md [renamed]".into(),
        "src/fresh.rs=./src/fresh.rs [new file]".into(),
        "old/name.rs=./old/name.rs".into(),
        "src/new/name.rs=./src/new/name.rs [renamed]".into(),
        "blob.bin=./blob.bin [modified]".into(),
        r#""docs/caf\303\251.txt"=./docs/café.txt [modified]"#.into(),
        "docs/gone.md=./docs/gone.md [deleted]".into(),
        "docs/my notes.txt=./docs/my notes.txt [modified]".into(),
        format!("{LONG_PATH}=./{LONG_PATH} [modified]"),
        "src/lib.rs=./src/lib.rs [modified]".into(),
        "src/main.rs=./src/main.rs [modified]".into(),
        "extra/=./extra/ [untracked]".into(),
        r#""src/q\"x.txt"=./src/q"x.txt [untracked]"#.into(),
        r#""src/\303\274nt.rs"=./src/ünt.rs [untracked]"#.into(),
        "un tracked.txt=./un tracked.txt [untracked]".into(),
    ];
    assert_eq!(read("git status"), expected);

    // Relative to where it ran.
    let inside = read("cd src && git status");
    assert_eq!(inside.len(), expected.len());
    assert_eq!(inside[1], "../docs/manual.md=./../docs/manual.md [renamed]");
    assert_eq!(inside[10], "lib.rs=./lib.rs [modified]");
    let output = testing::fixture(FIXTURES, "cd src && git status");
    assert_eq!(flat(&Git, "git -C src status", output)[10], "lib.rs=./src/lib.rs [modified]");
    assert_eq!(flat(&Git, "git -C a -C b status", output)[10], "lib.rs=./a/b/lib.rs [modified]");
}

#[test]
fn conflicts() {
    let output = testing::fixture(FIXTURES, "git status # conflict");
    let items = flat(&Git, "git status", output);
    assert_eq!(items.last().unwrap(), "src/lib.rs=./src/lib.rs [conflict]");
    let output = testing::fixture(FIXTURES, "git status -s # conflict");
    let items = flat(&Git, "git status -s", output);
    assert_eq!(items.len(), 16);
    assert!(items.contains(&"src/lib.rs=./src/lib.rs [conflict]".into()));
    // Nothing tells which line of the result a line of these is.
    let output = testing::fixture(FIXTURES, "git diff # conflict");
    let expected = "src/lib.rs=<repository>/src/lib.rs";
    assert_eq!(flat(&Git, "git diff", output), [expected]);
}

/// What the long and the short format say about the same files has to be the same.
#[test]
fn short_status() {
    let paths = |items: Vec<String>| {
        let paths = items.iter().map(|item| item.split_once('=').unwrap().1.to_owned());
        let mut paths: Vec<_> = paths.collect();
        paths.sort();
        paths
    };
    let expected = paths(read("git status"));
    for command in ["git status -s", "git status -sb", "git -c core.quotePath=false status -s"] {
        assert_eq!(paths(read(command)), expected, "{command}");
    }
    assert_eq!(paths(read("cd src && git status -s")), paths(read("cd src && git status")));

    // For scripts it does not matter where they are.
    let top = expected.iter().map(|path| path.replacen("./", "<repository>/", 1));
    assert_eq!(paths(read("cd src && git status --porcelain")), top.collect::<Vec<_>>());

    for line in ["  M a", "MM", "XY a", " M a b", "R  a", "R  a -> b -> c", "## main", "M a"] {
        assert_eq!(flat(&Git, "git status -s", line), [""; 0], "{line}");
    }
    let expected = ["a=./a [new file]", "b=./b [modified]", "c=./c [deleted]", "d=./d [ignored]"];
    assert_eq!(flat(&Git, "git status -s", "AM a\nMM b\nMD c\n!! d"), expected);
}

#[test]
fn long_status_without_headings() {
    let lines = "\tmodified:   a\n\tb c\n\tnew file:   d";
    let expected = ["a=./a [modified]", "b c=./b c", "d=./d [new file]"];
    assert_eq!(flat(&Git, "git status | grep x", lines), expected);
    assert_eq!(flat(&Git, "git status | tail -3", lines), expected);

    let status = |lines: &str| flat(&Git, "git status", lines);
    // Not a name but a description of it.
    let lines = "Changes to be committed:\n\tsomething:  a\n\tb";
    assert_eq!(status(lines), [""; 0]);
    assert_eq!(
        status("Untracked files:\n\tmodified:   a"),
        ["modified:   a=./modified:   a [untracked]"]
    );
    let lines = "Changes not staged for commit:\n\tmodified:   sub (new commits, modified content)\n\
                 \tmodified:   a (b)\n\trenamed:    a -> b -> c";
    let expected = ["sub=./sub [modified]", "a (b)=./a (b) [modified]"];
    assert_eq!(status(lines), expected);
}

#[test]
fn statistics() {
    let new_names = [
        "blob.bin=<repository>/blob.bin",
        r#""docs/caf\303\251.txt"=<repository>/docs/café.txt"#,
        "docs/gone.md=<repository>/docs/gone.md",
        "docs/{guide.md => manual.md}=<repository>/docs/manual.md",
        "docs/my notes.txt=<repository>/docs/my notes.txt",
        // One is left out, its start is not there.
        "src/fresh.rs=<repository>/src/fresh.rs",
        "src/lib.rs=<repository>/src/lib.rs",
        "src/main.rs=<repository>/src/main.rs",
        "{old => src/new}/name.rs=<repository>/src/new/name.rs",
    ];
    for command in [
        "git diff HEAD --stat",
        "git diff HEAD --stat -M",
        "git stash show",
        "git stash show --stat",
    ] {
        assert_eq!(read(command), new_names, "{command}");
    }
    for command in ["git diff --stat", "cd src && git diff --stat"] {
        assert_eq!(read(command).len(), 6, "{command}");
    }
    let expected = ["lib.rs=./lib.rs", "main.rs=./main.rs"];
    assert_eq!(read("cd src && git diff --stat --relative"), expected);

    // Messages of commits are not statistics.
    for command in ["git show --stat", "cd src && git show --stat"] {
        let items = read(command);
        assert_eq!(items.len(), 13, "{command}");
        assert_eq!(items.iter().filter(|item| item.starts_with("src/lib.rs")).count(), 1);
    }
    assert_eq!(read("git log --stat").len(), 13 + 9);
    assert_eq!(read("git log --stat --oneline").len(), 13 + 9);

    let numbers = read("git diff --numstat HEAD");
    assert_eq!(numbers.len(), 10);
    assert!(new_names.iter().all(|name| numbers.contains(&name.to_string())));
    assert!(numbers.contains(&format!("{LONG_PATH}=<repository>/{LONG_PATH}")));
}

#[test]
fn renames() {
    let name = |text: &str| changed_name(&text.chars().collect::<Vec<_>>());
    assert_eq!(name("a => b").as_deref(), Some("b"));
    assert_eq!(name("x/{ => new}/y").as_deref(), Some("x/new/y"));
    assert_eq!(name("x/{old => }/y").as_deref(), Some("x/y"));
    assert_eq!(name("{old => }/y").as_deref(), Some("y"));
    assert_eq!(name(r#""a\303\251" => "b\303\251""#).as_deref(), Some("bé"));
    for text in ["a => b => c", ".../b", "{a => b}/...", "{a => b", ""] {
        assert_eq!(name(text), None, "{text}");
    }
}

#[test]
fn names() {
    let names = read("git diff --name-only HEAD");
    assert_eq!(names.len(), 10);
    assert_eq!(names[1], r#""docs/caf\303\251.txt"=<repository>/docs/café.txt"#);
    assert_eq!(names[9], "src/new/name.rs=<repository>/src/new/name.rs");
    assert_eq!(read("cd src && git diff --name-only")[5], "src/lib.rs=<repository>/src/lib.rs");

    let states = read("git diff --name-status HEAD");
    assert_eq!(states.len(), 12);
    assert_eq!(states[0], "blob.bin=<repository>/blob.bin [modified]");
    assert_eq!(states[3], "docs/guide.md=<repository>/docs/guide.md");
    assert_eq!(states[4], "docs/manual.md=<repository>/docs/manual.md [renamed]");
    assert_eq!(states[7], "src/fresh.rs=<repository>/src/fresh.rs [new file]");

    // The lines about the commit are there as well, but are no names of files.
    let shown = read("git show --name-only");
    assert!(shown.iter().any(|item| item.starts_with("src/fresh.rs=")));
    assert!(!shown.iter().any(|item| item.contains("src/lib.rs | 3")));
}

/// Paths and lines of hunks.
fn hunks(items: &[String]) -> Vec<&str> {
    let hunks = items.iter().filter(|item| item.starts_with("@@"));
    hunks.map(|item| item.split_once('=').unwrap().1).collect()
}

#[test]
fn patches() {
    let expected = [
        "!<repository>/docs/café.txt:1",
        "!<repository>/docs/my notes.txt:1",
        &format!("!<repository>/{LONG_PATH}:1"),
        "!<repository>/src/lib.rs:7",
        "!<repository>/src/main.rs:1",
        "!<repository>/src/main.rs:27",
    ];
    let items = read("git diff");
    assert_eq!(hunks(&items), expected);
    assert_eq!(items[0], "a/blob.bin=<repository>/blob.bin");
    assert_eq!(items[1], "b/blob.bin=<repository>/blob.bin");
    let count =
        |start: &str, items: &[String]| items.iter().filter(|item| item.starts_with(start)).count();
    // `diff`, `---` and `+++`, but not the line of the file that looks the same.
    assert_eq!(count("b/src/lib.rs=", &items), 2);
    assert_eq!(count("a/docs/gone.md=", &items), 2);
    assert_eq!(count("b/docs/gone.md=", &items), 1);
    assert_eq!(count("a/docs/my notes.txt=", &items), 2);
    assert_eq!(count("\"b/docs/", &items), 2);

    for command in ["git diff -M HEAD", "git stash show -p stash@{0} --"] {
        let output = testing::fixture(FIXTURES, "git diff -M HEAD");
        let items = flat(&Git, command, output);
        assert_eq!(hunks(&items).len(), 7, "{command}");
        assert!(items.contains(&"src/new/name.rs=<repository>/src/new/name.rs".into()));
        assert!(items.contains(&"a/old/name.rs=<repository>/old/name.rs".into()));
        assert!(items.contains(&"b/src/new/name.rs=<repository>/src/new/name.rs".into()));
    }
    let relative = read("cd src && git diff --relative main.rs");
    assert_eq!(hunks(&relative), ["!./main.rs:1", "!./main.rs:27"]);
    let plain = read("git diff --no-prefix src/main.rs");
    assert_eq!(hunks(&plain), ["!<repository>/src/main.rs:1", "!<repository>/src/main.rs:27"]);
}

/// Hunks are only believed if everything between them and the name of the file is there.
#[test]
fn incomplete_patches() {
    let patch = "diff --git a/x b/x\nindex 1..2 100644\n--- a/x\n+++ b/x\n@@ -1,2 +1,3 @@\n a\n\
                 +++ b/y\n b\n@@ -9 +10 @@\n-a\n+b";
    let read = |command: &str, patch: &str| {
        let items = flat(&Git, command, patch);
        hunks(&items).join(" ")
    };
    assert_eq!(read("git diff", patch), "!<repository>/x:1 !<repository>/x:10");
    assert_eq!(read("git log -p", patch), "!<repository>/x:1 !<repository>/x:10");
    // Lines are missing, like after a jump in `less`.
    assert_eq!(read("git diff", &patch.replace(" b\n", "")), "!<repository>/x:1");
    assert_eq!(read("git diff", &patch.replace("--- a/x\n", "")), "");
    assert_eq!(read("git diff | tail -9", &patch[19..]), "");
    assert_eq!(read("git diff | grep x", patch), "");
    assert_eq!(read("git diff | cat", patch), "!<repository>/x:1 !<repository>/x:10");
    // Two files with the end of the first and the start of the second missing.
    assert_eq!(read("git diff", &patch.replace("+++ b/x\n@@ -1,2 +1,3 @@\n a\n", "")), "");
    // Only lines were removed at the start.
    assert_eq!(read("git diff", &patch.replace("+10 @@", "+0,0 @@")), "!<repository>/x:1");

    // Not a header without the lines that belong in front of it.
    let items = flat(&Git, "git diff", "diff --git a/x b/x\n@@ -1 +0,0 @@\n--- a/x\n+++ b/x");
    assert_eq!(items, ["a/x=<repository>/x", "b/x=<repository>/x"]);

    let line = cells("@@ -1 +1 @@");
    let command = ParsedCommand::new("git diff", None).unwrap();
    let context = BlockContext { command: &command };
    assert_eq!(Git.parse(&context, &RowsView::new(&line, &Nothing)), []);
}

#[test]
fn headers() {
    let names = |line: &str| {
        let line: Vec<char> = format!("diff --git {line}").chars().collect();
        Header::read(&line).map(|header| format!("{}|{}", header.old.0, header.new.0))
    };
    for (line, expected) in [
        ("a/x b/x", "x|x"),
        ("a/x b/y b/x b/y", "x b/y|x b/y"),
        ("a/x b/y", "x|y"),
        ("a/a b b/c d", "a b|c d"),
        ("i/x w/x", "x|x"),
        ("a/x a/x", "a/x|a/x"),
        ("x y x y", "x y|x y"),
        (r#""a/\303\251" b/e"#, "é|e"),
        (r#"a/e "b/\303\251""#, "e|é"),
    ] {
        assert_eq!(names(line).as_deref(), Some(expected), "{line}");
    }
    for line in ["a/x b/y b/z", "x y", "a/x", "", "\"a/x b/x"] {
        assert_eq!(names(line), None, "{line}");
    }
}

/// Text of files and messages is not printed by `git` itself.
#[test]
fn foreign_lines() {
    let is_foreign =
        |command: &str, line: &str| testing::read(&Git, command, None, line)[0].is_none();
    for line in [" src/lib.rs | 3 ++", "+see src/lib.rs", "-x", "commit 1", "    see x"] {
        assert!(is_foreign("git show", line), "{line}");
    }
    assert!(is_foreign("git log --stat", "    src/lib.rs | 3 ++"));
    assert!(!is_foreign("git log --stat", " src/lib.rs | 3 ++"));
    assert!(!is_foreign("git diff", "+++ b/x"));
    assert!(!is_foreign("git status", "x"));
}

#[test]
fn files() {
    let files = read("git ls-files");
    assert_eq!(files.len(), 11);
    assert_eq!(files[1], r#""docs/caf\303\251.txt"=./docs/café.txt"#);
    assert_eq!(files[4], "docs/my notes.txt=./docs/my notes.txt");
    assert_eq!(read("cd src && git ls-files")[3], "lib.rs=./lib.rs");
    let full = read("cd src && git ls-files --full-name");
    assert_eq!(full[3], "src/lib.rs=<repository>/src/lib.rs");
    assert_eq!(read("cd src && git ls-files ..")[0], "../blob.bin=./../blob.bin");
    assert_eq!(read("git ls-files -o").len(), 4);
    let output = testing::fixture(FIXTURES, "git ls-files");
    assert_eq!(flat(&Git, "git ls-files | grep -v x | sort", output), files);
}

#[test]
fn matches() {
    let plain = "src/main.rs:3=!./src/main.rs:3";
    assert_eq!(read("git grep -n three"), [plain]);
    assert_eq!(read("git grep three"), ["src/main.rs=!./src/main.rs"]);
    let columns = read("git grep -n --column three");
    assert_eq!(columns.last().unwrap(), "src/main.rs:3:1=!./src/main.rs:3:1");
    assert_eq!(read("cd src && git grep -n b")[1], "lib.rs:10=!./lib.rs:10");
    let full = read("cd src && git grep -n --full-name b");
    assert_eq!(full[1], "src/lib.rs:10=!<repository>/src/lib.rs:10");
    assert_eq!(read("git grep -n -C1 three").len(), 3);
    for command in ["git grep -l b", "git grep -c b"] {
        let items = read(command);
        assert_eq!(items.len(), 4, "{command}");
        assert!(items[0].ends_with("=!./docs/café.txt"), "{command}");
    }
    assert_eq!(
        read("git grep -n --heading --break b"),
        [
            r#""docs/caf\303\251.txt"=!./docs/café.txt"#,
            "2=!./docs/café.txt:2",
            "docs/my notes.txt=!./docs/my notes.txt",
            "2=!./docs/my notes.txt:2",
            &format!("{LONG_PATH}=!./{LONG_PATH}"),
            &format!("2=!./{LONG_PATH}:2"),
            "src/lib.rs=!./src/lib.rs",
            "10=!./src/lib.rs:10",
        ]
    );
    assert_eq!(read("git grep -n c"), ["src/lib.rs:10=!./src/lib.rs:10"]);
    assert_eq!(read("git grep -h three"), [""; 0]);
}

#[test]
fn matching() {
    for command in [
        "git status",
        "git status -uno --ignored .",
        "/usr/bin/git --no-pager diff --cached",
        "git show HEAD~2 --stat=120",
        "git show --name-only --format= HEAD",
        "git log -5 -p -- src",
        "git log --oneline --stat --author me",
        "git diff main..other -U5 -w",
        "GIT_PAGER=cat git diff",
    ] {
        assert!(!is_unknown(command), "{command}");
    }
    for command in [
        "git",
        "git branch",
        "git log",
        "git log --oneline",
        "git st",
        "git status -z",
        "git status -v",
        "git status --porcelain=v2",
        "git status --column",
        "git --git-dir=/x status",
        "git --work-tree /x status",
        "git -C $X status",
        "git -c diff.noprefix=true diff",
        "GIT_DIR=/x git status",
        "git show HEAD:src/lib.rs",
        "git show --format=%s --name-only",
        "git diff -z",
        "git diff -R",
        "git diff --no-index a b",
        "git diff --word-diff",
        "git diff --compact-summary",
        "git diff --src-prefix=x/",
        "git diff --relative=src",
        "git diff --shortstat",
        "git log --graph --stat",
        "git log -L1,2:x",
        "git ls-files -s",
        "git ls-files -t",
        "git grep -z x",
        "git grep --heading -n x",
        "git diff | less -N",
        "git stash list",
    ] {
        assert!(is_unknown(command), "{command}");
    }
}
