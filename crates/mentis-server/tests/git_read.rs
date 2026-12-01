//! The git reader answers as git does: a repository built here with git -- branches, a merge, tags
//! light and annotated, a remote's refs and its symbolic HEAD, a linked worktree, packed refs, a
//! repack that deltifies commits, loose objects after it -- and every question stage derivation
//! asks held to git's own answer: where each name points (`rev-parse --verify --quiet
//! <name>^{commit}`, after `stage.read_ref`), and for every pair of commits whether one holds the
//! other (`rev-list <tip>`), with git's words for a commit it does not hold and a folder that is
//! not there.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_ops::current_work::items::GitQuestion;
use mentis_server::git_read::{Answer, Git, contains, counts, read_ref, tip};

fn git(dir: &Path, args: &[&str]) -> (bool, String, String) {
    let out = Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
        .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
        .output()
        .expect("this test asks git itself, to hold the reader to it: git must be on PATH");
    (
        out.status.success(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
        String::from_utf8_lossy(&out.stderr).into_owned(),
    )
}

fn ok(dir: &Path, args: &[&str]) -> String {
    let (good, out, err) = git(dir, args);
    assert!(good, "git {args:?} failed: {err}");
    out.trim().to_owned()
}

/// What `stage._git` makes of a failure: the first line of stderr, else stdout, else "git
/// failed".
fn why(out: &str, err: &str) -> String {
    let text = if err.is_empty() { out } else { err };
    text.trim()
        .lines()
        .next()
        .unwrap_or("git failed")
        .to_owned()
}

fn commit(dir: &Path, file: &str, n: usize) -> String {
    // long, similar messages, so a repack deltifies commits against each other
    let body = "the same long paragraph that every commit carries, ".repeat(60);
    std::fs::write(dir.join(file), format!("{file} {n}\n")).unwrap();
    ok(dir, &["add", file]);
    ok(dir, &["commit", "-q", "-m", &format!("change {n}\n\n{body}{n}")]);
    ok(dir, &["rev-parse", "HEAD"])
}

fn scratch() -> PathBuf {
    let at = std::env::temp_dir().join(format!(
        "mentis-git-read-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&at).unwrap();
    at
}

#[test]
fn the_reader_answers_every_question_as_git_does() {
    let root = scratch();
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    ok(&repo, &["init", "-q", "-b", "main"]);
    ok(&repo, &["config", "user.email", "t@example.invalid"]);
    ok(&repo, &["config", "user.name", "t"]);
    ok(&repo, &["config", "commit.gpgsign", "false"]);
    let mut shas = Vec::new();
    for n in 0..4 {
        shas.push(commit(&repo, "a.txt", n));
    }
    ok(&repo, &["tag", "light", &shas[0]]);
    ok(&repo, &["checkout", "-q", "-b", "feat", &shas[1]]);
    for n in 10..14 {
        shas.push(commit(&repo, "b.txt", n));
    }
    ok(&repo, &["tag", "-a", "-m", "annotated", "heavy", "HEAD~1"]);
    ok(&repo, &["checkout", "-q", "main"]);
    ok(&repo, &["merge", "-q", "--no-ff", "-m", "merge feat", "feat"]);
    shas.push(ok(&repo, &["rev-parse", "HEAD"]));
    ok(&repo, &["update-ref", "refs/remotes/origin/main", &shas[2]]);
    ok(
        &repo,
        &["symbolic-ref", "refs/remotes/origin/HEAD", "refs/remotes/origin/main"],
    );
    let wt = root.join("wt");
    ok(&repo, &["worktree", "add", "-q", "-b", "side", wt.to_str().unwrap(), &shas[3]]);
    shas.push(commit(&wt, "c.txt", 20));
    // everything packed, refs too, commits deltified
    ok(&repo, &["repack", "-a", "-d", "-f", "-q", "--depth=50", "--window=250"]);
    ok(&repo, &["pack-refs", "--all"]);
    // and then some loose: new commits, a loose ref over a packed one
    for n in 30..33 {
        shas.push(commit(&repo, "a.txt", n));
    }
    ok(&repo, &["branch", "late", &shas[5]]);
    shas.push(commit(&wt, "c.txt", 21));
    let objects = ok(&repo, &["count-objects", "-v"]);
    assert!(objects.contains("in-pack:") && !objects.contains("in-pack: 0"), "{objects}");
    assert!(!objects.starts_with("count: 0"), "{objects}");
    // and the pack holds commits as deltas, so the reader's delta path is what answers
    let packs = repo.join(".git").join("objects").join("pack");
    let idx = std::fs::read_dir(&packs)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| p.extension().is_some_and(|x| x == "idx"))
        .unwrap();
    let verified = ok(&repo, &["verify-pack", "-v", idx.to_str().unwrap()]);
    assert!(
        verified
            .lines()
            .any(|l| l.contains(" commit ") && l.split_whitespace().count() >= 7),
        "no commit was deltified: {verified}"
    );

    let missing = "0123456789abcdef0123456789abcdef01234567";
    let nowhere = root.join("nowhere").to_string_lossy().into_owned();
    let repo_s = repo.to_string_lossy().into_owned();
    let wt_s = wt.to_string_lossy().into_owned();

    // -- where each name points ------------------------------------------------
    let names = [
        "main", "feat", "side", "late", "light", "heavy", "origin/main", "origin", "HEAD",
        "refs/heads/main", "heads/feat", "tags/light", "refs/tags/heavy", "remotes/origin/main",
        "nosuch", "refs/heads/nosuch", "tags/nosuch",
    ];
    let mut answered = 0;
    for place in [&repo_s, &wt_s] {
        for name in names.iter().copied().chain(std::iter::once(shas[2].as_str())) {
            let ours = tip(place, name);
            let python = read_ref(Path::new(place.as_str()), name);
            let (good, out, err) =
                git(Path::new(place.as_str()), &["rev-parse", "--verify", "--quiet", &format!("{name}^{{commit}}")]);
            let theirs = match python {
                Some(sha) => Answer::Is(sha),
                None if good && !out.trim().is_empty() => Answer::Is(out.trim().to_owned()),
                None => Answer::Why(why(&out, &err)),
            };
            assert_eq!(ours, theirs, "{name} in {place}");
            answered += 1;
        }
        for name in ["main~1", "HEAD^", "abcd", "main@{0}", ""] {
            assert!(
                matches!(tip(place, name), Answer::Unsure(_)),
                "{name:?} is an expression git reads, not a name: {:?}",
                tip(place, name)
            );
        }
    }
    assert_eq!(answered, 2 * (names.len() + 1));
    // a folder that is not there: git's own words
    let (_, out, err) = git(Path::new(&nowhere), &["rev-parse", "--verify", "--quiet", "main^{commit}"]);
    assert_eq!(tip(&nowhere, "main"), Answer::Why(why(&out, &err)));

    // -- whether one commit holds another -------------------------------------
    let mut tips = shas.clone();
    tips.push(missing.to_owned());
    let mut asked = 0;
    for place in [&repo_s, &wt_s] {
        for t in &tips {
            let (good, out, err) = git(Path::new(place.as_str()), &["rev-list", t]);
            let held: Option<HashSet<String>> =
                good.then(|| out.split_whitespace().map(str::to_owned).collect());
            for c in shas.iter().map(String::as_str).chain([missing, "not a sha"]) {
                let ours = contains(place, t, c);
                let theirs = match &held {
                    Some(set) => Answer::Is(set.contains(c)),
                    None => Answer::Why(why(&out, &err)),
                };
                assert_eq!(ours, theirs, "{c} in {t} at {place}");
                asked += 1;
            }
        }
    }
    assert!(asked > 300, "{asked}");
    let (_, out, err) = git(Path::new(&nowhere), &["rev-list", &shas[0]]);
    assert_eq!(contains(&nowhere, &shas[0], &shas[0]), Answer::Why(why(&out, &err)));
    assert_eq!(contains(&repo_s, "", &shas[0]), Answer::Why("no commit to look in".into()));
    assert!(matches!(contains(&repo_s, "main", &shas[0]), Answer::Unsure(_)));

    // -- the same questions again: unchanged, no object is read; moved, said so --
    let mut first = Git::default();
    for place in [&repo_s, &wt_s] {
        for name in ["main", "heavy", "origin", "nosuch"] {
            let _ = first.tip(place, name);
        }
        for t in &tips {
            for c in shas.iter().take(6) {
                let _ = first.contains(place, t, c);
            }
        }
    }
    let kept = first.take_asked();
    assert!(kept.len() > 100, "{}", kept.len());
    let before = counts();
    let mut again = Git::default();
    for asked in &kept {
        assert!(again.still(asked), "{asked:?}");
    }
    let after = counts();
    assert_eq!(
        (after.objects, after.indexes),
        (before.objects, before.indexes),
        "an unchanged repository is not read again"
    );
    commit(&repo, "a.txt", 40);
    let mut moved = Git::default();
    let differ: Vec<_> = kept.iter().filter(|asked| !moved.still(asked)).collect();
    assert_eq!(differ.len(), 2, "main, in the repository and its worktree: {differ:?}");
    assert!(differ.iter().all(|asked| matches!(
        &asked.question,
        GitQuestion::Tip { rev, .. } if rev == "main"
    )));

    // a shallow history is git's to read
    std::fs::write(repo.join(".git").join("shallow"), format!("{}\n", shas[1])).unwrap();
    assert!(matches!(contains(&repo_s, &shas[4], &shas[0]), Answer::Unsure(_)));
    std::fs::remove_file(repo.join(".git").join("shallow")).unwrap();

    let _ = std::fs::remove_dir_all(&root);
}
