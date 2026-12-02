//! Source rules of `docs/ARCHITECTURE.md` §7 checked on the text of `crates/keepers-core/src`
//! (module 01, acceptance test 16; `docs/TESTING.md` §7):
//!
//! - Invariant 1, originals are read-only: write-capable file APIs appear only in the modules
//!   allowed to write (`cache/`, `journal/`, `export/`, `ingest/thumbs.rs`,
//!   `models/download.rs`, `gates/`, `style/`, the log writer `logging.rs` and the settings
//!   writer `settings.rs`); a SQLite `Connection::open` only in `cache/`.
//! - Invariant 4, deterministic: no `SystemTime::now`, `Instant::now` or `rand` outside
//!   `env.rs`.
//!
//! Comments, string and character literals are blanked before matching, and items under
//! `#[cfg(test)]` are left out: code compiled only for unit tests is not part of the product.

use std::fs;
use std::path::{Path, PathBuf};

use regex::Regex;

/// Directory modules allowed to write files; each may also be a single `<name>.rs`.
const WRITE_DIRS: &[&str] = &["cache", "journal", "export", "gates", "style"];
/// Single files allowed to write files.
const WRITE_FILES: &[&str] = &[
    "ingest/thumbs.rs",
    "models/download.rs",
    "logging.rs",
    "settings.rs",
];
/// The only file that may read the clock or randomness.
const CLOCK_FILE: &str = "env.rs";

#[derive(Debug, Clone, PartialEq, Eq)]
struct Violation {
    file: String,
    line: usize,
    rule: &'static str,
}

fn in_dir_module(rel: &str, dirs: &[&str]) -> bool {
    dirs.iter().any(|d| {
        rel.strip_prefix(d)
            .is_some_and(|rest| rest.starts_with('/'))
            || rel.strip_suffix(".rs") == Some(d)
    })
}

fn may_write(rel: &str) -> bool {
    in_dir_module(rel, WRITE_DIRS) || WRITE_FILES.contains(&rel)
}

fn may_open_sqlite(rel: &str) -> bool {
    in_dir_module(rel, &["cache"])
}

fn is_ident(c: char) -> bool {
    c.is_alphanumeric() || c == '_'
}

/// Blanks comments (line, nested block, doc), string literals (plain, byte, raw) and character
/// literals with spaces, keeping newlines so line numbers stay right. Lifetimes are code.
fn strip(source: &str) -> String {
    let chars: Vec<char> = source.chars().collect();
    let mut out = String::with_capacity(source.len());
    let blank = |out: &mut String, c: char| out.push(if c == '\n' { '\n' } else { ' ' });
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        let next = chars.get(i + 1).copied();
        let prev_ident = i > 0 && is_ident(chars[i - 1]);
        if c == '/' && next == Some('/') {
            while i < chars.len() && chars[i] != '\n' {
                blank(&mut out, chars[i]);
                i += 1;
            }
            continue;
        }
        if c == '/' && next == Some('*') {
            let mut depth = 0;
            while i < chars.len() {
                if chars[i] == '/' && chars.get(i + 1) == Some(&'*') {
                    depth += 1;
                    out.push_str("  ");
                    i += 2;
                } else if chars[i] == '*' && chars.get(i + 1) == Some(&'/') {
                    depth -= 1;
                    out.push_str("  ");
                    i += 2;
                    if depth == 0 {
                        break;
                    }
                } else {
                    blank(&mut out, chars[i]);
                    i += 1;
                }
            }
            continue;
        }
        // Raw strings: r"…", r#"…"#, br#"…"#.
        let raw_start = if !prev_ident && c == 'r' {
            Some(i + 1)
        } else if !prev_ident && c == 'b' && next == Some('r') {
            Some(i + 2)
        } else {
            None
        };
        if let Some(mut j) = raw_start {
            let mut hashes = 0;
            while chars.get(j) == Some(&'#') {
                hashes += 1;
                j += 1;
            }
            if chars.get(j) == Some(&'"') {
                let mut k = j + 1;
                loop {
                    if k >= chars.len() {
                        break;
                    }
                    if chars[k] == '"' && (0..hashes).all(|h| chars.get(k + 1 + h) == Some(&'#')) {
                        k += 1 + hashes;
                        break;
                    }
                    k += 1;
                }
                for &ch in &chars[i..k.min(chars.len())] {
                    blank(&mut out, ch);
                }
                i = k;
                continue;
            }
        }
        if c == '"' {
            blank(&mut out, c);
            i += 1;
            while i < chars.len() {
                let ch = chars[i];
                blank(&mut out, ch);
                i += 1;
                if ch == '\\' {
                    if i < chars.len() {
                        blank(&mut out, chars[i]);
                        i += 1;
                    }
                } else if ch == '"' {
                    break;
                }
            }
            continue;
        }
        if c == '\'' {
            // A character literal is '\…' or one character followed by a quote; anything else
            // is a lifetime or a label.
            let end = if next == Some('\\') {
                // An escape is at least two characters ('\n', '\'', '\\', '\u{..}').
                (i + 3..chars.len()).find(|&k| chars[k] == '\'')
            } else if chars.get(i + 2) == Some(&'\'') {
                Some(i + 2)
            } else {
                None
            };
            if let Some(end) = end {
                for &ch in &chars[i..=end] {
                    blank(&mut out, ch);
                }
                i = end + 1;
                continue;
            }
        }
        out.push(c);
        i += 1;
    }
    out
}

/// Blanks every item under `#[cfg(test)]` (a braced item up to its closing brace, or a
/// declaration up to its semicolon) in stripped code; returns the names of `mod name;`
/// declarations it removed, whose files are test-only too.
fn without_test_items(code: &str) -> (String, Vec<String>) {
    let attribute = Regex::new(r"#\s*\[\s*cfg\s*\(\s*test\s*\)\s*\]").unwrap();
    let module_decl = Regex::new(r"\bmod\s+([A-Za-z_][A-Za-z0-9_]*)\s*;").unwrap();
    let mut bytes: Vec<u8> = code.as_bytes().to_vec();
    let mut test_modules = Vec::new();
    for found in attribute.find_iter(code) {
        let start = found.start();
        let rest = &code[found.end()..];
        let open = rest.find('{');
        let semi = rest.find(';');
        let declaration = match (open, semi) {
            (Some(o), Some(s)) => (s < o).then_some(s),
            (None, Some(s)) => Some(s),
            _ => None,
        };
        let end = match (declaration, open) {
            (Some(s), _) => {
                if let Some(m) = module_decl.captures(&rest[..=s]) {
                    test_modules.push(m[1].to_string());
                }
                found.end() + s + 1
            }
            (None, Some(o)) => {
                let mut depth = 0usize;
                let mut close = code.len();
                for (k, ch) in code[found.end() + o..].char_indices() {
                    match ch {
                        '{' => depth += 1,
                        '}' => {
                            depth -= 1;
                            if depth == 0 {
                                close = found.end() + o + k + 1;
                                break;
                            }
                        }
                        _ => {}
                    }
                }
                close
            }
            (None, None) => code.len(),
        };
        for b in &mut bytes[start..end] {
            if *b != b'\n' {
                *b = b' ';
            }
        }
    }
    (
        String::from_utf8(bytes).expect("only ASCII bytes were replaced"),
        test_modules,
    )
}

struct Rules {
    write_api: Vec<Regex>,
    open_options: Regex,
    open_options_mode: Regex,
    fs_import: Regex,
    fs_import_names: Regex,
    sqlite_open: Regex,
    clock: Vec<Regex>,
}

impl Rules {
    fn new() -> Self {
        let r = |p: &str| Regex::new(p).unwrap();
        Rules {
            write_api: vec![
                r(r"\bFile\s*::\s*create(_new)?\b"),
                r(
                    r"\bfs\s*::\s*(write|copy|rename|remove_file|remove_dir_all|remove_dir|create_dir_all|create_dir|hard_link)\b",
                ),
                r(r"\bset_permissions\b"),
            ],
            open_options: r(r"\bOpenOptions\b"),
            open_options_mode: r(
                r"\.\s*(write|append|create|create_new|truncate)\s*\(\s*([^)]*?)\s*\)",
            ),
            fs_import: r(r"\buse\s+std\s*::\s*fs\s*::\s*(\{[^}]*\}|\*|[A-Za-z_]+)"),
            fs_import_names: r(
                r"\b(write|copy|rename|remove_file|remove_dir_all|remove_dir|create_dir_all|create_dir|hard_link|set_permissions)\b|\*",
            ),
            sqlite_open: r(r"\bConnection\s*::\s*open(_with_flags)?\b"),
            clock: vec![
                r(r"\b(SystemTime|Instant)\s*::\s*now\b"),
                r(r"\brand\s*::"),
                r(r"\buse\s+rand\b"),
                r(r"\b(getrandom|thread_rng)\b"),
            ],
        }
    }
}

const WRITE_RULE: &str = "write-capable file API outside the modules allowed to write";
const OPEN_OPTIONS_RULE: &str = "OpenOptions in write mode outside the modules allowed to write";
const IMPORT_RULE: &str = "imports a write-capable std::fs function outside the allowed modules";
const SQLITE_RULE: &str = "SQLite Connection::open outside cache/";
const CLOCK_RULE: &str = "clock or randomness outside env.rs";

fn line_of(code: &str, offset: usize) -> usize {
    code[..offset].matches('\n').count() + 1
}

/// The violations in one file; `rel` is its path under `src/`, with `/`.
fn check_file(rel: &str, source: &str, rules: &Rules) -> Vec<Violation> {
    let (code, _) = without_test_items(&strip(source));
    let mut out: Vec<Violation> = Vec::new();
    let mut push = |offset: usize, rule: &'static str| {
        let v = Violation {
            file: rel.to_string(),
            line: line_of(&code, offset),
            rule,
        };
        if !out.contains(&v) {
            out.push(v);
        }
    };
    if !may_write(rel) {
        for re in &rules.write_api {
            for m in re.find_iter(&code) {
                push(m.start(), WRITE_RULE);
            }
        }
        if rules.open_options.is_match(&code) {
            for c in rules.open_options_mode.captures_iter(&code) {
                if &c[2] != "false" {
                    push(c.get(0).unwrap().start(), OPEN_OPTIONS_RULE);
                }
            }
        }
        for c in rules.fs_import.captures_iter(&code) {
            if rules.fs_import_names.is_match(&c[1]) {
                push(c.get(0).unwrap().start(), IMPORT_RULE);
            }
        }
    }
    if !may_open_sqlite(rel) {
        for m in rules.sqlite_open.find_iter(&code) {
            push(m.start(), SQLITE_RULE);
        }
    }
    if rel != CLOCK_FILE {
        for re in &rules.clock {
            for m in re.find_iter(&code) {
                push(m.start(), CLOCK_RULE);
            }
        }
    }
    out
}

/// Every `.rs` file under `src`, as (path relative to `src` with `/`, full path), sorted.
fn rust_files(src: &Path) -> Vec<(String, PathBuf)> {
    let mut out = Vec::new();
    let mut pending = vec![src.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let rel = path
                    .strip_prefix(src)
                    .unwrap()
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect::<Vec<_>>()
                    .join("/");
                out.push((rel, path));
            }
        }
    }
    out.sort();
    out
}

/// Where the files of a module's children live: `a/b.rs` → `a/b/`, `a/mod.rs` → `a/`.
fn child_dir(rel: &str) -> String {
    if rel == "lib.rs" || rel == "main.rs" {
        String::new()
    } else if let Some(dir) = rel.strip_suffix("mod.rs") {
        dir.to_string()
    } else {
        format!("{}/", rel.trim_end_matches(".rs"))
    }
}

/// Checks every file of a source tree; returns the number of files and the violations.
fn check_tree(src: &Path) -> (usize, Vec<Violation>) {
    let rules = Rules::new();
    let files = rust_files(src);
    let mut test_only: Vec<String> = Vec::new();
    for (rel, path) in &files {
        let (_, modules) = without_test_items(&strip(&fs::read_to_string(path).unwrap()));
        for name in modules {
            test_only.push(format!("{}{name}.rs", child_dir(rel)));
            test_only.push(format!("{}{name}/", child_dir(rel)));
        }
    }
    let mut violations = Vec::new();
    for (rel, path) in &files {
        let skipped = test_only
            .iter()
            .any(|t| rel == t || (t.ends_with('/') && rel.starts_with(t.as_str())));
        if !skipped {
            violations.extend(check_file(rel, &fs::read_to_string(path).unwrap(), &rules));
        }
    }
    (files.len(), violations)
}

fn report(violations: &[Violation]) -> String {
    violations
        .iter()
        .map(|v| format!("src/{}:{}: {}", v.file, v.line, v.rule))
        .collect::<Vec<_>>()
        .join("\n")
}

fn core_src() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")
}

/// Acceptance 16: in `crates/keepers-core/src`, write-capable file APIs appear only in the
/// modules allowed to write, SQLite connections are opened only in `cache/`, and the clock and
/// randomness are read only in `env.rs`.
#[test]
fn acceptance_16_core_source_follows_the_rules() {
    let (count, violations) = check_tree(&core_src());
    let files: Vec<String> = rust_files(&core_src()).into_iter().map(|f| f.0).collect();
    assert!(
        count >= 3 && files.iter().any(|f| f == "lib.rs") && files.iter().any(|f| f == "env.rs"),
        "the walk found the source tree: {files:?}"
    );
    assert!(violations.is_empty(), "{}", report(&violations));
}

fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

const PLANTED: &str = "\npub fn planted_for_the_rule_check() {\n    let _ = std::fs::File::create(\"planted.txt\");\n}\n";

/// Acceptance 16: the check fails on a `File::create` planted in an `ingest/` file of a
/// temporary copy of the source; nothing is ever written into the repository.
#[test]
fn acceptance_16_a_planted_file_create_in_ingest_is_caught() {
    let tmp = tempfile::tempdir().unwrap();
    let copy = tmp.path().join("src");
    copy_tree(&core_src(), &copy);
    let ingest = copy.join("ingest");
    fs::create_dir_all(&ingest).unwrap();
    let target = ["scan.rs", "mod.rs"]
        .iter()
        .map(|name| ingest.join(name))
        .find(|p| p.is_file())
        .unwrap_or_else(|| ingest.join("planted.rs"));
    let rel = format!("ingest/{}", target.file_name().unwrap().to_string_lossy());
    let mut text = fs::read_to_string(&target).unwrap_or_default();
    text.push_str(PLANTED);
    fs::write(&target, text).unwrap();

    let (_, violations) = check_tree(&copy);
    assert!(
        violations
            .iter()
            .any(|v| v.file == rel && v.rule == WRITE_RULE),
        "the planted File::create in {rel} was not caught: {}",
        report(&violations)
    );
    for (_, path) in rust_files(&core_src()) {
        let source = fs::read_to_string(&path).unwrap();
        assert!(
            !source.contains("planted_for_the_rule_check"),
            "{}",
            path.display()
        );
    }
}

fn rules_hit(rel: &str, source: &str) -> Vec<&'static str> {
    check_file(rel, source, &Rules::new())
        .into_iter()
        .map(|v| v.rule)
        .collect()
}

/// The checker flags each forbidden call where it is forbidden, and only there.
#[test]
fn checker_flags_each_rule_where_it_applies() {
    let flagged = [
        (
            "ingest/scan.rs",
            "fn f(p: &Path) { File::create(p); }",
            WRITE_RULE,
        ),
        (
            "ingest/scan.rs",
            "fn f(p: &Path) { std::fs::File::create_new(p); }",
            WRITE_RULE,
        ),
        (
            "ingest/scan.rs",
            "fn f(p: &Path) { fs::write(p, b\"x\"); }",
            WRITE_RULE,
        ),
        (
            "ingest/tiff.rs",
            "fn f(a: &Path, b: &Path) { std::fs::rename(a, b); }",
            WRITE_RULE,
        ),
        (
            "paths.rs",
            "fn f(p: &Path) { fs::create_dir_all(p); }",
            WRITE_RULE,
        ),
        (
            "ingest/scan.rs",
            "fn f(p: &Path) { fs::remove_file(p); }",
            WRITE_RULE,
        ),
        (
            "ingest/scan.rs",
            "fn f(p: &Path) { fs::copy(p, p); }",
            WRITE_RULE,
        ),
        (
            "ingest/scan.rs",
            "fn f(p: &Path) { fs::hard_link(p, p); }",
            WRITE_RULE,
        ),
        (
            "ingest/scan.rs",
            "fn f(f: &File, p: Permissions) { f.set_permissions(p); }",
            WRITE_RULE,
        ),
        (
            "env.rs",
            "fn f(p: &Path) { OpenOptions::new()\n    .append(true)\n    .open(p); }",
            OPEN_OPTIONS_RULE,
        ),
        ("env.rs", "use std::fs::{read, write};", IMPORT_RULE),
        (
            "journal/append.rs",
            "fn f(p: &Path) { Connection::open(p); }",
            SQLITE_RULE,
        ),
        (
            "ingest/thumbs.rs",
            "fn f(p: &Path) { rusqlite::Connection::open(p); }",
            SQLITE_RULE,
        ),
        (
            "ingest/scan.rs",
            "fn f() { let t = SystemTime::now(); }",
            CLOCK_RULE,
        ),
        (
            "cache/mod.rs",
            "fn f() { let t = std::time::Instant::now(); }",
            CLOCK_RULE,
        ),
        (
            "ingest/scan.rs",
            "fn f() -> u8 { rand::random() }",
            CLOCK_RULE,
        ),
        // A quote character literal does not start a string.
        (
            "ingest/scan.rs",
            "fn f(p: &Path) { let q = '\"'; File::create(p); }",
            WRITE_RULE,
        ),
        // Lifetimes are code.
        (
            "ingest/scan.rs",
            "fn f<'a>(p: &'a Path) { fs::remove_dir_all(p); }",
            WRITE_RULE,
        ),
    ];
    for (rel, source, rule) in flagged {
        assert!(
            rules_hit(rel, source).contains(&rule),
            "{rel}: {source:?} should break {rule:?}"
        );
    }

    let allowed = [
        (
            "cache/mod.rs",
            "fn f(p: &Path) { File::create(p); Connection::open(p); }",
        ),
        ("cache.rs", "fn f(p: &Path) { fs::create_dir_all(p); }"),
        (
            "journal/append.rs",
            "fn f(p: &Path) { OpenOptions::new().append(true).create(true).open(p); }",
        ),
        (
            "export/copy.rs",
            "fn f(a: &Path, b: &Path) { fs::copy(a, b); fs::rename(a, b); }",
        ),
        (
            "ingest/thumbs.rs",
            "fn f(a: &Path, b: &Path) { fs::write(a, b\"x\"); fs::rename(a, b); }",
        ),
        ("models/download.rs", "fn f(p: &Path) { File::create(p); }"),
        (
            "logging.rs",
            "fn f(p: &Path) { OpenOptions::new().append(true).open(p); }",
        ),
        ("settings.rs", "fn f(p: &Path) { fs::write(p, b\"{}\"); }"),
        ("gates/mod.rs", "fn f(p: &Path) { fs::write(p, b\"x\"); }"),
        ("style/fit.rs", "fn f(p: &Path) { fs::write(p, b\"x\"); }"),
        ("env.rs", "fn f() { let t = SystemTime::now(); }"),
        (
            "env.rs",
            "fn f(p: &Path) { File::open(p); OpenOptions::new().read(true).write(false).open(p); }",
        ),
        (
            "ingest/scan.rs",
            "// File::create would write an original; fs::write too\nfn f() {}",
        ),
        (
            "ingest/scan.rs",
            "/* nested /* File::create */ fs::write */ fn f() {}",
        ),
        (
            "ingest/scan.rs",
            "fn f() -> &'static str { \"File::create and fs::write\" }",
        ),
        (
            "ingest/scan.rs",
            "fn f() -> &'static str { r#\"File::create(\"x\")\"# }",
        ),
        (
            "ingest/scan.rs",
            "/// Never calls `SystemTime::now` or `File::create`.\nfn f() {}",
        ),
        (
            "ingest/scan.rs",
            "fn f() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn t() { std::fs::write(\"x\", b\"y\").unwrap(); let _ = std::time::Instant::now(); }\n}\n",
        ),
        (
            "ingest/scan.rs",
            "fn f() { let c = Connection::open_in_memory(); }",
        ),
    ];
    for (rel, source) in allowed {
        let hits = rules_hit(rel, source);
        assert!(hits.is_empty(), "{rel}: {source:?} was flagged: {hits:?}");
    }
}

/// Lines are counted through blanked comments and strings, so reports point at the right line.
#[test]
fn checker_reports_the_right_line() {
    let source = "/* one\ntwo */\nconst S: &str = \"a\nb\";\nfn f(p: &Path) { File::create(p); }\n";
    let found = check_file("ingest/scan.rs", source, &Rules::new());
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].line, 5);
}

/// A `#[cfg(test)] mod name;` declaration makes that module's file test-only.
#[test]
fn test_only_module_files_are_left_out() {
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("src");
    fs::create_dir_all(src.join("ingest").join("scan")).unwrap();
    fs::write(src.join("lib.rs"), "pub mod ingest;\n").unwrap();
    fs::write(src.join("ingest").join("mod.rs"), "pub mod scan;\n").unwrap();
    fs::write(
        src.join("ingest").join("scan.rs"),
        "pub fn f() {}\n#[cfg(test)]\nmod fixtures;\n",
    )
    .unwrap();
    fs::write(
        src.join("ingest").join("scan").join("fixtures.rs"),
        "pub fn write(p: &std::path::Path) { std::fs::write(p, b\"x\").unwrap(); }\n",
    )
    .unwrap();
    let (count, violations) = check_tree(&src);
    assert_eq!(count, 4);
    assert!(violations.is_empty(), "{}", report(&violations));

    fs::write(
        src.join("ingest").join("scan.rs"),
        "pub fn f() {}\nmod fixtures;\n",
    )
    .unwrap();
    let (_, violations) = check_tree(&src);
    assert_eq!(violations.len(), 1, "{}", report(&violations));
    assert_eq!(violations[0].file, "ingest/scan/fixtures.rs");
}
