//! `fixtures.txt` holds what GNU ls 9.12 printed on a terminal with 80 columns, each command in
//! front of its output. All of them ran in the same directory.

use super::*;

use crate::claritty::overlay::links::helpers::Paragraph;

const FIXTURES: &str = include_str!("fixtures.txt");

/// Everything in the directory of the fixtures.
const ENTRIES: [&str; 16] = [
    "Cargo.lock",
    "LINK.md",
    "Meeting Notes.txt",
    "README.md",
    "broken",
    "build.sh",
    "café.txt",
    "docs",
    "empty",
    "it's here.txt",
    "link to files",
    "my files",
    "pipe",
    "src",
    "tab\there",
    "x \"y\" z's",
];

/// Output of a command in the fixtures.
fn fixture(command: &str) -> &'static str {
    let start = format!("$ {command}\n");
    let (_, output) = FIXTURES.split_once(&start).unwrap_or_else(|| panic!("no {command:?}"));
    output.split("\n$ ").next().unwrap()
}

/// Text of a line as the terminal has it.
fn cells(line: &str) -> Vec<char> {
    let mut cells = Vec::new();
    for c in line.chars() {
        cells.push(c);
        while c == '\t' && !cells.len().is_multiple_of(8) {
            cells.push(' ');
        }
    }
    cells.resize(cells.len().max(80), ' ');
    cells
}

/// Items on every line, as the text and the path. `!` marks paths that must not be directories.
fn read_as(command: &str, alias: Option<&str>, output: &str) -> Vec<Vec<(String, String)>> {
    let command = ParsedCommand::new(command, alias).expect("not a command");
    assert!(Ls.matches(&command), "{command:?}");
    let lines: Vec<_> = output.lines().collect();
    let read = |index: usize| {
        let paragraph = || {
            let blank = lines[..index].iter().rposition(|line| line.is_empty());
            let start = blank.map_or(0, |blank| blank + 1);
            let end = (index + 1).min(start + 8);
            Some(Paragraph {
                lines: lines[start..end].iter().map(|line| line.to_string()).collect(),
                current: (index < end).then(|| index - start),
            })
        };
        let line = cells(lines[index]);
        let items =
            Ls.parse(&BlockContext { command: &command }, &RowsView::new(&line, &paragraph));
        let show = |item: Item| {
            let Entity::Path { path, position, expect } = item.entity;
            assert_eq!(position, None);
            let path = if expect == Expect::ListedFile { format!("!{path}") } else { path };
            (line[item.range].iter().collect(), path)
        };
        items.into_iter().map(show).collect()
    };
    (0..lines.len()).map(read).collect()
}

fn read(command: &str, output: &str) -> Vec<Vec<(String, String)>> {
    read_as(command, None, output)
}

/// The items on all lines, written as `text=path`.
fn flat(command: &str, output: &str) -> Vec<String> {
    let items = read(command, output).into_iter().flatten();
    items.map(|(text, path)| format!("{text}={path}")).collect()
}

fn paths(command: &str, output: &str) -> Vec<String> {
    let mut paths: Vec<_> =
        read(command, output).into_iter().flatten().map(|(_, path)| path).collect();
    paths.sort();
    paths
}

/// Whatever the layout, the same names are found.
#[test]
fn every_layout_has_all_entries() {
    let mut expected: Vec<_> = ENTRIES.iter().map(|name| format!("./{name}")).collect();
    expected.sort();
    let columns = ["ls", "ls -F", "ls -p", "ls -1", "ls -b", "ls -Q", "ls -is", "ls -i", "ls -s"];
    for command in columns.into_iter().chain(["ls -sh1", "ls -C -w 40", "ls -x"]) {
        assert_eq!(paths(command, fixture(command)), expected, "{command}");
    }

    // A tab cannot be told from another unprintable character here.
    let literal: Vec<_> = expected.iter().map(|path| path.replace('\t', "?")).collect();
    assert_eq!(paths("ls -N", fixture("ls -N")), literal);

    // And the targets of the links.
    let with_targets = |mut entries: Vec<String>| {
        entries.extend(["./README.md", "./gone", "./my files"].map(String::from));
        entries.sort();
        entries
    };
    for command in [
        "ls -l",
        "ls -lF",
        "ls -lgo",
        "ls -lhis",
        "ls -lb",
        "ls -n",
        "ls -l --time-style=long-iso",
        "ls -l --time-style=iso",
        "ls -l --full-time",
        "ls -l --time-style='+%d.%m.%Y %H:%M'",
        "ls --group-directories-first -G -l",
    ] {
        assert_eq!(paths(command, fixture(command)), with_targets(expected.clone()), "{command}");
    }
    assert_eq!(paths("ls -lN", fixture("ls -lN")), with_targets(literal));
}

#[test]
fn items_cover_the_name() {
    let lines = read("ls -F", fixture("ls -F"));
    let texts: Vec<_> = lines[1].iter().map(|(text, _)| text.as_str()).collect();
    assert_eq!(texts, ["LINK.md", "build.sh", "\"it's here.txt\"", "src"]);
    let texts: Vec<_> = lines[3].iter().map(|(text, _)| text.as_str()).collect();
    assert_eq!(texts, ["README.md", "docs", "'my files'", r#"'x "y" z'\''s'"#]);

    let lines = read("ls -lF", fixture("ls -lF"));
    assert!(lines[0].is_empty());
    let link = [("LINK.md", "./LINK.md"), ("README.md", "./README.md")];
    assert_eq!(lines[2], link.map(|(text, path)| (text.into(), path.into())));
    let link = [("'link to files'", "./link to files"), ("'my files'", "./my files")];
    assert_eq!(lines[11], link.map(|(text, path)| (text.into(), path.into())));
}

#[test]
fn hidden_entries() {
    let found = paths("ls -a", fixture("ls -a"));
    assert!(found.contains(&"./.".into()) && found.contains(&"./..".into()));
    assert_eq!(found.len(), ENTRIES.len() + 2);
}

/// Names belong to the directory they were listed from, wherever that is.
#[test]
fn directory_argument() {
    let output = "bin  main.rs";
    assert_eq!(flat("ls src", output), ["bin=./src/bin", "main.rs=./src/main.rs"]);
    assert_eq!(flat("ls src/ -t", output), ["bin=./src/bin", "main.rs=./src/main.rs"]);
    assert_eq!(flat("ls -- /tmp/", "x"), ["x=/tmp/x"]);
    assert_eq!(flat("ls /", "tmp"), ["tmp=/tmp"]);
    assert_eq!(flat("ls ~", "x"), ["x=~/x"]);
    assert_eq!(flat("ls ~/a", "x"), ["x=~/a/x"]);
    assert_eq!(flat("ls '~'", "x"), ["x=./~/x"]);
    assert_eq!(flat("ls 'my files'", "x"), ["x=./my files/x"]);
    assert_eq!(flat("ls -I '*.o' src", "x"), ["x=./src/x"]);
    assert_eq!(flat("ls --ignore=*.o -w 80 src", "x"), ["x=./src/x"]);
    // An alias can have arguments as well.
    assert_eq!(read_as("ll src", Some("ls -1"), "x")[0], [("x".into(), "./src/x".into())]);

    let link = "lrwxrwxrwx 1 me me 9 Jan  2  2026 a -> ../b";
    assert_eq!(flat("ls -l src", &format!("total 0\n{link}")), ["a=./src/a", "../b=./src/../b"]);
}

/// The only argument can also be a file. Only the file system knows, unless there is a total.
#[test]
fn file_argument() {
    assert_eq!(
        flat("ls README.md", fixture("ls README.md")),
        ["README.md=./README.md/README.md", "README.md=!./README.md"]
    );
    assert_eq!(flat("ls src/main.rs", "src/main.rs"), ["src/main.rs=./src/main.rs"]);
    assert_eq!(flat("ls /etc/hosts", "/etc/hosts"), ["/etc/hosts=/etc/hosts"]);
    assert_eq!(flat("ls ~/x", "/home/me/x"), ["/home/me/x=/home/me/x"]);
    // Nothing in a directory has a slash in its name.
    assert_eq!(flat("ls src", "a/b"), [""; 0]);
    assert_eq!(flat("ls", "a/b  c"), ["c=./c"]);

    let file = "-rw-r--r-- 1 me me 9 Jan  2  2026 x";
    assert_eq!(flat("ls -l x", file), ["x=./x"]);
    assert_eq!(flat("ls -l x", &format!("total 4\n{file}")), ["x=./x/x"]);

    assert_eq!(
        flat("ls -l 'link to files'", fixture("ls -l 'link to files'")),
        ["'link to files'=./link to files", "'my files'=./my files"]
    );
    let link = "lrwxrwxrwx 1 me me 9 Jan  2  2026 /a/b -> c";
    assert_eq!(flat("ls -l /a/b", link), ["/a/b=/a/b", "c=/a/c"]);

    assert_eq!(flat("ls -d src docs", fixture("ls -d src docs")), ["docs=./docs", "src=./src"]);
    assert_eq!(flat("ls -d .", "."), [".=./."]);
}

#[test]
fn several_arguments() {
    let command = "ls docs src README.md";
    let expected = [
        "README.md=./README.md",
        "docs=./docs",
        "'a b.txt'=./docs/a b.txt",
        "notes.txt=./docs/notes.txt",
        "src=./src",
        "bin=./src/bin",
        "main.rs=./src/main.rs",
    ];
    assert_eq!(flat(command, fixture(command)), expected);

    // With an error in front.
    let command = "ls 'my files' docs nope README.md";
    let expected = [
        "README.md=./README.md",
        "docs=./docs",
        "'a b.txt'=./docs/a b.txt",
        "notes.txt=./docs/notes.txt",
        "'my files'=./my files",
    ];
    assert_eq!(flat(command, fixture(command)), expected);
    let output = "ls: cannot access 'nope': No such file or directory\na:\nx";
    assert_eq!(flat("ls nope a", output), ["a=./a", "x=./a/x"]);

    // A file called `x:` is not a header.
    assert_eq!(flat("ls -1 x: y", "x:\ny"), ["x:=./x:", "y=./y"]);
}

#[test]
fn recursive() {
    let expected = [
        "docs=./docs",
        "'a b.txt'=./docs/a b.txt",
        "notes.txt=./docs/notes.txt",
        "empty=./empty",
        "src=./src",
        "bin=./src/bin",
        "main.rs=./src/main.rs",
        "src/bin=./src/bin",
        "tool.rs=./src/bin/tool.rs",
    ];
    let command = "ls -R src docs empty";
    assert_eq!(flat(command, fixture(command)), expected);

    let found = flat("ls -R", fixture("ls -R"));
    for item in [".=./.", "src=././src", "'./my files'=././my files", "tool.rs=././src/bin/tool.rs"]
    {
        assert!(found.contains(&item.into()), "{item} not in {found:?}");
    }

    let expected = [
        "src=./src",
        "bin=./src/bin",
        "main.rs=./src/main.rs",
        "src/bin=./src/bin",
        "tool.rs=./src/bin/tool.rs",
    ];
    assert_eq!(flat("ls -lR src", fixture("ls -lR src")), expected);
}

/// What the shell makes of these is not known, only what `ls` says about it.
#[test]
fn unknown_arguments() {
    assert_eq!(flat("ls *.md", "README.md"), ["README.md=./README.md"]);
    assert_eq!(flat("ls $DIR", "x"), ["x=./x"]);
    assert_eq!(flat("ls */", "docs/:\nx\n\nsrc/:"), ["docs/=./docs/", "x=./docs/x", "src/=./src/"]);
}

/// Without the start of a paragraph there is no telling where the names are.
#[test]
fn paragraph_out_of_reach() {
    let line = cells("main.rs");
    let parse = |command: &str| {
        let command = ParsedCommand::new(command, None).unwrap();
        Ls.parse(&BlockContext { command: &command }, &RowsView::new(&line, &|| None)).len()
    };
    assert_eq!(parse("ls -R"), 0);
    assert_eq!(parse("ls a b"), 0);
    assert_eq!(parse("ls"), 1);
    assert_eq!(parse("ls a"), 1);
}

#[test]
fn dates_of_locales() {
    for date in [
        "jan  2  2025",
        "dec 23 22:32",
        "janv.  2  2025",
        "déc.  23 22:32",
        " 1月  2  2025",
        "12월 23 22:32",
        "jan    2  2025",
        "янв  2  2025",
        " 2 jan 03:04",
        " 2. Jan 2025",
        "01-02 03:04",
        "2025-01-02 03:04",
        "?",
    ] {
        let line = format!("-rw-r--r-- 1 me users    4 {date} a b");
        assert_eq!(flat("ls -lN", &line), ["a b=./a b"], "{date}");
        // Aligned with quoted names.
        let line = format!("-rw-r--r-- 1 me users    4 {date}  ab");
        assert_eq!(flat("ls -l", &line), ["ab=./ab"], "{date}");
    }
    let line = "-rw-r--r-- 1 me users    4 2025-01-02  a b";
    assert_eq!(flat("ls -lN", line), ["a b=./a b"]);
}

#[test]
fn unusual_long_lines() {
    let command = "ls -l /dev/null /dev/tty";
    assert_eq!(flat(command, fixture(command)), ["/dev/null=/dev/null", "/dev/tty=/dev/tty"]);

    // With access control lists, and with nothing known about it.
    let line = "drwxr-xr-x+ 1 me me 4,096 Jan  2  2026 x";
    assert_eq!(flat("ls -l", line), ["x=./x"]);
    let line = "-????????? ? ? ? ?            ? x";
    assert_eq!(flat("ls -l", line), ["x=./x"]);

    for line in [
        "total 12",
        "-rw-r--r-- 1 me me 9 Jan  2  2026",
        "-rw-r--r-- 1 me me 9 some time ago x",
        "-rw-r--r-- 1 domain users me 9 Jan  2  2026 x",
        "README.md",
        "ls: cannot open directory 'x': Permission denied",
        "",
    ] {
        assert_eq!(flat("ls -l", line), [""; 0], "{line}");
    }
}

#[test]
fn quoting() {
    let name = |style: &str, text: &str| flat(&format!("ls -1 --quoting-style={style}"), text);
    assert_eq!(name("shell", r"'a'$'\303\251\n''b'"), ["'a'$'\\303\\251\\n''b'=./aé\nb"]);
    assert_eq!(name("shell", r#"'"'\''x'"#), [r#"'"'\''x'=./"'x"#]);
    assert_eq!(name("shell", "'unfinished"), [""; 0]);
    assert_eq!(name("shell", "'a'b"), [""; 0]);
    assert_eq!(name("shell", r"'\377'"), [r"'\377'=./\377"]);
    assert_eq!(name("shell", r"$'\377'"), [""; 0]);
    assert_eq!(name("literal", "'a'  b\\"), ["'a'  b\\=./'a'  b\\"]);
    assert_eq!(name("escape", r"a\ b\\\303\251"), [r"a\ b\\\303\251=./a b\é"]);
    assert_eq!(name("c", r#""a \"b\"\t""#), [r#""a \"b\"\t"=./a "b"	"#]);
    assert_eq!(name("c", "a"), [""; 0]);
    assert_eq!(flat("QUOTING_STYLE=literal ls -1", "'a'"), ["'a'=./'a'"]);
    // Set by a variable the command does not tell about.
    assert_eq!(flat("ls", r"my\ file  x"), [r"my\ file=./my file", "x=./x"]);

    // Something that is not a name does not keep the rest from being read.
    assert_eq!(flat("ls", "'a'b  c"), ["c=./c"]);
}

#[test]
fn indicators() {
    assert_eq!(
        flat("ls -F", "a@  b=  c|  d>  e*  f/"),
        ["a=./a", "b=./b", "c=./c", "d=./d", "e=./e", "f=./f"]
    );
    // Without the option they are part of the name, if they can be.
    assert_eq!(flat("ls", "a@  b=  e*"), ["a@=./a@", "b==./b=", "e=./e"]);
    assert_eq!(flat("ls -N", "e*"), ["e*=./e*"]);
    assert_eq!(flat("ls -pN", "d/  e*"), ["d=./d", "e*=./e*"]);
    // The long format tells which one it has to be.
    assert_eq!(flat("ls -lF", "-rw-r--r-- 1 me me 9 Jan  2  2026 a@"), ["a@=./a@"]);
}

#[test]
fn matching() {
    let matches = |command: &str| {
        ParsedCommand::new(command, None).is_some_and(|command| Ls.matches(&command))
    };
    for command in [
        "ls",
        "\\ls -la",
        "command ls",
        "LC_ALL=C ls",
        "sudo ls",
        "/bin/ls -l",
        "ls --color=auto --time-style=+%F",
        "ls --sort time",
        "ls --classify=never",
        "ls -ltrh 2>/dev/null",
    ] {
        assert!(matches(command), "{command}");
    }
    for command in [
        "lsblk",
        "eza",
        "exa",
        "lsd",
        "ls | head",
        "ls -m",
        "ls -Z",
        "ls -lf",
        "ls --zero",
        "ls --dired",
        "ls --help",
        "ls --version",
        "ls --recur",
        "ls -$X",
        "ls --format=commas",
        "ls --quoting-style=locale",
        "ls -l --time-style=+%c",
        "ls --sort",
        "echo ls",
    ] {
        assert!(!matches(command), "{command}");
    }
}
