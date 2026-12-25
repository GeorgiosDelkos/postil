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
            settled: false,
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

#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one list of commands, each a line, read against the next"
)]
fn a_github_write_is_told_from_a_read_however_the_command_is_wrapped() {
    let exec = |cmd: &str| {
        is_github_write_tool_call(
            Some(ToolKind::Execute),
            Some("Bash"),
            Some(&serde_json::json!({ "command": cmd })),
        )
    };
    for refused in [
        "gh issue create --title 'Found while fixing #15' --body x",
        "gh issue close 15",
        "gh issue reopen 15",
        "gh issue comment 15 --body done",
        "gh issue edit 15 --add-label bug",
        "gh issue delete 15",
        "gh ISSUE Create -t x",
        "gh pr create --draft --fill",
        "gh pr close 7",
        "gh pr comment 7 -b done",
        "gh pr edit 7 --title x",
        "gh pr ready 7",
        "gh pr review 7 --approve",
        "gh pr merge 7",
        "gh -R owner/repo pr create",
        "gh pr -R owner/repo comment 7 -b x",
        "gh pr --repo owner/repo close 7",
        "gh release create v1",
        "gh release delete v1",
        "gh release upload v1 a.zip",
        "gh label create wip",
        "gh label delete wip",
        "gh repo create o/new --public",
        "gh repo delete o/r --yes",
        "gh repo edit --visibility public",
        "gh repo sync",
        "gh repo fork",
        "gh repo set-default o/r",
        "gh workflow run ci.yml",
        "gh workflow enable ci.yml",
        "gh run rerun 42",
        "gh run cancel 42",
        "gh run delete 42",
        "gh secret set TOKEN",
        "gh variable set NAME --body x",
        "gh gist create notes.txt",
        "gh cache delete --all",
        "gh project create --title x",
        "gh ruleset delete 1",
        "gh api -X POST repos/o/r/issues",
        "gh api repos/o/r/issues --method PATCH",
        "gh api --method=PUT repos/o/r/labels/x",
        "gh api -XDELETE repos/o/r/issues/1/labels/x",
        "gh api -X post repos/o/r/issues",
        "gh api repos/o/r/issues -f title=Found",
        "gh api repos/o/r/issues -F title=Found",
        "gh api repos/o/r/issues -ftitle=Found",
        "gh api repos/o/r/issues --field title=Found",
        "gh api repos/o/r/issues --field=title=Found",
        "gh api repos/o/r/issues --raw-field title=Found",
        "gh api repos/o/r/issues --input body.json",
        "gh api repos/o/r/issues --input=body.json",
        "gh api graphql -f query='mutation { createIssue(input: {}) { clientMutationId } }'",
        "gh api graphql -F query=@create.graphql",
        "gh api graphql -Fquery=@create.graphql",
        "gh api graphql --input body.json",
        "gh api graphql -f query=\"$Q\"",
        "gh api graphql -f query=\"$(cat q.graphql)\"",
        "gh api graphql -f query=\"`cat q.graphql`\"",
        "gh api graphql -f query='query($n: Int!) { viewer { login } }' -F n=1",
        "git push",
        "git push origin HEAD",
        "git -C /tmp/worktree push -u origin feature",
        "git -c alias.up=push up",
        "/opt/homebrew/bin/gh issue create -t x",
        "cargo test && gh issue create -t x",
        "cargo test; git push",
        "echo \"$(gh pr comment 7 -b x)\"",
        "bash -c 'gh issue create -t x'",
        "env GH_TOKEN=x gh issue comment 1 -b x",
        "(gh pr create --fill)",
        "if cargo test; then git push; fi",
        "eval 'gh release create v2'",
    ] {
        assert!(exec(refused), "must refuse: {refused}");
    }

    for allowed in [
        "gh issue view 15",
        "gh issue view 15 --comments",
        "gh issue list --state open",
        "gh issue status",
        "gh issue",
        "gh pr view 7 --json title",
        "gh pr diff 7",
        "gh pr checks 7 --watch",
        "gh pr list",
        "gh pr status",
        "gh pr ls",
        "gh issue ls --state open",
        "gh pr checkout 7",
        "gh -R owner/repo pr view 7",
        "gh repo view",
        "gh repo clone o/r",
        "gh workflow list",
        "gh workflow view ci.yml",
        "gh run list",
        "gh run watch 42",
        "gh run download 42",
        "gh secret list",
        "gh variable get NAME",
        "gh gist view 1",
        "gh cache list",
        "gh project list",
        "gh ruleset check main",
        "gh search issues flaky",
        "gh release list",
        "gh release view v1",
        "gh release download v1",
        "gh label list",
        "gh api repos/o/r/issues/15",
        "gh api -X GET search/issues -f q=is:open",
        "gh api --method get search/issues -f q=is:open",
        "gh api -H 'Accept: application/vnd.github+json' repos/o/r/pulls/7",
        "gh api --paginate repos/o/r/issues",
        "gh api graphql -f query='query { viewer { login } }'",
        "gh api graphql -f query='{ viewer { login } }' -F first=5",
        "gh run view 42 --log-failed",
        "gh auth status",
        "gh",
        "git status",
        "git fetch origin",
        "git commit -m 'gh issue create is refused, and so is git push'",
        "echo 'gh issue create'",
        "cargo test push",
        "grep -rn 'git push' docs",
    ] {
        assert!(!exec(allowed), "must allow: {allowed}");
    }

    // In the title, or split into arguments, as some adapters send a command.
    assert!(is_github_write_tool_call(
        Some(ToolKind::Execute),
        Some("Run gh issue create -t x"),
        None,
    ));
    assert!(is_github_write_tool_call(
        None,
        None,
        Some(&serde_json::json!({ "command": "gh", "args": ["pr", "comment", "7"] })),
    ));

    // A GitHub MCP tool that writes, under whatever server name; one that reads is let be.
    for mcp in [
        "mcp__github__create_issue",
        "github:add_issue_comment",
        "mcp__gh__create_pull_request",
        "push_files",
        "mcp__github__merge_pull_request",
        "mcp__github__rerun_failed_jobs",
        "mcp__github__issue_write",
        "mcp__github__request_copilot_review",
        "github:fork_repository",
        "mcp__github_enterprise__delete_file",
        "Mcp__GitHub__Star_Repository",
    ] {
        assert!(
            is_github_write_tool_call(Some(ToolKind::Other), Some(mcp), None),
            "{mcp}"
        );
        assert!(is_github_write_tool_call(None, Some(mcp), None), "{mcp}");
        assert!(
            !is_github_write_tool_call(Some(ToolKind::Execute), Some(mcp), None),
            "a command of that name is not the tool: {mcp}"
        );
    }

    // A tool that reads, or another server's that writes, which is not GitHub's to guard.
    for mcp in [
        "mcp__github__get_issue",
        "mcp__github__list_pull_requests",
        "mcp__github__search_code",
        "mcp__github__get_me",
        "mcp__notes__create_note",
        "hippius-mem:remember",
        "mcp__claude-artifacts__delete_artifact",
    ] {
        assert!(
            !is_github_write_tool_call(Some(ToolKind::Other), Some(mcp), None),
            "{mcp}"
        );
    }

    // Reading or editing a file that names such a command is no command.
    for kind in [
        ToolKind::Read,
        ToolKind::Search,
        ToolKind::Think,
        ToolKind::Edit,
        ToolKind::Delete,
        ToolKind::Move,
        ToolKind::SwitchMode,
        ToolKind::Fetch,
    ] {
        assert!(
            !is_github_write_tool_call(
                Some(kind),
                Some("create_issue"),
                Some(&serde_json::json!({ "command": "gh issue create" })),
            ),
            "{kind:?}"
        );
    }
}

/// A `gh` command of fewer than two words is no write, and a flag's value is passed over
/// wherever the flag stands, so that what follows it is still read.
#[test]
fn a_gh_command_is_read_to_its_end_past_each_flag_s_value() {
    let exec = |cmd: &str| {
        is_github_write_tool_call(
            Some(ToolKind::Execute),
            Some("Bash"),
            Some(&serde_json::json!({ "command": cmd })),
        )
    };
    for read in [
        "gh",
        "gh --version",
        "gh -R owner/repo",
        "gh status",
        "gh pr",
    ] {
        assert!(!exec(read), "{read}");
    }

    // The last method named is the one sent.
    assert!(exec("gh api repos/o/r/issues/1 -q .x -X GET -X DELETE"));
    assert!(!exec("gh api search/issues -q .x -f q=is:open -X GET"));
}
