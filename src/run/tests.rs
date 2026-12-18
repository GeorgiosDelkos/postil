use super::*;
use crate::acp::PermissionKind;
use crate::review::Finding;

#[test]
fn a_chain_s_debug_output_counts_its_findings_and_never_shows_their_text() {
    let chain = Chain {
        stage: Stage {
            of: "R1".to_owned(),
            reviewer: 2,
            reviewers: 2,
        },
        reviewers: Vec::new(),
        work: Work {
            prompt: "secret note".to_owned(),
            reply: "secret reply".to_owned(),
            diffs: Vec::new(),
            unshown: Vec::new(),
            report: None,
            memories: review::MemoryBlock::new(vec![review::MemoryNote {
                id: "mem_01A".to_owned(),
                kind: "gotcha".to_owned(),
                author: "5CrAuthor".to_owned(),
                summary: "secret summary".to_owned(),
                body: "secret body".to_owned(),
            }]),
        },
        notes: vec!["N1".to_owned()],
        files: Vec::new(),
        findings: vec![Finding {
            id: "F1".to_owned(),
            note: None,
            path: None,
            line: None,
            text: "secret finding".to_owned(),
            fix: Some("secret fix".to_owned()),
            memory: Some("mem_01A".to_owned()),
            verdict: None,
        }],
        memory: TeamMemory::Off,
    };
    let shown = format!("{chain:?}");
    assert!(
        shown.contains("reviewer: 2") && shown.contains("findings: 1"),
        "{shown}"
    );
    assert!(!shown.contains("secret"), "{shown}");
}

#[test]
fn is_read_only_tool_call_allows_read_only_hippius_mem_and_rejects_writes() {
    let reads = |kind, title| is_read_only_tool_call(kind, title, None);
    assert!(reads(Some(ToolKind::Read), None));
    for allowed in [
        "hippius-mem__recall",
        "mcp__hippius-mem__get",
        "hippius-mem__history",
        "hippius-mem:recall",
        "mcp:hippius-mem/get",
        "Hippius-Mem.History",
    ] {
        assert!(reads(Some(ToolKind::Other), Some(allowed)), "{allowed}");
    }
    assert!(reads(None, Some("hippius_mem__brief")));
    // Mutating hippius-mem tools and non-memory Other/Edit/Execute tools stay rejected.
    for rejected in [
        "hippius-mem__remember",
        "hippius-mem__edit",
        "hippius-mem__forget",
        "hippius-mem__link",
        "hippius-mem__reconcile",
        "hippius-mem__redact",
        "hippius-mem__refresh",
        "use_tool",
        "bash",
    ] {
        assert!(
            !reads(Some(ToolKind::Other), Some(rejected)),
            "must stay rejected: {rejected}"
        );
    }
    assert!(!reads(Some(ToolKind::Edit), Some("hippius-mem__recall")));
    // Fetch is rejected in read-only runs to prevent exfiltrating local files via URLs.
    assert!(!reads(Some(ToolKind::Fetch), None));
}

/// One tool reads and writes taste: a run that may only read is let through for the
/// actions that read, and never for one that writes or does not say.
#[test]
fn a_read_only_run_reads_taste_and_never_writes_it() {
    let taste = |input: Option<Value>| {
        is_read_only_tool_call(
            Some(ToolKind::Other),
            Some("mcp__hippius-mem__taste"),
            input.as_ref(),
        )
    };
    for action in ["list", "get", "consolidate", "proposals"] {
        assert!(
            taste(Some(serde_json::json!({ "action": action }))),
            "{action}"
        );
    }
    for action in ["append", "remove", "set", "accept", "deny", "adopt", "GET"] {
        let input = serde_json::json!({ "action": action, "topic": "rust", "rule": "r" });
        assert!(!taste(Some(input)), "must stay rejected: {action}");
    }
    assert!(!taste(None), "no arguments shown");
    assert!(!taste(Some(serde_json::json!({ "topic": "rust" }))));
    assert!(!taste(Some(serde_json::json!({ "action": 1 }))));
    // The arguments of a tool that only reads are not asked.
    assert!(is_read_only_tool_call(
        Some(ToolKind::Other),
        Some("hippius-mem__recall"),
        Some(&serde_json::json!({ "action": "append" })),
    ));
}

/// While a merge Postil started is under way, what would end it or commit it is refused,
/// and what a resolution needs is not.
#[test]
fn ends_merge_tool_call_blocks_what_ends_or_commits_a_merge_and_allows_resolving_it() {
    let exec = |cmd: &str| {
        ends_merge_tool_call(
            Some(ToolKind::Execute),
            Some("Bash"),
            Some(&serde_json::json!({ "command": cmd })),
        )
    };
    for blocked in [
        "git reset",
        "git reset HEAD a.txt",
        "git reset --soft HEAD~1",
        "git -C /tmp/worktree reset --mixed",
        "git stash",
        "git stash push --include-untracked",
        "git stash pop",
        "git commit --all --message merged",
        "git add -A && git commit -m merged",
        "bash -c 'git commit --no-edit'",
        "git cherry-pick abc1234",
        "git revert HEAD",
        "git rebase origin/main",
        "git pull",
        "git am patch.mbox",
        "git switch main",
        "git checkout main",
        "git checkout -b mine",
        "git checkout HEAD~1",
        "git checkout .",
    ] {
        assert!(exec(blocked), "{blocked}");
    }
    for allowed in [
        "git add a.txt",
        "git rm gone.txt",
        "git status",
        "git diff --name-only --diff-filter=U",
        "git checkout --ours a.txt",
        "git checkout --theirs -- a.txt",
        "git checkout -- a.txt",
        "git stash list",
        "git stash show",
        "git log --oneline -5",
        "git show :2:a.txt",
        "cargo test",
        "echo git reset",
    ] {
        assert!(!exec(allowed), "{allowed}");
    }
    // An edit is never a shell command, whatever its title says.
    assert!(!ends_merge_tool_call(
        Some(ToolKind::Edit),
        Some("git reset"),
        None
    ));
}

#[test]
fn is_merge_tool_call_blocks_pr_and_git_merges_and_allows_safe_commands() {
    let exec = |cmd: &str| {
        is_merge_tool_call(
            Some(ToolKind::Execute),
            Some("Bash"),
            Some(&serde_json::json!({ "command": cmd })),
        )
    };
    for blocked in [
        "gh pr merge 42",
        "gh pr merge --squash --auto 42",
        "gh -R owner/repo pr merge 42",
        "/opt/homebrew/bin/gh pr merge 7",
        "echo done && gh pr merge 7",
        "gh api -X PUT repos/owner/repo/pulls/7/merge",
        "gh api repos/owner/repo/merges -f base=main -f head=feat",
        "gh api graphql -f query='mutation { mergePullRequest(input: {}) { clientMutationId } }'",
        "git merge main",
        "git -C /tmp/worktree merge origin/main",
        "git --no-pager merge feat/x",
        "env FOO=1 /usr/bin/git merge main",
        "bash -c 'git merge origin/main'",
        "bash -c -- 'gh pr merge 42'",
        "bash -ce 'gh pr merge 42'",
        "(gh pr merge 42)",
        "{ gh pr merge 42; }",
        "if true; then gh pr merge 42; fi",
        "for x in 1; do gh pr merge 42; done",
        "! gh pr merge 42",
        "echo \"$(echo ok && gh pr merge 42)\"",
        "exec gh pr merge 42",
        "exec -a mygh gh pr merge 42",
        "eval 'gh pr merge 42'",
        "env -u GITHUB_TOKEN gh pr merge 42",
        "sudo -u root git merge main",
        "timeout -s KILL 30 gh pr merge 42",
        "echo $(gh pr merge 12)",
        "curl -X PUT https://api.github.com/repos/owner/repo/pulls/12/merge",
    ] {
        assert!(exec(blocked), "must block merge command: {blocked}");
    }

    // Also caught when an adapter puts the command in the execute title, splits command+args,
    // or uses Fetch against a GitHub merge endpoint.
    assert!(is_merge_tool_call(
        Some(ToolKind::Execute),
        Some("Run gh pr merge 12"),
        None,
    ));
    assert!(is_merge_tool_call(
        Some(ToolKind::Execute),
        None,
        Some(&serde_json::json!({ "argv": ["git", "-C", ".", "merge", "main"] })),
    ));
    assert!(is_merge_tool_call(
        Some(ToolKind::Execute),
        None,
        Some(&serde_json::json!({ "command": "gh", "args": ["pr", "merge", "42"] })),
    ));
    assert!(is_merge_tool_call(
        Some(ToolKind::Fetch),
        Some("fetch"),
        Some(&serde_json::json!({ "url": "https://api.github.com/repos/o/r/pulls/12/merge" })),
    ));
    for mcp in [
        "mcp__github__merge_pull_request",
        "github:merge_pr",
        "merge-pull-request",
        "mcp__gh__enable_pull_request_auto_merge",
    ] {
        assert!(
            is_merge_tool_call(Some(ToolKind::Other), Some(mcp), None),
            "must block merge MCP tool: {mcp}"
        );
    }

    for allowed in [
        "git merge-base main HEAD",
        "git merge-tree main HEAD",
        "git status",
        "git diff origin/main...HEAD",
        "git commit -m 'fix git merge conflict handling'",
        "gh pr view 42",
        "gh pr diff 42",
        "gh pr checks 42",
        "cargo test merge_pull_request",
        "echo 'gh pr merge 42'",
    ] {
        assert!(!exec(allowed), "must allow non-merge command: {allowed}");
    }

    // Editing or reading files with "merge" in the name or content is never blocked.
    assert!(!is_merge_tool_call(
        Some(ToolKind::Edit),
        Some("src/merge.rs"),
        Some(&serde_json::json!({ "command": "git merge main" })),
    ));
    assert!(!is_merge_tool_call(
        Some(ToolKind::Read),
        Some("merge_pull_request"),
        None,
    ));
}

#[test]
fn permission_kinds_rejects_merge_calls_when_forbid_merge_is_set() {
    let merge_input = serde_json::json!({ "command": "gh pr merge 42" });
    assert_eq!(
        permission_kinds(
            Some(ToolKind::Execute),
            Some("Bash"),
            Some(&merge_input),
            false,
            true,
        ),
        [PermissionKind::RejectOnce, PermissionKind::RejectAlways]
    );
    let safe_input = serde_json::json!({ "command": "cargo test" });
    assert_eq!(
        permission_kinds(
            Some(ToolKind::Execute),
            Some("Bash"),
            Some(&safe_input),
            false,
            true,
        ),
        [PermissionKind::AllowOnce, PermissionKind::AllowAlways]
    );
    // When forbid_merge is false (non-pipeline manual thread), read-write allows normally.
    assert_eq!(
        permission_kinds(
            Some(ToolKind::Execute),
            Some("Bash"),
            Some(&merge_input),
            false,
            false,
        ),
        [PermissionKind::AllowOnce, PermissionKind::AllowAlways]
    );
}

#[test]
fn is_destructive_tool_call_blocks_irreversible_git_commands_and_allows_safe_ones() {
    let exec = |cmd: &str, forbid_rebase: bool| {
        is_destructive_tool_call(
            Some(ToolKind::Execute),
            Some("Bash"),
            Some(&serde_json::json!({ "command": cmd })),
            forbid_rebase,
        )
    };
    for blocked in [
        "git reset --hard",
        "git reset --hard HEAD~1",
        "git reset --ha",
        "git reset --har HEAD~1",
        "git -C /tmp/wt reset --hard",
        "git push --force origin feat",
        "git push --for origin feat",
        "git push -f origin feat",
        "git push -uf origin feat",
        "git push --force-with-lease origin feat",
        "git push --force-w origin feat",
        "git push --force-with-lease=feat:abc origin feat",
        "git push --force-with-l=feat:abc origin feat",
        "git push --force-if-includes origin feat",
        "git push --force-if origin feat",
        "git push --mirror origin",
        "git push --mir origin",
        "git push --prune origin",
        "git push --pru origin",
        "git push --delete origin feat",
        "git push --del origin feat",
        "git push -d origin feat",
        "git push origin +HEAD:main",
        "git push origin :old-branch",
        "git clean -f",
        "git clean --forc",
        "git clean -fd",
        "git clean -fdx",
        "git clean --force -d",
        "git clean -f -e -n",
        "git clean -e*.exe -fd",
        "git clean -n --no-dry-run -f",
        "git -c clean.requireForce=false clean -d",
        "git -cclean.requireForce=0 clean -d",
        "git -c alias.wipe='reset --hard' wipe",
        "git stash drop",
        "git stash drop stash@{0}",
        "git stash clear",
        "echo ok && git reset --hard",
        "bash -c 'git push --force origin main'",
        "BASH -c 'git reset --hard'",
        "/bin/SH -c 'git clean -fd'",
        "env FOO=1 git clean -fd",
        "/usr/bin/ENV FOO=1 git clean -fd",
    ] {
        assert!(
            exec(blocked, false),
            "must block destructive cmd: {blocked}"
        );
    }

    for allowed in [
        "git reset HEAD src/lib.rs",
        "git reset --soft HEAD~1",
        "git push origin feat/branch",
        "git push -u origin feat/branch",
        "git push --follow-tags origin feat",
        "git push -o force=false origin feat",
        "git push -uodraft origin feat",
        "git push -voforce=false origin feat",
        "git push -uo +ci-skip origin feat",
        "git clean -n",
        "git clean --dry-run -fd",
        "git stash",
        "git stash push -m wip",
        "git stash -m drop",
        "git stash --message clear",
        "git stash -- drop",
        "git stash pop",
        "git stash list",
        "git status",
        "cargo test git_reset_hard",
        "echo 'git reset --hard'",
    ] {
        assert!(!exec(allowed, true), "must allow safe command: {allowed}");
    }
}

#[test]
fn is_destructive_tool_call_enforces_pipeline_rebases_aliases_and_permission_kinds() {
    let exec = |cmd: &str, forbid_rebase: bool| {
        is_destructive_tool_call(
            Some(ToolKind::Execute),
            Some("Bash"),
            Some(&serde_json::json!({ "command": cmd })),
            forbid_rebase,
        )
    };
    for rebase_cmd in [
        "git rebase main",
        "git -C . rebase origin/main",
        "git pull --rebase origin main",
        "git pull --reb origin main",
        "git pull --rebase=merges origin main",
        "git pull -r origin main",
        "git -c pull.rebase=true pull origin main",
    ] {
        assert!(
            exec(rebase_cmd, true),
            "must block pipeline rebase: {rebase_cmd}"
        );
        assert!(
            !exec(rebase_cmd, false),
            "must allow manual rebase: {rebase_cmd}"
        );
    }
    assert!(!exec("git pull --no-rebase origin main", true));
    assert!(!exec("git pull --rebase=false origin main", true));
    assert!(!exec(
        "git -c pull.rebase=true pull --no-rebase origin main",
        true
    ));

    // Case-insensitive shell wrappers and inline git aliases are also caught for merge guards.
    assert!(is_merge_tool_call(
        Some(ToolKind::Execute),
        Some("Bash"),
        Some(&serde_json::json!({ "command": "/bin/SH -c 'gh pr merge 1'" })),
    ));
    assert!(is_merge_tool_call(
        Some(ToolKind::Execute),
        Some("Bash"),
        Some(&serde_json::json!({ "command": "git -c alias.m='!gh pr merge 1' m" })),
    ));

    // Editing or reading files mentioning destructive git commands is never blocked.
    assert!(!is_destructive_tool_call(
        Some(ToolKind::Edit),
        Some("src/run/events.rs"),
        Some(&serde_json::json!({ "command": "git reset --hard" })),
        true,
    ));

    // `permission_kinds` rejects destructive commands even on non-pipeline writable runs.
    assert_eq!(
        permission_kinds(
            Some(ToolKind::Execute),
            Some("Bash"),
            Some(&serde_json::json!({ "command": "git reset --hard" })),
            false,
            false,
        ),
        [PermissionKind::RejectOnce, PermissionKind::RejectAlways]
    );
    assert_eq!(
        permission_kinds(
            Some(ToolKind::Execute),
            Some("Bash"),
            Some(&serde_json::json!({ "command": "git rebase main" })),
            false,
            true,
        ),
        [PermissionKind::RejectOnce, PermissionKind::RejectAlways]
    );
}
