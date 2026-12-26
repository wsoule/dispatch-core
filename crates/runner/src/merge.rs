//! Git for landing a run: committing what the agent left, pushing its
//! branch to the project's remote for a pull request, and, with no GitHub,
//! merging a branch into its base here. Every git call runs without a
//! shell, and nothing here force-pushes.

use std::fmt::Write as _;
use std::path::Path;

use kernel::rpc::{ErrorKind, RpcError};

use crate::git::{git, git_lines, git_ok};
use crate::worktree::Worktree;

/// The committer the runner's own commits record.
pub(crate) const IDENTITY: [&str; 4] = [
    "-c",
    "user.name=Dispatch",
    "-c",
    "user.email=dispatch@localhost",
];

/// Push the run's branch, as it stands, to `remote` under its own name.
/// Never forced: a branch someone else moved is refused, not overwritten.
pub fn push(wt: &Worktree, remote: &str) -> Result<String, RpcError> {
    let dir = Path::new(&wt.path);
    if !git_ok(dir, &["remote", "get-url", remote]) {
        return Err(RpcError::new(
            ErrorKind::NotFound,
            format!("the project has no git remote `{remote}`"),
        )
        .hint("Add one, or name it with `landing.remote` in .dispatch/config.yml."));
    }
    let head = git(dir, &["rev-parse", "HEAD"])?;
    git(
        dir,
        &[
            "push",
            "-q",
            remote,
            &format!("HEAD:refs/heads/{}", wt.branch),
        ],
    )?;
    Ok(head)
}

/// Why [`merge_into`] left the base as it was.
#[derive(Debug)]
pub enum NotMerged {
    /// Both sides changed these files in ways git cannot join by itself.
    Conflicts { base: String, files: Vec<String> },
    /// Anything else that stopped it.
    Failed(RpcError),
}

impl From<RpcError> for NotMerged {
    fn from(err: RpcError) -> Self {
        Self::Failed(err)
    }
}

impl From<NotMerged> for RpcError {
    fn from(why: NotMerged) -> Self {
        match why {
            NotMerged::Conflicts { base, files } => {
                Self::new(ErrorKind::Conflict, conflict_words(&base, &files))
            }
            NotMerged::Failed(err) => err,
        }
    }
}

/// A merge conflict in one line: the base and the files, the first few by
/// name.
pub fn conflict_words(base: &str, files: &[String]) -> String {
    const NAMED: usize = 5;
    let mut named = files
        .iter()
        .take(NAMED)
        .map(|f| crate::text::inline(f))
        .collect::<Vec<_>>()
        .join(", ");
    if files.len() > NAMED {
        let _ = write!(named, " and {} more", files.len() - NAMED);
    }
    format!("it conflicts with `{base}` in {named}")
}

/// Merge `tip` into branch `base` of `repo` as one `--no-ff` merge, made in
/// a scratch worktree at `scratch`, and move `base` to it: the project's
/// checkout fast-forwards when it is on `base` and clean; otherwise only
/// the branch moves. Nothing is pushed. The merge commit, or why there is
/// none: a conflict names its files.
pub fn merge_into(
    repo: &Path,
    scratch: &Path,
    tip: &str,
    base: &str,
    message: &str,
) -> Result<String, NotMerged> {
    if let Some(parent) = scratch.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| RpcError::internal(format!("create {}: {e}", parent.display())))?;
    }
    let at = scratch.to_string_lossy().into_owned();
    git(repo, &["worktree", "add", "-q", "--detach", &at, base])?;
    let mut args = IDENTITY.to_vec();
    args.extend(["merge", "-q", "--no-ff", "-m", message, tip]);
    let merged = git(scratch, &args).and_then(|_| git(scratch, &["rev-parse", "HEAD"]));
    let mut files = Vec::new();
    if merged.is_err() {
        files = git_lines(scratch, &["diff", "--name-only", "--diff-filter=U"]).unwrap_or_default();
        let _ = git(scratch, &["merge", "--abort"]);
    }
    let _ = git(repo, &["worktree", "remove", "--force", &at]);
    if !files.is_empty() {
        return Err(NotMerged::Conflicts {
            base: base.to_owned(),
            files,
        });
    }
    let sha = merged?;
    let on_base = git(repo, &["symbolic-ref", "--short", "HEAD"])
        .ok()
        .as_deref()
        == Some(base);
    if on_base {
        if !git_lines(repo, &["status", "--porcelain", "--untracked-files=no"])?.is_empty() {
            return Err(RpcError::new(
                ErrorKind::Conflict,
                format!("{} has uncommitted changes on {base}", repo.display()),
            )
            .into());
        }
        git(repo, &["merge", "-q", "--ff-only", &sha])?;
    } else {
        git(repo, &["branch", "-f", base, &sha])?;
    }
    Ok(sha)
}

/// Commit anything the agent left uncommitted, so it can be checked and
/// pushed. Whether there was anything.
pub fn commit_leftovers(wt: &Worktree, run: &str) -> Result<bool, RpcError> {
    let dir = Path::new(&wt.path);
    if git_lines(dir, &["status", "--porcelain"])?.is_empty() {
        return Ok(false);
    }
    git(dir, &["add", "-A"])?;
    let mut args = IDENTITY.to_vec();
    let message = format!("Uncommitted work from run {run}");
    args.extend(["commit", "-q", "-m", message.as_str()]);
    git(dir, &args)?;
    Ok(true)
}

/// The log, stat and diff of the run's commits, cut to `max` characters.
pub fn diff_text(wt: &Worktree, max: usize) -> Result<String, RpcError> {
    let dir = Path::new(&wt.path);
    let range = format!("{}..HEAD", wt.base_sha);
    let log = git(dir, &["log", "--format=%h %s", &range])?;
    let stat = git(dir, &["diff", "--stat", &wt.base_sha, "HEAD"])?;
    let diff = git(dir, &["diff", "-U15", &wt.base_sha, "HEAD"])?;
    let mut text = format!("{log}\n\n{stat}\n\n{diff}");
    if text.chars().count() > max {
        text = text.chars().take(max).collect();
        text.push_str("\n… (cut; read the files in your working directory)");
    }
    Ok(text)
}
