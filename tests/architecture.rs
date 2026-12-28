//! The structure of the source tree, checked by reading it.
//!
//! The rules are in `docs/PLAN.md` section 3.3. Each rule is a function from source
//! text to a list of violations, and each is tried on text that breaks it, so that a rule that has
//! stopped finding anything is noticed.

use std::fs;
use std::path::{Path, PathBuf};

/// Every layer, with the layers it may use. `error` may be used by all, and a layer may of course
/// use itself.
const LAYERS: &[(&str, &[&str])] = &[
    ("error", &[]),
    ("sdr", &[]),
    ("store", &[]),
    ("dsp", &[]),
    ("phy", &["dsp"]),
    ("lower_mac", &["phy", "dsp"]),
    ("mac", &["lower_mac", "phy", "dsp"]),
    ("decode", &["mac", "lower_mac", "phy", "dsp"]),
    ("voice", &["lower_mac", "phy", "dsp"]),
    ("audio", &["voice", "dsp"]),
    (
        "app",
        &[
            "sdr",
            "store",
            "dsp",
            "phy",
            "lower_mac",
            "mac",
            "decode",
            "voice",
            "audio",
        ],
    ),
    ("ui", &["app"]),
];

// ---------------------------------------------------------------------------
// Just enough of a lexer to ignore comments and to keep strings apart
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum Token {
    Word(String),
    Text(String),
    Sign(char),
}

/// The tokens of Rust source, each with its line. Comments, doc comments included, are dropped.
fn tokens(source: &str) -> Vec<(usize, Token)> {
    let chars: Vec<char> = source.chars().collect();
    let at = |i: usize| chars.get(i).copied().unwrap_or('\0');
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut found = Vec::new();
    let (mut i, mut line) = (0, 1);
    while i < chars.len() {
        let start = i;
        let token = match at(i) {
            '/' if at(i + 1) == '/' => {
                while i < chars.len() && at(i) != '\n' {
                    i += 1;
                }
                None
            }
            '/' if at(i + 1) == '*' => {
                let mut depth = 0;
                loop {
                    match (at(i), at(i + 1)) {
                        ('/', '*') => (depth, i) = (depth + 1, i + 2),
                        ('*', '/') => (depth, i) = (depth - 1, i + 2),
                        _ => i += 1,
                    }
                    if depth == 0 || i >= chars.len() {
                        break None;
                    }
                }
            }
            '"' => {
                i += 1;
                while i < chars.len() && at(i) != '"' {
                    i += if at(i) == '\\' { 2 } else { 1 };
                }
                i += 1;
                let end = i.min(chars.len()).saturating_sub(1).max(start + 1);
                Some(Token::Text(chars[start + 1..end].iter().collect()))
            }
            // 'x' and '\n' are characters; 'a without a closing quote is a lifetime.
            '\'' if at(i + 1) == '\\' => {
                i += 3;
                while i < chars.len() && at(i) != '\'' {
                    i += 1;
                }
                i += 1;
                None
            }
            '\'' if at(i + 2) == '\'' => {
                i += 3;
                None
            }
            c if is_word(c) => {
                while is_word(at(i)) {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                let hashes = (i..).take_while(|&j| at(j) == '#').count();
                if matches!(word.as_str(), "r" | "br" | "cr") && at(i + hashes) == '"' {
                    let body = i + hashes + 1;
                    let closes = |j: usize| at(j) == '"' && (1..=hashes).all(|h| at(j + h) == '#');
                    let end = (body..chars.len())
                        .find(|&j| closes(j))
                        .unwrap_or(chars.len());
                    i = (end + hashes + 1).min(chars.len());
                    Some(Token::Text(chars[body..end].iter().collect()))
                } else if word == "r" && hashes == 1 {
                    // A raw identifier: the name follows as a word of its own.
                    i += 1;
                    None
                } else {
                    Some(Token::Word(word))
                }
            }
            c => {
                i += 1;
                (!c.is_whitespace()).then_some(Token::Sign(c))
            }
        };
        i = i.min(chars.len());
        found.extend(token.map(|token| (line, token)));
        line += chars[start..i].iter().filter(|&&c| c == '\n').count();
    }
    found
}

fn word(tokens: &[(usize, Token)], at: usize) -> Option<&str> {
    match tokens.get(at) {
        Some((_, Token::Word(word))) => Some(word),
        _ => None,
    }
}

/// Whether the tokens at `at` are exactly these signs and words, written as one string each.
fn follows(tokens: &[(usize, Token)], at: usize, expected: &[&str]) -> bool {
    expected
        .iter()
        .enumerate()
        .all(|(offset, &want)| match tokens.get(at + offset) {
            Some((_, Token::Word(word))) => word == want,
            Some((_, Token::Sign(sign))) => want.len() == 1 && want.starts_with(*sign),
            _ => false,
        })
}

/// Where the bracket opened at `open` closes.
fn closing(tokens: &[(usize, Token)], open: usize) -> usize {
    let mut depth = 0;
    for (at, (_, token)) in tokens.iter().enumerate().skip(open) {
        match token {
            Token::Sign('(' | '[' | '{') => depth += 1,
            Token::Sign(')' | ']' | '}') => {
                depth -= 1;
                if depth == 0 {
                    return at;
                }
            }
            _ => {}
        }
    }
    tokens.len()
}

// ---------------------------------------------------------------------------
// The rules. A path is relative to the repository, with forward slashes
// ---------------------------------------------------------------------------

/// Tests live in `tests/`. A ported module may load its private ones from `tests/unit/`.
fn tests_in_source(path: &str, source: &str) -> Vec<String> {
    if !path.starts_with("src/") {
        return Vec::new();
    }
    let tokens = tokens(source);
    let mut wrong = Vec::new();
    for at in 0..tokens.len() {
        let line = tokens[at].0;
        if follows(&tokens, at, &["#", "[", "test", "]"]) {
            wrong.push(format!("{path}:{line}: a test under src/"));
        }
        if matches!(word(&tokens, at), Some("cfg" | "cfg_attr"))
            && let Some((_, Token::Sign('('))) = tokens.get(at + 1)
            && (at..closing(&tokens, at + 1)).any(|i| word(&tokens, i) == Some("test"))
        {
            // Exactly #[cfg(test)] #[path = "…/tests/unit/…"], from two tokens back.
            let loads_unit_tests = at >= 2
                && follows(&tokens, at - 2, &["#", "[", "cfg", "(", "test", ")", "]"])
                && follows(&tokens, at + 5, &["#", "[", "path", "="])
                && matches!(tokens.get(at + 9), Some((_, Token::Text(file)))
                    if file.trim_start_matches("../").starts_with("tests/unit/"));
            if !loads_unit_tests {
                wrong.push(format!(
                    "{path}:{line}: cfg(test) that does not load tests/unit/"
                ));
            }
        }
    }
    wrong
}

/// The layer a file belongs to, and how many modules deep it is below the crate root.
fn place(path: &str) -> Option<(&str, usize)> {
    let inside = path.strip_prefix("src/")?.strip_suffix(".rs")?;
    let mut parts: Vec<&str> = inside.split('/').collect();
    if parts.last() == Some(&"mod") {
        parts.pop();
    }
    let layer = *parts.first()?;
    LAYERS
        .iter()
        .any(|(name, _)| *name == layer)
        .then_some((layer, parts.len()))
}

/// A layer uses only the layers below it. Links in comments do not count.
fn layers(path: &str, source: &str) -> Vec<String> {
    let Some((layer, depth)) = place(path) else {
        return Vec::new();
    };
    let allowed = LAYERS
        .iter()
        .find(|(name, _)| *name == layer)
        .expect("a known layer")
        .1;
    let tokens = tokens(source);
    let mut wrong = Vec::new();
    let mut judge = |at: usize| {
        if let Some(used) = word(&tokens, at)
            && LAYERS.iter().any(|(name, _)| *name == used)
            && used != layer
            && used != "error"
            && !allowed.contains(&used)
        {
            wrong.push(format!("{path}:{}: {layer} uses {used}", tokens[at].0));
        }
    };
    for at in 0..tokens.len() {
        // The end of a prefix that leads to the crate root: `crate::`, or enough of `super::`.
        let root = if follows(&tokens, at, &["crate", ":", ":"]) {
            Some(at + 3)
        } else if word(&tokens, at) == Some("super")
            && !(at >= 3 && follows(&tokens, at - 3, &["super", ":", ":"]))
        {
            let supers = (0..)
                .take_while(|n| follows(&tokens, at + 3 * n, &["super", ":", ":"]))
                .count();
            (supers >= depth).then_some(at + 3 * supers)
        } else {
            None
        };
        let Some(root) = root else { continue };
        if !matches!(tokens.get(root), Some((_, Token::Sign('{')))) {
            judge(root);
            continue;
        }
        // use crate::{a::b, c}: the first word of each member.
        let end = closing(&tokens, root);
        let mut member = root + 1;
        while member < end {
            judge(member);
            while member < end && !matches!(tokens[member].1, Token::Sign(',')) {
                member = match tokens[member].1 {
                    Token::Sign('{') => closing(&tokens, member) + 1,
                    _ => member + 1,
                };
            }
            member += 1;
        }
    }
    wrong
}

/// Only the interface knows what it is drawn with.
fn toolkit(path: &str, source: &str) -> Vec<String> {
    // What pages show and what keys do is decided without the toolkit, so that it can be tested alone.
    let is_plain = path.starts_with("src/ui/model/") || path == "src/ui/nav.rs";
    let may = path.starts_with("src/ui/") && !is_plain;
    if may || matches!(path, "src/build.rs" | "src/main.rs") {
        return Vec::new();
    }
    tokens(source)
        .iter()
        .filter_map(|(line, token)| match token {
            Token::Word(name) if name == "slint" || name == "flipctl_app" => {
                Some(format!("{path}:{line}: {name} outside the drawing layer"))
            }
            _ => None,
        })
        .collect()
}

/// Rust code is in `src/`, `tests/` or `tools/`.
fn location(path: &str) -> Option<String> {
    let known = ["src/", "tests/", "tools/"]
        .iter()
        .any(|dir| path.starts_with(dir));
    (path.ends_with(".rs") && !known)
        .then(|| format!("{path}: code outside src/, tests/ and tools/"))
}

// ---------------------------------------------------------------------------
// The tree
// ---------------------------------------------------------------------------

/// Every Rust file of the repository, as a relative path and its contents.
fn rust_files() -> Vec<(String, String)> {
    fn walk(root: &Path, dir: &Path, found: &mut Vec<(String, String)>) {
        let mut entries: Vec<PathBuf> = fs::read_dir(dir)
            .expect("read a directory")
            .map(|entry| entry.expect("entry").path())
            .collect();
        entries.sort();
        for path in entries {
            let name = path
                .file_name()
                .expect("a name")
                .to_string_lossy()
                .into_owned();
            if path.is_dir() {
                if !name.starts_with('.')
                    && !matches!(name.as_str(), "target" | "captures" | "runtime")
                {
                    walk(root, &path, found);
                }
            } else if name.ends_with(".rs") {
                let relative = path.strip_prefix(root).expect("inside the repository");
                let relative = relative.to_string_lossy().replace('\\', "/");
                found.push((relative, fs::read_to_string(&path).expect("read a file")));
            }
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut found = Vec::new();
    walk(root, root, &mut found);
    assert!(
        found.iter().any(|(path, _)| path == "src/lib.rs"),
        "the walk found no source"
    );
    found
}

fn check_tree(rule: impl Fn(&str, &str) -> Vec<String>) {
    let wrong: Vec<String> = rust_files()
        .iter()
        .flat_map(|(path, source)| rule(path, source))
        .collect();
    assert!(wrong.is_empty(), "\n{}", wrong.join("\n"));
}

#[test]
fn source_holds_no_tests() {
    check_tree(tests_in_source);
}

#[test]
fn layers_use_only_what_is_below_them() {
    check_tree(layers);
}

#[test]
fn only_the_interface_mentions_its_toolkit() {
    check_tree(toolkit);
}

#[test]
fn code_is_where_it_belongs() {
    check_tree(|path, _| location(path).into_iter().collect());
}

#[test]
fn every_module_is_a_known_layer() {
    let lib = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lib.rs"));
    let tokens = tokens(&lib.expect("read src/lib.rs"));
    let mut modules: Vec<&str> = (1..tokens.len())
        .filter(|&at| word(&tokens, at - 1) == Some("mod"))
        .filter_map(|at| word(&tokens, at))
        .collect();
    modules.sort_unstable();
    let mut known: Vec<&str> = LAYERS.iter().map(|(name, _)| *name).collect();
    known.sort_unstable();
    assert_eq!(modules, known);
}

// ---------------------------------------------------------------------------
// The rules find what they are for
// ---------------------------------------------------------------------------

#[test]
fn a_test_under_src_is_found() {
    let count = |source| tests_in_source("src/dsp/fft.rs", source).len();
    assert_eq!(count("#[test]\nfn works() {}"), 1);
    assert_eq!(count("#[cfg(test)]\nmod tests { }"), 1);
    assert_eq!(
        count("#[cfg(all(test, unix))]\n#[path = \"../../tests/unit/a.rs\"] mod tests;"),
        1
    );
    assert_eq!(
        count("#[cfg(test)]\n#[path = \"../../elsewhere/a.rs\"]\nmod tests;"),
        1
    );
    assert_eq!(count("#[cfg_attr(test, derive(Debug))] struct A;"), 1);

    assert_eq!(
        count("#[cfg(test)]\n#[path = \"../../tests/unit/dsp/fft/tests.rs\"]\nmod tests;"),
        0
    );
    assert_eq!(count("// #[test]\n#[cfg(feature = \"test\")] fn a() {}"), 0);
    assert!(tests_in_source("tests/a.rs", "#[test] fn a() {}").is_empty());
}

#[test]
fn a_layer_reaching_up_is_found() {
    let count = |source| layers("src/dsp/fft.rs", source).len();
    assert_eq!(count("use crate::phy::sync;"), 1);
    assert_eq!(count("use crate::{error::Result, phy::{a, b}, app};"), 2);
    assert_eq!(count("use super::super::mac;"), 1);
    assert_eq!(count("fn a() { crate::voice::play(); }"), 1);
    assert_eq!(count("let a = '\"'; use crate::phy; let b = '\"';"), 1);
    assert_eq!(layers("src/dsp/mod.rs", "use super::phy;").len(), 1);
    assert_eq!(
        layers("src/ui/pages.rs", "use crate::decode::Cell;").len(),
        1
    );
    assert_eq!(layers("src/error.rs", "use crate::dsp::Fft;").len(), 1);

    assert_eq!(
        count("use crate::error::Result; use super::window; use crate::dsp::fir;"),
        0
    );
    assert_eq!(
        count("//! See [`phy`](crate::phy)\n/* crate::mac */ /// [crate::app]\n"),
        0
    );
    assert_eq!(
        count("let a = \"crate::phy\"; let b = r#\"use \"crate::mac\"\"#;"),
        0
    );
    assert!(layers("src/phy/sync.rs", "use crate::dsp::Fft;").is_empty());
    assert!(layers("src/main.rs", "use crate::phy;").is_empty());
}

#[test]
fn the_toolkit_elsewhere_is_found() {
    assert_eq!(toolkit("src/app/mod.rs", "use slint::Image;").len(), 1);
    assert_eq!(
        toolkit("tests/ui.rs", "flipctl_app::render::panel();").len(),
        1
    );
    assert_eq!(
        toolkit("src/ui/model/live.rs", "use slint::Image;").len(),
        1
    );
    assert_eq!(toolkit("src/ui/nav.rs", "flipctl_app::leave();").len(), 1);
    assert!(toolkit("src/ui/pages.rs", "use slint::Image;").is_empty());
    assert!(toolkit("src/app/mod.rs", "// slint\nlet a = \"slint\";").is_empty());
}

#[test]
fn code_elsewhere_is_found() {
    assert!(location("build.rs").is_some());
    assert!(location("examples/a.rs").is_some());
    assert!(location("tools/iqgen/src/main.rs").is_none());
    assert!(location("docs/PLAN.md").is_none());
}

#[test]
fn violations_name_the_line() {
    let source = "//! One\n/* two\nthree */\nlet a = \"four\nfive\";\nuse crate::phy;\n";
    assert_eq!(
        layers("src/dsp/fft.rs", source),
        ["src/dsp/fft.rs:6: dsp uses phy"]
    );
}
