//! Checks comment preservation and repair validity for LNT005.

mod common;

use common::*;
use rift::lexer::lex_with_comments;
use rift::store::Workspace;

fn check(src: &str) -> Workspace {
    build(&[
        ("lib.rift", "module lib\n"),
        ("other.rift", "module other\n"),
        ("t.rift", src),
    ])
}

fn comments(src: &str) -> Vec<String> {
    lex_with_comments(src)
        .1
        .into_iter()
        .map(|span| src[span.start as usize..span.end as usize].to_owned())
        .collect()
}

fn verify(src: &str, count: usize) {
    let ws = check(src);
    assert!(ws.errors().is_empty(), "source: {src:?}\n{:?}", ws.errors());
    let found = diags_of(&ws);
    assert_eq!(found.len(), count, "source: {src:?}\n{found:?}");
    assert!(found.iter().all(|d| d.code == "LNT005"));
    let original_comments = comments(src);

    // Check each repair against the source used to produce its positions.
    for diag in &found {
        let mut files = vec![("t.rift".to_owned(), src.to_owned())];
        apply(&mut files, &diag.repairs[0]);
        let fixed = check(&files[0].1);
        assert!(
            fixed.errors().is_empty(),
            "source: {src:?}\n{:?}",
            fixed.errors()
        );
        assert_eq!(comments(&files[0].1), original_comments, "source: {src:?}");
        let remaining = diags_of(&fixed);
        assert_eq!(remaining.len(), count - 1, "source: {src:?}\n{remaining:?}");
        assert!(
            remaining
                .iter()
                .all(|d| d.code == "LNT005" && d.message != diag.message)
        );
    }

    // Refresh positions after each repair, as required by rift_fix.
    let mut files = vec![("t.rift".to_owned(), src.to_owned())];
    for left in (1..=count).rev() {
        let current = diags_of(&check(&files[0].1));
        assert_eq!(current.len(), left, "source: {src:?}");
        apply(&mut files, &current[0].repairs[0]);
    }
    assert_eq!(comments(&files[0].1), original_comments, "source: {src:?}");
    let remaining = diags_of(&check(&files[0].1));
    assert!(
        remaining.is_empty(),
        "source: {src:?}\nfixed: {:?}\n{remaining:?}",
        files[0].1
    );
}

#[test]
fn comment_placements_and_line_endings() {
    for before in ["", "// before\n", "// before α\n// second\n"] {
        for between in [
            " ",
            "\n",
            "// between\n",
            " \t// between α\n\t",
            "\n// first\n// second\n  ",
        ] {
            for after in ["", "// adjacent", " // trailing α", "\n// after"] {
                for ending in ["\n", "\r\n"] {
                    for tail in ["", "\n", "\n\nfunction f() -> I64\n{\n return 2\n}\n"] {
                        let src = format!("module t\n{before}import{between}lib{after}{tail}")
                            .replace('\n', ending);
                        verify(&src, 1);
                    }
                }
            }
        }
    }
}

#[test]
fn several_imports_with_comments() {
    for first in [
        "import lib",
        "import // first α\n lib",
        "import\n// first\n lib",
    ] {
        for gap in [" ", "\n", "// after first\n", "\n// before second\n"] {
            for second in [
                "import other",
                "import// second β\n other",
                "import\n// second\n other",
            ] {
                for ending in ["\n", "\r\n"] {
                    for tail in [
                        "",
                        " // final",
                        "\n// final\n",
                        "\nfunction f() -> I64\n{\n return 2\n}\n",
                    ] {
                        let src = format!("module t\n// before\n{first}{gap}{second}{tail}")
                            .replace('\n', ending);
                        verify(&src, 2);
                    }
                }
            }
        }
    }
}
