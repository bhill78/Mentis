//! The git reader answers as git does: repositories built here with git -- branches, merges
//! (2-parent and octopus), detached HEADs, unborn repos, bare repos, subdirectories, non-git
//! folders, tags light and annotated and nested and non-commit, a remote's refs and its symbolic
//! HEAD, a linked worktree, packed refs, a repack that deltifies commits, loose objects after it,
//! shallow clones, grafts, replace refs, alternates, missing and corrupt objects, reflogs,
//! abbreviated shas, and revision expressions -- and every question stage derivation asks held to
//! git's own answer: where each name points (`rev-parse --verify --quiet <name>^{commit}`, after
//! `stage.read_ref`), and for every pair of commits whether one holds the other (`rev-list <tip>`),
//! with git's words for every failure.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::Command;

use mentis_ops::current_work::items::GitQuestion;
use mentis_server::git_read::{Answer, Git, contains, counts, read_ref, tip};

/// Serialize tests in this binary: `the_reader_answers_every_question_as_git_does` asserts on
/// process-wide `counts()` atomics and `STORES_HELD` cache hits while
/// `seeded_edge_repositories_match_git_natively` opens 6+ repositories and reads objects in the
/// same process.
static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());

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

fn scratch(label: &str) -> PathBuf {
    let at = std::env::temp_dir().join(format!(
        "mentis-git-read-{label}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&at).unwrap();
    at
}

fn clear_readonly(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in rd.flatten() {
        let p = entry.path();
        if p.is_dir() {
            clear_readonly(&p);
        } else if let Ok(meta) = std::fs::metadata(&p) {
            let mut perms = meta.permissions();
            if perms.readonly() {
                #[allow(clippy::permissions_set_readonly_false)]
                perms.set_readonly(false);
                let _ = std::fs::set_permissions(&p, perms);
            }
        }
    }
}

fn assert_tip_matches_git(place: &str, name: &str) {
    let ours = tip(place, name);
    let python = read_ref(Path::new(place), name);
    let (good, out, err) = git(
        Path::new(place),
        &["rev-parse", "--verify", "--quiet", &format!("{name}^{{commit}}")],
    );
    let theirs = match python {
        Some(sha) => Answer::Is(sha),
        None if good && !out.trim().is_empty() => Answer::Is(out.trim().to_owned()),
        None => Answer::Why(why(&out, &err)),
    };
    assert_eq!(ours, theirs, "tip({name:?}) in {place}");
}

fn assert_contains_matches_git(place: &str, t: &str, commits: &[&str]) {
    let (good, out, err) = git(Path::new(place), &["rev-list", t]);
    let held: Option<HashSet<String>> =
        good.then(|| out.split_whitespace().map(str::to_owned).collect());
    for &c in commits {
        let ours = contains(place, t, c);
        let theirs = match &held {
            Some(set) => Answer::Is(set.contains(c)),
            None => Answer::Why(why(&out, &err)),
        };
        assert_eq!(ours, theirs, "contains({t:?}, {c:?}) in {place}");
    }
}

fn init_repo(repo: &Path) {
    std::fs::create_dir_all(repo).unwrap();
    ok(repo, &["init", "-q", "-b", "main"]);
    ok(repo, &["config", "user.email", "t@example.invalid"]);
    ok(repo, &["config", "user.name", "t"]);
    ok(repo, &["config", "commit.gpgsign", "false"]);
}

#[test]
fn the_reader_answers_every_question_as_git_does() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let root = scratch("main");
    let repo = root.join("repo");
    init_repo(&repo);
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

    // -- where each name (and revision expression) points ---------------------
    let names = [
        "main", "feat", "side", "late", "light", "heavy", "origin/main", "origin", "HEAD",
        "refs/heads/main", "heads/feat", "tags/light", "refs/tags/heavy", "remotes/origin/main",
        "nosuch", "refs/heads/nosuch", "tags/nosuch",
        "main~1", "main~0", "main~99", "HEAD^", "HEAD^0", "HEAD^2", "@", "@~2",
        "main@{0}", "main@{1}", "main@{99}", "HEAD@{0}", "@{0}", "abcd", "", "-bad",
    ];
    let short_sha = shas[2][..7].to_owned();
    let upper_sha = shas[2].to_uppercase();
    let sha_expr = format!("{}~1", shas[8]);
    let mut answered = 0;
    for place in [&repo_s, &wt_s] {
        for name in names
            .iter()
            .copied()
            .chain([shas[2].as_str(), short_sha.as_str(), upper_sha.as_str(), sha_expr.as_str()])
        {
            assert_tip_matches_git(place, name);
            answered += 1;
        }
    }
    assert_eq!(answered, 2 * (names.len() + 4));
    // a folder that is not there: git's own words
    assert_tip_matches_git(&nowhere, "main");

    // -- whether one commit holds another -------------------------------------
    let mut tips = shas.clone();
    tips.push(missing.to_owned());
    let mut asked = 0;
    let check_commits: Vec<&str> = shas
        .iter()
        .map(String::as_str)
        .chain([missing, "not a sha"])
        .collect();
    for place in [&repo_s, &wt_s] {
        for t in &tips {
            assert_contains_matches_git(place, t, &check_commits);
            asked += check_commits.len();
        }
        // non-full-sha tips (branch names, revision expressions, abbreviated shas, unknowns)
        for t in ["main", "HEAD~1", "heavy", &short_sha, &upper_sha, "nosuch", "main~99", "-foo"] {
            assert_contains_matches_git(place, t, &[shas[0].as_str(), shas[8].as_str(), missing]);
        }
    }
    assert!(asked > 300, "{asked}");
    assert_contains_matches_git(&nowhere, &shas[0], &[shas[0].as_str()]);
    assert_eq!(contains(&repo_s, "", &shas[0]), Answer::Why("no commit to look in".into()));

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

    // -- a shallow history is answered natively, and cache invalidates on change --
    std::fs::write(repo.join(".git").join("shallow"), format!("{}\n", shas[1])).unwrap();
    assert_eq!(contains(&repo_s, &shas[4], &shas[0]), Answer::Is(false));
    assert_eq!(contains(&repo_s, &shas[4], &shas[1]), Answer::Is(true));
    assert_contains_matches_git(&repo_s, &shas[4], &[shas[0].as_str(), shas[1].as_str(), shas[4].as_str()]);
    std::fs::remove_file(repo.join(".git").join("shallow")).unwrap();
    assert_eq!(contains(&repo_s, &shas[4], &shas[0]), Answer::Is(true));

    clear_readonly(&root);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn seeded_edge_repositories_match_git_natively() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let root = scratch("edge");
    let repo = root.join("repo");
    init_repo(&repo);

    // Build a graph with linear history, 2-parent merge, and 3-parent octopus merge.
    let c0 = commit(&repo, "a.txt", 0);
    let c1 = commit(&repo, "a.txt", 1);
    let c2 = commit(&repo, "a.txt", 2);
    let c3 = commit(&repo, "a.txt", 3);

    ok(&repo, &["checkout", "-q", "-b", "b1", &c1]);
    let b1 = commit(&repo, "b1.txt", 10);
    ok(&repo, &["checkout", "-q", "-b", "b2", &c1]);
    let b2 = commit(&repo, "b2.txt", 20);
    ok(&repo, &["checkout", "-q", "main"]);
    ok(&repo, &["merge", "-q", "--no-ff", "-m", "octopus", "b1", "b2"]);
    let octo = ok(&repo, &["rev-parse", "HEAD"]);

    let blob = ok(&repo, &["rev-parse", "HEAD:a.txt"]);
    let tree = ok(&repo, &["rev-parse", "HEAD^{tree}"]);
    ok(&repo, &["tag", "blobtag", &blob]);
    ok(&repo, &["tag", "treetag", &tree]);
    ok(&repo, &["tag", "-a", "-m", "ann", "anntag", &c2]);
    ok(&repo, &["tag", "-a", "-m", "ann2", "ann2", "anntag"]);
    ok(&repo, &["tag", "-a", "-m", "annblob", "annblob", &blob]);
    let anntag_oid = ok(&repo, &["rev-parse", "anntag"]);

    let repo_s = repo.to_string_lossy().into_owned();
    let all_shas = [
        c0.as_str(), c1.as_str(), c2.as_str(), c3.as_str(),
        b1.as_str(), b2.as_str(), octo.as_str(),
    ];

    // 1. Octopus merge & parent/peel revision expressions, tags, blobs, trees
    for expr in [
        "main^1", "main^2", "main^3", "main^4", "main^2~1", "main^3~1",
        "main~1", "main~2", "main^{commit}", "main^{}", "main^{tree}", "main^{blob}", "main^{tag}",
        "anntag", "ann2", "blobtag", "treetag", "annblob", &blob[..7], &tree[..7], &blob.to_uppercase(),
    ] {
        assert_tip_matches_git(&repo_s, expr);
    }
    for t in [octo.as_str(), anntag_oid.as_str(), "anntag", blob.as_str(), tree.as_str()] {
        assert_contains_matches_git(&repo_s, t, &[c0.as_str(), c2.as_str(), b1.as_str(), b2.as_str(), anntag_oid.as_str(), blob.as_str()]);
    }

    // 2. Detached HEAD (main repo and linked worktree) + unborn repo
    ok(&repo, &["checkout", "-q", "--detach", &c2]);
    assert_tip_matches_git(&repo_s, "HEAD");
    assert_tip_matches_git(&repo_s, "HEAD~1");
    assert_contains_matches_git(&repo_s, "HEAD", &all_shas);

    let wt = root.join("wt-detached");
    ok(&repo, &["worktree", "add", "-q", "--detach", wt.to_str().unwrap(), &b2]);
    let wt_s = wt.to_string_lossy().into_owned();
    assert_tip_matches_git(&wt_s, "HEAD");
    assert_tip_matches_git(&wt_s, "HEAD~1");
    assert_contains_matches_git(&wt_s, "HEAD", &all_shas);
    ok(&repo, &["checkout", "-q", "main"]);

    let unborn = root.join("unborn");
    init_repo(&unborn);
    let unborn_s = unborn.to_string_lossy().into_owned();
    assert_tip_matches_git(&unborn_s, "HEAD");
    assert_tip_matches_git(&unborn_s, "main");
    assert_contains_matches_git(&unborn_s, "HEAD", &[c0.as_str()]);

    // 3. Real shallow clone (`git clone --depth 2`): older objects are genuinely absent on disk
    let shallow = root.join("shallow-clone");
    let url = format!("file:///{}", repo.to_string_lossy().replace('\\', "/").trim_start_matches('/'));
    ok(&root, &["clone", "-q", "--depth", "2", &url, shallow.to_str().unwrap()]);
    let shallow_s = shallow.to_string_lossy().into_owned();
    let shallow_head = ok(&shallow, &["rev-parse", "HEAD"]);
    assert!(shallow.join(".git").join("shallow").is_file());
    assert_tip_matches_git(&shallow_s, "HEAD");
    assert_tip_matches_git(&shallow_s, "main");
    assert_contains_matches_git(&shallow_s, &shallow_head, &all_shas);

    // 4. Grafts (`.git/info/grafts`) and `Git::still` change detection
    let mut before_graft = Git::default();
    assert_eq!(before_graft.contains(&repo_s, &c3, &c2), Answer::Is(true));
    let asked_graft = before_graft.take_asked();
    let grafts = repo.join(".git").join("info").join("grafts");
    std::fs::write(&grafts, format!("{c3} {c0}\n")).unwrap();
    assert_contains_matches_git(&repo_s, &c3, &[c0.as_str(), c1.as_str(), c2.as_str(), c3.as_str()]);
    let mut after_graft = Git::default();
    assert!(!after_graft.still(&asked_graft[0]), "graft change must invalidate still()");
    std::fs::remove_file(&grafts).unwrap();
    assert_contains_matches_git(&repo_s, &c3, &[c0.as_str(), c1.as_str(), c2.as_str(), c3.as_str()]);

    // 5. Replace refs (`git replace`)
    ok(&repo, &["replace", &c2, &c0]);
    assert_contains_matches_git(&repo_s, &c3, &[c0.as_str(), c1.as_str(), c2.as_str(), c3.as_str()]);
    ok(&repo, &["replace", "-d", &c2]);
    assert_contains_matches_git(&repo_s, &c3, &[c0.as_str(), c1.as_str(), c2.as_str(), c3.as_str()]);

    // 6. Alternates (`objects/info/alternates`)
    let alt = root.join("alt");
    init_repo(&alt);
    let alt_obj = repo.join(".git").join("objects").to_string_lossy().replace('\\', "/");
    std::fs::write(alt.join(".git").join("objects").join("info").join("alternates"), format!("{alt_obj}\n")).unwrap();
    std::fs::write(alt.join(".git").join("refs").join("heads").join("main"), format!("{c3}\n")).unwrap();
    let alt_s = alt.to_string_lossy().into_owned();
    assert_tip_matches_git(&alt_s, "main");
    assert_contains_matches_git(&alt_s, &c3, &[c0.as_str(), c2.as_str(), c3.as_str()]);

    // 7. Bare repo, subdirectory, non-git dir, plain file, malformed .git, dangling gitdir
    let bare = root.join("bare.git");
    ok(&root, &["clone", "-q", "--bare", repo.to_str().unwrap(), bare.to_str().unwrap()]);
    let bare_s = bare.to_string_lossy().into_owned();
    assert_tip_matches_git(&bare_s, "main");
    assert_tip_matches_git(&bare_s, "HEAD");
    assert_contains_matches_git(&bare_s, &octo, &all_shas);

    let sub = repo.join("sub").join("nested");
    std::fs::create_dir_all(&sub).unwrap();
    let sub_s = sub.to_string_lossy().into_owned();
    assert_tip_matches_git(&sub_s, "main");
    assert_contains_matches_git(&sub_s, &octo, &all_shas);

    let nongit = root.join("nongit");
    std::fs::create_dir_all(&nongit).unwrap();
    let nongit_s = nongit.to_string_lossy().into_owned();
    assert_tip_matches_git(&nongit_s, "main");
    assert_contains_matches_git(&nongit_s, &c3, &[c0.as_str()]);

    // Also test a non-git folder under CARGO_TARGET_TMPDIR (which may live on a separate mount)
    // and Unix mount-separated directories when present.
    let target_nongit = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "mentis-git-read-nongit-{}",
        std::process::id()
    ));
    std::fs::create_dir_all(&target_nongit).unwrap();
    let target_nongit_s = target_nongit.to_string_lossy().into_owned();
    assert_tip_matches_git(&target_nongit_s, "main");
    assert_contains_matches_git(&target_nongit_s, &c3, &[c0.as_str()]);
    let _ = std::fs::remove_dir_all(&target_nongit);

    #[cfg(unix)]
    for mount_dir in ["/", "/tmp", "/dev/shm"] {
        let p = Path::new(mount_dir);
        if p.is_dir() && std::fs::read_dir(p).is_ok() {
            assert_tip_matches_git(mount_dir, "main");
            assert_contains_matches_git(mount_dir, &c3, &[c0.as_str()]);
        }
    }

    let plainfile = root.join("plainfile");
    std::fs::write(&plainfile, "not a directory").unwrap();
    let pf_s = plainfile.to_string_lossy().into_owned();
    assert_tip_matches_git(&pf_s, "main");
    assert_contains_matches_git(&pf_s, &c3, &[c0.as_str()]);

    let badgit = root.join("badgit");
    std::fs::create_dir_all(&badgit).unwrap();
    let badgit_s = badgit.to_string_lossy().into_owned();
    std::fs::write(badgit.join(".git"), "garbage\n").unwrap();
    assert_tip_matches_git(&badgit_s, "main");
    std::fs::write(badgit.join(".git"), "gitdir: /no/such/gitdir\n").unwrap();
    assert_tip_matches_git(&badgit_s, "main");

    // 8. Ref pointing to a missing object, missing ancestor in linear & merge history, corrupt object
    let ghost = "1111111111111111111111111111111111111111";
    std::fs::write(repo.join(".git").join("refs").join("tags").join("ghost"), format!("{ghost}\n")).unwrap();
    assert_tip_matches_git(&repo_s, "ghost");
    assert_contains_matches_git(&repo_s, "ghost", &[c0.as_str()]);
    std::fs::remove_file(repo.join(".git").join("refs").join("tags").join("ghost")).unwrap();

    // Remove loose object `c2` to create a missing ancestor in both linear (`c3`) and merge (`octo`)
    let obj_c2 = repo.join(".git").join("objects").join(&c2[..2]).join(&c2[2..]);
    let saved_c2 = std::fs::read(&obj_c2).unwrap();
    clear_readonly(obj_c2.parent().unwrap());
    std::fs::remove_file(&obj_c2).unwrap();
    // Use a fresh clone copy (no cached parents) to avoid relying on pre-deletion cache, AND test
    // directly after touching a separate repo copy.
    let broken = root.join("broken");
    init_repo(&broken);
    let bc0 = commit(&broken, "a.txt", 0);
    let bc1 = commit(&broken, "a.txt", 1);
    let bc2 = commit(&broken, "a.txt", 2);
    let bc3 = commit(&broken, "a.txt", 3);
    ok(&broken, &["checkout", "-q", "-b", "side", &bc1]);
    let bside = commit(&broken, "b.txt", 10);
    ok(&broken, &["checkout", "-q", "main"]);
    ok(&broken, &["merge", "-q", "--no-ff", "-m", "merge side", "side"]);
    let bmerge = ok(&broken, &["rev-parse", "HEAD"]);
    let broken_s = broken.to_string_lossy().into_owned();
    let obj_bc2 = broken.join(".git").join("objects").join(&bc2[..2]).join(&bc2[2..]);
    let saved_bc2 = std::fs::read(&obj_bc2).unwrap();
    clear_readonly(obj_bc2.parent().unwrap());
    std::fs::remove_file(&obj_bc2).unwrap();
    // Missing tip itself -> fatal: bad object <sha>
    assert_contains_matches_git(&broken_s, &bc2, &[bc2.as_str(), bc0.as_str()]);
    // Missing ancestor in linear history (even when tip == want) -> error: Could not read <bc2>
    assert_contains_matches_git(&broken_s, &bc3, &[bc3.as_str(), bc2.as_str(), bc0.as_str(), "not a sha"]);
    // Missing ancestor on one parent of a merge (even when want is on the intact side) -> error: Could not read <bc2>
    assert_contains_matches_git(&broken_s, &bmerge, &[bmerge.as_str(), bside.as_str(), bc0.as_str()]);
    // Intact branch (`side`) still succeeds!
    assert_contains_matches_git(&broken_s, &bside, &[bside.as_str(), bc1.as_str(), bc0.as_str()]);

    // Corrupt loose object
    std::fs::write(&obj_bc2, b"not valid zlib").unwrap();
    assert_contains_matches_git(&broken_s, &bc3, &[bc0.as_str()]);
    std::fs::write(&obj_bc2, saved_bc2).unwrap();
    std::fs::write(&obj_c2, saved_c2).unwrap();

    clear_readonly(&root);
    let _ = std::fs::remove_dir_all(&root);
}
