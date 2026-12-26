//! Landing a run through a pull request: push its branch and open the pull
//! request (or update it); once GitHub merges it, close the task; if it
//! closes unmerged, make the task ready again. With no GitHub connection a
//! run stops at `ready`, and `landing.local` lets a person merge it into
//! its base here.

use std::path::Path;

use kernel::rpc::RpcError;
use serde_json::json;

use crate::forge::{Forge, OpenPull};
use crate::merge::NotMerged;
use crate::model::{Phase, Pull, Run, RunState, Step};
use crate::pipeline::Ctx;
use crate::pull::{self, BodyInput};
use crate::verify::Outcome;

/// What `ready` says when there is no GitHub to open a pull request on.
pub(crate) fn no_github(local: bool) -> &'static str {
    if local {
        "no GitHub connection, so no pull request: `run merge` merges it into its base here"
    } else {
        "no GitHub connection, so no pull request: connect one (`dispatch-core integrate \
         connect --provider github`), or set `landing.local: true` to merge into the base \
         branch here"
    }
}

/// The run's pull request description as it stands.
fn describe(cx: &Ctx<'_>, run: &Run) -> Result<(String, String), RpcError> {
    let t = crate::start::task(cx.runner, cx.kernel, &run.project, &run.task)?;
    let title = crate::start::text(&t, "title").to_owned();
    let summary = cx.kernel.read(|c| {
        crate::store::last_result(c, &run.id, &[Phase::Work, Phase::Fix, Phase::Answer])
    })?;
    let body = pull::body(&BodyInput {
        run: &run.id,
        project: &run.project,
        task: &run.task,
        title: &title,
        summary: summary.as_deref(),
        checks: &run.checks,
        verdict: run.verdict.as_deref(),
        security: run.security.as_ref(),
        shots: &run.shots,
    });
    let title = if title.trim().is_empty() {
        format!("Task {}", run.task)
    } else {
        crate::text::inline(&title)
    };
    Ok((title, body))
}

fn not_opened(cx: &Ctx<'_>, run: &Run, why: &str) -> Result<(), RpcError> {
    cx.runner.update(cx.kernel, &run.id, |r| {
        r.reason = Some(why.to_owned());
        Ok(())
    })?;
    cx.log(&run.id, "merge", &format!("no pull request: {why}"))?;
    cx.step(&run.id, &Step::NotOpened)?;
    Ok(())
}

/// Push the run's branch and open its pull request, or update the one it
/// has.
pub(crate) fn open(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    let forge = cx.runner.forge();
    let repo = forge.as_ref().and_then(|f| f.repo(cx.kernel, &run.project));
    let (Some(forge), Some(_)) = (forge, repo) else {
        return not_opened(cx, run, no_github(cx.config.land_local));
    };
    let remote = &cx.config.remote;
    let head = match crate::merge::push(&run.worktree, remote) {
        Ok(head) => head,
        Err(e) => {
            let why = format!("the push to `{remote}` was refused: {}", e.message);
            return not_opened(cx, run, &why);
        }
    };
    cx.log(
        &run.id,
        "merge",
        &format!(
            "pushed {} to {remote} at {}",
            run.worktree.branch,
            short(&head)
        ),
    )?;
    let (title, body) = describe(cx, run)?;
    match &run.pr {
        Some(pr) => update(cx, run, forge.as_ref(), pr, &body, &head),
        None => first(cx, run, forge.as_ref(), title, body, head),
    }
}

/// Bring the run's open pull request up to date: its new head and
/// description.
fn update(
    cx: &Ctx<'_>,
    run: &Run,
    forge: &dyn Forge,
    pr: &Pull,
    body: &str,
    head: &str,
) -> Result<(), RpcError> {
    if let Err(why) = forge.describe(cx.kernel, &run.project, pr.number, body) {
        cx.log(
            &run.id,
            "merge",
            &format!("its description stays as it was: {why}"),
        )?;
    }
    cx.runner.update(cx.kernel, &run.id, |r| {
        if let Some(p) = &mut r.pr {
            head.clone_into(&mut p.pushed);
            p.ci = None;
            p.moved_to = None;
        }
        r.reason = None;
        Ok(())
    })?;
    cx.log(
        &run.id,
        "merge",
        &format!("updated pull request #{}", pr.number),
    )?;
    cx.step(&run.id, &Step::Opened)?;
    Ok(())
}

/// Open the run's pull request (or find the one a stopped core opened),
/// and record it on the run and its task.
fn first(
    cx: &Ctx<'_>,
    run: &Run,
    forge: &dyn Forge,
    title: String,
    body: String,
    head: String,
) -> Result<(), RpcError> {
    let base = run.worktree.base.clone();
    let made = match forge.find(cx.kernel, &run.project, &run.worktree.branch) {
        Ok(Some(found)) => {
            let _ = forge.describe(cx.kernel, &run.project, found.number, &body);
            Ok(found)
        }
        _ => forge.open(
            cx.kernel,
            &run.project,
            &OpenPull {
                title,
                head: run.worktree.branch.clone(),
                base: base.clone(),
                body,
            },
        ),
    };
    let opened = match made {
        Ok(p) => p,
        Err(why) => {
            let why = format!(
                "GitHub did not open a pull request ({why}); opening one needs `contents: \
                 write` and `pull_requests: write` on the repository"
            );
            return not_opened(cx, run, &why);
        }
    };
    let pr = Pull {
        number: opened.number,
        url: opened.url.clone(),
        base,
        state: "open".into(),
        pushed: head,
        ci: None,
        merged_as: None,
        seen: Vec::new(),
        opened_at_ms: kernel::now_ms(),
        feedback_at_ms: None,
        moved_to: None,
    };
    cx.runner.update(cx.kernel, &run.id, |r| {
        r.pr = Some(pr.clone());
        r.reason = None;
        Ok(())
    })?;
    let _ = cx.op(
        "task.set",
        json!({ "project": run.project, "id": run.task,
                "fields": { "pullRequest": { "number": pr.number, "url": pr.url } } }),
    );
    cx.comment(
        run,
        &format!(
            "Run {} opened pull request #{}: {}",
            run.id, pr.number, pr.url
        ),
    );
    cx.log(
        &run.id,
        "merge",
        &format!("opened pull request #{} into {}", pr.number, pr.base),
    )?;
    cx.step(&run.id, &Step::Opened)?;
    Ok(())
}

fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

/// Merge the run's branch into its base here: the fallback for a project
/// with no GitHub, when `landing.local` allows it.
pub(crate) fn merge_local(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    let repo = Path::new(&cx.project);
    let base = run.worktree.base.clone();
    let before = crate::git::git(repo, &["rev-parse", &base])?;
    let scratch = cx.runner.worktrees.root.join(format!("land-{}", run.id));
    let t = crate::start::task(cx.runner, cx.kernel, &run.project, &run.task)?;
    let message = format!(
        "Land {} ({}): {}",
        run.task,
        run.id,
        crate::text::inline(crate::start::text(&t, "title"))
    );
    // The commit asked for when one was pinned, never what the branch
    // moved to since.
    let tip = run.merging.as_deref().unwrap_or(&run.worktree.branch);
    let sha = match crate::merge::merge_into(repo, &scratch, tip, &base, &message) {
        Ok(sha) => sha,
        Err(NotMerged::Conflicts { files, .. }) => return conflicted(cx, run, &base, &files),
        Err(NotMerged::Failed(err)) => return Err(err),
    };
    cx.runner.update(cx.kernel, &run.id, |r| {
        r.landed = Some(sha.clone());
        r.landed_base = Some(before.clone());
        // It said why there was no pull request; it landed without one.
        r.reason = None;
        Ok(())
    })?;
    cx.log(
        &run.id,
        "merge",
        &format!("merged into {base} here as {}", short(&sha)),
    )?;
    cx.step(&run.id, &Step::Merged)?;
    Ok(())
}

/// Its base moved on and the two conflict: nothing merged. That is a check
/// it failed, so it waits to be sent back, and its agent is told which
/// files and what to do; retrying or merging again would only meet the same
/// conflict.
fn conflicted(cx: &Ctx<'_>, run: &Run, base: &str, files: &[String]) -> Result<(), RpcError> {
    let failed = Outcome {
        name: "merge".to_owned(),
        command: format!("git merge {base}"),
        ok: false,
        code: Some(1),
        timed_out: false,
        output: format!(
            "`{base}` changed after this branch was cut, and both changed:\n{}\n\nMerge \
             `{base}` into this branch, resolve the conflicts keeping what both sides meant, \
             and commit.",
            files.join("\n")
        ),
    };
    crate::checked::report(cx, run, std::slice::from_ref(&failed), false)?;
    let why = format!("not merged: {}", crate::merge::conflict_words(base, files));
    cx.runner.update(cx.kernel, &run.id, |r| {
        r.merging = None;
        r.checks.retain(|c| c.name != failed.name);
        r.checks.push(crate::checked::check(&failed));
        r.reason = Some(why.clone());
        Ok(())
    })?;
    cx.step(&run.id, &Step::Conflicted)?;
    Ok(())
}

/// The run landed: close and archive its task, free it, remove its worktree
/// and branch, and see whether its milestone is now complete.
pub(crate) fn close(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    crate::browse::stop(cx, run);
    if let Some(session) = &run.session
        && run.phase.is_some()
    {
        let _ = cx.runner.terminals.kill(cx.kernel, session);
    }
    let landed = cx.config.statuses.roles.landed.clone();
    let _ = cx.op(
        "task.set",
        json!({ "project": run.project, "id": run.task, "status": landed,
                "fields": { "archivedAt": iso_now() } }),
    );
    let said = match &run.pr {
        Some(p) => format!(
            "Pull request #{} of run {} merged; the task landed.",
            p.number, run.id
        ),
        None => format!(
            "Landed by run {} as {}.",
            run.id,
            run.landed.as_deref().unwrap_or("?")
        ),
    };
    cx.comment(run, &said);
    cx.release(run);
    let said = crate::cleanup::lifecycle::ended(cx, run, false)?;
    cx.log(&run.id, "system", &format!("task closed; {said}"))?;
    crate::milestone::child_landed(cx, run);
    Ok(())
}

/// Its pull request closed without merging: the task is ready again, its
/// claim freed and its worktree removed (the branch stays, as on GitHub).
pub(crate) fn reopen(cx: &Ctx<'_>, run: &Run) -> Result<(), RpcError> {
    crate::browse::stop(cx, run);
    if let Some(session) = &run.session
        && run.phase.is_some()
    {
        let _ = cx.runner.terminals.kill(cx.kernel, session);
    }
    let ready = cx.config.statuses.roles.ready.clone();
    cx.release(run);
    // Said before the task is ready: whoever sees it ready sees why.
    let number = run.pr.as_ref().map_or(0, |p| p.number);
    cx.comment(
        run,
        &format!(
            "Pull request #{number} of run {} was closed without merging; the task is ready \
             again.",
            run.id
        ),
    );
    let _ = cx.op(
        "task.set",
        json!({ "project": run.project, "id": run.task, "status": ready }),
    );
    let said = crate::cleanup::lifecycle::ended(cx, run, true)?;
    cx.runner.update(cx.kernel, &run.id, |r| {
        r.phase = None;
        r.reason = Some(format!("pull request #{number} was closed without merging"));
        Ok(())
    })?;
    cx.log(
        &run.id,
        "system",
        &format!("pull request closed unmerged; the task is ready again; {said}"),
    )
}

/// Whether a run sits where a merge can be asked for.
pub fn mergeable(run: &Run) -> bool {
    !run.state.is_over()
        && (run.state == RunState::Ready || run.pr.as_ref().is_some_and(|p| p.state == "open"))
}

/// Now as an ISO 8601 UTC time, for `archivedAt`.
fn iso_now() -> String {
    time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_default()
}
