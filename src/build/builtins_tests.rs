//! The packed archive on disk: which version, which files, what goes away.

use super::*;

/// One file in every version, one only 8.3 has.
const TEXT: &str = "test builtins\n7.4 8.3\n\
file 0 16\nClock;now;;Clock.tick\n<?php class A {}\n\
file 1 5\n;;LATER;Clock.tick Clock.stop\n<?php\n\
version 7.4\n0 time/clock.php\n\n\
version 8.3\n0 time/clock.php\n1 time/later.php\n\n";

fn archive() -> Archive {
    let packed = zstd::encode_all(TEXT.as_bytes(), 1).unwrap();
    Archive { lang: "test", packed: Box::leak(packed.into_boxed_slice()), license: "free" }
}

fn home(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("builtins-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn listed(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

#[test]
fn a_version_unpacks_to_its_own_files_and_their_names() {
    let home = home("files");
    let got = archive().unpacked(&home, Some((8, 3))).unwrap();
    assert_eq!(got.dir, home.join("test/8.3"));
    assert_eq!(got.files, [got.dir.join("time/clock.php"), got.dir.join("time/later.php")]);
    let named = |name: &str, file, table| HeldName { name: name.into(), file, table };
    assert_eq!(got.names, [named("Clock", 0, NameTable::Class), named("now", 0, NameTable::Function), named("LATER", 1, NameTable::Constant)]);
    assert_eq!(got.later, LaterNames::default(), "it is the newest");
    assert_eq!(std::fs::read_to_string(&got.files[0]).unwrap(), "<?php class A {}");
    let _ = std::fs::remove_dir_all(&home);
}

#[test]
fn a_version_says_what_only_a_newer_one_has() {
    let home = home("later");
    let got = archive().unpacked(&home, Some((7, 4))).unwrap();
    assert_eq!(got.later.names, [("LATER".to_string(), NameTable::Constant)]);
    assert_eq!(got.later.methods, [("Clock".to_string(), "stop".to_string())]);
    let _ = std::fs::remove_dir_all(&home);
}

/// The newest held that is not past the one asked.
#[test]
fn a_version_not_held_reads_the_nearest_older_one() {
    let picks = |asked| archive().version_for(asked).unwrap();
    assert_eq!(picks(None), "8.3");
    assert_eq!(picks(Some((8, 1))), "7.4");
    assert_eq!(picks(Some((9, 0))), "8.3");
    assert_eq!(picks(Some((5, 6))), "7.4", "none is that old");
}

/// Another binary's files go when this one unpacks, whatever their version.
#[test]
fn unpacking_leaves_nothing_of_another_binary_s() {
    let home = home("others");
    let shelf = home.join("test");
    for old in ["7.4", "8.3"] {
        std::fs::create_dir_all(shelf.join(old)).unwrap();
        std::fs::write(shelf.join(old).join(INDEX), "another stamp\n").unwrap();
        std::fs::write(shelf.join(old).join("gone.php"), "<?php").unwrap();
    }
    let got = archive().unpacked(&home, None).unwrap();
    assert_eq!(listed(&shelf), ["8.3"]);
    assert_eq!(listed(&got.dir), ["LICENSE", INDEX, "time"]);
    let _ = std::fs::remove_dir_all(&home);
}
