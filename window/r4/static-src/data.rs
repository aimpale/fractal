//! Honest demo data. Provider/model names and "/" catalogs are illustrative
//! samples (catalog selections taken from public CLI sources, see README),
//! not a live list from installed CLIs.

pub struct Provider {
    pub id: &'static str,
    pub label: &'static str,
    pub harness: &'static str,
    pub detail: &'static str,
    pub models: &'static [&'static str],
    pub efforts: &'static [&'static str],
    pub default_effort: &'static str,
    pub payer: &'static str,
    pub catalog: &'static str,
    pub has_clear: bool,
}

pub const PROVIDERS: &[Provider] = &[
    Provider { id: "codex", label: "Codex", harness: "Codex CLI", detail: "OpenAI · своя обвязка Codex CLI",
        models: &["gpt-5.1-codex", "gpt-5.1-codex-mini", "gpt-5.1", "gpt-5-codex", "gpt-5"],
        efforts: &["низкое", "среднее", "высокое"], default_effort: "высокое", payer: "", catalog: "codex", has_clear: true },
    Provider { id: "grok", label: "Grok", harness: "Grok CLI", detail: "xAI · своя обвязка Grok CLI",
        models: &["grok-4", "grok-code-fast-1", "grok-4-fast", "grok-4-heavy"],
        efforts: &["низкое", "среднее", "высокое"], default_effort: "среднее", payer: "", catalog: "grok", has_clear: true },
    Provider { id: "deepseek", label: "DeepSeek", harness: "dsh CLI", detail: "официальный DeepSeek · через dsh",
        models: &["deepseek-chat", "deepseek-reasoner"], efforts: &[], default_effort: "", payer: "", catalog: "dsh", has_clear: false },
    Provider { id: "openrouter", label: "OpenRouter", harness: "dsh CLI", detail: "агрегатор · через dsh · DeepSeek тоже доступен здесь",
        models: &["deepseek/deepseek-chat-v3", "qwen/qwen3-coder", "moonshotai/kimi-k2", "z-ai/glm-4.6", "openai/gpt-5.1"],
        efforts: &[], default_effort: "", payer: "платит: баланс OpenRouter", catalog: "dsh", has_clear: false },
    Provider { id: "ollama", label: "Ollama", harness: "dsh CLI", detail: "локальные модели · через dsh",
        models: &["qwen3-coder:30b", "deepseek-r1:14b", "llama3.1:8b"], efforts: &[], default_effort: "", payer: "", catalog: "dsh", has_clear: false },
];

pub fn provider(id: &str) -> &'static Provider {
    PROVIDERS.iter().find(|p| p.id == id).unwrap_or(&PROVIDERS[0])
}

pub fn catalog(name: &str) -> &'static [(&'static str, &'static str)] {
    match name {
        "codex" => &[
            ("model", "выбрать модель и усилие рассуждения"), ("permissions", "что Codex разрешено делать"),
            ("status", "настройки сессии и расход токенов"), ("diff", "git diff, включая неотслеживаемые файлы"),
            ("compact", "сжать беседу перед пределом контекста"), ("clear", "начать контекст заново (родная очистка)"),
            ("new", "новый чат внутри беседы"), ("review", "проверить текущие изменения"), ("resume", "продолжить сохранённый чат"),
            ("fork", "ответвить текущий чат"), ("init", "создать AGENTS.md"), ("mention", "упомянуть файл"),
            ("plan", "режим плана"), ("side", "боковая беседа"), ("export", "выгрузить беседу в markdown"),
            ("usage", "расход и лимиты аккаунта"), ("mcp", "подключённые MCP-инструменты"),
        ],
        "grok" => &[
            ("new", "новая сессия; синоним /clear"), ("compact", "сжать историю беседы"), ("context", "заполнение контекста"),
            ("model", "сменить модель (/m)"), ("effort", "усилие рассуждения"), ("resume", "продолжить прежнюю сессию"),
            ("rewind", "откатиться к прежнему ходу (/undo)"), ("fork", "ответвить сессию"), ("btw", "боковой вопрос, не прерывая ход"),
            ("plan", "режим плана"), ("tasks", "фоновые задачи и субагенты"), ("usage", "расход (/cost)"),
            ("export", "выгрузить беседу"), ("session-info", "сведения о сессии"), ("help", "команды и сочетания клавиш"),
        ],
        _ => &[
            ("compact", "сжать старую часть истории"), ("model", "выбрать модель"), ("permission", "режим разрешений"),
            ("export", "выгрузить беседу"), ("goal", "цель долгой задачи"), ("plan", "план"),
            ("feedback", "отзыв о сессии"), ("resume", "продолжить сохранённую сессию"),
        ],
    }
}

pub struct DemoTrack { pub id: &'static str, pub title: &'static str, pub artist: &'static str, pub secs: u32, pub source: &'static str }
pub const TRACKS: &[DemoTrack] = &[
    DemoTrack { id: "t1", title: "Утренний туман", artist: "Ансамбль «Северный ветер»", secs: 214, source: "ссылка на страницу" },
    DemoTrack { id: "t2", title: "Медленный поезд через степь, длинное название для проверки переноса", artist: "Длинное Имя Исполнителя Которое Не Помещается", secs: 187, source: "ссылка на страницу" },
    DemoTrack { id: "t3", title: "Пятнадцать минут тишины", artist: "Студия «Полдень»", secs: 900, source: "ссылка на страницу" },
    DemoTrack { id: "t4", title: "Дождь по крыше", artist: "Записи из архива", secs: 263, source: "локальный файл" },
];

pub const WEB_URL: &str = "demo.fractal.local/podborka-tihoy-muzyki";
pub const WEB_TITLE: &str = "Тихая музыка для работы";
pub const WEB_PARAS: &[&str] = &[
    "Демонстрационная локальная страница. Выделите любой фрагмент мышью — внизу появятся действия: обсудить с ассистентом, сохранить в материалы или прикрепить к нужной сессии.",
    "Подборка собрана для долгой сосредоточенной работы: без слов, ровный темп, тихие переходы. Треки можно слушать прямо со страницы, ставить в очередь и сохранять в коллекцию — коллекция потом доступна без этой вкладки.",
    "Сохранение не означает скачивание: в коллекции хранится ссылка на источник или путь к локальному файлу. Закрытие Fractal останавливает проигрывание, коллекция остаётся.",
];

pub fn fmt_secs(s: u32) -> String { format!("{}:{:02}", s / 60, s % 60) }
