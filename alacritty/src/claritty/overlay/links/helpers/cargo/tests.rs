use super::*;
use crate::claritty::overlay::links::helpers::testing::{self, flat};

/// Output of `cargo` in a workspace that has a package at its top and another one in `member`, and
/// a dependency outside of it.
const FIXTURES: &str = include_str!("fixtures.txt");

fn read(command: &str) -> Vec<String> {
    let fixture = testing::fixture(FIXTURES, command);
    flat(&Cargo, command.rsplit("; ").next().unwrap(), fixture)
}

fn check(command: &str, expected: &[&str]) {
    let mut items = read(command);
    items.dedup();
    assert_eq!(items, expected, "{command}");
}

const DEP: &str =
    "/tmp/claritty-fixture/dep/src/lib.rs:2:9=!/tmp/claritty-fixture/dep/src/lib.rs:2:9";
const LIB: &str = "src/lib.rs:2:9=!<workspace>/src/lib.rs:2:9";
const DEMO: &str = "/tmp/claritty-fixture/demo=/tmp/claritty-fixture/demo";

#[test]
fn diagnostics() {
    let dep = "/tmp/claritty-fixture/dep=/tmp/claritty-fixture/dep";
    check("cargo build", &[dep, DEP, DEMO, LIB]);
    check("touch src/lib.rs; cargo clippy", &[DEP, DEMO, LIB]);
    check("touch src/lib.rs; cargo check --message-format short", &[DEP, DEMO, LIB]);

    // The compiler does not run where cargo was started.
    let member = "/tmp/claritty-fixture/demo/member=/tmp/claritty-fixture/demo/member";
    let place =
        |place: &str| format!("member/src/lib.rs:{place}=!<workspace>/member/src/lib.rs:{place}");
    check("cd member && cargo build", &[member, &place("1:14"), &place("4:11"), &place("3:9")]);
    check("cd member && cargo check", &[member, &place("1:41"), &place("6:5")]);

    let output = "error: x\n  --> src/lib.rs:1:2\n  ::: src/x y.rs:3:4\n   | --> a:1:1\n --> gone";
    let items = flat(&Cargo, "cargo build --manifest-path=x/Cargo.toml", output);
    let expected = [
        "src/lib.rs:1:2=!<workspace ./x>/src/lib.rs:1:2",
        "src/x y.rs:3:4=!<workspace ./x>/src/x y.rs:3:4",
    ];
    assert_eq!(items, expected);
    let items = flat(&Cargo, "rustc --edition 2024 x/a.rs", " --> x/a.rs:1:2");
    assert_eq!(items, ["x/a.rs:1:2=!./x/a.rs:1:2"]);
}

/// cargo reads these itself.
#[test]
fn manifests() {
    let output = testing::fixture(FIXTURES, "cargo build # broken manifest");
    let expected = ["member/Cargo.toml:5:5=!./member/Cargo.toml:5:5"];
    assert_eq!(flat(&Cargo, "cargo build", output), expected);
    let output = testing::fixture(FIXTURES, "cd member && cargo build # broken manifest");
    let expected = ["Cargo.toml:5:5=!./Cargo.toml:5:5"];
    assert_eq!(flat(&Cargo, "cd member && cargo build", output), expected);
}

#[test]
fn tests_and_panics() {
    let items = read("touch src/lib.rs member/src/lib.rs; cargo test --no-fail-fast");
    let expected = [
        DEP,
        DEMO,
        LIB,
        "src/lib.rs=!<package>/src/lib.rs",
        "target/debug/deps/demo-4add83a682e34dde=!./target/debug/deps/demo-4add83a682e34dde",
        "src/lib.rs:13:9=!<workspace>/src/lib.rs:13:9",
        "/tmp/claritty-fixture/dep/src/lib.rs:3:7=!/tmp/claritty-fixture/dep/src/lib.rs:3:7",
        "src/lib.rs:22:18=!<workspace>/src/lib.rs:22:18",
        "src/main.rs=!<package>/src/main.rs",
        "target/debug/deps/demo-892d7775032b9a4a=!./target/debug/deps/demo-892d7775032b9a4a",
        "tests/it.rs=!<package>/tests/it.rs",
        "target/debug/deps/it-608173b9e669e458=!./target/debug/deps/it-608173b9e669e458",
        "tests/it.rs:3:5=!<workspace>/tests/it.rs:3:5",
        "src/lib.rs:5:1=!<workspace>/src/lib.rs:5:1",
    ];
    assert_eq!(items, expected);

    let items = read("cd member && cargo test");
    let binary = "/tmp/claritty-fixture/demo/target/debug/deps/member-3019bb391cea5f61";
    assert!(items.contains(&"src/lib.rs=!<package>/src/lib.rs".into()));
    assert!(items.contains(&format!("{binary}=!{binary}")));
    assert!(items.contains(&"member/src/lib.rs:9:21=!<workspace>/member/src/lib.rs:9:21".into()));

    // Which package this is relative to is not known.
    let items = read("cargo test -p member 2>&1 | cat");
    assert!(!items.iter().any(|item| item.starts_with("src/lib.rs=")), "{items:?}");
    assert!(items.contains(&"member/src/lib.rs:9:21=!<workspace>/member/src/lib.rs:9:21".into()));

    let items = read("cargo run");
    let expected =
        ["target/debug/demo=!./target/debug/demo", "src/main.rs:3:5=!<workspace>/src/main.rs:3:5"];
    assert_eq!(items[2..], expected);
}

#[test]
fn documentation() {
    let items = read("cargo doc");
    let path = "/tmp/claritty-fixture/demo/target/doc/demo/index.html";
    assert_eq!(*items.last().unwrap(), format!("{path}=!{path}"));
}

/// Programs print what they want.
#[test]
fn foreign_lines() {
    let is_foreign =
        |command: &str, line: &str| testing::read(&Cargo, command, None, line)[0].is_none();
    for command in ["cargo run", "cargo test"] {
        assert!(is_foreign(command, "see src/lib.rs"));
        assert!(is_foreign(command, "---- tests::name stdout ----"));
        assert!(!is_foreign(command, "   Compiling a v0.1.0"));
        assert!(!is_foreign(command, " --> src/lib.rs:1:2"));
    }
    assert!(!is_foreign("cargo build", "error: could not compile `a`"));
    assert_eq!(flat(&Cargo, "cargo build", "error: could not compile `src` (lib)"), [""; 0]);
}

#[test]
fn matching() {
    let matches = |command: &str| {
        ParsedCommand::new(command, None).is_some_and(|command| Cargo.matches(&command))
    };
    for command in [
        "cargo b",
        "cargo +nightly test --release -- --nocapture",
        "RUSTFLAGS=x cargo build",
        "nix develop -c cargo clippy --workspace",
        "sccache cargo build",
        "time cargo build 2>&1 | grep -- --",
        "cargo build |& less -R",
        "cargo run --bin $X",
        "rustc a.rs",
    ] {
        assert!(matches(command), "{command}");
    }
    for command in [
        "cargo",
        "cargo tree",
        "cargo fmt",
        "cargo --config x build",
        "cargo -C x build",
        "cargo build --message-format=json",
        "cargo build --manifest-path $X",
        "rustc --error-format=json a.rs",
    ] {
        assert!(!matches(command), "{command}");
    }
}
