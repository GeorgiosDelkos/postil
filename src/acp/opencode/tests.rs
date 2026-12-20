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

/// A configuration file, an agent's front matter or the engineer's own content that cannot
/// be read leaves their rules unknown: every agent, those of their Markdown files included,
/// asks for every tool, and `build` is used.
#[test]
fn a_configuration_that_cannot_be_read_makes_every_agent_ask_for_everything() {
    let all_ask = |extra: &str| {
        format!(
            concat!(
                r#"{{"permission":"ask","default_agent":"build","agent":{{"build":{{"permission":"ask"}},"#,
                r#""general":{{"permission":"ask"}},"plan":{{"permission":"ask"}},"explore":{{"permission":"ask"}}{}}}}}"#
            ),
            extra
        )
    };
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
    assert_eq!(
        asking_content(&sources),
        all_ask(r#","team/mine":{"permission":"ask"}"#)
    );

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
        format!(
            r#"{{"model":"x/y",{}"#,
            &all_ask(r#","odd":{"permission":"ask"}"#)[1..]
        )
    );

    let dir = TempDir::new("opencode-broken-content");
    assert_eq!(
        asking_content(&layout(&dir, &[], Some("not json"))),
        all_ask("")
    );
}
