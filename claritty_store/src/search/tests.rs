use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use super::*;

fn context() -> Context {
    Context {
        cwd: Some("/home/k/proj".into()),
        home: Some("/home/k".into()),
        host: Some("angar".into()),
        branch: Some("main".into()),
        now: UNIX_EPOCH + Duration::from_secs(1_700_000_000),
        utc_offset: |_| 3600,
    }
}

fn read(input: &str) -> Parsed {
    let parsed = parse(input, &context());
    check_spans(input, &parsed);
    parsed
}

/// The query of an input without problems.
fn query(input: &str) -> Query {
    let parsed = read(input);
    assert_eq!(parsed.diagnostics, [], "{input}");
    assert!(parsed.tokens.iter().all(|token| token.used && token.state == TokenState::Valid));
    parsed.query
}

fn check_spans(input: &str, parsed: &Parsed) {
    let mut end = 0;
    for token in &parsed.tokens {
        assert!(token.span.start >= end && token.span.start < token.span.end, "{input:?}");
        assert!(input[end..token.span.start].chars().all(is_blank), "{input:?}");
        assert_eq!(token.value.end, token.span.end);
        assert!(token.value.start >= token.span.start);
        for syntax in &token.syntax {
            assert!(syntax.start >= token.span.start && syntax.end <= token.span.end);
            assert!(input.get(syntax.clone()).is_some_and(|text| !text.is_empty()), "{input:?}");
        }
        end = token.span.end;
    }
    for diagnostic in &parsed.diagnostics {
        assert!(input.get(diagnostic.span.clone()).is_some(), "{input:?}");
        assert!(!diagnostic.message.is_empty());
    }
}

fn literal(text: &str) -> Pattern {
    Pattern::literal(text)
}

fn glob(text: &str) -> Pattern {
    Pattern::new(text.chars().map(|c| (c, false)))
}

fn words(patterns: impl IntoIterator<Item = Pattern>) -> Query {
    Query { words: patterns.into_iter().collect(), ..Query::default() }
}

fn without(pattern: Pattern) -> Query {
    Query { without: vec![pattern], ..Query::default() }
}

#[test]
fn plain_words() {
    assert_eq!(query(""), Query::default());
    assert_eq!(query(" \t "), Query::default());
    assert_eq!(query(" cargo  test "), words([literal("cargo"), literal("test")]));
    // Not filters: unknown keys, no key, another case.
    for text in
        ["http://x", "foo:bar", ":x", "Exit:1", "a:exit:1", "x\"y", "--release", "--", "-", "!"]
    {
        assert_eq!(query(text), words([literal(text)]), "{text}");
    }
    assert_eq!(query("%_['a']\\"), words([literal("%_['a']\\")]));
}

#[test]
fn phrases() {
    assert_eq!(query("\"cargo test\""), words([literal("cargo test")]));
    assert_eq!(query("\"a*b?\" x"), words([literal("a*b?"), literal("x")]));
    for text in ["-x", "!x", "^x", "x$", "exit:1", " "] {
        assert_eq!(query(&format!("\"{text}\"")), words([literal(text)]), "{text}");
    }
    assert_eq!(query(r#""say \"hi\" \\ \n""#), words([literal(r#"say "hi" \ \n"#)]));
    // Quoted and unquoted parts.
    let mixed = Pattern::new([('a', true), ('*', true), ('*', false), ('b', false)]);
    assert_eq!(query("\"a*\"*b"), words([mixed]));

    let open = read("ls \"cargo te");
    assert_eq!(open.query, words([literal("ls"), literal("cargo te")]));
    assert_eq!(open.tokens[1].state, TokenState::Incomplete);
    assert_eq!(open.diagnostics[0].span, 3..12);
    let empty = read("\"\"");
    assert_eq!((empty.query, empty.diagnostics.len()), (Query::default(), 1));
}

#[test]
fn negation() {
    assert_eq!(query("-word"), without(literal("word")));
    assert_eq!(query("!word"), without(literal("word")));
    assert_eq!(query("-\"a phrase\""), without(literal("a phrase")));
    assert_eq!(query("!--release"), without(literal("--release")));
    assert_eq!(query("-^git"), without(literal("git").anchored(true, false)));
    assert_eq!(query("-foo:bar"), without(literal("foo:bar")));

    let hosts = query("-host:a,b -host:c host:d").host;
    let like = |text| HostFilter::Like(literal(text));
    assert_eq!(hosts.include, [like("d")]);
    assert_eq!(hosts.exclude, [like("a"), like("b"), like("c")]);
    assert_eq!(query("-exit:0").exit.exclude, [ExitFilter::Compare(Comparison::Equal, 0)]);
    assert_eq!(query("!out:warning").output.exclude, [literal("warning")]);
}

#[test]
fn anchors() {
    let anchored = |text, start, end| words([literal(text).anchored(start, end)]);
    assert_eq!(query("^git"), anchored("git", true, false));
    assert_eq!(query("push$"), anchored("push", false, true));
    assert_eq!(query("^ls$"), anchored("ls", true, true));
    assert_eq!(query("^\"git push\"$"), anchored("git push", true, true));
    assert_eq!(query("^"), words([literal("^")]));
    assert_eq!(query("$"), words([literal("$")]));
    assert_eq!(query("$HOME"), words([literal("$HOME")]));
}

#[test]
fn wildcards() {
    assert_eq!(query("git*push"), words([glob("git*push")]));
    assert_eq!(query("v?.txt"), words([glob("v?.txt")]));
    // Matches everything.
    assert_eq!(query("* ls"), words([literal("ls")]));
    // Nothing is left of that.
    let parsed = read("-*");
    assert_eq!((parsed.query, parsed.diagnostics.len()), (Query::default(), 1));
}

#[test]
fn exit_status() {
    let equal = |status| ExitFilter::Compare(Comparison::Equal, status);
    assert_eq!(query("exit:fail").exit, Values::only(ExitFilter::Failed));
    assert_eq!(query("exit:ok").exit, Values::only(ExitFilter::Succeeded));
    assert_eq!(query("exit:101").exit, Values::only(equal(101)));
    assert_eq!(query("exit:1,2").exit.include, [equal(1), equal(2)]);
    assert_eq!(query("exit:1 exit:2").exit.include, [equal(1), equal(2)]);
    assert_eq!(query("exit:>0").exit, Values::only(ExitFilter::Compare(Comparison::Greater, 0)));
    assert_eq!(
        query("exit:<=-1").exit,
        Values::only(ExitFilter::Compare(Comparison::LessOrEqual, -1))
    );
}

/// Whether `dir:` with `pattern` finds commands run in `path`.
fn finds(pattern: &str, path: &str) -> bool {
    let cwd = query(&format!("dir:{pattern}")).cwd;
    match &cwd.include[..] {
        [] => true,
        [CwdFilter::Exact(dir)] => dir == Path::new(path),
        [CwdFilter::Prefix(dir)] => Path::new(path).starts_with(dir),
        [CwdFilter::Glob(glob)] => regex::Regex::new(&glob.regex).unwrap().is_match(path),
        filters => panic!("{filters:?}"),
    }
}

#[test]
fn anchored_directories() {
    let prefix = |path: &str| Values::only(CwdFilter::Prefix(path.into()));
    assert_eq!(query("dir:.").cwd, prefix("/home/k/proj"));
    assert_eq!(query("dir:./").cwd, prefix("/home/k/proj"));
    assert_eq!(query("dir:..").cwd, prefix("/home/k"));
    assert_eq!(query("dir:../../../..").cwd, prefix("/"));
    assert_eq!(query("dir:~").cwd, prefix("/home/k"));
    assert_eq!(query("dir:~/Computer").cwd, prefix("/home/k/Computer"));
    assert_eq!(query("dir:~/Computer/../X/").cwd, prefix("/home/k/X"));
    assert_eq!(query("dir:/").cwd, prefix("/"));
    assert_eq!(query("dir:\"~/My Files\"").cwd, prefix("/home/k/My Files"));

    // With everything below.
    assert!(finds("/srv/app", "/srv/app") && finds("/srv/app", "/srv/app/x"));
    assert!(!finds("/srv/app", "/srv/apple") && !finds("/srv/app", "/x/srv/app"));
    assert!(finds("./src", "/home/k/proj/src/bin") && !finds("./src", "/home/k/src"));
    assert!(finds("/srv/*/log", "/srv/a/log/x") && !finds("/srv/*/log", "/srv/a/b/log"));
    assert!(finds("/srv/**/log", "/srv/log") && finds("/srv/**/log", "/srv/a/b/log"));
    assert!(finds("~/foo*", "/home/k/foobar/x") && !finds("~/foo*", "/home/k/x/foo"));

    // Lowercase ignores the case, but only of what was typed.
    assert!(finds("~/computer", "/home/k/Computer") && !finds("~/computer", "/HOME/K/Computer"));
}

#[test]
fn directories_anywhere() {
    for (pattern, matching, others) in [
        ("foo", vec!["/foo", "/a/foo", "/a/Foo"], vec!["/foo/a", "/xfoo", "/foox"]),
        ("Foo", vec!["/a/Foo"], vec!["/a/foo"]),
        ("foo*", vec!["/home/k/foobar", "/srv/foo1", "/foo"], vec!["/foo1/src", "/a/xfoo"]),
        ("foo*/", vec!["/srv/foo1", "/srv/foo1/a/b"], vec!["/srv/xfoo/a"]),
        ("src/test*", vec!["/a/src/tests"], vec!["/src/a/tests", "/a/src", "/a/src/tests/b"]),
        ("f?o", vec!["/a/fxo"], vec!["/a/f/o", "/a/fo"]),
        ("a/**/b", vec!["/a/b", "/x/a/1/2/b"], vec!["/a/b/c", "/a/xb"]),
        ("a**b", vec!["/ab", "/a1/2b"], vec!["/a/c"]),
        ("**/b", vec!["/b", "/a/b"], vec!["/b/c"]),
        ("a/**", vec!["/a", "/a/b/c"], vec!["/ab"]),
        (".config", vec!["/home/k/.config", "/x/.config"], vec!["/x/config"]),
        ("[a].b", vec!["/[a].b"], vec!["/a.b", "/[a]xb"]),
        ("\"a*b\"", vec!["/a*b"], vec!["/axb"]),
        ("\"a b\"/", vec!["/a b/c"], vec!["/a"]),
    ] {
        for path in matching {
            assert!(finds(pattern, path), "{pattern} should match {path}");
        }
        for path in others {
            assert!(!finds(pattern, path), "{pattern} should not match {path}");
        }
    }
    for anywhere in ["*", "**", "*/", "**/", "foo,*", "*,foo", "* dir:foo"] {
        let parsed = query(&format!("dir:{anywhere}"));
        assert!(parsed.cwd.is_empty(), "{anywhere}");
    }
    for (exact, path) in [("=.", "/home/k/proj"), ("=~", "/home/k"), ("=/Srv/", "/Srv")] {
        let filter = CwdFilter::Exact(path.into());
        assert_eq!(query(&format!("dir:{exact}")).cwd, Values::only(filter), "{exact}");
    }
    assert!(finds("=~/src", "/home/k/src") && !finds("=~/src", "/home/k/src/x"));
    assert!(finds("=src/", "/a/src") && !finds("=src/", "/a/src/x"));
    assert!(finds("\"=src\"", "/a/=src") && finds("=", "/a/="));
    assert!(read("dir:*").uses(Key::Dir));
    assert_eq!(read("dir:foo/../..").tokens[0].state, TokenState::Invalid);
}

#[test]
fn hosts_and_branches() {
    assert_eq!(query("host:.").host, Values::only(HostFilter::Same("angar".into())));
    assert_eq!(
        query("host:controller-*,worker-*").host.include,
        [HostFilter::Like(glob("controller-*")), HostFilter::Like(glob("worker-*"))]
    );
    assert_eq!(query("host:controller-*,worker-*"), query("host:controller-* host:worker-*"));
    assert_eq!(query("branch:.").branch, Values::only(BranchFilter::Is("main".into())));
    assert_eq!(query("branch:main").branch, Values::only(BranchFilter::Like(literal("main"))));
    assert_eq!(query("branch:feat/*").branch, Values::only(BranchFilter::Like(glob("feat/*"))));
    assert!(query("host:* branch:*").host.is_empty());
}

#[test]
fn times_and_durations() {
    let ago = |seconds| Values::only(context().now - Duration::from_secs(seconds));
    assert_eq!(query("since:2d").since, ago(2 * 86_400));
    assert_eq!(query("before:30m").before, ago(1800));
    // One hour east of Greenwich.
    let at = |seconds| Values::only(UNIX_EPOCH + Duration::from_secs(seconds));
    assert_eq!(query("since:2023-11-01T10:00").since, at(1_698_829_200));
    assert_eq!(query("since:yesterday").since, at(1_699_830_000));

    let time = |from, to: Option<u64>| {
        let at = |seconds| UNIX_EPOCH + Duration::from_secs(seconds);
        TimeRange { from: at(from), to: to.map(at) }
    };
    assert_eq!(query("time:1h").time, Values::only(time(1_700_000_000 - 3600, None)));
    assert_eq!(query("time:30d").time, Values::only(time(1_700_000_000 - 30 * 86_400, None)));
    assert_eq!(query("time:today").time, Values::only(time(1_699_916_400, None)));
    let day = time(1_698_793_200, Some(1_698_879_600));
    assert_eq!(query("time:2023-11-01").time, Values::only(day));
    let days = time(1_698_793_200, Some(1_698_966_000));
    assert_eq!(query("time:2023-11-01..2023-11-02").time, Values::only(days));
    assert_eq!(query("time:2023-11-01,1h").time.include.len(), 2);
    let excluded = query("-time:2023-11-01").time;
    assert_eq!((excluded.include, excluded.exclude), (vec![], vec![day]));

    let took = |comparison, millis| {
        Values::only(DurationFilter { comparison, duration: Duration::from_millis(millis) })
    };
    assert_eq!(query("took:>30s").took, took(Comparison::Greater, 30_000));
    assert_eq!(query("took:<1s").took, took(Comparison::Less, 1000));
    assert_eq!(query("took:>=2m").took, took(Comparison::GreaterOrEqual, 120_000));
}

#[test]
fn output() {
    assert_eq!(query("out:panicked").output, Values::only(literal("panicked")));
    assert_eq!(query("out:\"no such file\"").output, Values::only(literal("no such file")));
    assert_eq!(query("out:err*42").output, Values::only(glob("err*42")));
    assert_eq!(query("out:a,\"b,c\"").output.include, [literal("a"), literal("b,c")]);
    // Anchors are for commands.
    assert_eq!(query("out:^x$").output, Values::only(literal("^x$")));
}

#[test]
fn problems_are_reported_and_left_out() {
    for wrong in [
        "since:banana",
        "time:banana",
        "time:2023-11-02..2023-11-01",
        "time:2023-11-02T10:00",
        "-time:*",
        "before:2x",
        "took:fast",
        "took:30s",
        "took:=1s",
        "exit:x",
        "exit:>",
        "exit:99999999999",
        "-dir:*",
        "-host:*",
        "-out:*",
    ] {
        let parsed = read(&format!("ls {wrong}"));
        assert_eq!(parsed.query, words([literal("ls")]), "{wrong}");
        assert_eq!(parsed.tokens[1].state, TokenState::Invalid, "{wrong}");
        assert!(!parsed.tokens[1].used);
        assert_eq!(parsed.diagnostics.len(), 1, "{wrong}");
    }
    let parsed = read("ls since:banana");
    assert_eq!(parsed.diagnostics[0].span, 9..15);
    assert!(parsed.diagnostics[0].message.starts_with("since:banana is ignored"));

    // The other values still count.
    let parsed = read("exit:1,x");
    assert_eq!(parsed.query, query("exit:1"));
    assert_eq!(parsed.tokens[0].state, TokenState::Invalid);
    assert!(parsed.uses(Key::Exit));

    // Nothing known to refer to.
    let nothing = Context::default();
    for unknown in ["dir:.", "dir:~", "dir:../x", "host:.", "branch:."] {
        let parsed = parse(unknown, &nothing);
        assert_eq!((parsed.query, parsed.diagnostics.len()), (Query::default(), 1), "{unknown}");
    }
}

/// What the list of keys says is right.
#[test]
fn keys_have_examples() {
    for key in Key::ALL {
        let (example, meaning) = key.help();
        let parsed = query(example);
        assert!(parsed != Query::default() && read(example).uses(key), "{example}");
        assert!((1..55).contains(&meaning.len()), "{meaning}");
    }
}

#[test]
fn half_typed_filters() {
    assert_eq!(read("time:2023-11-01..").tokens[0].state, TokenState::Incomplete);
    for key in Key::ALL {
        for text in [format!("{}:", key.name()), format!("-{}:", key.name())] {
            let parsed = read(&text);
            assert_eq!(parsed.query, Query::default());
            assert_eq!(parsed.tokens[0].state, TokenState::Incomplete, "{text}");
            assert!(parsed.diagnostics[0].message.contains("takes"));
        }
    }
    assert_eq!(query("exit:1,"), query("exit:1"));
    assert_eq!(query("exit:,1,,2"), query("exit:1,2"));
    let open = read("out:\"no such");
    assert_eq!(open.query.output, Values::only(literal("no such")));
    assert_eq!(open.tokens[0].state, TokenState::Incomplete);
}

#[test]
fn token_parts() {
    let input = "-dir:foo*/ ^a?$";
    let parsed = read(input);
    let parts = |index: usize| -> Vec<&str> {
        parsed.tokens[index].syntax.iter().map(|part| &input[part.clone()]).collect()
    };
    let token = &parsed.tokens[0];
    assert_eq!((&input[token.span.clone()], &input[token.value.clone()]), ("-dir:foo*/", "foo*/"));
    assert_eq!(token.kind, TokenKind::Filter(Key::Dir));
    assert!(token.negated);
    assert_eq!(parts(0), ["-", "*"]);
    assert_eq!(parts(1), ["^", "?", "$"]);
}

#[test]
fn combinations() {
    let parsed = query("cargo -release exit:fail dir:~/src host:a,b since:1d out:error took:>1s");
    assert_eq!((parsed.words.len(), parsed.without.len()), (1, 1));
    assert_eq!(parsed.host.include.len(), 2);
    assert!([parsed.exit.is_empty(), parsed.cwd.is_empty(), parsed.since.is_empty()] == [false; 3]);
    assert!(!parsed.output.is_empty() && !parsed.took.is_empty());
}

#[test]
fn hostile_input() {
    let long = "x".repeat(100_000);
    let parsed = read(&long);
    assert_eq!((parsed.query, parsed.diagnostics.len()), (Query::default(), 1));

    let many = "a ".repeat(5000);
    let parsed = read(&many);
    assert_eq!((parsed.query.words.len(), parsed.diagnostics.len()), (MAX_TERMS, 1));
    let list = format!("host:{}", "a,".repeat(5000));
    let parsed = read(&list);
    assert_eq!((parsed.query.host.include.len(), parsed.diagnostics.len()), (MAX_TERMS, 1));

    assert_eq!(query("a\0b\x1b[c"), words([literal("a"), literal("b"), literal("[c")]));
    assert_eq!(query("\"a\0b\""), words([literal("ab")]));
    let long_quoted = format!("\"{}", "\\".repeat(9999));
    read(&long_quoted);
}

/// Texts made of everything with a meaning.
#[test]
fn random_input() {
    const PARTS: &[&str] = &[
        "-",
        "!",
        "^",
        "$",
        "\"",
        "\\",
        "*",
        "**",
        "?",
        ":",
        ",",
        "/",
        "~",
        ".",
        "..",
        " ",
        "\t",
        "\0",
        "é",
        "日本",
        "dir:",
        "exit:",
        "host:",
        "branch:",
        "since:",
        "before:",
        "took:",
        "out:",
        ">",
        "<",
        "=",
        "1",
        "2d",
        "30s",
        "foo",
        "Foo",
        "[",
        "%",
        "_",
        "'",
        "fail",
        "2026-12-01",
        "T10:00",
    ];
    let mut state = 0x2545_f491_4f6c_dd1d_u64;
    let mut below = |limit: usize| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        (state % limit as u64) as usize
    };
    for _ in 0..20_000 {
        let input: String = (0..below(14)).map(|_| PARTS[below(PARTS.len())]).collect();
        let parsed = read(&input);
        for pattern in parsed.query.words.iter().chain(&parsed.query.without) {
            pattern.regex(crate::pattern::Scope::Command).unwrap();
        }
        for filter in parsed.query.cwd.include.iter().chain(&parsed.query.cwd.exclude) {
            if let CwdFilter::Glob(glob) = filter {
                regex::Regex::new(&glob.regex).unwrap();
            }
        }

        // A filter can be added and changed anywhere, and nothing else changes.
        let mut cursor = below(input.len() + 1);
        while !input.is_char_boundary(cursor) {
            cursor -= 1;
        }
        let (text, cursor) = set_filter(&input, cursor, &[Key::Exit], Some("exit:77"));
        assert!(text.is_char_boundary(cursor), "{input:?}");
        let changed = read(&text);
        let only = Values::only(ExitFilter::Compare(Comparison::Equal, 77));
        assert_eq!(changed.query.exit, only, "{input:?} {text:?}");
        assert_eq!(changed.query.words, parsed.query.words, "{input:?} {text:?}");
        assert_eq!(changed.query.output, parsed.query.output, "{input:?} {text:?}");
        let (text, _) = set_filter(&text, cursor, &[Key::Exit], None);
        assert_eq!(read(&text).filters(Key::Exit).count(), 0, "{input:?} {text:?}");
    }
}
