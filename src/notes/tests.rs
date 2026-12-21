use super::*;

#[test]
fn a_note_in_a_pull_request_s_description_keeps_the_next_out_of_its_code() {
    assert_eq!(code_span("src/a.rs:3"), "`src/a.rs:3`");
    assert_eq!(code_span("a`b.rs"), "``a`b.rs``");
    assert_eq!(code_span("`a.rs"), "`` `a.rs ``");

    // Closed, or no fence: left as it is.
    let closed = "see\n```rust\nlet x;\n```\ndone";
    assert_eq!(closed_fences(closed), closed);
    assert_eq!(closed_fences("``inline`` only"), "``inline`` only");

    // Left open: closed with a fence as long, of the same kind.
    assert_eq!(closed_fences("```\nlet x;"), "```\nlet x;\n```");
    assert_eq!(closed_fences("~~~~\na\n~~~"), "~~~~\na\n~~~\n~~~~");

    // A fence of the other kind, or with words after it, does not close it.
    assert_eq!(closed_fences("```\n~~~\n``` no"), "```\n~~~\n``` no\n```");
}

#[test]
fn a_note_s_text_is_taken_up_to_its_limit() {
    assert!(check_body(&"x".repeat(MAX_BODY)).is_ok());
    assert!(check_body(&"x".repeat(MAX_BODY + 1)).is_err());
    assert!(check_body("").is_err());
}

#[test]
fn note_ids_read_only_n_and_a_positive_number() {
    let parse = |json: &str| serde_json::from_str::<NoteId>(json).ok();
    assert_eq!(parse("\"N1\""), Some(NoteId(1)));
    assert_eq!(parse("\"N42\""), Some(NoteId(42)));
    for bad in [
        "\"N0\"", "\"N01\"", "\"N\"", "\"N+1\"", "\"1\"", "\"n1\"", "\"N1x\"", "1",
    ] {
        assert_eq!(parse(bad), None, "{bad}");
    }

    assert_eq!(serde_json::to_string(&NoteId(7)).unwrap(), "\"N7\"");
}

#[test]
fn debug_output_names_notes_but_never_shows_their_text() {
    let lines = || Target::Lines {
        lines: LineRange { start: 1, end: 1 },
        snippet: "secret snippet".to_owned(),
    };
    let new = NewNote {
        path: "src/a.rs".to_owned(),
        target: lines(),
        body: "secret body".to_owned(),
    };

    let note = Note {
        id: NoteId(1),
        path: "src/a.rs".to_owned(),
        target: lines(),
        body: "secret body".to_owned(),
        anchor: Anchor::Found,
        state: NoteState::Sent {
            run: "R1".to_owned(),
        },
        intent: Intent::Ask,
        memory: None,
        context: None,
    };
    let review = Review {
        version: VERSION,
        next_id: 2,
        notes: vec![note],
    };

    let checked = CheckedNote {
        path: "src/a.rs".to_owned(),
        target: lines(),
        body: "secret body".to_owned(),
        read_cache: None,
    };
    let shown = format!("{checked:?}");
    assert!(
        shown.contains("src/a.rs") && shown.contains("start: 1"),
        "{shown}"
    );
    assert!(!shown.contains("secret"), "{shown}");

    for debug in [format!("{review:?}"), format!("{new:?}")] {
        assert!(debug.contains("src/a.rs"), "{debug}");
        assert!(!debug.contains("secret"), "{debug}");
    }

    assert!(format!("{review:?}").contains("NoteId(1)"));

    // The lines show, where the snippet is left out.
    for debug in [format!("{review:?}"), format!("{new:?}")] {
        assert!(debug.contains("Lines { lines: LineRange { start: 1, end: 1 }, .. }"));
    }
}

#[test]
fn a_prompt_quotes_a_note_only_on_a_whole_head_line_of_its_place() {
    let note = |path: &str, target| Note {
        id: NoteId(1),
        path: path.to_owned(),
        target,
        body: "Why?".to_owned(),
        anchor: Anchor::Found,
        state: NoteState::Open {},
        intent: Intent::Change,
        memory: None,
        context: None,
    };
    let lines = note(
        "src/a.rs",
        Target::Lines {
            lines: LineRange { start: 2, end: 3 },
            snippet: "b\nc".to_owned(),
        },
    );
    for (prompt, quoted) in [
        ("\n[N1] src/a.rs:2-3\n> b\n> c\nWhy?", true),
        ("\n[N1] src/a.rs:7\n> b\n> c\n", true),
        (
            "\n[N1] src/a.rs:7-9\n(These lines are no longer in the file; they were:)\n> b\n> c\n",
            true,
        ),
        // Not its snippet: another note that took its id, on the same file.
        ("\n[N1] src/a.rs:2-3\n> b", false),
        ("\n[N1] src/a.rs:2-3\n> b\n> d\n", false),
        ("\n[N1] src/a.rs:7\n", false),
        ("\n[N2] src/a.rs:2-3\n> b\n> c\n", false),
        ("\n[N1] src/a.rs:\n> b\n> c\n", false),
        ("\n[N1] src/a.rs:2-\n> b\n> c\n", false),
        ("\n[N1] src/a.rs:x\n> b\n> c\n", false),
        ("\n[N1] src/a.rs:2-x\n> b\n> c\n", false),
        ("\n[N1] src/a.rs.bak:2\n> b\n> c\n", false),
        ("[N1] src/a.rs:2\n", false),
    ] {
        assert_eq!(quoted_in(&lines, prompt), quoted, "{prompt:?}");
    }

    let file = note("b.rs", Target::Path(PathKind::File));
    let folder = note("src", Target::Path(PathKind::Folder));

    assert!(quoted_in(&file, "x\n[N1] b.rs (file)\n"));
    assert!(!quoted_in(&file, "x\n[N1] b.rs (file) more\n"));
    assert!(!quoted_in(&file, "x\n[N1] b.rs/ (folder)\n"));
    assert!(quoted_in(&folder, "x\n[N1] src/ (folder)"));
    assert!(!quoted_in(&folder, "x\n[N1] src (file)"));

    // The second head is the note's, though the first is not.
    assert!(quoted_in(
        &file,
        "\n[N1] c.rs (file)\n> x\n[N1] b.rs (file)\n"
    ));
}

#[test]
fn the_file_is_pretty_json_ending_in_a_newline_byte_for_byte() {
    let temp = crate::testing::TempDir::new("notes-bytes");
    // A folder not made yet, as the first save finds it.
    let dir = temp.path().join("postil");
    let file = dir.join("review.json");
    let lines = || Target::Lines {
        lines: LineRange { start: 2, end: 3 },
        snippet: "b\nc".to_owned(),
    };

    let note = |id, path: &str, target, state| Note {
        id: NoteId(id),
        path: path.to_owned(),
        target,
        body: "Why?".to_owned(),
        anchor: Anchor::Found,
        state,
        intent: Intent::Change,
        memory: None,
        context: None,
    };
    let ask = Note {
        intent: Intent::Ask,
        ..note(6, "b.rs", Target::Path(PathKind::File), NoteState::Open {})
    };
    let remembered = Note {
        memory: Some(MemoryId::parse("mem_01M8D25Z88AZRBGW9EGJMYKSW4").unwrap()),
        ..note(7, "b.rs", Target::Path(PathKind::File), NoteState::Open {})
    };
    let review = Review {
        version: VERSION,
        next_id: 9,
        notes: vec![
            note(1, "src/a.rs", lines(), NoteState::Open {}),
            note(
                2,
                "src/a.rs",
                lines(),
                NoteState::Sent {
                    run: "R1".to_owned(),
                },
            ),
            note(3, "src/a.rs", lines(), NoteState::Resolved { run: None }),
            note(4, "src", Target::Path(PathKind::Folder), NoteState::Open {}),
            note(5, "b.rs", Target::Path(PathKind::File), NoteState::Open {}),
            ask,
            remembered,
        ],
    };

    review.save(&file).unwrap();

    let open = "        \"kind\": \"open\"";
    let note_json = |id: u32, path: &str, target: &str, state: &str, intent: &str| {
        let memory = if id == 7 {
            ",\n      \"memory\": \"mem_01M8D25Z88AZRBGW9EGJMYKSW4\""
        } else {
            ""
        };
        let lines = if target == "lines" {
            "      \"lines\": {\n        \"start\": 2,\n        \"end\": 3\n      },\n      \
             \"snippet\": \"b\\nc\",\n"
        } else {
            ""
        };
        format!(
            "    {{\n      \"id\": \"N{id}\",\n      \"path\": \"{path}\",\n      \
             \"target\": \"{target}\",\n{lines}      \"body\": \"Why?\",\n      \
             \"anchor\": \"found\",\n      \"state\": {{\n{state}\n      }},\n      \
             \"intent\": \"{intent}\"{memory}\n    }}"
        )
    };
    let expected = format!(
        "{{\n  \"version\": 8,\n  \"nextId\": 9,\n  \"notes\": [\n{},\n{},\n{},\n{},\n{},\n{},\n{}\n  ]\n}}\n",
        note_json(1, "src/a.rs", "lines", open, "change"),
        note_json(
            2,
            "src/a.rs",
            "lines",
            "        \"kind\": \"sent\",\n        \"run\": \"R1\"",
            "change"
        ),
        note_json(
            3,
            "src/a.rs",
            "lines",
            "        \"kind\": \"resolved\"",
            "change"
        ),
        note_json(4, "src", "folder", open, "change"),
        note_json(5, "b.rs", "file", open, "change"),
        note_json(6, "b.rs", "file", open, "ask"),
        note_json(7, "b.rs", "file", open, "change"),
    );
    assert_eq!(fs::read_to_string(&file).unwrap(), expected);
    drop(fs::remove_dir_all(&dir));
}

#[test]
fn the_engineer_s_words_start_after_what_postil_adds_above_them() {
    let prompt = "Do these.\n\n[N1] a.rs:2\n> let a;\n\nRename it.\nAll of it.";
    assert_eq!(words_in(prompt, "N1"), Some("Rename it.\nAll of it."));
    for added in [
        "(These lines are no longer in the file; they were:)\n> let a;",
        "(This file is no longer in the repository.)",
        "",
    ] {
        let prompt = format!("Do these.\n\n[N1] a.rs:2\n{added}\nRename it.\nAll of it.");
        assert_eq!(words_in(&prompt, "N1"), Some("Rename it.\nAll of it."));
    }

    // Their own words may start as Postil's do.
    let own = "Do these.\n\n[N1] a.rs\n(This is odd.)\nRename it.";
    assert_eq!(words_in(own, "N1"), Some("(This is odd.)\nRename it."));

    let own = "Do these.\n\n[N1] a.rs\nIt is no longer in the repository.)\nSo?";
    assert_eq!(
        words_in(own, "N1"),
        Some("It is no longer in the repository.)\nSo?")
    );
    assert_eq!(words_in(prompt, "N2"), None);
}
