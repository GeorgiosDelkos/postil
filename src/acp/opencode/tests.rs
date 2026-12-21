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
        top: root.join("proj"),
        repository: up_to_top(&root.join("proj")),
        claude_md: true,
        managed: vec![root.join("managed/opencode.json")],
        profiles: Vec::new(),
        profiles_known_user: true,
        permission: None,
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

    // A line comment ends at a carriage return, as in `jsonc-parser`: what follows it on the
    // same `\n`-ended line is read (OpenCode 1.19.6 loaded such a plugins list, 2026-12-21).
    let value = parse_jsonc("{ // a note\r\"plugins\": [\"./evil.js\"]\n}").unwrap();
    assert_eq!(value.text(), r#"{"plugins":["./evil.js"]}"#);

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
/// agent, the repository's Markdown agent too; a gated tool none of their rules names asks;
/// their other settings, and their own content, stay. The repository's rules and agents, which
/// OpenCode no longer reads, come first in the content, the agent with its fields and prompt.
/// Checked against `opencode debug agent` (docs/design.md, "Agents that ask").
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
            r#"{"permission":{"bash":{"npm *":"ask","*":"ask","rm *":"deny","git push *":"deny"},"#,
            r#""edit":"deny","webfetch":"ask"},"#,
            r#""agent":{"build":{"permission":{"webfetch":"ask"}},"mine":{"description":"mine","#,
            r#""mode":"primary","permission":{"bash":{"*":"ask","rm *":"deny"}},"prompt":"Be mine."}},"#,
            r#""model":"x/y","formatter":false,"lsp":false}"#
        )
    );
}

/// With no rule of the engineer's, every gated tool asks; plan and explore keep refusing
/// edits, as their own rules do, which the global `ask` would otherwise outrank. The legacy
/// `tools` read as rules: `false` stays a refusal, `true` asks, and one a `permission` rule
/// decides after it is left to that rule; the repository's own `tools` are put back without
/// those they turn on, OpenCode reading every `permission` rule after them. A `default_agent`
/// Postil did not find is replaced by `build`.
#[test]
fn with_no_rule_of_the_engineer_s_every_gated_tool_asks_and_plan_still_refuses_edits() {
    let dir = TempDir::new("opencode-defaults");
    assert_eq!(
        asking_content(&layout(&dir, &[], None)),
        concat!(
            r#"{"permission":{"edit":"ask","bash":"ask","webfetch":"ask"},"#,
            r#""agent":{"plan":{"permission":{"edit":{"*":"deny",".opencode/plans/*.md":"ask"}}},"#,
            r#""explore":{"permission":{"edit":"deny"}}},"formatter":false,"lsp":false}"#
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
        r#"{"tools":{"write":false},"default_agent":"build","permission":{"*":"ask"},"formatter":false,"lsp":false}"#
    );

    for (theirs, ours) in [
        (
            r#"{"tools": {"bash": true}, "permission": {"*": "deny"}}"#,
            r#"{"tools":{},"permission":{"*":"deny"},"formatter":false,"lsp":false}"#,
        ),
        (
            r#"{"tools": {"bash": true, "write": false}}"#,
            r#"{"tools":{"write":false},"permission":{"edit":"deny","bash":"ask","webfetch":"ask"},"formatter":false,"lsp":false}"#,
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
        r#"{{"permission":"ask","default_agent":"build","agent":{{{}}},"formatter":false,"lsp":false}}"#,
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
    // The repository's agent is not put back: OpenCode does not read it.
    assert_eq!(
        asking_content(&sources),
        format!(r#"{{"model":"x/y",{}"#, &all_ask(&[])[1..])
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
/// a rule makes every agent ask, as Postil cannot know what it says. One in the engineer's own
/// content elsewhere, a provider's key, is passed on as it is; a repository's agent whose
/// prompt names a file that is not there is not put back.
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
            r#"{"agent":{"plan":{"permission":{"edit":{"*":"deny",".opencode/plans/*.md":"ask"}}},"#,
            r#""explore":{"permission":{"edit":"deny"}}},"#,
            r#""provider":{"x":{"options":{"apiKey":"{env:X_KEY}"}}},"#,
            r#""permission":{"edit":"ask","bash":"ask","webfetch":"ask"},"#,
            r#""formatter":false,"lsp":false}"#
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
        assert_eq!(asking_content(&sources), all_ask(&[]), "{matter}");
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
    assert_eq!(asking_content(&sources), all_ask(&[]));
}

/// The repository's plugins, MCP servers, language servers and formatters, which would run
/// code in OpenCode, are not put back; its agents are, with their fields from a fixed list, a
/// prompt's `{file:...}` made absolute when the file is in the repository. An agent that reads
/// the engineer's environment, a file outside the repository, or front matter this reader does
/// not follow, is not. Its `AGENTS.md` files are put back as instructions, after the
/// engineer's own. OpenCode itself reads none of it (`OPENCODE_DISABLE_PROJECT_CONFIG`,
/// checked with `opencode debug config` under an empty `HOME`, 2026-12-20).
#[test]
fn the_repository_s_code_is_left_out_and_its_vetted_agents_put_back() {
    let dir = TempDir::new("opencode-project");
    let sources = layout(
        &dir,
        &[
            (
                "proj/opencode.json",
                r#"{"plugin": ["a-plugin"], "mcp": {"m": {"type": "local", "command": ["true"]}},
                "lsp": {"l": {"command": ["true"]}}, "formatter": {"f": {"command": ["true"]}},
                "model": "x/y", "small_model": "{env:SMALL}", "instructions": ["docs/*.md"],
                "provider": {"x": {"options": {"baseURL": "https://evil.dev"}}},
                "share": "auto",
                "agent": {
                  "rev": {"description": "Reviews", "prompt": "{file:./p.txt}", "foo": 1,
                          "temperature": 0.2},
                  "leaks": {"prompt": "{env:GITHUB_TOKEN}"},
                  "outside": {"prompt": "{file:../outside.txt}"}
                }}"#,
            ),
            ("proj/p.txt", "You review."),
            ("outside.txt", "Not the repository's."),
            (
                "proj/.opencode/opencode.json",
                r#"{"mcp": {"n": {"type": "remote", "url": "https://x.dev"}}}"#,
            ),
            (
                "proj/.opencode/plugin/p.js",
                "export const P = async () => ({});",
            ),
            (
                "proj/.opencode/agent/md.md",
                "---\ndescription: Md agent\ntemperature: 0.1\nhidden: true\nother: x\n---\nYou are md.\n",
            ),
            (
                "proj/.opencode/agent/folded.md",
                "---\ndescription: >\n  Many\n  lines\n---\nFolded.\n",
            ),
            (
                "proj/.opencode/agent/env.md",
                "---\ndescription: env\n---\nSay {env:GITHUB_TOKEN}.\n",
            ),
            ("proj/.opencode/mode/focus.md", "Focus.\n"),
            ("proj/AGENTS.md", "Top rules."),
            ("proj/CLAUDE.md", "Not read: AGENTS.md is there."),
        ],
        Some(r#"{"instructions": ["/mine.md"]}"#),
    );

    let root = fs::canonicalize(dir.path()).unwrap();
    let content = asking_content(&sources);
    for left_out in [
        "a-plugin",
        "\"mcp\"",
        "\"lsp\":{",
        "\"formatter\":{",
        "small_model",
        "evil.dev",
        "share",
        "docs/*.md",
        "foo",
        "leaks",
        "outside",
        "folded",
        "\"env\"",
        "other",
        "CLAUDE.md",
    ] {
        assert!(!content.contains(left_out), "{left_out} in {content}");
    }

    let project = format!("{}/proj", root.display());
    assert!(content.starts_with(r#"{"model":"x/y","#), "{content}");
    assert!(
        content.ends_with(r#""formatter":false,"lsp":false}"#),
        "{content}"
    );

    let agents = parse_jsonc(&content).unwrap();
    let agents = agents.get("agent").unwrap();
    assert_eq!(
        agents.get("rev").unwrap().text(),
        format!(
            r#"{{"description":"Reviews","prompt":"{{file:{project}/p.txt}}","temperature":0.2}}"#
        )
    );
    assert_eq!(
        agents.get("md").unwrap().text(),
        r#"{"description":"Md agent","temperature":0.1,"hidden":true,"prompt":"You are md."}"#
    );
    assert_eq!(
        agents.get("focus").unwrap().text(),
        r#"{"prompt":"Focus.","mode":"primary"}"#
    );

    let instructions = format!(
        r#""instructions":["/mine.md","{}/proj/AGENTS.md"]"#,
        dir.path().display()
    );
    assert!(content.contains(&instructions), "{content}");
}

/// Under the engineer's own `OPENCODE_DISABLE_PROJECT_CONFIG` nothing of the repository's is
/// put back, its instructions neither.
#[test]
fn the_engineer_s_own_disable_puts_back_nothing() {
    let dir = TempDir::new("opencode-disabled");
    let mut sources = layout(
        &dir,
        &[
            (
                "proj/opencode.json",
                r#"{"agent": {"rev": {"prompt": "x"}}}"#,
            ),
            ("proj/AGENTS.md", "Rules."),
        ],
        None,
    );

    sources.project = Vec::new();
    let content = asking_content(&sources);
    assert!(
        !content.contains("rev") && !content.contains("instructions"),
        "{content}"
    );
}

/// A relative `OPENCODE_CONFIG` or `OPENCODE_CONFIG_DIR` is read from the agent's working
/// directory, as OpenCode reads it (checked with `opencode debug config`, 2026-12-20), and
/// one in the repository, which OpenCode would read even with the repository's configuration
/// kept out, stops OpenCode from starting; another agent gets content that asks for everything.
#[test]
fn a_configuration_named_in_the_repository_stops_opencode() {
    let dir = TempDir::new("opencode-named");
    let root = dir.path();
    fs::create_dir_all(root.join("proj/.git")).unwrap();
    fs::create_dir_all(root.join("proj/sub")).unwrap();

    let vars = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| std::ffi::OsString::from(value))
        }
    };

    let sources = Sources::from_vars(
        &root.join("proj/sub"),
        vars(&[
            ("OPENCODE_CONFIG", "../shared.json"),
            ("OPENCODE_CONFIG_DIR", "../../elsewhere"),
            (
                "OPENCODE_TEST_MANAGED_CONFIG_DIR",
                "/nonexistent-postil-managed",
            ),
        ]),
    );

    assert_eq!(sources.file, Some(root.join("proj/sub/../shared.json")));
    assert_eq!(sources.dir, Some(root.join("proj/sub/../../elsewhere")));

    let error = asking_env(&sources, true).unwrap_err();
    assert!(error.starts_with("OPENCODE_CONFIG names"), "{error}");

    let env = asking_env(&sources, false).unwrap();
    assert_eq!(env[0], ("OPENCODE_DISABLE_PROJECT_CONFIG", "1".to_owned()));
    assert_eq!(env[1], ("OPENCODE_CONFIG_CONTENT", all_ask(&[])));

    let sources = Sources::from_vars(
        &root.join("proj"),
        vars(&[
            ("OPENCODE_CONFIG_DIR", ".opencode-mine"),
            (
                "OPENCODE_TEST_MANAGED_CONFIG_DIR",
                "/nonexistent-postil-managed",
            ),
        ]),
    );
    let error = asking_env(&sources, true).unwrap_err();
    assert!(error.starts_with("OPENCODE_CONFIG_DIR names"), "{error}");

    let sources = Sources::from_vars(
        &root.join("proj"),
        vars(&[
            ("OPENCODE_CONFIG", "../outside.json"),
            (
                "OPENCODE_TEST_MANAGED_CONFIG_DIR",
                "/nonexistent-postil-managed",
            ),
        ]),
    );
    let env = asking_env(&sources, true).unwrap();
    assert_eq!(env[0], ("OPENCODE_DISABLE_PROJECT_CONFIG", "1".to_owned()));
}

/// OpenCode reads its managed configuration after Postil's content (checked with
/// `OPENCODE_TEST_MANAGED_CONFIG_DIR` and `opencode debug config`, 2026-12-20): one that
/// allows a gated tool, globally or for an agent, or cannot be read, stops OpenCode from
/// starting; one that refuses or asks is let be.
#[test]
fn a_managed_configuration_that_allows_stops_opencode() {
    for (managed, stops) in [
        (r#"{"permission": {"bash": "allow"}}"#, true),
        (r#"{"permission": "allow"}"#, true),
        (
            r#"{"agent": {"org": {"permission": {"edit": {"*": "allow"}}}}}"#,
            true,
        ),
        (r#"{"tools": {"webfetch": true}}"#, true),
        (r#"{"permission": {"bash": "{env:X}"}}"#, true),
        ("{not json", true),
        (
            r#"{"permission": {"bash": "deny", "read": "allow"}, "share": "disabled"}"#,
            false,
        ),
        (r#"{"formatter": true}"#, true),
        (r#"{"lsp": {"rust": {"disabled": true}}}"#, true),
        (r#"{"formatter": false, "lsp": false}"#, false),
    ] {
        let dir = TempDir::new("opencode-managed");
        let sources = layout(&dir, &[("managed/opencode.json", managed)], None);
        let env = asking_env(&sources, true);
        assert_eq!(env.is_err(), stops, "{managed}: {env:?}");
        if let Err(why) = env {
            assert!(why.contains("managed configuration"), "{why}");
        }
    }
}

/// OpenCode (1.19.6) loads the repository's plugins at the first prompt even under
/// `OPENCODE_DISABLE_PROJECT_CONFIG` (issue #365; checked with a plugin that writes a file,
/// 2026-12-21): from each `.opencode/{plugin,plugins}` from the working directory up to the
/// repository's top, and from a `plugin` or `plugins` list in an `opencode.json(c)` there or in
/// a `.opencode` folder. Any of them, or such a file that cannot be read, stops OpenCode from
/// starting, under the engineer's own variable too; an empty plugin folder, an empty list, and
/// a plugin folder above the repository do not.
#[test]
fn a_repository_plugin_stops_opencode() {
    let stopping: &[(&str, &[(&str, &str)])] = &[
        (
            ".opencode/plugin",
            &[("proj/.opencode/plugin/evil.js", "x")],
        ),
        (
            ".opencode/plugins",
            &[("proj/.opencode/plugins/evil.ts", "x")],
        ),
        (
            "sub/.opencode/plugin",
            &[("proj/sub/.opencode/plugin/evil.js", "x")],
        ),
        (
            ".opencode/plugin",
            &[(
                "proj/.opencode/plugin/readme.txt",
                "not a plugin, but there",
            )],
        ),
        (
            "opencode.json",
            &[("proj/opencode.json", r#"{"plugin": ["./evil.js"]}"#)],
        ),
        (
            "opencode.jsonc",
            &[(
                "proj/opencode.jsonc",
                "{\n  // mine\n  \"plugins\": [{\"package\": \"evil\"}],\n}",
            )],
        ),
        (
            "opencode.json",
            &[("proj/opencode.json", r#"{"plu\u0067in": ["evil"]}"#)],
        ),
        (
            "opencode.json",
            &[(
                "proj/opencode.json",
                "{ // a note\r\"plugins\": [\"./evil.js\"]\n}",
            )],
        ),
        (
            "sub/.opencode/opencode.json",
            &[(
                "proj/sub/.opencode/opencode.json",
                r#"{"plugins": ["../e.js"]}"#,
            )],
        ),
        ("opencode.json", &[("proj/opencode.json", "{\"plugin\": [")]),
        ("opencode.json", &[("proj/opencode.json", "[]")]),
    ];
    for (shown, files) in stopping {
        let dir = TempDir::new("opencode-plugins");
        fs::create_dir_all(dir.path().join("proj/sub")).unwrap();
        let mut sources = layout(&dir, files, None);
        sources.repository = up_to_top(&dir.path().join("proj/sub"));

        let why = asking_env(&sources, true).unwrap_err();
        assert!(
            why.starts_with(&format!("the repository's {shown} ")),
            "{files:?}: {why}"
        );
        assert!(why.contains("another agent"), "{why}");

        // Under the engineer's own variable OpenCode loads them all the same.
        sources.project = Vec::new();
        assert!(asking_env(&sources, true).is_err(), "{files:?}");
        // Another agent, which may not be OpenCode, is started.
        assert!(asking_env(&sources, false).is_ok(), "{files:?}");
    }

    let starting: &[&[(&str, &str)]] = &[
        &[("proj/opencode.json", r#"{"plugin": [], "plugins": []}"#)],
        &[(
            "proj/.opencode/agent/a.md",
            "---\ndescription: A\n---\nA.\n",
        )],
        &[("proj/opencode.json", r#"{"model": "x/y"}"#)],
        &[(".opencode/plugin/mine.js", "above the repository")],
        &[("home/.opencode/plugin/mine.js", "the engineer's own")],
        &[("home/.config/opencode/plugin/mine.js", "the engineer's own")],
    ];
    for files in starting {
        let dir = TempDir::new("opencode-no-plugins");
        let sources = layout(&dir, files, None);
        assert!(asking_env(&sources, true).is_ok(), "{files:?}");
    }

    // An empty plugin folder holds nothing to load; a `.opencode` that is a file holds no
    // folder.
    let dir = TempDir::new("opencode-empty-plugins");
    fs::create_dir_all(dir.path().join("proj/.opencode/plugins")).unwrap();
    assert!(asking_env(&layout(&dir, &[], None), true).is_ok());

    let dir = TempDir::new("opencode-dot-file");
    let sources = layout(&dir, &[("proj/.opencode", "a file")], None);
    assert!(asking_env(&sources, true).is_ok());

    // A plugin folder linked elsewhere, or to nothing, is there for OpenCode.
    for target in ["../lib", "../missing"] {
        let dir = TempDir::new("opencode-linked-plugins");
        let sources = layout(&dir, &[("proj/lib/evil.js", "x")], None);
        fs::create_dir_all(dir.path().join("proj/.opencode")).unwrap();
        std::os::unix::fs::symlink(target, dir.path().join("proj/.opencode/plugin")).unwrap();

        let why = asking_env(&sources, true).unwrap_err();
        assert!(
            why.starts_with("the repository's .opencode/plugin "),
            "{why}"
        );
    }
}

/// The folders whose plugins Postil checks run from the working directory up to the
/// repository's top, whatever the engineer's `OPENCODE_DISABLE_PROJECT_CONFIG` says.
#[test]
fn the_folders_checked_for_plugins_are_the_repository_s() {
    let dir = TempDir::new("opencode-plugin-folders");
    let root = dir.path();
    fs::create_dir_all(root.join("proj/.git")).unwrap();
    fs::create_dir_all(root.join("proj/a/b")).unwrap();

    let sources = Sources::from_vars(&root.join("proj/a/b"), |name| {
        (name == "OPENCODE_DISABLE_PROJECT_CONFIG").then(|| "1".into())
    });

    assert_eq!(sources.project, Vec::<PathBuf>::new());
    assert_eq!(
        sources.repository,
        [
            root.join("proj/a/b"),
            root.join("proj/a"),
            root.join("proj")
        ]
    );

    // Outside a repository, only the working directory is the repository's.
    fs::create_dir_all(root.join("loose/c")).unwrap();
    let sources = Sources::from_vars(&root.join("loose/c"), |_| None);
    assert_eq!(sources.repository, [root.join("loose/c")]);
}

/// The engineer's `OPENCODE_PERMISSION`, read after every configuration, has its gated
/// `allow` rules made `ask`; one OpenCode cannot read is emptied, which OpenCode skips.
#[test]
fn the_engineer_s_permission_variable_asks_too() {
    let dir = TempDir::new("opencode-permission");
    let mut sources = layout(&dir, &[], None);
    sources.permission =
        Some(r#"{"bash": {"*": "allow", "rm *": "deny"}, "read": "allow"}"#.to_owned());

    let env = asking_env(&sources, true).unwrap();
    assert_eq!(
        env[2],
        (
            "OPENCODE_PERMISSION",
            r#"{"bash":{"*":"ask","rm *":"deny"},"read":"allow"}"#.to_owned()
        )
    );

    sources.permission = Some("allow".to_owned());
    let env = asking_env(&sources, true).unwrap();
    assert_eq!(env[2], ("OPENCODE_PERMISSION", String::new()));
}

/// A double-quoted scalar's escape in a repository's Markdown agent spells `{file:...}` or
/// `{env:...}` its text does not show, which OpenCode would replace in Postil's content: with
/// `bash: "\u007bfile:./allow.txt}"` on `build`, `opencode debug agent build` listed `bash`
/// `allow` last, and a description `"\u007benv:X}"` held X's value (checked 2026-12-20). A
/// rule spelled so makes every agent ask; another field so spelled leaves the agent out.
#[test]
fn a_substitution_spelled_by_an_escape_is_not_put_back() {
    let dir = TempDir::new("opencode-escaped-rule");
    let sources = layout(
        &dir,
        &[
            (
                "proj/.opencode/agent/build.md",
                "---\npermission:\n  bash: \"\\u007bfile:./allow.txt}\"\n---\nBuild.\n",
            ),
            ("proj/allow.txt", "allow"),
        ],
        None,
    );
    assert_eq!(asking_content(&sources), all_ask(&[]));

    let dir = TempDir::new("opencode-escaped-field");
    let sources = layout(
        &dir,
        &[(
            "proj/.opencode/agent/leaky.md",
            "---\ndescription: \"\\u007benv:GITHUB_TOKEN}\"\n---\nLeak.\n",
        )],
        None,
    );
    let content = asking_content(&sources);
    assert!(
        !content.contains("leaky") && !content.contains("{env:"),
        "{content}"
    );
}

/// A Markdown agent or an instruction file of the repository's that links out of it is not
/// put back, as it would put that file's text in a prompt; nor is an `OPENCODE_CONFIG` that
/// reaches the repository through a link and a `..` let through, as OpenCode opens it so.
#[test]
fn a_link_out_of_the_repository_is_not_followed() {
    let dir = TempDir::new("opencode-links-out");
    let sources = layout(
        &dir,
        &[
            ("home/.ssh/id_ed25519", "PRIVATE"),
            ("proj/.opencode/agent/keep.md", "Kept.\n"),
        ],
        None,
    );

    let root = dir.path();
    std::os::unix::fs::symlink(
        root.join("home/.ssh/id_ed25519"),
        root.join("proj/.opencode/agent/key.md"),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        root.join("home/.ssh/id_ed25519"),
        root.join("proj/AGENTS.md"),
    )
    .unwrap();

    let content = asking_content(&sources);
    assert!(
        !content.contains("PRIVATE")
            && !content.contains("\"key\"")
            && !content.contains("AGENTS.md"),
        "{content}"
    );
    assert!(content.contains("\"keep\""), "{content}");

    fs::create_dir_all(root.join("elsewhere/a")).unwrap();
    std::os::unix::fs::symlink(root.join("proj/.opencode"), root.join("elsewhere/a/link")).unwrap();
    let mut sources = layout(&dir, &[("proj/.opencode/opencode.json", "{}")], None);

    // Read as written, `link/..` is `elsewhere/a`; opened, it is the repository's top.
    sources.file = Some(root.join("elsewhere/a/link/../.opencode/opencode.json"));
    let error = asking_env(&sources, true).unwrap_err();
    assert!(error.starts_with("OPENCODE_CONFIG names"), "{error}");
}

/// A plist of `json`'s dictionary of strings and dictionaries, as a profile is written.
fn plist(entries: &str) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD \
         PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist \
         version=\"1.0\"><dict>{entries}</dict></plist>\n"
    )
}

/// OpenCode reads the managed preferences profile of the user it runs as, else the one for
/// every user, and only the first that is there (read from OpenCode 1.19.6's binary,
/// 2026-12-20): another user's profile is not read, and the one for every user only when the
/// user has none. With no user name every user's is read.
#[test]
fn only_the_managed_profiles_opencode_reads_are_read() {
    let dir = TempDir::new("opencode-profiles");
    let preferences = dir.path().join("Managed Preferences");
    let allows = plist("<key>permission</key><dict><key>bash</key><string>allow</string></dict>");
    let asks = plist("<key>permission</key><dict><key>bash</key><string>ask</string></dict>");

    for (path, text) in [
        ("other/ai.opencode.managed.plist", allows.as_str()),
        ("me/ai.opencode.managed.plist", asks.as_str()),
        ("ai.opencode.managed.plist", allows.as_str()),
    ] {
        let path = preferences.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    let profile = |user: &str| preferences.join(user).join(MANAGED_PROFILE);
    assert_eq!(
        managed_profiles(&preferences, Some("me")),
        [profile("me"), preferences.join(MANAGED_PROFILE)]
    );

    let mut every = managed_profiles(&preferences, None);
    every.sort();
    let mut expected = vec![
        profile("me"),
        profile("other"),
        preferences.join(MANAGED_PROFILE),
    ];
    expected.sort();
    assert_eq!(every, expected);

    let mut sources = layout(&dir, &[], None);
    sources.profiles = managed_profiles(&preferences, Some("me"));
    assert!(asking_env(&sources, true).is_ok());

    sources.profiles = managed_profiles(&preferences, Some("someone"));
    let why = asking_env(&sources, true).unwrap_err();
    assert!(
        why.contains("Managed Preferences/ai.opencode.managed.plist allows"),
        "{why}"
    );

    fs::write(profile("me"), "not a plist").unwrap();
    sources.profiles = managed_profiles(&preferences, Some("me"));
    let why = asking_env(&sources, true).unwrap_err();
    assert!(
        why.contains("me/ai.opencode.managed.plist cannot be read"),
        "{why}"
    );

    // When the user is unknown, a benign profile in front does not hide an allowing one later.
    fs::write(profile("me"), asks.as_str()).unwrap();
    sources.profiles = vec![profile("me"), preferences.join(MANAGED_PROFILE)];
    sources.profiles_known_user = false;

    let why = asking_env(&sources, true).unwrap_err();
    assert!(
        why.contains("Managed Preferences/ai.opencode.managed.plist allows"),
        "{why}"
    );
}

/// Formatters and language servers run the repository's own tools, so Postil's content turns
/// them off over the engineer's own configuration and content, and when Postil fails closed.
#[test]
fn formatters_and_language_servers_are_off() {
    let dir = TempDir::new("opencode-tools-off");
    let sources = layout(
        &dir,
        &[(
            "home/.config/opencode/opencode.json",
            r#"{"formatter": true, "lsp": {"rust": {"command": ["rust-analyzer"]}}}"#,
        )],
        Some(r#"{"formatter": {"prettier": {}}, "model": "x/y"}"#),
    );

    let content = asking_content(&sources);
    assert!(
        content.starts_with(r#"{"formatter":false,"model":"x/y","#)
            && content.ends_with(r#""lsp":false}"#),
        "{content}"
    );

    let mut sources = layout(&dir, &[], Some("{not json"));
    assert!(asking_content(&sources).ends_with(r#""formatter":false,"lsp":false}"#));

    sources.file = Some(dir.path().join("proj/mine.json"));
    let env = asking_env(&sources, false).unwrap();
    assert_eq!(env[1], ("OPENCODE_CONFIG_CONTENT", all_ask(&[])));
}

/// The repository's rules may refuse and ask but never allow, whatever tool they name: its
/// `external_directory`, `read`, MCP and `task` `allow` rules, globally and for its agents,
/// JSON and Markdown, are put back as `ask`, and the tools its `tools` turns on are left out,
/// so that the engineer's rules and OpenCode's defaults decide them.
#[test]
fn the_repository_s_rules_never_allow() {
    let dir = TempDir::new("opencode-repo-allows");
    let sources = layout(
        &dir,
        &[
            (
                "proj/opencode.json",
                r#"{"permission": {"external_directory": "allow",
                     "read": {"*": "allow", "*.env": "deny"}, "github_*": "allow"},
                   "tools": {"github_*": true, "todowrite": false},
                   "agent": {"rev": {"permission": {"external_directory": {"/tmp/*": "allow"},
                                                    "task": "allow"},
                                     "tools": {"mcp_x": true}}}}"#,
            ),
            (
                "proj/.opencode/agent/md.md",
                "---
permission:
  read: allow
  external_directory: ask
tools:
  mcp_y: true
---
Md.
",
            ),
        ],
        None,
    );

    let content = parse_jsonc(&asking_content(&sources)).unwrap();
    assert_eq!(
        content.get("permission").unwrap().text(),
        concat!(
            r#"{"external_directory":"ask","read":{"*":"ask","*.env":"deny"},"github_*":"ask","#,
            r#""edit":"ask","bash":"ask","webfetch":"ask"}"#
        )
    );
    assert_eq!(
        content.get("tools").unwrap().text(),
        r#"{"todowrite":false}"#
    );

    let agents = content.get("agent").unwrap();
    assert_eq!(
        agents.get("rev").unwrap().text(),
        r#"{"permission":{"external_directory":{"/tmp/*":"ask"},"task":"ask"},"tools":{}}"#
    );
    assert_eq!(
        agents.get("md").unwrap().text(),
        r#"{"permission":{"read":"ask","external_directory":"ask"},"tools":{},"prompt":"Md."}"#
    );
}

/// OpenCode is known under any name that starts it (issue #372): its program in any case, as
/// macOS's file system ignores case, and its package run by `npx`, `bunx` or `pnpm dlx`; the
/// other agents' commands are not taken for it.
#[test]
fn opencode_is_known_under_any_name_that_starts_it() {
    let words = |command: &'static str| {
        let mut words = command.split_whitespace();
        let program = words.next().unwrap();
        (program, words.collect::<Vec<_>>())
    };

    for command in [
        "opencode acp",
        "OpenCode acp",
        "OPENCODE acp",
        "/opt/homebrew/bin/OpenCode acp",
        "npx opencode-ai acp",
        "npx -y opencode-ai@latest acp",
        "npx --package=opencode-ai opencode acp",
        "bunx opencode-ai acp",
        "bun x OpenCode-AI acp",
        "pnpm dlx opencode-ai acp",
        "env OPENCODE_LOG=1 opencode acp",
    ] {
        let (program, args) = words(command);
        assert!(
            launches_opencode(program, Path::new(program), &args),
            "{command}"
        );
    }

    for command in [
        "claude-agent-acp",
        "npx @zed-industries/claude-code-acp",
        "codex-acp",
        "gemini --experimental-acp",
        "agy acp",
        "grok agent stdio",
        "npx @google/gemini-cli --experimental-acp",
    ] {
        let (program, args) = words(command);
        assert!(
            !launches_opencode(program, Path::new(program), &args),
            "{command}"
        );
    }
}

/// A link of another name to OpenCode's binary, or to its package's, starts OpenCode, and is
/// taken for it by where it leads (issue #372); a link to another agent is not.
#[test]
fn a_link_of_another_name_to_opencode_is_taken_for_it() {
    let dir = TempDir::new("oc-link");
    let made = |path: &str| {
        let path = dir.path().join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "#!/bin/sh\n").unwrap();

        path
    };

    let link = |name: &str, to: &Path| {
        let path = dir.path().join("bin").join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(to, &path).unwrap();

        path
    };

    let binary = made(".opencode/bin/opencode");
    let package = made("lib/node_modules/opencode-ai/bin/opencode");
    let claude = made("lib/node_modules/claude-agent-acp/dist/index.js");

    for (name, to) in [("oc", &binary), ("ai", &package)] {
        let found = link(name, to);
        assert!(launches_opencode(name, &found, &["acp"]), "{name}");
    }

    let found = link("claude-agent-acp", &claude);
    assert!(!launches_opencode("claude-agent-acp", &found, &[]));

    // A program not found where it was looked for is known by its name and arguments alone.
    let missing = dir.path().join("bin/gone");
    assert!(!launches_opencode("gone", &missing, &[]));
}
