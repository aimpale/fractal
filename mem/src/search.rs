//! Small, deterministic lexical search support.
//!
//! FTS5/unicode61 is the index. It does not solve Russian morphology or RU/EN
//! synonyms by itself. The smallest sufficient addition here is:
//!   * a normalized search projection (lowercase, ё→е, punctuation removed);
//!   * conservative prefix stems for query tokens (память/памяти → памят*);
//!   * a fixed, visible RU/EN synonym table for a small set of product terms.
//! A query outside that table may miss; that is a declared limit, not a claim of
//! semantic search. User text never becomes SQL, and only alphanumeric tokens are
//! admitted into the MATCH expression.

const MAX_TOKENS: usize = 48;
const MAX_TOKEN_CHARS: usize = 64;

const STOPWORDS: &[&str] = &[
    "и", "в", "во", "на", "с", "со", "по", "для", "не", "что", "это", "как", "из",
    "к", "ко", "о", "об", "от", "до", "при", "за", "без", "или", "а", "но", "же",
    "ли", "бы", "у", "я", "ты", "он", "она", "мы", "вы", "они", "мне", "меня",
    "его", "её", "их", "этот", "эта", "эти", "там", "тут", "так", "the", "a",
    "an", "of", "to", "in", "on", "for", "and", "or", "is", "are", "be", "with",
    "by", "as", "at", "from", "this", "that", "it", "we", "you", "i", "me", "my",
    "our", "your", "do", "does", "did", "can", "could", "should", "would",
];

/// Visible bilingual/synonym additions. Kept deliberately small; a missing pair is
/// an honest lexical miss, not silently treated as a match.
const SYNONYMS: &[(&str, &[&str])] = &[
    ("память", &["memory", "memories", "remember"]),
    ("memory", &["память", "памяти", "запомнить"]),
    ("запомнить", &["remember", "memory", "память"]),
    ("remember", &["запомнить", "память", "memory"]),
    ("забыть", &["forget", "forgotten", "удалить"]),
    ("forget", &["забыть", "забыто", "удалить"]),
    ("ошибка", &["error", "failure", "failed", "fail", "сбой"]),
    ("error", &["ошибка", "ошибки", "сбой", "failure", "failed", "fail"]),
    ("сбой", &["failure", "failed", "fail", "error", "ошибка"]),
    ("failure", &["failed", "fail", "сбой", "ошибка", "error"]),
    ("тест", &["test", "tests", "проверка"]),
    ("test", &["тест", "тесты", "проверка"]),
    ("проверка", &["test", "check", "тест"]),
    ("сборка", &["build", "compile", "компиляция"]),
    ("build", &["сборка", "собрать", "compile"]),
    ("файл", &["file", "path", "файлы"]),
    ("file", &["файл", "файлы", "path"]),
    ("путь", &["path", "файл", "directory"]),
    ("path", &["путь", "файл", "directory"]),
    ("проект", &["project", "repository", "репозиторий"]),
    ("project", &["проект", "проекта", "repository"]),
    ("сессия", &["session", "сеанс"]),
    ("session", &["сессия", "сеанс"]),
    ("база", &["database", "db", "sqlite", "бд"]),
    ("database", &["база", "бд", "sqlite", "db"]),
    ("поиск", &["search", "recall", "найти"]),
    ("search", &["поиск", "recall", "find"]),
    ("исправление", &["fix", "correct", "исправить"]),
    ("fix", &["исправление", "исправить", "correct"]),
    ("конфигурация", &["config", "configuration", "настройка"]),
    ("config", &["конфигурация", "настройка", "configuration"]),
    ("право", &["permission", "access", "доступ"]),
    ("permission", &["право", "доступ", "access"]),
    ("снимок", &["snapshot", "backup", "копия"]),
    ("snapshot", &["снимок", "backup", "копия"]),
    ("секрет", &["secret", "credential", "пароль"]),
    ("secret", &["секрет", "пароль", "credential"]),
    ("пользователь", &["user", "человек"]),
    ("user", &["пользователь", "человек"]),
    ("задача", &["task", "job", "работа"]),
    ("task", &["задача", "job", "работа"]),
    ("результат", &["result", "outcome", "итог"]),
    ("result", &["результат", "outcome", "итог"]),
    ("версия", &["version", "release"]),
    ("version", &["версия", "release"]),
    ("окно", &["window", "ui"]),
    ("window", &["окно", "ui"]),
    ("установка", &["install", "setup", "installation"]),
    ("install", &["установка", "setup", "installation"]),
    ("воркер", &["worker", "job"]),
    ("worker", &["воркер", "job"]),
];

pub fn normalize_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last_space = true;
    for ch in text.chars().take(MAX_INPUT_CHARS_FOR_INDEX) {
        let c = match ch {
            'ё' | 'Ё' => 'е',
            _ => ch.to_lowercase().next().unwrap_or(ch),
        };
        if c.is_alphanumeric() {
            out.push(c);
            last_space = false;
        } else if !last_space {
            out.push(' ');
            last_space = true;
        }
    }
    out.trim().to_string()
}

const MAX_INPUT_CHARS_FOR_INDEX: usize = 12_000;

pub fn tokens(text: &str) -> Vec<String> {
    let normalized = normalize_text(text);
    let mut out = Vec::new();
    for token in normalized.split_whitespace().take(MAX_TOKENS) {
        let token: String = token.chars().take(MAX_TOKEN_CHARS).collect();
        if token.len() >= 2 && !STOPWORDS.contains(&token.as_str()) {
            out.push(token);
        }
    }
    out
}

fn strip_suffixes(mut t: String) -> String {
    // Only used to create a prefix, so over-stripping is less harmful than for
    // display. Keep at least three characters.
    let suffixes_ru = [
        "иями", "ями", "ами", "ого", "ему", "ыми", "ими", "ая", "яя", "ое", "ее",
        "ые", "ие", "ой", "ый", "ий", "ам", "ям", "ах", "ях", "ов", "ев", "ью",
        "ия", "ии", "а", "я", "ы", "и", "у", "ю", "е", "о", "ь", "й",
    ];
    let suffixes_en = ["ing", "ies", "ied", "ed", "es", "s"];
    let len = t.chars().count();
    if len >= 4 {
        for s in suffixes_ru {
            if t.ends_with(s) {
                let keep: String = t.chars().take(len - s.chars().count()).collect();
                if keep.chars().count() >= 3 {
                    t = keep;
                    break;
                }
            }
        }
    }
    let len = t.chars().count();
    if len >= 5 {
        for s in suffixes_en {
            if t.ends_with(s) {
                let keep: String = t.chars().take(len - s.chars().count()).collect();
                if keep.chars().count() >= 3 {
                    t = keep;
                    break;
                }
            }
        }
    }
    t
}

pub fn stem(token: &str) -> String {
    strip_suffixes(normalize_text(token).replace(' ', ""))
}

fn synonyms_for(token: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (key, values) in SYNONYMS {
        let key_norm = normalize_text(key);
        if token == key_norm || stem(token) == stem(&key_norm) {
            for v in *values {
                out.push(normalize_text(v).replace(' ', ""));
            }
        }
    }
    out
}

/// Build the FTS5 MATCH expression. Returns None when nothing sufficiently
/// specific remains (an empty memory must not force an artifact or a paid step).
pub fn build_match_query(text: &str) -> Option<String> {
    let mut terms: Vec<String> = Vec::new();
    for token in tokens(text) {
        let stemmed = stem(&token);
        if stemmed.chars().count() < 2 {
            continue;
        }
        push_term(&mut terms, &stemmed);
        for syn in synonyms_for(&token) {
            let s = stem(&syn);
            if s.chars().count() >= 2 {
                push_term(&mut terms, &s);
            }
        }
        if terms.len() >= 24 {
            break;
        }
    }
    terms.dedup();
    if terms.is_empty() {
        None
    } else {
        let mut q = String::new();
        for (i, t) in terms.iter().enumerate() {
            if i > 0 {
                q.push_str(" OR ");
            }
            q.push('"');
            for c in t.chars() {
                if c == '"' {
                    continue;
                }
                q.push(c);
            }
            q.push_str("\"*");
        }
        Some(q)
    }
}

fn push_term(terms: &mut Vec<String>, term: &str) {
    if !terms.iter().any(|t| t == term) {
        terms.push(term.to_string());
    }
}

/// Text indexed for lexical retrieval. The canonical title/body remain untouched.
pub fn search_projection(title: &str, body: &str, tags: &str, conditions: &str) -> String {
    let mut s = String::new();
    for part in [title, body, tags, conditions] {
        let n = normalize_text(part);
        if n.is_empty() {
            continue;
        }
        if !s.is_empty() {
            s.push(' ');
        }
        s.push_str(&n);
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalization_handles_yo_and_punctuation() {
        assert_eq!(normalize_text("Память: Ёлка, SQLite!"), "память елка sqlite");
    }

    #[test]
    fn russian_prefix_stem_matches_forms() {
        let q = build_match_query("памяти").unwrap();
        assert!(q.contains("\"памят\"*"), "{q}");
    }

    #[test]
    fn bilingual_query_expands() {
        let q = build_match_query("ошибка теста").unwrap();
        assert!(q.contains("\"ошибк\"*"), "{q}");
        assert!(q.contains("\"error\"*") || q.contains("\"error\"*"), "{q}");
        assert!(q.contains("\"test\"*"), "{q}");
    }

    #[test]
    fn stopword_only_query_is_empty() {
        assert!(build_match_query("и в на the").is_none());
    }

    #[test]
    fn injection_characters_are_not_sql_or_fts_syntax() {
        let q = build_match_query("x\" OR 1=1; DROP TABLE memories; --").unwrap();
        assert!(!q.contains("DROP"));
        assert!(!q.contains("1=1"));
        assert!(!q.contains(';'));
    }
}
