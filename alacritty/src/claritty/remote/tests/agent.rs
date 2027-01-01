//! The agent by itself, in all shells there are.

use std::ffi::OsStr;
use std::fs::{self, FileTimes, Permissions};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
use std::process::Command;

use super::super::agent::{
    Agent, DIRECTORY, Error, How, Ident, KubeQuery, MAX_ENTRIES, Presence, REGULAR, TYPE,
    random_token,
};
use super::{HASHES, Host, bytes, shells};

/// Read a file completely.
fn read(agent: &mut Agent, path: &[u8]) -> Result<(Vec<u8>, Ident), Error> {
    let mut contents = Vec::new();
    let (before, after) = agent.read(path, 100 << 20, &mut |_| (), &mut |bytes| {
        contents.extend_from_slice(bytes);
        Ok(())
    })?;
    assert!(before.is_same(&after), "{before:?} {after:?}");
    Ok((contents, after))
}

fn write(agent: &mut Agent, how: How, expected: &Ident, contents: &[u8]) -> Result<Ident, Error> {
    let path = &expected.path;
    agent.stage(&random_token(), how, contents, path, path)?;
    agent.commit(how, expected)
}

fn reason<T: std::fmt::Debug>(result: Result<T, Error>) -> String {
    match result {
        Err(Error::Refused(reason)) => reason,
        result => panic!("{result:?}"),
    }
}

/// Every shell, with a way to swap files and without.
fn for_all(test: impl Fn(&str, Host)) {
    for (name, path) in shells() {
        let host = Host::with_shell(&name, &path);
        let swaps = host.connect().hello.swaps;
        println!("{name}: {:?}", host.connect().hello);
        test(&name, host);
        if swaps {
            test(&format!("{name} without swap"), Host::with_shell(&name, &path).without_swap());
        }
    }
}

fn all_bytes() -> Vec<u8> {
    (0..=255).chain((0..=255).rev()).collect()
}

/// Bytes without a pattern, the same every time.
pub fn noise(count: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state.to_le_bytes()
    };
    (0..count / 8 + 1).flat_map(|_| next()).take(count).collect()
}

#[test]
fn contents_arrive_as_they_are() {
    for_all(|shell, host| {
        let mut agent = host.connect();
        let path = host.write("a", "start");
        let (_, mut ident) = read(&mut agent, &path).unwrap();
        for contents in [
            all_bytes(),
            Vec::new(),
            b"no end".to_vec(),
            b"\r\n\r\nx\r\n".to_vec(),
            b"\n\n\n".to_vec(),
            b"\0".to_vec(),
            b"ok 5\nno x\n".to_vec(),
            noise(300_000),
        ] {
            ident = write(&mut agent, How::Rename, &ident, &contents)
                .unwrap_or_else(|err| panic!("{shell}: {} bytes: {err}", contents.len()));
            assert!(fs::read(host.path("a")).unwrap() == contents, "{shell}");
            let (back, now) = read(&mut agent, &path).unwrap();
            assert!(back == contents && now.is_same(&ident), "{shell}");
            ident = write(&mut agent, How::InPlace, &ident, &contents).unwrap();
            assert!(fs::read(host.path("a")).unwrap() == contents, "{shell}");
        }
        assert!(host.leftovers().is_empty(), "{shell}: {:?}", host.leftovers());
    });
}

#[test]
fn large_file() {
    let host = Host::new();
    let mut agent = host.connect();
    let contents = noise(20 << 20);
    let path = host.write("a", &contents);
    let (back, ident) = read(&mut agent, &path).unwrap();
    assert!(back == contents);
    let contents = noise((20 << 20) + 7);
    write(&mut agent, How::Rename, &ident, &contents).unwrap();
    assert!(fs::read(host.path("a")).unwrap() == contents);

    let refused = agent.read(&path, 1 << 20, &mut |_| (), &mut |_| Ok(()));
    assert_eq!(reason(refused), format!("large {}", contents.len()));
    agent.ping().unwrap();
}

#[test]
fn names() {
    for_all(|shell, host| {
        let mut agent = host.connect();
        let names: [&[u8]; 13] = [
            b"a b  c",
            b"it's \"x\"",
            b"line\nbreak\n",
            b"\n",
            b"-rf",
            b"--help",
            b"$(cd; touch owned)`cd; touch owned`",
            b"%s%d\\n\\0101",
            b"\xff\xfe not \xc3 utf-8",
            b"*",
            b"; exit 3 #",
            b"\x01\x7f\x1b[31m",
            "ünï".as_bytes(),
        ];
        for name in names {
            let path = host.path("").join(OsStr::from_bytes(name));
            fs::write(&path, "old").unwrap();
            let remote = bytes(&path);
            let stat = agent.stat(&[&remote]).unwrap().remove(0).unwrap();
            assert_eq!((stat.own.mode & TYPE, stat.own.size), (REGULAR, 3), "{shell} {name:?}");
            let (contents, ident) = read(&mut agent, &remote).unwrap();
            assert_eq!((contents, &ident.path), (b"old".to_vec(), &remote), "{shell}: {name:?}");
            write(&mut agent, How::Rename, &ident, b"new").unwrap();
            assert_eq!(fs::read(&path).unwrap(), b"new", "{shell}: {name:?}");
            // Targets of links are data as well.
            let link = host.path("link");
            symlink(&path, &link).unwrap();
            let stat = agent.stat(&[&bytes(&link)]).unwrap().remove(0).unwrap();
            assert_eq!(stat.target.as_deref(), Some(&remote[..]), "{shell}: {name:?}");
            assert_eq!(agent.ident(&bytes(&link)).unwrap().path, remote, "{shell}: {name:?}");
            fs::remove_file(link).unwrap();
        }
        assert!(!host.dir.path().join("owned").exists(), "{shell}");
        assert_eq!(fs::read_dir(host.path("")).unwrap().count(), names.len(), "{shell}");
        // Some versions of `ls` write line breaks as they are, so this counts those too.
        let count = agent.count(&bytes(&host.path(""))).unwrap();
        assert!((names.len()..names.len() + 4).contains(&count), "{shell}: {count}");
    });
}

#[test]
fn facts() {
    for_all(|shell, host| {
        let mut agent = host.connect();
        host.write("a", "12345");
        fs::set_permissions(host.path("a"), Permissions::from_mode(0o4751)).unwrap();
        fs::create_dir(host.path("dir")).unwrap();
        symlink("dir", host.path("link")).unwrap();
        symlink("gone", host.path("broken")).unwrap();
        let paths = ["a", "dir", "link", "broken", "gone"].map(|name| bytes(&host.path(name)));
        let paths: Vec<&[u8]> = paths.iter().map(|path| &path[..]).collect();
        let stats = agent.stat(&paths).unwrap();
        let [Some(file), Some(dir), Some(link), Some(broken), None] = &stats[..] else {
            panic!("{shell}: {stats:?}")
        };
        let metadata = fs::metadata(host.path("a")).unwrap();
        assert_eq!(file.own.mode, 0o104751, "{shell}");
        assert_eq!((file.own.size, file.own.links), (5, 1), "{shell}");
        assert_eq!(file.own.modified, Some(metadata.mtime()), "{shell}");
        assert!(!file.own.user.is_empty() && !file.own.group.is_empty(), "{shell}");
        assert_eq!(dir.own.mode & TYPE, DIRECTORY, "{shell}");
        assert_eq!(link.target.as_deref(), Some(&b"dir"[..]), "{shell}");
        assert_eq!(link.followed.as_ref().unwrap().mode & TYPE, DIRECTORY, "{shell}");
        assert_eq!((broken.target.as_deref(), &broken.followed), (Some(&b"gone"[..]), &None));

        // With `ls` only.
        host.remove_tools(&["stat"]);
        let mut agent = host.connect();
        let stats = agent.stat(&paths).unwrap();
        let file = stats[0].as_ref().unwrap();
        assert_eq!((file.own.mode, file.own.size), (0o104751, 5), "{shell}");
        assert_eq!(file.own.modified, None);
        assert_eq!(stats[2].as_ref().unwrap().followed.as_ref().unwrap().mode & TYPE, DIRECTORY);
        assert!(stats[4].is_none());
        // Still enough to edit files, as there is a hash.
        let (_, ident) = read(&mut agent, paths[0]).unwrap();
        write(&mut agent, How::Rename, &ident, b"new").unwrap();
        assert_eq!(fs::read(host.path("a")).unwrap(), b"new");
        host.remove_tools(&HASHES);
        let mut agent = host.connect();
        assert_eq!(agent.hello.hash, "none");
        let (_, ident) = agent.read(paths[0], 100, &mut |_| (), &mut |_| Ok(())).unwrap();
        assert!(ident.key.is_none() && !ident.is_same(&ident), "{shell}");
        assert_eq!(reason(agent.stage("t", How::Rename, b"x", paths[0], paths[0])), "identity");
        assert_eq!(reason(agent.commit(How::Rename, &ident)), "identity");
        assert!(host.leftovers().is_empty(), "{shell}");
    });
}

#[test]
fn directories_with_many_entries() {
    let host = Host::new();
    let mut agent = host.connect();
    let dir = bytes(&host.path(""));
    assert_eq!(agent.count(&dir).unwrap(), 0);
    for i in 0..1100 {
        host.write(&i.to_string(), "");
    }
    assert_eq!(agent.count(&dir).unwrap(), 1001);
    assert_eq!(reason(agent.count(&bytes(&host.path("7")))), "denied");
}

#[test]
fn entries() {
    for_all(|shell, host| {
        let mut agent = host.connect();
        let dir = bytes(&host.path(""));
        assert_eq!(agent.entries(&dir).unwrap(), (Vec::new(), false), "{shell}");

        host.write("a b", "12345");
        host.write(".hidden", "");
        host.write("..odd", "1");
        host.write("-n", "12");
        host.write("*", "123");
        host.write("日本 \\ $x 'y'", "1");
        host.write("a\nb", "");
        fs::write(host.dir.path().join("files").join(OsStr::from_bytes(b"\xff")), "").unwrap();
        fs::create_dir(host.path("dir")).unwrap();
        symlink("dir", host.path("link")).unwrap();
        symlink("nowhere", host.path("broken")).unwrap();

        for has_stat in [true, false] {
            if !has_stat {
                host.remove_tools(&["stat"]);
                agent = host.connect();
            }
            assert_eq!(agent.hello.has_stat, has_stat, "{shell}");
            let (mut found, is_more) = agent.entries(&dir).unwrap();
            found.sort_by(|a, b| a.name.cmp(&b.name));
            let names: Vec<_> =
                found.iter().map(|e| (&*e.name, e.is_directory, e.size.unwrap_or(99))).collect();
            let size = |size| if has_stat { size } else { 99 };
            let expected = [
                ("*", false, size(3)),
                ("-n", false, size(2)),
                ("..odd", false, size(1)),
                (".hidden", false, size(0)),
                ("a b", false, size(5)),
                ("dir", true, 99),
                ("link", true, 99),
                ("日本 \\ $x 'y'", false, size(1)),
            ];
            assert_eq!(names, expected, "{shell}");
            assert!(found.iter().all(|entry| entry.modified.is_some() == has_stat), "{shell}");
            assert!(!is_more, "{shell}");
        }
        assert_eq!(reason(agent.entries(&bytes(&host.path("a b")))), "denied", "{shell}");
        agent.ping().unwrap();
    });
}

#[test]
fn too_many_entries() {
    let host = Host::new();
    let mut agent = host.connect();
    for i in 0..MAX_ENTRIES + 10 {
        host.write(&format!("{i}-{}", "x".repeat(200)), "");
    }
    let (entries, is_more) = agent.entries(&bytes(&host.path(""))).unwrap();
    assert_eq!((entries.len(), is_more), (MAX_ENTRIES, true));
}

/// The permissions stay, and the file that was there before is not written into.
#[test]
fn replacing() {
    for_all(|shell, host| {
        let mut agent = host.connect();
        let path = host.write("a", "old");
        fs::set_permissions(host.path("a"), Permissions::from_mode(0o754)).unwrap();
        let before = fs::metadata(host.path("a")).unwrap();
        let (_, ident) = read(&mut agent, &path).unwrap();
        write(&mut agent, How::Rename, &ident, b"new").unwrap();
        let after = fs::metadata(host.path("a")).unwrap();
        assert_eq!(after.mode(), before.mode(), "{shell}");
        assert_ne!(after.ino(), before.ino(), "{shell}");

        // Links stay links.
        symlink("a", host.path("link")).unwrap();
        let (_, ident) = read(&mut agent, &bytes(&host.path("link"))).unwrap();
        assert_eq!(ident.path, path);
        write(&mut agent, How::Rename, &ident, b"by link").unwrap();
        assert!(fs::symlink_metadata(host.path("link")).unwrap().is_symlink());
        assert_eq!(fs::read(host.path("a")).unwrap(), b"by link");

        // A file that is not there yet.
        let missing = agent.ident(&bytes(&host.path("b"))).unwrap();
        assert_eq!(missing.presence, Presence::None);
        write(&mut agent, How::Rename, &missing, b"first").unwrap();
        assert_eq!(reason(write(&mut agent, How::Rename, &missing, b"second")), "conflict exists");
        assert_eq!(fs::read(host.path("b")).unwrap(), b"first");
        assert!(host.leftovers().is_empty(), "{shell}: {:?}", host.leftovers());
    });
}

/// Whatever changed before the save, nothing is written. In all shells and with all ways to tell.
#[test]
fn changed_before() {
    // What changes the file, and whether a hash is needed to see that.
    let set = |host: &Host, contents: &str| drop(host.write("a", contents));
    let keep_time = |host: &Host, contents: &str| {
        let modified = fs::metadata(host.path("a")).unwrap().modified().unwrap();
        host.write("a", contents);
        let file = fs::File::options().write(true).open(host.path("a")).unwrap();
        file.set_times(FileTimes::new().set_modified(modified)).unwrap();
    };
    let remove = |host: &Host| fs::remove_file(host.path("a")).unwrap();
    type Change<'a> = (&'a str, &'a dyn Fn(&Host), &'a str);
    let changes: [Change<'_>; 8] = [
        ("other size", &|host| set(host, "longer than that"), "changed"),
        ("same size", &|host| set(host, "OLD"), "changed"),
        ("same size and time", &|host| keep_time(host, "OLD"), "changed"),
        ("deleted", &|host| remove(host), "deleted"),
        (
            "a directory",
            &|host| {
                remove(host);
                fs::create_dir(host.path("a")).unwrap();
            },
            "directory",
        ),
        (
            "a link",
            &|host| {
                remove(host);
                host.write("other", "old");
                symlink("other", host.path("a")).unwrap();
            },
            "link",
        ),
        (
            "a broken link",
            &|host| {
                remove(host);
                symlink("gone", host.path("a")).unwrap();
            },
            "link",
        ),
        (
            "another file",
            &|host| {
                host.write("other", "OLD");
                fs::rename(host.path("other"), host.path("a")).unwrap();
            },
            "changed",
        ),
    ];
    for missing in 0..HASHES.len() {
        for_all(|shell, host| {
            host.remove_tools(&HASHES[..missing]);
            let mut agent = host.connect();
            for how in [How::Rename, How::InPlace] {
                for (what, change, expected) in &changes {
                    let what = format!("{shell}, {}, {how:?}: {what}", agent.hello.hash);
                    let _ = fs::remove_dir(host.path("a"));
                    let path = host.write("a", "old");
                    let (_, ident) = read(&mut agent, &path).unwrap();
                    change(&host);
                    let now = agent.ident(&path).unwrap();
                    assert!(!ident.is_same(&now), "{what}");
                    let before = fs::read(host.path("a")).ok();
                    let result = write(&mut agent, how, &ident, b"mine");
                    assert_eq!(reason(result), format!("conflict {expected}"), "{what}");
                    assert_eq!(fs::read(host.path("a")).ok(), before, "{what}");
                    assert!(host.leftovers().is_empty(), "{what}: {:?}", host.leftovers());
                    let _ = fs::remove_file(host.path("a"));
                }
            }
        });
    }
}

/// Changes at the worst moments, while the agent is replacing the file.
#[test]
fn changed_meanwhile() {
    let into = "printf THEIRS > \"$FILES/a\"";
    let replaced = "printf THEIRS > \"$FILES/b\"; mv \"$FILES/b\" \"$FILES/a\"";
    for_all(|shell, host| {
        let (name, path) = shells().into_iter().find(|(name, _)| shell.starts_with(name)).unwrap();
        let swaps = host.connect().hello.swaps;
        let places: &[&str] =
            if swaps { &["commit", "checked"] } else { &["commit", "checked", "linked"] };
        for place in places {
            for (what, change) in [("written", into), ("replaced", replaced)] {
                let what = format!("{shell}: {what} at {place}");
                let mut host = Host::with_shell(&name, &path);
                if !swaps {
                    host = host.without_swap();
                }
                host.hook(place, change);
                let mut agent = host.connect();
                let path = host.write("a", "old");
                let (_, ident) = read(&mut agent, &path).unwrap();
                let result = write(&mut agent, How::Rename, &ident, b"mine");
                assert_eq!(reason(result), "conflict changed", "{what}");
                assert_eq!(fs::read(host.path("a")).unwrap(), b"THEIRS", "{what}");
                assert!(host.leftovers().is_empty(), "{what}: {:?}", host.leftovers());
            }
        }

        // Right before the rename. What is written into the file is found afterwards and put back.
        // Only a file that was put there within that moment is lost.
        if !swaps {
            for (change, expected) in [(into, "THEIRS"), (replaced, "mine")] {
                let mut host = Host::with_shell(&name, &path).without_swap();
                host.hook("window", change);
                let mut agent = host.connect();
                let path = host.write("a", "old");
                let (_, ident) = read(&mut agent, &path).unwrap();
                let result = write(&mut agent, How::Rename, &ident, b"mine");
                assert_eq!(result.is_ok(), expected == "mine", "{shell}: {result:?}");
                assert_eq!(fs::read(host.path("a")).unwrap(), expected.as_bytes(), "{shell}");
                assert!(host.leftovers().is_empty(), "{shell}: {:?}", host.leftovers());
            }
        }

        // Writing into the file has a moment like that as well, but not before it.
        let mut host = Host::with_shell(&name, &path);
        host.hook("linked", into);
        let mut agent = host.connect();
        let path = host.write("a", "old");
        let (_, ident) = read(&mut agent, &path).unwrap();
        let result = write(&mut agent, How::InPlace, &ident, b"mine");
        assert_eq!(reason(result), "conflict changed", "{shell}");
        assert_eq!(fs::read(host.path("a")).unwrap(), b"THEIRS", "{shell}");
        assert!(host.leftovers().is_empty(), "{shell}: {:?}", host.leftovers());
    });
}

/// After a swap somebody put another file there, before it was found that the swap has to be undone.
#[test]
fn changed_twice() {
    let mut host = Host::new();
    if !host.connect().hello.swaps {
        println!("skipped, there is no `mv --exchange`");
        return;
    }
    host.hook("checked", "printf first > \"$FILES/a\"");
    host.hook("swapped", "printf second > \"$FILES/b\"; mv \"$FILES/b\" \"$FILES/a\"");
    let mut agent = host.connect();
    let path = host.write("a", "old");
    let (_, ident) = read(&mut agent, &path).unwrap();
    assert_eq!(reason(write(&mut agent, How::Rename, &ident, b"mine")), "conflict changed");
    assert_eq!(fs::read(host.path("a")).unwrap(), b"second");
    assert!(host.leftovers().is_empty(), "{:?}", host.leftovers());
}

/// A new file never replaces one that somebody else made.
#[test]
fn created_meanwhile() {
    for_all(|shell, mut host| {
        host.hook("window", "printf THEIRS > \"$FILES/a\"");
        for without in [&[][..], &["ln"][..]] {
            host.remove_tools(without);
            let mut agent = host.connect();
            let ident = agent.ident(&bytes(&host.path("a"))).unwrap();
            let result = write(&mut agent, How::Rename, &ident, b"mine");
            assert_eq!(reason(result), "conflict exists", "{shell}");
            assert_eq!(fs::read(host.path("a")).unwrap(), b"THEIRS", "{shell}");
            assert!(host.leftovers().is_empty(), "{shell}: {:?}", host.leftovers());
            fs::remove_file(host.path("a")).unwrap();
        }
    });
}

/// How long others could replace the file unseen where files cannot be swapped.
#[test]
fn window() {
    let mut host = Host::new().without_swap();
    host.hook("window", "_t0=$(date +%s%N)");
    host.hook("renamed", "echo $(($(date +%s%N) - _t0)) >> \"$TMPDIR/times\"");
    let mut agent = host.connect();
    let path = host.write("a", "old");
    let (_, mut ident) = read(&mut agent, &path).unwrap();
    for i in 0..50 {
        ident = write(&mut agent, How::Rename, &ident, format!("{i}").as_bytes()).unwrap();
    }
    let times = fs::read_to_string(host.dir.path().join("tmp/times")).unwrap();
    let mut times: Vec<u64> = times.lines().map(|line| line.parse().unwrap()).collect();
    times.sort_unstable();
    // Each has the time of starting `date` in it as well.
    println!("window: median {} us, most {} us", times[25] / 1000, times[49] / 1000);
}

#[test]
fn files_that_cannot_be_replaced() {
    let is_root = Command::new("id").arg("-u").output().unwrap().stdout == b"0\n";
    for_all(|shell, host| {
        let mut agent = host.connect();
        let path = host.write("a", "old");
        fs::hard_link(host.path("a"), host.path("other")).unwrap();
        let (_, ident) = read(&mut agent, &path).unwrap();
        assert_eq!(reason(write(&mut agent, How::Rename, &ident, b"new")), "links", "{shell}");
        assert_eq!(fs::read(host.path("a")).unwrap(), b"old");
        write(&mut agent, How::InPlace, &ident, b"new").unwrap();
        assert_eq!(fs::read(host.path("other")).unwrap(), b"new", "{shell}");
        assert!(host.leftovers().is_empty(), "{shell}: {:?}", host.leftovers());

        assert_eq!(reason(read(&mut agent, &bytes(&host.path("")))), "type", "{shell}");
        assert_eq!(reason(read(&mut agent, b"/dev/zero")), "type", "{shell}");
        assert_eq!(reason(read(&mut agent, &bytes(&host.path("gone")))), "none", "{shell}");
        if is_root {
            println!("{shell}: root may do everything, so the rest is skipped");
            return;
        }

        // The directory is not writable, but the file is.
        fs::create_dir(host.path("dir")).unwrap();
        let path = host.write("dir/a", "old");
        let (_, ident) = read(&mut agent, &path).unwrap();
        fs::set_permissions(host.path("dir"), Permissions::from_mode(0o555)).unwrap();
        assert_eq!(reason(write(&mut agent, How::Rename, &ident, b"new")), "directory", "{shell}");
        write(&mut agent, How::InPlace, &ident, b"new").unwrap();
        assert_eq!(fs::read(host.path("dir/a")).unwrap(), b"new", "{shell}");
        fs::set_permissions(host.path("dir"), Permissions::from_mode(0o755)).unwrap();

        // The other way around it could be replaced, but it is protected for a reason.
        let (_, ident) = read(&mut agent, &path).unwrap();
        fs::set_permissions(host.path("dir/a"), Permissions::from_mode(0o444)).unwrap();
        let expected = agent.ident(&path).unwrap();
        for how in [How::Rename, How::InPlace] {
            let expected = if agent.hello.hash == "sha256" { &ident } else { &expected };
            assert_eq!(reason(write(&mut agent, how, expected, b"x")), "readonly", "{shell}");
        }
        fs::set_permissions(host.path("dir/a"), Permissions::from_mode(0o000)).unwrap();
        assert_eq!(reason(write(&mut agent, How::Rename, &ident, b"x")), "conflict denied");
        assert_eq!(reason(read(&mut agent, &path)), "denied", "{shell}");
        fs::set_permissions(host.path("dir/a"), Permissions::from_mode(0o644)).unwrap();
        assert_eq!(fs::read(host.path("dir/a")).unwrap(), b"new", "{shell}");
        assert!(host.leftovers().is_empty(), "{shell}: {:?}", host.leftovers());
    });
}

/// No room for the new contents. The limit for the size of files fails like a full disk or quota does:
/// a part is written.
#[test]
fn full_disk() {
    for_all(|shell, mut host| {
        // In blocks of 512 or 1024 bytes.
        host.hook("staging", "ulimit -f 32");
        let mut agent = host.connect();
        let path = host.write("a", "old");
        let (_, ident) = read(&mut agent, &path).unwrap();
        for how in [How::Rename, How::InPlace] {
            let result = write(&mut agent, how, &ident, &noise(1 << 20));
            assert_eq!(reason(result), "space", "{shell}: {how:?}");
            assert_eq!(fs::read(host.path("a")).unwrap(), b"old", "{shell}: {how:?}");
            assert!(host.leftovers().is_empty(), "{shell}: {:?}", host.leftovers());
        }
        // All that was sent was read, so it goes on.
        write(&mut agent, How::Rename, &ident, b"small").unwrap();
        assert_eq!(fs::read(host.path("a")).unwrap(), b"small", "{shell}");

        // While it is written into the file itself the old contents come back.
        let mut host =
            Host::with_shell(&host.name, &fs::read_link(host.dir.path().join("bin/sh")).unwrap());
        host.hook("window", "cat() { if [ -z \"$_failed\" ]; then _failed=1; command head -c 3; return 1; fi; command cat; }");
        let mut agent = host.connect();
        let path = host.write("a", "old contents");
        let (_, ident) = read(&mut agent, &path).unwrap();
        assert_eq!(reason(write(&mut agent, How::InPlace, &ident, b"new contents")), "space");
        assert_eq!(fs::read(host.path("a")).unwrap(), b"old contents", "{shell}");
        assert!(host.leftovers().is_empty(), "{shell}: {:?}", host.leftovers());
    });
}

/// A file that changes while it is read.
#[test]
fn changed_while_reading() {
    for_all(|shell, mut host| {
        host.hook("reading", "printf 12 > \"$FILES/a\"");
        let mut agent = host.connect();
        let path = host.write("a", "123456");
        let mut size = 0;
        let (before, after) = agent
            .read(&path, 100, &mut |_| (), &mut |bytes| {
                size += bytes.len();
                Ok(())
            })
            .unwrap();
        // It has the promised length, and nothing after it is out of step.
        assert!(size == 6 && !before.is_same(&after), "{shell}");
        agent.ping().unwrap();
    });
}

/// Without some of the tools it still works.
#[test]
fn few_tools() {
    for_all(|shell, host| {
        host.remove_tools(&["dd", "readlink", "ln"]);
        let mut agent = host.connect();
        let path = host.write("a", "old");
        let (_, ident) = read(&mut agent, &path).unwrap();
        write(&mut agent, How::Rename, &ident, &all_bytes()).unwrap();
        assert!(fs::read(host.path("a")).unwrap() == all_bytes(), "{shell}");
        symlink("a", host.path("link")).unwrap();
        assert_eq!(reason(agent.ident(&bytes(&host.path("link")))), "unresolved", "{shell}");

        host.remove_tools(&["head"]);
        let host_with_dd =
            Host::with_shell(&host.name, &fs::read_link(host.dir.path().join("bin/sh")).unwrap());
        host_with_dd.remove_tools(&["head"]);
        let mut agent = host_with_dd.connect();
        let path = host_with_dd.write("a", "old");
        let (_, ident) = read(&mut agent, &path).unwrap();
        write(&mut agent, How::Rename, &ident, &all_bytes()).unwrap();
        assert!(read(&mut agent, &path).unwrap().0 == all_bytes(), "{shell}");
    });
}

#[test]
fn unpacking_fails() {
    let host = Host::new();
    host.remove_tools(&["gzip"]);
    let err = Agent::connect(&host.transport(), &mut |_| ()).unwrap_err();
    assert_eq!(err, "base64 or gzip is missing there");
}

/// A program in place of `kubectl` over there, which prints how it was called.
const KUBECTL: &str = r#"#!/bin/sh
if read -r line; then echo "input: $line"; exit 1; fi
case $2 in
    slow) exec sleep 30 ;;
    broken) echo noise; echo "Unable to connect: x y" >&2; exit 1 ;;
    huge) head -c 5000 /dev/zero; exit ;;
esac
echo "Warning: old" >&2
echo '{'
echo "KUBECONFIG=${KUBECONFIG-unset}"
for argument; do echo "[$argument]"; done
echo '}'
"#;

fn with_kubectl(host: &Host) {
    let path = host.dir.path().join("bin/kubectl");
    fs::write(&path, KUBECTL).unwrap();
    fs::set_permissions(&path, Permissions::from_mode(0o755)).unwrap();
}

fn kube_query(config: Option<&str>, arguments: &[&str]) -> KubeQuery {
    KubeQuery {
        program: "kubectl",
        config: config.map(Into::into),
        arguments: arguments.iter().map(|argument| argument.to_string()).collect(),
        max: 4000,
    }
}

#[test]
fn kubectl() {
    for_all(|shell, host| {
        let mut agent = host.connect();
        let query = kube_query(None, &["get", "pod", "web"]);
        assert_eq!(reason(agent.kubectl(&query)), "program", "{shell}");

        with_kubectl(&host);
        let odd = "a b'c\"$(touch owned)`;*@";
        let query = kube_query(None, &["get", "pod", "web", odd]);
        let output = String::from_utf8(agent.kubectl(&query).unwrap()).unwrap();
        let expected = format!("{{\nKUBECONFIG=unset\n[get]\n[pod]\n[web]\n[{odd}]\n}}\n");
        assert_eq!(output, expected, "{shell}");

        let home = host.dir.path().display();
        let config = format!("{home}/.kube/a:{home}/.kube/b c");
        let query = kube_query(Some(&config), &["get", "pod"]);
        let output = String::from_utf8(agent.kubectl(&query).unwrap()).unwrap();
        assert!(output.contains(&format!("KUBECONFIG={config}\n")), "{shell}: {output}");

        // Files that somebody else may have written.
        let others = ["/tmp/x".to_owned(), format!("{home}/.kube/../x"), format!("{config}:/x")];
        for config in &others {
            let query = kube_query(Some(config), &["get", "pod"]);
            assert_eq!(reason(agent.kubectl(&query)), "config", "{shell}: {config}");
        }
        // This only reads, and no secrets.
        for arguments in
            [&["delete", "pod"][..], &["get", "secrets"], &["get", "secret/x"], &["get", "--raw=/"]]
        {
            let result = agent.kubectl(&kube_query(None, arguments));
            assert_eq!(reason(result), "verb", "{shell}: {arguments:?}");
        }
        let mut other = kube_query(None, &["get", "pod"]);
        other.program = "sh";
        assert_eq!(reason(agent.kubectl(&other)), "program", "{shell}");

        let result = agent.kubectl(&kube_query(None, &["get", "broken"]));
        assert_eq!(reason(result), "failed Unable to connect: x y", "{shell}");
        assert_eq!(reason(agent.kubectl(&kube_query(None, &["get", "huge"]))), "large", "{shell}");
        // It is still of use.
        agent.ping().unwrap();
        assert!(!host.path("owned").exists() && !host.dir.path().join("owned").exists());
    });
}

/// Ended after a while, also without `timeout`.
#[test]
fn kubectl_hangs() {
    for (name, path) in shells() {
        let host = Host::with_shell(&name, &path);
        with_kubectl(&host);
        host.remove_tools(&["timeout"]);
        let mut agent = host.connect();
        let start = std::time::Instant::now();
        assert_eq!(reason(agent.kubectl(&kube_query(None, &["get", "slow"]))), "timeout", "{name}");
        assert!(start.elapsed().as_secs() < 15, "{name}");
        agent.ping().unwrap();
    }
}
