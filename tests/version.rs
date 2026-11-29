//! `--version` shape: `memor 0.1.0 (<hash>[-dirty]|unknown)`.
//!
//! The hash is the git short HEAD stamped at compile time by build.rs;
//! `-dirty` appears when the build tree had uncommitted changes;
//! `unknown` is the graceful fallback (no git, source tarball).

fn version_string() -> String {
    let out = assert_cmd::Command::cargo_bin("memor")
        .expect("memor binary builds")
        .arg("--version")
        .assert()
        .success()
        .get_output()
        .stdout
        .clone();
    String::from_utf8(out).expect("--version output is UTF-8")
}

fn is_hash(s: &str) -> bool {
    s.len() >= 7 && s.chars().all(|c| c.is_ascii_hexdigit())
}

#[test]
fn version_matches_expected_shape() {
    let s = version_string();
    let s = s.trim();
    let inner = s
        .strip_prefix("memor ")
        .and_then(|r| r.strip_suffix(')'))
        .expect("--version looks like `memor <semver> (<stamp>)`");
    let (semver, stamp) = inner
        .rsplit_once(" (")
        .expect("semver and stamp are space-paren separated");
    assert_eq!(semver, env!("CARGO_PKG_VERSION"));
    if stamp == "unknown" {
        return;
    }
    let hash = stamp.strip_suffix("-dirty").unwrap_or(stamp);
    assert!(is_hash(hash), "stamp is a hex hash: {stamp}");
}
