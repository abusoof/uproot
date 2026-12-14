//! Turns product, publisher and folder names into comparable keys.

/// Names too common to identify one program.
const GENERIC: &[&str] = &[
    "app",
    "apps",
    "application",
    "applications",
    "audio",
    "bin",
    "browser",
    "cache",
    "chat",
    "client",
    "cloud",
    "common",
    "commonfiles",
    "config",
    "core",
    "data",
    "default",
    "desktop",
    "documents",
    "downloads",
    "driver",
    "drivers",
    "editor",
    "engine",
    "files",
    "fonts",
    "game",
    "games",
    "google",
    "helper",
    "host",
    "icon",
    "install",
    "installer",
    "java",
    "launcher",
    "lib",
    "local",
    "logs",
    "mail",
    "main",
    "manager",
    "media",
    "microsoft",
    "music",
    "net",
    "office",
    "packages",
    "player",
    "plugins",
    "product",
    "program",
    "programs",
    "resources",
    "remote",
    "runtime",
    "sdk",
    "security",
    "server",
    "service",
    "services",
    "settings",
    "setup",
    "shared",
    "software",
    "start",
    "studio",
    "support",
    "system",
    "temp",
    "tmp",
    "tool",
    "tools",
    "unins",
    "uninst",
    "uninstall",
    "uninstaller",
    "update",
    "updater",
    "user",
    "users",
    "utilities",
    "video",
    "viewer",
    "vpn",
    "web",
    "win",
    "windows",
];

const CORPORATE: &[&str] = &[
    "ab",
    "ag",
    "bv",
    "co",
    "company",
    "corp",
    "corporation",
    "gmbh",
    "inc",
    "incorporated",
    "labs",
    "limited",
    "llc",
    "ltd",
    "oy",
    "project",
    "pty",
    "sa",
    "sas",
    "software",
    "srl",
    "sro",
    "systems",
    "team",
    "technologies",
    "technology",
    "the",
];

pub fn is_generic(key: &str) -> bool {
    GENERIC.contains(&key) || key.chars().all(|c| c.is_ascii_digit())
}

/// Lower-case words, with bracketed remarks such as `(x64)` left out.
/// `+` and `#` are kept, so that Notepad++ is not mistaken for Notepad.
fn tokens(text: &str) -> Vec<String> {
    let mut depth = 0usize;
    let mut out = vec![String::new()];
    for c in text.chars() {
        match c {
            '(' | '[' | '{' => {
                depth += 1;
                out.push(String::new());
            }
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ if depth > 0 => {}
            _ if c.is_alphanumeric() || c == '+' || c == '#' => {
                out.last_mut().unwrap().extend(c.to_lowercase())
            }
            // An apostrophe does not split a word: "Sid Meier's".
            '\'' | '’' => {}
            _ => out.push(String::new()),
        }
    }
    out.retain(|t| !t.is_empty());
    out
}

fn is_noise(token: &str) -> bool {
    const WORDS: &[&str] = &[
        "version", "ver", "v", "x64", "x86", "64bit", "32bit", "bit", "win64", "win32", "amd64",
        "arm64", "edition", "release",
    ];
    if WORDS.contains(&token) {
        return true;
    }
    let digits = token.strip_prefix('v').unwrap_or(token);
    digits.starts_with(|c: char| c.is_ascii_digit())
        && digits
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, 'a' | 'b' | 'r' | 'c'))
}

fn strip_trailing_noise(mut words: Vec<String>) -> Vec<String> {
    while words.len() > 1 && is_noise(words.last().unwrap()) {
        words.pop();
    }
    words
}

/// `"Foo Bar 2.1 (x64)"` and `"foo-bar"` both become `"foobar"`.
pub fn normalize(text: &str) -> String {
    strip_trailing_noise(tokens(text)).concat()
}

fn publisher_tokens(publisher: &str) -> Vec<String> {
    let all = tokens(publisher);
    let kept: Vec<String> = all
        .iter()
        .filter(|t| !CORPORATE.contains(&t.as_str()))
        .cloned()
        .collect();
    if kept.is_empty() {
        all
    } else {
        kept
    }
}

/// Keys under which a publisher may name its own folder.
pub fn publisher_aliases(publisher: &str) -> Vec<String> {
    let words = publisher_tokens(publisher);
    let mut out = Vec::new();
    push_alias(&mut out, words.concat());
    push_alias(&mut out, tokens(publisher).concat());
    if let Some(first) = words.first() {
        if first.chars().count() >= 4 {
            push_alias(&mut out, first.clone());
        }
    }
    out
}

/// Like [`publisher_aliases`], but with names that are too common to identify a
/// program. To recognise a folder as somebody's, "Google" is good enough.
pub fn publisher_folder_names(publisher: &str) -> Vec<String> {
    let words = publisher_tokens(publisher);
    let mut out = vec![words.concat(), tokens(publisher).concat()];
    out.extend(words.into_iter().next());
    out.retain(|name| !name.is_empty());
    out
}

/// Keys that a product name stands for, with and without its publisher.
pub fn product_aliases(name: &str, publisher: &str) -> Vec<String> {
    let mut out = Vec::new();
    push_alias(&mut out, normalize(name));
    let words = strip_trailing_noise(tokens(name));
    if let Some(first) = publisher_tokens(publisher).first() {
        if words.len() > 1 && &words[0] == first {
            push_alias(&mut out, words[1..].concat());
        }
    }
    out
}

pub fn push_alias(out: &mut Vec<String>, key: String) {
    if key.chars().count() >= 3 && !is_generic(&key) && !out.contains(&key) {
        out.push(key);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removes_versions_and_architecture() {
        assert_eq!(normalize("Mozilla Firefox (x64 en-US)"), "mozillafirefox");
        assert_eq!(normalize("7-Zip 24.08 (x64)"), "7zip");
        assert_eq!(normalize("Inkscape version 1.3.2"), "inkscape");
        assert_eq!(normalize("foo-bar"), normalize("Foo Bar 2.1 (64-bit)"));
    }

    #[test]
    fn keeps_meaningful_symbols_and_scripts() {
        assert_eq!(normalize("Notepad++ (64-bit x64)"), "notepad++");
        assert_ne!(normalize("Notepad++"), normalize("Notepad"));
        assert_eq!(normalize("برنامج تجربة 2.0"), "برنامجتجربة");
    }

    #[test]
    fn a_name_made_of_numbers_survives() {
        assert_eq!(normalize("2048"), "2048");
    }

    #[test]
    fn generic_names_are_not_aliases() {
        assert!(product_aliases("Microsoft Update", "Microsoft Corporation")
            .iter()
            .all(|a| a != "update"));
        assert!(publisher_aliases("Microsoft Corporation")
            .iter()
            .all(|a| a != "microsoft"));
    }

    #[test]
    fn publisher_prefix_is_optional() {
        let a = product_aliases("Mozilla Firefox (x64 en-US)", "Mozilla");
        assert_eq!(a, vec!["mozillafirefox", "firefox"]);
        assert!(publisher_aliases("VideoLAN").contains(&"videolan".to_string()));
        assert!(publisher_aliases("Acme Software, Inc.").contains(&"acme".to_string()));
        assert!(publisher_aliases("Google LLC")
            .iter()
            .all(|a| a != "google"));
        assert!(publisher_folder_names("Google LLC").contains(&"google".to_string()));
    }
}
