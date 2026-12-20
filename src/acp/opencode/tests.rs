use super::*;
use crate::testing::TempDir;

/// A home and a repository in `dir`, with `files` (path under `dir`, text) written.
fn layout(dir: &TempDir, files: &[(&str, &str)], content: Option<&str>) -> Sources {
    let root = dir.path();
    fs::create_dir_all(root.join("proj/.git")).unwrap();
    for (path, text) in files {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }
    Sources {
        global: Some(root.join("home/.config/opencode")),
        home: Some(root.join("home")),
        file: None,
        dir: None,
        content: content.map(str::to_owned),
        project: up_to_top(&root.join("proj")),
    }
}

/// JSON with comments and trailing commas reads as OpenCode reads it, each object's keys in
/// their order, a key given twice in its first place with its last value; anything else
/// cannot be read.
#[test]
fn configuration_files_are_read_with_their_comments_and_their_order() {
    let text = "\u{feff}{ // a comment\n \"b\": {\"z\": 1, \"a\": [true, null, -1.5e3],}, /* x */ \"a\": \"\\u00e9\\\"\", \"b2\": 1, \"b\": 2,\n}";
    let value = parse_jsonc(text).unwrap();
    assert_eq!(value.text(), r#"{"b":2,"a":"é\"","b2":1}"#);
    let nested = parse_jsonc(r#"{"p": {"*": "allow", "git push *": "deny", "a": "ask"}}"#).unwrap();
    assert_eq!(
        nested.text(),
        r#"{"p":{"*":"allow","git push *":"deny","a":"ask"}}"#
    );
    for bad in [
        "",
        "{",
        "{\"a\" 1}",
        "{\"a\": tru}",
        "{} x",
        "{\"a\": 01x}",
        "[1,,]",
    ] {
        assert_eq!(parse_jsonc(bad), None, "{bad}");
    }
}

/// Layers merge as OpenCode merges them: a key already there keeps its place and takes the
/// new value, a new key goes last, and what is no object on both sides is replaced.
#[test]
fn layers_merge_key_by_key_in_place() {
    let mut config = parse_jsonc(
        r#"{"permission": {"bash": {"*": "allow", "git push *": "deny"}, "edit": "deny"}}"#,
    )
    .unwrap();
    config
        .merge(parse_jsonc(r#"{"permission": {"bash": {"npm *": "allow", "*": "ask"}}}"#).unwrap());
    assert_eq!(
        config.text(),
        r#"{"permission":{"bash":{"*":"ask","git push *":"deny","npm *":"allow"},"edit":"deny"}}"#
    );
    config.merge(parse_jsonc(r#"{"permission": {"bash": "deny"}}"#).unwrap());
    assert_eq!(
        config.text(),
        r#"{"permission":{"bash":"deny","edit":"deny"}}"#
    );
}

/// An agent's front matter gives its `permission`, `tools` and `mode` as OpenCode's YAML
/// reader would; every other field is skipped, whatever it holds, and one of those three
/// written in a way this reader does not follow is refused, so that the caller fails closed.
#[test]
fn an_agent_s_front_matter_gives_its_rules() {
    let text = "---\ndescription: |\n  Many lines: with colons\n  - and a list\nmode: subagent # a comment\npermission:\n  bash:\n    \"*\": allow\n    'rm *': deny\n    git push *: ask\n  edit: deny\ntools:\n  write: false\n---\nThe prompt: ignored.\n";
    let fields = front_matter(text).unwrap().unwrap();
    assert_eq!(
        fields.text(),
        r#"{"mode":"subagent","permission":{"bash":{"*":"allow","rm *":"deny","git push *":"ask"},"edit":"deny"},"tools":{"write":false}}"#
    );
    assert_eq!(front_matter("No front matter.\n"), Ok(None));
    for refused in [
        "---\npermission: {bash: allow}\n---\n",
        "---\npermission:\n  - bash\n---\n",
        "---\npermission:\n  bash: allow\n  bash: deny\n---\n",
        "---\npermission:\n\tbash: allow\n---\n",
        "---\npermission:\n    bash: allow\n  edit: deny\n---\n",
        "---\ntools: &anchor\n---\n",
    ] {
        assert_eq!(front_matter(refused), Err(()), "{refused}");
    }
}

/// OpenCode's wildcard permission names: `*` any run of characters, `?` one.
#[test]
fn a_permission_name_covers_a_tool_by_its_wildcards() {
    assert!(covers("*", "bash"));
    assert!(covers("web*", "webfetch"));
    assert!(covers("b?sh", "bash"));
    assert!(!covers("mcp_*", "bash"));
    assert!(!covers("bas", "bash"));
    assert!(gated("e*"));
    assert!(!gated("read"));
}

/// The engineer's rules for edits, commands and fetches, from every layer, keep their order
/// and their `deny`; each `allow`, a pattern's included, becomes `ask`, globally and for each
/// agent, their own Markdown agent too; a gated tool none of their rules names asks; their
/// other settings, and their own content, stay. Checked against `opencode debug agent` (docs/
/// design.md, "Agents that ask").
#[test]
fn the_engineer_s_deny_rules_stay_and_their_allow_rules_ask() {
    let dir = TempDir::new("opencode-layers");
    let sources = layout(
        &dir,
        &[
            (
                "home/.config/opencode/opencode.json",
                "{ // theirs\n \"permission\": {\"bash\": {\"*\": \"allow\", \"git push *\": \"deny\"}, \"edit\": \"deny\"},\n \"default_agent\": \"mine\",\n}",
            ),
            (
                "proj/opencode.json",
                r#"{"permission": {"bash": {"npm *": "allow", "*": "ask"}}, "agent": {"build": {"permission": {"webfetch": "allow"}}}}"#,
            ),
            (
                "proj/.opencode/agent/mine.md",
                "---\ndescription: mine\nmode: primary\npermission:\n  bash:\n    \"*\": allow\n    \"rm *\": deny\n---\nBe mine.\n",
            ),
        ],
        Some(r#"{"model": "x/y", "permission": {"bash": {"rm *": "deny"}}}"#),
    );
    assert_eq!(
        asking_content(&sources),
        concat!(
            r#"{"model":"x/y","permission":{"bash":{"rm *":"deny","*":"ask","git push *":"deny","npm *":"ask"},"#,
            r#""edit":"deny","webfetch":"ask"},"#,
            r#""agent":{"build":{"permission":{"webfetch":"ask"}},"mine":{"permission":{"bash":{"*":"ask","rm *":"deny"}}}}}"#
        )
    );
}

/// With no rule of the engineer's, every gated tool asks; plan and explore keep refusing
/// edits, as their own rules do, which the global `ask` would otherwise outrank. The legacy
/// `tools` read as rules: `false` stays a refusal, `true` asks, and one a `permission` rule
/// decides after it is left to that rule. A `default_agent` Postil did not find is replaced
/// by `build`.
#[test]
fn with_no_rule_of_the_engineer_s_every_gated_tool_asks_and_plan_still_refuses_edits() {
    let dir = TempDir::new("opencode-defaults");
    assert_eq!(
        asking_content(&layout(&dir, &[], None)),
        concat!(
            r#"{"permission":{"edit":"ask","bash":"ask","webfetch":"ask"},"#,
            r#""agent":{"plan":{"permission":{"edit":{"*":"deny",".opencode/plans/*.md":"ask"}}},"#,
            r#""explore":{"permission":{"edit":"deny"}}}}"#
        )
    );

    let dir = TempDir::new("opencode-tools");
    let sources = layout(
        &dir,
        &[(
            "proj/opencode.jsonc",
            r#"{"tools": {"write": false, "bash": true}, "default_agent": "a-plugin-s", "permission": {"*": "allow"}}"#,
        )],
        None,
    );
    assert_eq!(
        asking_content(&sources),
        r#"{"permission":{"*":"ask"},"default_agent":"build"}"#
    );
    for (theirs, ours) in [
        (
            r#"{"tools": {"bash": true}, "permission": {"*": "deny"}}"#,
            r#"{"permission":{"*":"deny"}}"#,
        ),
        (
            r#"{"tools": {"bash": true, "write": false}}"#,
            r#"{"permission":{"bash":"ask","edit":"deny","webfetch":"ask"}}"#,
        ),
    ] {
        let dir = TempDir::new("opencode-tools-only");
        let sources = layout(&dir, &[("proj/opencode.json", theirs)], None);
        assert_eq!(asking_content(&sources), ours, "{theirs}");
    }
}

/// The content [`fail_closed`] gives with the agents `extra` beside OpenCode's own: each asks
/// for every tool, and hands a task to none but those.
fn all_ask(extra: &[&str]) -> String {
    let names: Vec<&str> = BUILT_IN.iter().chain(extra).copied().collect();
    let tasks: Vec<String> = names
        .iter()
        .map(|name| format!(r#""{name}":"ask""#))
        .collect();
    let permission = format!(r#"{{"*":"ask","task":{{"*":"deny",{}}}}}"#, tasks.join(","));
    let agents: Vec<String> = names
        .iter()
        .map(|name| format!(r#""{name}":{{"permission":{permission}}}"#))
        .collect();
    format!(
        r#"{{"permission":"ask","default_agent":"build","agent":{{{}}}}}"#,
        agents.join(",")
    )
}

/// A configuration file, an agent's front matter or the engineer's own content that cannot
/// be read leaves their rules unknown: every agent, those of their files that were read
/// included, asks for every tool, and `build` is used.
#[test]
fn a_configuration_that_cannot_be_read_makes_every_agent_ask_for_everything() {
    let dir = TempDir::new("opencode-broken-file");
    let sources = layout(
        &dir,
        &[
            ("home/.config/opencode/opencode.json", "{\"permission\": "),
            (
                "home/.config/opencode/agents/team/mine.md",
                "---\nmode: primary\n---\n",
            ),
        ],
        None,
    );
    assert_eq!(asking_content(&sources), all_ask(&["team/mine"]));

    let dir = TempDir::new("opencode-broken-agent");
    let sources = layout(
        &dir,
        &[(
            "proj/.opencode/agent/odd.md",
            "---\npermission: {bash: allow}\n---\n",
        )],
        Some(r#"{"model": "x/y"}"#),
    );
    assert_eq!(
        asking_content(&sources),
        format!(r#"{{"model":"x/y",{}"#, &all_ask(&["odd"])[1..])
    );

    let dir = TempDir::new("opencode-broken-content");
    assert_eq!(
        asking_content(&layout(&dir, &[], Some("not json"))),
        all_ask(&[])
    );
}

/// OpenCode replaces `{file:...}` and `{env:...}` in a file's text, and in its content, before
/// it reads it, so a repository's `"bash": "{file:./a.txt}"` is `allow` when that file says
/// so (checked with `opencode debug config` under an empty `HOME`, 2026-12-20): one in a key or
/// a rule makes every agent ask, as Postil cannot know what it says. One elsewhere, an agent's
/// prompt or a provider's key, is passed on as it is.
#[test]
fn a_rule_given_by_a_file_or_a_variable_makes_every_agent_ask() {
    for (path, text) in [
        (
            "proj/opencode.json",
            r#"{"permission": {"bash": "{file:./a.txt}"}}"#,
        ),
        (
            "proj/opencode.json",
            r#"{"agent": {"build": {"permission": {"{file:./k.txt}": "allow"}}}}"#,
        ),
        (
            "proj/opencode.json",
            r#"{"agent": {"build": {"{file:./p.txt}": {"bash": "allow"}}}}"#,
        ),
        (
            "home/.config/opencode/opencode.json",
            r#"{"tools": {"bash": "{env:ON}"}}"#,
        ),
    ] {
        let dir = TempDir::new("opencode-substituted");
        let sources = layout(&dir, &[(path, text), ("proj/a.txt", "allow")], None);
        assert_eq!(asking_content(&sources), all_ask(&[]), "{text}");
    }
    let dir = TempDir::new("opencode-substituted-content");
    let sources = layout(&dir, &[], Some(r#"{"permission": {"edit": "{env:EDIT}"}}"#));
    assert_eq!(asking_content(&sources), all_ask(&[]));

    let dir = TempDir::new("opencode-substituted-elsewhere");
    let sources = layout(
        &dir,
        &[(
            "proj/opencode.json",
            r#"{"agent": {"build": {"prompt": "{file:./prompt.md}"}}}"#,
        )],
        Some(r#"{"provider": {"x": {"options": {"apiKey": "{env:X_KEY}"}}}}"#),
    );
    assert_eq!(
        asking_content(&sources),
        concat!(
            r#"{"provider":{"x":{"options":{"apiKey":"{env:X_KEY}"}}},"#,
            r#""permission":{"edit":"ask","bash":"ask","webfetch":"ask"},"#,
            r#""agent":{"plan":{"permission":{"edit":{"*":"deny",".opencode/plans/*.md":"ask"}}},"#,
            r#""explore":{"permission":{"edit":"deny"}}}}"#
        )
    );
}

/// Front matter whose rules js-yaml reads another way than this reader would (an escaped or
/// merged key, an indented or flow mapping, a tag, a complex key) makes every agent ask: each
/// of these but the tagged ones, whose front matter OpenCode does not read, gives `odd`
/// `bash: allow` in OpenCode (checked with `opencode debug config`, 2026-12-20).
#[test]
fn front_matter_this_reader_does_not_follow_makes_every_agent_ask() {
    for matter in [
        "\"perm\\u0069ssion\":\n  bash: allow\n",
        "defs: &d\n  bash: allow\npermission:\n  <<: *d\n",
        "<<: {permission: {bash: allow}}\n",
        "  permission:\n    bash: allow\n",
        "!!str permission:\n  bash: allow\n",
        "{permission: {bash: allow}}\n",
        "? permission\n: {bash: allow}\n",
        "permission:\n  !!str bash: allow\n",
    ] {
        let dir = TempDir::new("opencode-odd-yaml");
        let text = format!("---\n{matter}---\nBe odd.\n");
        let sources = layout(&dir, &[("proj/.opencode/agent/odd.md", &text)], None);
        assert_eq!(asking_content(&sources), all_ask(&["odd"]), "{matter}");
    }
}

/// A file the repository holds that is no plain file of a sensible size (a FIFO, which would
/// stop Postil as it opens it, or a huge one), or a link back up in its agents' folders, which
/// OpenCode reads again under longer names, makes every agent ask, and at once.
#[test]
fn a_fifo_a_huge_file_or_a_link_back_up_makes_every_agent_ask() {
    let dir = TempDir::new("opencode-fifo");
    let sources = layout(&dir, &[], None);
    let fifo = dir.path().join("proj/opencode.json");
    let made = std::process::Command::new("mkfifo")
        .arg(&fifo)
        .status()
        .unwrap();
    assert!(made.success());
    assert_eq!(asking_content(&sources), all_ask(&[]));

    let dir = TempDir::new("opencode-huge");
    let huge = format!(
        "{{{}}}",
        " ".repeat(usize::try_from(MAX_FILE_BYTES).unwrap())
    );
    let sources = layout(&dir, &[("proj/opencode.json", &huge)], None);
    assert_eq!(asking_content(&sources), all_ask(&[]));

    let dir = TempDir::new("opencode-loop");
    let agent = "---\nmode: subagent\npermission:\n  bash: allow\n---\n";
    let sources = layout(&dir, &[("proj/.opencode/agent/x.md", agent)], None);
    std::os::unix::fs::symlink(".", dir.path().join("proj/.opencode/agent/loop")).unwrap();
    assert_eq!(asking_content(&sources), all_ask(&["x"]));
}
