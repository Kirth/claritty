use super::*;

fn parse(line: &str) -> Word {
    Word::parse(line).unwrap_or_else(|| panic!("{line}"))
}

fn file(name: &str) -> Entry {
    Entry { name: name.into(), is_directory: false, is_link: false, size: Some(1), modified: None }
}

fn directory(name: &str) -> Entry {
    Entry { name: name.into(), is_directory: true, is_link: false, size: None, modified: None }
}

/// The base, the directory and the name.
fn parts(line: &str) -> (Base, String, String) {
    let word = parse(line);
    (word.base, word.directory.clone(), word.name().into())
}

fn after(line: &str, entry: &Entry) -> Option<String> {
    let word = parse(line);
    Some(word.line_after(&word.insert(entry)?))
}

#[test]
fn finds_the_word() {
    use Base::*;
    for (line, base, directory, name) in [
        ("cat src/li", Current, "src/", "li"),
        ("cat li", Current, "", "li"),
        ("cat ./li", Current, "./", "li"),
        ("cat ../a/", Current, "../a/", ""),
        ("cat .gi", Current, "", ".gi"),
        ("cat /et", Root, "", "et"),
        ("cat /etc/pa", Root, "etc/", "pa"),
        ("cat ~", Home, "", ""),
        ("cat ~/", Home, "", ""),
        ("cat ~/a/b", Home, "a/", "b"),
        ("cat $HOME/a/b", Home, "a/", "b"),
        ("cat ${HOME}/a/b", Home, "a/", "b"),
        ("cat \"$HOME/a/b", Home, "a/", "b"),
        ("cat \"$HOME\"/a/b", Home, "a/", "b"),
        ("cat $HOME", Home, "", ""),
        (r"cat my\ dir/a\ b", Current, "my dir/", "a b"),
        ("cat 'my dir/a b", Current, "my dir/", "a b"),
        ("cat \"my dir/a b", Current, "my dir/", "a b"),
        (r#"cat "my \"dir\"/a\$b"#, Current, "my \"dir\"/", "a$b"),
        (r#"cat "a\b"#, Current, "", r"a\b"),
        ("cat 'my dir'/a", Current, "my dir/", "a"),
        ("cat '~/a", Current, "~/", "a"),
        (r"cat \~/a", Current, "~/", "a"),
        ("cat dïr/日本", Current, "dïr/", "日本"),
        ("./bui", Current, "./", "bui"),
        ("~/bin/x", Home, "bin/", "x"),
        ("sudo ./bui", Current, "./", "bui"),
    ] {
        assert_eq!(parts(line), (base, directory.into(), name.into()), "{line}");
        let word = parse(line);
        assert_eq!(word.before.clone() + &word.raw, line);
    }
}

#[test]
fn where_the_name_starts() {
    for (line, offset) in
        [("cat src/li", 8), ("cat li", 4), ("cat ~", 5), ("cat 'a b/c", 9), ("cat dïr/日本", 8)]
    {
        assert_eq!(parse(line).name_offset(), offset, "{line}");
    }
}

#[test]
fn finds_the_command() {
    // A word that does not look like a path tells whether the command was found.
    for line in [
        "cat x",
        "/bin/cat x",
        "sudo cat x",
        "sudo -u demo -n cat x",
        "env A=b cat x",
        "A=b C=d cat x",
        "sudo env -u A nice -n 5 cat x",
        "true && cat x",
        "true&&cat x",
        "true; cat x",
        "a | cat x",
        "a || cat x",
        "if cat x",
        "! cat x",
        "cat a -v x",
        "cat <a x",
        "cat 2>/dev/null x",
        "cat 2>&1 x",
        "  cat x",
        "nvim x",
        ". x",
        "chmod +x x",
        "chown -R demo x",
        "tail -n 5 x",
    ] {
        assert_eq!(parts(line).2, "x", "{line}");
    }
    for line in [
        "x",
        "echo x",
        "cat | x",
        "cat; x",
        "echo cat x",
        "sudo -u x",
        "sudo x",
        "chmod x",
        "tail -n x",
        "ls > x",
        "env -C a cat x",
        "sudo -D a cat x",
        "cd a x",
        "A=x",
    ] {
        assert_eq!(Word::parse(line), None, "{line}");
    }
}

#[test]
fn nothing_when_in_doubt() {
    for line in [
        "",
        "cat ",
        "cat",
        "echo ",
        "echo a",
        "cat -x",
        "cat -x/a",
        "cat --file=./a",
        "cat \"-x",
        "cat $DIR/a",
        "cat a/$b",
        "cat $HOMER/a",
        "cat \"$HOME\"x/a",
        "cat ~demo/a",
        "cat ~\"/a",
        "cat a/*",
        "cat a/b?",
        "cat {a,b}/c",
        "cat [a]/c",
        "cat $(ls a/b",
        "cat `ls a/b",
        "cat \"$(ls a/b",
        "cat <(ls a/b",
        "cat << a/b",
        "cat $'a/b",
        "(cat a/b",
        "a=(a/b",
        "cat a/!b",
        "cat \"a/!b",
        r"cat a/b\",
        r"cat 'a\b/c",
        r"cat a/\x41",
        "cat # a/b",
        "cat a/b\nc",
        "cat a\tb/c",
        "A=a/b",
        "curl https://example.org/a",
        "scp host2:/a/b",
        "scp host2:a/b",
        "ssh host2 cat /a/b",
        "docker exec x cat /a/b",
        "kubectl exec x -- cat /a/b",
        "rmdir ",
        "cd a ",
        "cd a && ls ",
        // The directory is another one by then.
        "cd a && cat b/c",
        "cd a; cat b",
        "tar -C a -x b/c",
        "make -C a b/c",
    ] {
        assert_eq!(Word::parse(line), None, "{line}");
    }
    assert_eq!(Word::parse(&format!("cat a/{}", "b".repeat(MAX_LINE_BYTES))), None);

    // These do not depend on the directory.
    assert_eq!(parts("cd a && cat /b/c").0, Base::Root);
    assert_eq!(parts("cd a && cat ~/c").0, Base::Home);
}

#[test]
fn directories_only() {
    for (line, expected) in [
        ("cd ", true),
        ("cd a", true),
        ("cd ./a", true),
        ("pushd ", true),
        ("rmdir a", true),
        ("sudo rmdir a/b", true),
        ("cat a", false),
        ("mkdir a", false),
        ("echo a/b", false),
    ] {
        assert_eq!(parse(line).directories_only, expected, "{line}");
    }
}

#[test]
fn order() {
    let names = |line: &str, entries: &[Entry], recent: &[(&str, u64)]| -> Vec<String> {
        let recent = recent.iter().map(|(name, used)| (name.to_string(), *used)).collect();
        let found = rank(&parse(line), entries, &recent);
        found.into_iter().map(|index| entries[index].name.clone()).collect()
    };
    let entries = [
        directory("src"),
        file("Source.txt"),
        file("my-src"),
        directory(".srv"),
        file("main.rs"),
        file("asrc"),
        directory("SRC2"),
    ];
    assert_eq!(names("cat src", &entries, &[]), ["src", "SRC2", "asrc", "my-src"]);
    assert_eq!(
        names("cat src", &entries, &[("my-src", 1), ("SRC2", 7), ("src", 3)]),
        ["SRC2", "src", "my-src", "asrc"]
    );
    assert_eq!(names("cat SRC", &entries, &[]), ["SRC2"]);
    assert_eq!(names("cat So", &entries, &[]), ["Source.txt"]);
    assert_eq!(names("cat .s", &entries, &[]), [".srv"]);
    assert_eq!(names("cat .", &entries, &[]), [".srv", "main.rs", "Source.txt"]);
    assert_eq!(names("cd ", &entries, &[]), ["src", "SRC2"]);
    assert_eq!(names("cd ", &entries, &[("SRC2", 1)]), ["SRC2", "src"]);
    assert!(names("cat xyz", &entries, &[]).is_empty());

    // Nothing is left to complete, unless it is a directory.
    assert!(names("cat main.rs", &entries, &[]).is_empty());
    assert_eq!(names("cat main.r", &entries, &[]), ["main.rs"]);
    assert_eq!(names("cd src", &[directory("src")], &[]), ["src"]);
}

#[test]
fn accepting() {
    for (line, entry, expected) in [
        // The rest is enough.
        ("cat READ", file("README.md"), "cat README.md "),
        ("cat ./READ", file("README.md"), "cat ./README.md "),
        ("cd s", directory("src"), "cd src/"),
        ("cd ", directory("my dir"), r"cd my\ dir/"),
        ("cd ~", directory("a"), "cd ~/a/"),
        ("cd ~/", directory("a b"), r"cd ~/a\ b/"),
        ("cat \"$HOME", file("a b"), "cat \"$HOME/a b\" "),
        ("cat 'my d", file("my dog's"), r"cat 'my dog'\''s' "),
        ("cat 'my d", directory("my dir"), "cat 'my dir/"),
        ("cat \"my d", file("my d\"$x\\"), r#"cat "my d\"\$x\\" "#),
        ("cat a", file("a'b\"c$d*"), r#"cat a\'b\"c\$d\* "#),
        ("cat a", file("a=b#(c)&;!"), r"cat a\=b\#\(c\)\&\;\! "),
        ("cat 'a'b", file("ab c"), r"cat 'a'b\ c "),
        ("cat ./", file("-x"), "cat ./-x "),
        ("cat ./x", file("~"), r"cat ./\~ "),
        // The name has to be typed again.
        ("cat rea", file("README.md"), "cat README.md "),
        ("cat a/dme", file("README.md"), "cat a/README.md "),
        (r"cat a/b\ C", file("a b c"), r"cat a/a\ b\ c "),
        ("cat 'a/b C", file("a b c"), "cat 'a/a b c' "),
        ("cat \"a b/x y", file("Xx y"), "cat \"a b/Xx y\" "),
        ("cat a/'b C", file("a b c"), r"cat a/a\ b\ c "),
        ("cat a/日", file("x日本"), "cat a/x日本 "),
        ("cat a/b", file("a\u{3000}b"), "cat a/a\\\u{3000}b "),
    ] {
        assert_eq!(after(line, &entry).as_deref(), Some(expected), "{line}");
    }

    // What is deleted is what was typed, with its quotes.
    let insertion = parse(r"cat a/b\ C").insert(&file("a b c")).unwrap();
    assert_eq!(insertion, Insertion { delete: r"b\ C".into(), text: r"a\ b\ c ".into() });
    let insertion = parse("cat 日本").insert(&file("x日本")).unwrap();
    assert_eq!(insertion.delete.chars().count(), 2);
}

#[test]
fn names_that_cannot_be_typed() {
    for (line, name) in [
        ("cat ./a", "a\nb"),
        ("cat ./a", "a\x1b[A"),
        ("cat ./a", "a\u{85}"),
        ("cat ./a", "a/b"),
        // Options.
        ("rm x", "-rfx"),
        ("vim x", "+x"),
        // Shells disagree about these.
        ("cat 'a", r"a\b"),
        ("cat \"a", "a!"),
        ("cat \"a", "a`"),
    ] {
        assert_eq!(after(line, &file(name)), None, "{line} {name:?}");
        assert!(rank(&parse(line), &[file(name)], &HashMap::new()).is_empty());
    }
}

/// Whatever is accepted, the line then has exactly that name.
#[test]
fn insertions_are_understood() {
    let names =
        ["a b", "a'b", "a\"b", "a$b", "a#b", "a;b|c&d", "日本 語", "a~b", "a%b", "(a)", "ab"];
    for name in names {
        for line in
            ["cat ./", "cat ./b", "cat './b", "cat \"./b", "cat ~/b", "cat $HOME/", "cat 'x y'/b"]
        {
            let word = parse(line);
            let Some(insertion) = word.insert(&directory(name)) else { panic!("{line} {name}") };
            let line = word.line_after(&insertion);
            let next = parse(&line);
            assert_eq!(next.directory, format!("{}{name}/", word.directory), "{line}");
            assert_eq!((next.name(), next.base), ("", word.base), "{line}");
        }
    }
}

#[test]
fn words_that_are_commands() {
    for (line, expected) in [
        ("git status --short", Some("git")),
        ("  ls", Some("ls")),
        ("ls;pwd", Some("ls")),
        ("sudo -u me systemctl restart x", Some("systemctl")),
        ("sudo -E make", Some("make")),
        ("A=1 B='x y' env C=\"a b\" ./run.sh -v", Some("./run.sh")),
        ("/usr/bin/sudo ls", Some("ls")),
        ("time nice -n 5 cargo test", Some("cargo")),
        ("'my tool' x", Some("'my tool'")),
        (r"my\ tool x", Some(r"my\ tool")),
        ("for i in 1 2", Some("for")),
        ("日本 x", Some("日本")),
        ("| x", Some("|")),
        ("A=1", None),
        ("sudo", None),
        ("'open", Some("'open")),
        ("x\\", Some("x\\")),
        (" ", None),
        ("", None),
    ] {
        assert_eq!(command_word(line).map(|range| &line[range]), expected, "{line}");
    }
}
